use super::*;
use crate::chrome_profiles::{self, ChromeProfileStatus};

impl SessionManager {
  async fn chrome_profile_context(
    &self,
    raw_provider: &str,
    raw_uuid: &str,
  ) -> Result<(PathBuf, AccountRecord, Option<Url>), String> {
    let provider_id =
      ProviderId::parse(raw_provider).ok_or_else(|| "无效的服务标识".to_string())?;
    if !provider_id.is_muse() {
      return Err("仅 Muse 账号支持专属 Chrome 配置文件".to_string());
    }
    let uuid = normalize_uuid(raw_uuid).ok_or_else(|| "无效的账号 UUID".to_string())?;
    let locked = self.inner.lock().await;
    let account = locked
      .store
      .accounts
      .iter()
      .find(|a| a.provider_id == provider_id && a.uuid == uuid)
      .cloned()
      .ok_or_else(|| "未找到该 Muse 账号".to_string())?;
    let proxy = Self::resolve_account_effective_proxy(&locked.store, &account)
      .ok()
      .flatten();
    Ok((locked.app_data_dir.clone(), account, proxy))
  }

  pub async fn chrome_profile_status(
    &self,
    raw_provider: &str,
    raw_uuid: &str,
  ) -> Result<ChromeProfileStatus, String> {
    let (app_data_dir, account, _proxy) =
      self.chrome_profile_context(raw_provider, raw_uuid).await?;
    chrome_profiles::status(
      &app_data_dir,
      &account.uuid,
      false,
      cfg!(windows) && account.chrome_docked,
      None,
    )
  }

  /// Open this Muse account's own real Chrome profile. Docked accounts
  /// (default on Windows) show it glued over the app's right pane;
  /// separate-window accounts get a normal Chrome window. The first open
  /// (or an explicit setup request) lands on the official Muse from Meta
  /// extension page inside that profile.
  pub async fn open_account_chrome_profile(
    &self,
    app: &AppHandle,
    raw_provider: &str,
    raw_uuid: &str,
    setup_extension: bool,
  ) -> Result<ChromeProfileStatus, String> {
    let (app_data_dir, account, proxy) =
      self.chrome_profile_context(raw_provider, raw_uuid).await?;
    #[cfg(windows)]
    if account.chrome_docked {
      let warning = self
        .ensure_docked_chrome(app, &account, proxy.as_ref(), setup_extension, true, None)
        .await?;
      let mut status = chrome_profiles::status(
        &app_data_dir,
        &account.uuid,
        warning.is_none(),
        true,
        warning,
      )?;
      status.profile_exists = true;
      return Ok(status);
    }
    #[cfg(not(windows))]
    let _ = app;
    #[cfg(windows)]
    let before = crate::chrome_dock::chrome_windows();
    let status = chrome_profiles::launch(
      &app_data_dir,
      &account.uuid,
      &account.alias,
      account.created_at_ms,
      proxy.as_ref(),
      setup_extension,
      false,
      None,
    )?;
    #[cfg(windows)]
    self
      .track_separate_chrome_window(&account.uuid, before)
      .await;
    Ok(status)
  }

  /// Toggle docked-in-app vs separate Chrome window for a Muse account.
  pub async fn set_account_chrome_docked(
    &self,
    app: &AppHandle,
    raw_provider: &str,
    raw_uuid: &str,
    docked: bool,
  ) -> Result<ManagerSnapshot, String> {
    let provider_id =
      ProviderId::parse(raw_provider).ok_or_else(|| "无效的服务标识".to_string())?;
    if !provider_id.is_muse() {
      return Err("仅 Muse 账号支持专属 Chrome 配置文件".to_string());
    }
    let uuid = normalize_uuid(raw_uuid).ok_or_else(|| "无效的账号 UUID".to_string())?;
    let snap = {
      let mut locked = self.inner.lock().await;
      let idx = locked
        .store
        .accounts
        .iter()
        .position(|a| a.provider_id == provider_id && a.uuid == uuid)
        .ok_or_else(|| "未找到该 Muse 账号".to_string())?;
      if locked.store.accounts[idx].chrome_docked != docked {
        locked.store.accounts[idx].chrome_docked = docked;
        locked.persist_metadata()?;
        self.mark_store_dirty();
        let alias = locked.store.accounts[idx].alias.clone();
        locked.notice = Some(if docked {
          format!("已将「{alias}」的专属 Chrome 停靠到应用窗口右侧")
        } else {
          format!("已将「{alias}」的专属 Chrome 改为独立窗口")
        });
      }
      #[cfg(desktop)]
      Self::apply_desktop_layout_locked(app, &locked);
      #[cfg(not(desktop))]
      let _ = app;
      Self::snapshot_from_locked(&locked)
    };
    #[cfg(windows)]
    {
      if docked {
        if let Ok(mut state) = self.chrome_dock.lock() {
          if state.closed_uuid.as_deref() == Some(uuid.as_str()) {
            state.closed_uuid = None;
          }
        }
        // The reconciliation loop docks it within ~100ms if active.
      } else {
        self.undock_chrome_window(&uuid, true);
      }
    }
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

  /// Called right after a Muse account is created on Windows: create its
  /// Chrome profile and open the extension setup page in it (docked over
  /// the right pane by default), so logging in to a new account
  /// provisions its real Chrome automatically. Never fails creation.
  pub(crate) async fn auto_setup_chrome_profile_for_new_account(
    &self,
    app: &AppHandle,
    key: &AccountKey,
  ) -> Option<String> {
    if !cfg!(windows) || !key.provider_id.is_muse() {
      return None;
    }
    let chrome_only = {
      let locked = self.inner.lock().await;
      locked
        .store
        .accounts
        .iter()
        .find(|a| a.provider_id == key.provider_id && a.uuid == key.uuid)
        .is_some_and(Self::is_chrome_only_account)
    };
    match self
      .open_account_chrome_profile(app, key.provider_id.as_str(), &key.uuid, true)
      .await
    {
      Ok(status) => {
        let mut notice = if chrome_only {
          "账号已创建（单次登录模式）：请在右侧 Chrome 面板里点击 Add to Chrome 并登录一次，之后左侧切换账号即可，右侧 Chrome 会保持登录；左侧会同步显示该账号的剩余用量。".to_string()
        } else if status.docked {
          "已为该 Muse 账号创建专属 Chrome 配置文件并停靠到应用右侧，扩展安装页已打开；请点击 Add to Chrome，并登录同一个 Muse 账号完成绑定。".to_string()
        } else {
          "已为该 Muse 账号创建专属 Chrome 配置文件，并打开 Muse from Meta 扩展安装页；请在该 Chrome 窗口点击 Add to Chrome，并登录同一个 Muse 账号完成绑定。".to_string()
        };
        if let Some(warning) = status.warning {
          notice.push_str(&warning);
        }
        Some(notice)
      }
      Err(err) => Some(format!(
        "账号已创建，但专属 Chrome 配置文件未能自动打开：{err}。可在账号设置中重试。"
      )),
    }
  }

  pub(crate) async fn delete_chrome_profile_for_account(&self, key: &AccountKey) {
    if !key.provider_id.is_muse() {
      return;
    }
    #[cfg(windows)]
    self.close_tracked_chrome_window(&key.uuid);
    let app_data_dir = { self.inner.lock().await.app_data_dir.clone() };
    chrome_profiles::delete_profile(&app_data_dir, &key.uuid);
  }

  #[cfg(windows)]
  fn undock_chrome_window(&self, uuid: &str, show: bool) {
    if let Ok(mut state) = self.chrome_dock.lock() {
      if state.visible_uuid.as_deref() == Some(uuid) {
        state.visible_uuid = None;
      }
      if let Some(window) = state.windows.get_mut(uuid) {
        crate::chrome_dock::restore_window(window);
        if show {
          crate::chrome_dock::show_window_foreground(window.hwnd);
        }
      }
    }
  }

  #[cfg(windows)]
  fn close_tracked_chrome_window(&self, uuid: &str) {
    if let Ok(mut state) = self.chrome_dock.lock() {
      if state.visible_uuid.as_deref() == Some(uuid) {
        state.visible_uuid = None;
      }
      if let Some(mut window) = state.windows.remove(uuid) {
        crate::chrome_dock::close_window(&mut window);
      }
    }
  }

  /// Close every docked Chrome window on app exit so no stripped,
  /// captionless orphan windows survive the app.
  #[cfg(windows)]
  pub fn shutdown_chrome_dock(&self) {
    if let Ok(mut state) = self.chrome_dock.lock() {
      state.visible_uuid = None;
      for (_, mut window) in state.windows.drain() {
        if window.docked_style {
          crate::chrome_dock::close_window(&mut window);
        }
      }
    }
  }

  #[cfg(windows)]
  async fn track_separate_chrome_window(
    &self,
    uuid: &str,
    before: std::collections::HashMap<isize, bool>,
  ) {
    // Already tracked (e.g. toggled from docked): just restore + show.
    {
      let mut state = match self.chrome_dock.lock() {
        Ok(state) => state,
        Err(_) => return,
      };
      if let Some(window) = state.windows.get_mut(uuid) {
        if crate::chrome_dock::is_window(window.hwnd) {
          crate::chrome_dock::restore_window(window);
          crate::chrome_dock::show_window_foreground(window.hwnd);
          return;
        }
      }
    }
    for _ in 0..40 {
      let known: std::collections::HashSet<isize> = match self.chrome_dock.lock() {
        Ok(state) => state.windows.values().map(|w| w.hwnd).collect(),
        Err(_) => return,
      };
      if let Some(hwnd) = crate::chrome_dock::find_launched_window(&before, &known) {
        if let Ok(mut state) = self.chrome_dock.lock() {
          state
            .windows
            .insert(uuid.to_string(), crate::chrome_dock::capture_window(hwnd));
        }
        return;
      }
      tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    }
  }

  #[cfg(windows)]
  fn main_window_hwnd(app: &AppHandle) -> Option<isize> {
    let win = app.get_window("main")?;
    win.hwnd().ok().map(|hwnd| hwnd.0 as isize)
  }

  #[cfg(windows)]
  async fn dock_rect_for_app(&self, app: &AppHandle) -> Option<chrome_profiles::DockRect> {
    let main_win = app.get_window("main")?;
    let inner_pos = main_win.inner_position().ok()?;
    let phys_size = main_win.inner_size().ok()?;
    let scale = main_win.scale_factor().ok()?;
    let locked = self.inner.lock().await;
    let pane = chrome_profiles::pane_layout(
      phys_size.width,
      phys_size.height,
      scale,
      locked.desktop_left_pane_width,
      locked.desktop_top_offset,
      locked.desktop_right_inset,
      locked.desktop_bottom_inset,
      locked.desktop_css_zoom_x,
      locked.desktop_css_zoom_y,
      locked.desktop_drawer_open,
      DESKTOP_RIGHT_DRAWER_WIDTH,
    );
    Some(chrome_profiles::dock_rect(inner_pos.x, inner_pos.y, &pane))
  }

  /// Whether the docked window for `uuid` should be visible right now:
  /// it is the active account, no modal, no group chat.
  #[cfg(windows)]
  async fn dock_should_show(&self, uuid: &str) -> bool {
    let locked = self.inner.lock().await;
    !locked.modal_active
      && locked.active_group_id.is_none()
      && locked
        .active_slot
        .as_ref()
        .is_some_and(|slot| slot.account_key.provider_id.is_muse() && slot.account_key.uuid == uuid)
  }

  #[cfg(windows)]
  async fn ensure_docked_chrome(
    &self,
    app: &AppHandle,
    account: &AccountRecord,
    proxy: Option<&Url>,
    setup_extension: bool,
    foreground: bool,
    show_override: Option<bool>,
  ) -> Result<Option<String>, String> {
    let uuid = account.uuid.clone();
    // Explicit open re-arms a user-closed docked window.
    if foreground {
      if let Ok(mut state) = self.chrome_dock.lock() {
        if state.closed_uuid.as_deref() == Some(uuid.as_str()) {
          state.closed_uuid = None;
        }
      }
    }
    let main_hwnd = Self::main_window_hwnd(app).ok_or_else(|| "应用主窗口尚未就绪".to_string())?;
    let rect = self
      .dock_rect_for_app(app)
      .await
      .ok_or_else(|| "应用主窗口尚未就绪".to_string())?;
    let should_show = match show_override {
      Some(show) => show,
      None => self.dock_should_show(&uuid).await,
    };

    // Existing tracked window: re-dock and show/hide.
    {
      let mut state = self
        .chrome_dock
        .lock()
        .map_err(|_| "Chrome 停靠状态不可用".to_string())?;
      if let Some(window) = state.windows.get_mut(&uuid) {
        if crate::chrome_dock::is_window(window.hwnd) {
          crate::chrome_dock::apply_docked_style(window, main_hwnd);
          if should_show {
            crate::chrome_dock::move_window(
              window.hwnd,
              rect.x,
              rect.y,
              rect.width,
              rect.height,
              true,
              true,
            );
            if foreground {
              crate::chrome_dock::show_window_foreground(window.hwnd);
            }
            state.visible_uuid = Some(uuid.clone());
          } else {
            crate::chrome_dock::hide_window(window.hwnd);
            if state.visible_uuid.as_deref() == Some(uuid.as_str()) {
              state.visible_uuid = None;
            }
          }
          return Ok(None);
        }
        state.windows.remove(&uuid);
      }
      if state.launching_uuid.is_some() {
        // Another launch is in flight; the loop will reconcile.
        return Ok(None);
      }
      state.launching_uuid = Some(uuid.clone());
    }

    let result = self
      .launch_and_dock_chrome(app, account, proxy, setup_extension, foreground, rect, should_show)
      .await;
    if let Ok(mut state) = self.chrome_dock.lock() {
      if state.launching_uuid.as_deref() == Some(uuid.as_str()) {
        state.launching_uuid = None;
      }
    }
    result
  }

  #[cfg(windows)]
  #[allow(clippy::too_many_arguments)]
  async fn launch_and_dock_chrome(
    &self,
    app: &AppHandle,
    account: &AccountRecord,
    proxy: Option<&Url>,
    setup_extension: bool,
    foreground: bool,
    rect: chrome_profiles::DockRect,
    show_hint: bool,
  ) -> Result<Option<String>, String> {
    let uuid = account.uuid.clone();
    let (app_data_dir, _, _) = self
      .chrome_profile_context(account.provider_id.as_str(), &uuid)
      .await?;
    let before = crate::chrome_dock::chrome_windows();
    // Pre-warmed/hidden accounts start offscreen at dock size so they
    // never flash over the pane; they are moved to the dock rect (still
    // hidden) as soon as their window is captured.
    let geometry = if show_hint {
      rect
    } else {
      chrome_profiles::DockRect {
        x: rect.x - rect.width - 400,
        ..rect
      }
    };
    let status = chrome_profiles::launch(
      &app_data_dir,
      &uuid,
      &account.alias,
      account.created_at_ms,
      proxy,
      setup_extension,
      true,
      Some(geometry),
    )?;
    let main_hwnd = Self::main_window_hwnd(app).ok_or_else(|| "应用主窗口尚未就绪".to_string())?;
    for _ in 0..60 {
      let known: std::collections::HashSet<isize> = match self.chrome_dock.lock() {
        Ok(state) => state.windows.values().map(|w| w.hwnd).collect(),
        Err(_) => return Err("Chrome 停靠状态不可用".to_string()),
      };
      if let Some(hwnd) = crate::chrome_dock::find_launched_window(&before, &known) {
        let rect = self.dock_rect_for_app(app).await;
        let should_show = self.dock_should_show(&uuid).await;
        let mut state = self
          .chrome_dock
          .lock()
          .map_err(|_| "Chrome 停靠状态不可用".to_string())?;
        let mut window = crate::chrome_dock::capture_window(hwnd);
        crate::chrome_dock::apply_docked_style(&mut window, main_hwnd);
        if should_show {
          if let Some(rect) = rect {
            crate::chrome_dock::move_window(hwnd, rect.x, rect.y, rect.width, rect.height, true, true);
          } else {
            crate::chrome_dock::show_window_noactivate(hwnd);
          }
          if foreground {
            crate::chrome_dock::show_window_foreground(hwnd);
          }
          state.visible_uuid = Some(uuid.clone());
        } else {
          if let Some(rect) = rect {
            crate::chrome_dock::move_window(
              hwnd,
              rect.x,
              rect.y,
              rect.width,
              rect.height,
              false,
              false,
            );
          }
          crate::chrome_dock::hide_window(hwnd);
        }
        state.windows.insert(uuid.clone(), window);
        return Ok(status.warning);
      }
      tokio::time::sleep(std::time::Duration::from_millis(160)).await;
    }
    Err("Chrome 已启动，但未能定位其窗口进行停靠；可在账号设置中改为独立窗口后重试".to_string())
  }

  #[cfg(windows)]
  pub fn start_chrome_dock_loop(self: &Arc<Self>, app: AppHandle) {
    {
      let mut state = match self.chrome_dock.lock() {
        Ok(state) => state,
        Err(_) => return,
      };
      if state.loop_started {
        return;
      }
      state.loop_started = true;
    }
    let mgr = Arc::clone(self);
    let app_loop = app.clone();
    tauri::async_runtime::spawn(async move {
      loop {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        mgr.reconcile_chrome_dock(&app_loop).await;
      }
    });
    // Pre-warm every docked Muse account hidden in the background so
    // the first switch to each is already running and connected,
    // instead of cold-launching Chrome + muse.ai on selection.
    let mgr = Arc::clone(self);
    let app_prewarm = app.clone();
    tauri::async_runtime::spawn(async move {
      tokio::time::sleep(std::time::Duration::from_millis(900)).await;
      mgr.prewarm_docked_accounts(&app_prewarm).await;
    });
    let mgr = Arc::clone(self);
    tauri::async_runtime::spawn(async move {
      loop {
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        mgr.refresh_all_chrome_usage(&app).await;
      }
    });
  }

  /// Launch docked Muse accounts hidden, staggered to avoid a CPU
  /// spike, capped (each is a full browser process tree). Respects
  /// separate-window mode and windows the user closed this session.
  #[cfg(windows)]
  async fn prewarm_docked_accounts(self: &Arc<Self>, app: &AppHandle) {
    let (accounts, active_uuid) = {
      let locked = self.inner.lock().await;
      let accounts: Vec<(AccountRecord, Option<Url>)> = locked
        .store
        .accounts
        .iter()
        .map(|account| {
          let proxy = Self::resolve_account_effective_proxy(&locked.store, account)
            .ok()
            .flatten();
          (account.clone(), proxy)
        })
        .collect();
      let active_uuid = locked
        .active_slot
        .as_ref()
        .map(|slot| slot.account_key.uuid.clone());
      (accounts, active_uuid)
    };
    let summary: Vec<(String, bool, bool)> = accounts
      .iter()
      .map(|(a, _)| (a.uuid.clone(), a.provider_id.is_muse(), a.chrome_docked))
      .collect();
    let (running, user_closed) = match self.chrome_dock.lock() {
      Ok(state) => (
        state
          .windows
          .iter()
          .filter(|(_, w)| crate::chrome_dock::is_window(w.hwnd))
          .map(|(uuid, _)| uuid.clone())
          .collect::<std::collections::HashSet<String>>(),
        state.closed_uuid.clone(),
      ),
      Err(_) => return,
    };
    let candidates = crate::chrome_dock::prewarm_candidates(
      &summary,
      active_uuid.as_deref(),
      &running,
      user_closed.as_deref(),
      crate::chrome_dock::PREWARM_CAP,
    );
    for (index, uuid) in candidates.iter().enumerate() {
      if index > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
      }
      // Re-check before each launch: the user may have closed this
      // account's window, switched it to separate-window mode, or
      // removed it while earlier accounts were warming up.
      let still_docked = {
        let locked = self.inner.lock().await;
        locked.store.accounts.iter().any(|a| {
          a.uuid == *uuid && a.provider_id.is_muse() && a.chrome_docked
        })
      };
      let closed = match self.chrome_dock.lock() {
        Ok(state) => state.closed_uuid.as_deref() == Some(uuid.as_str()),
        Err(_) => return,
      };
      if !still_docked || closed {
        continue;
      }
      if let Some((account, proxy)) = accounts.iter().find(|(a, _)| &a.uuid == uuid) {
        let _ = self
          .ensure_docked_chrome(app, account, proxy.as_ref(), false, false, None)
          .await;
        // Usage appears in the left pane without selecting the account.
        let mgr = Arc::clone(self);
        let app = app.clone();
        let uuid = uuid.clone();
        tauri::async_runtime::spawn(async move {
          tokio::time::sleep(std::time::Duration::from_secs(5)).await;
          mgr.refresh_chrome_account_usage(&app, &uuid).await;
        });
      }
    }
  }

  /// Instant dock handling in the switch path itself, before the
  /// WebView switch work: a pre-warmed account's Chrome is shown/raised
  /// immediately (no reconciliation-tick wait, no reload), other
  /// accounts hide immediately, and a not-yet-running account starts
  /// launching in the background right away.
  #[cfg(windows)]
  pub(crate) async fn instant_dock_on_switch(
    self: &Arc<Self>,
    app: &AppHandle,
    key: &AccountKey,
  ) {
    let (target, modal_active) = {
      let locked = self.inner.lock().await;
      let target = if key.provider_id.is_muse() {
        locked
          .store
          .accounts
          .iter()
          .find(|a| a.provider_id == key.provider_id && a.uuid == key.uuid && a.chrome_docked)
          .map(|account| {
            let proxy = Self::resolve_account_effective_proxy(&locked.store, account)
              .ok()
              .flatten();
            (account.clone(), proxy)
          })
      } else {
        None
      };
      (target, locked.modal_active)
    };
    let Some((account, proxy)) = target else {
      // Non-Muse / separate-window target: hide docked Chrome now.
      if let Ok(mut state) = self.chrome_dock.lock() {
        for window in state.windows.values() {
          if window.docked_style {
            crate::chrome_dock::hide_window(window.hwnd);
          }
        }
        state.visible_uuid = None;
      }
      return;
    };
    if modal_active {
      return; // The loop shows it once the modal closes.
    }
    let uuid = account.uuid.clone();
    let main_hwnd = Self::main_window_hwnd(app);
    // Only raise over the pane while the app (or its docked Chrome) is
    // in front; otherwise the loop handles it on return to the app.
    let foreground_hwnd = crate::chrome_dock::foreground_hwnd();
    let app_in_front = foreground_hwnd == 0
      || Some(foreground_hwnd) == main_hwnd
      || (main_hwnd.is_some()
        && crate::chrome_dock::root_window(foreground_hwnd) == main_hwnd.unwrap_or(0))
      || match self.chrome_dock.lock() {
        Ok(state) => state
          .windows
          .values()
          .any(|w| w.hwnd == foreground_hwnd),
        Err(_) => false,
      };
    // Permanent-open: show even if another app is in front right now
    // (it covers Diehao + owned Chrome via normal z-order); only raise
    // above the app when the app itself is in front.
    let rect = self.dock_rect_for_app(app).await;
    let mut launch_needed = false;
    if let Ok(mut state) = self.chrome_dock.lock() {
      // Switching to an account re-arms a window closed earlier.
      if state.last_active_uuid.as_deref() != Some(uuid.as_str()) {
        state.closed_uuid = None;
        state.last_active_uuid = Some(uuid.clone());
      }
      for (other_uuid, window) in state.windows.iter() {
        if other_uuid != &uuid && window.docked_style {
          crate::chrome_dock::hide_window(window.hwnd);
        }
      }
      let tracked_alive = state
        .windows
        .get(&uuid)
        .is_some_and(|w| crate::chrome_dock::is_window(w.hwnd));
      if tracked_alive {
        if let Some(window) = state.windows.get_mut(&uuid) {
          if let (Some(main_hwnd), Some(rect)) = (main_hwnd, rect) {
            crate::chrome_dock::apply_docked_style(window, main_hwnd);
            crate::chrome_dock::move_window(
              window.hwnd,
              rect.x,
              rect.y,
              rect.width,
              rect.height,
              true,
              app_in_front,
            );
          }
        }
        state.visible_uuid = Some(uuid.clone());
      } else {
        state.windows.remove(&uuid);
        launch_needed = state.launching_uuid.is_none();
      }
    }
    {
      let mgr = Arc::clone(self);
      let app = app.clone();
      let uuid = uuid.clone();
      tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        mgr.refresh_chrome_account_usage(&app, &uuid).await;
      });
    }
    if launch_needed {
      let mgr = Arc::clone(self);
      let app = app.clone();
      tauri::async_runtime::spawn(async move {
        let _ = mgr
          .ensure_docked_chrome(&app, &account, proxy.as_ref(), false, false, Some(true))
          .await;
      });
    }
  }

  /// Read this docked account's usage from its own logged-in muse.ai
  /// tab over the profile's localhost-only DevTools port, running the
  /// same subscription server-action fetch the WebView flow uses.
  /// Only usage numbers come back; cookies/tokens never leave the
  /// profile and raw responses are never logged or persisted.
  #[cfg(windows)]
  pub(crate) async fn refresh_chrome_account_usage(
    self: &Arc<Self>,
    app: &AppHandle,
    uuid: &str,
  ) {
    // Throttle: at most one fetch per account per 4 minutes.
    {
      let mut state = match self.chrome_dock.lock() {
        Ok(state) => state,
        Err(_) => return,
      };
      let now = now_ms();
      if !crate::chrome_dock::usage_refresh_due(
        state.usage_last_ms.get(uuid).copied(),
        now,
      ) {
        return;
      }
      state.usage_last_ms.insert(uuid.to_string(), now);
    }
    let app_data_dir = { self.inner.lock().await.app_data_dir.clone() };
    let Ok(profile_dir) = chrome_profiles::profile_dir(&app_data_dir, uuid) else {
      return;
    };
    let Some(port) = std::fs::read_to_string(profile_dir.join("DevToolsActivePort"))
      .ok()
      .and_then(|text| text.lines().next().and_then(|l| l.trim().parse::<u16>().ok()))
    else {
      return; // Profile not launched with the debug port (yet).
    };
    let Some(ws_url) = cdp_muse_page_ws_url(port).await else {
      return;
    };
    let action_id = crate::protocol_muse::subscription_action_id();
    let expression = usage_evaluate_expression(&action_id);
    let Some(value) = cdp_evaluate(&ws_url, &expression).await else {
      return;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&value) else {
      return;
    };
    if let Some(fresh_id) = parsed.get("actionId").and_then(|v| v.as_str()) {
      if (32..=64).contains(&fresh_id.len())
        && fresh_id.bytes().all(|b| b.is_ascii_hexdigit())
      {
        crate::protocol_muse::remember_subscription_action_id(fresh_id);
      }
    }
    let Some(body) = parsed.get("body").and_then(|v| v.as_str()) else {
      return; // Not signed in yet / usage unavailable: keep last known.
    };
    let Some((quota_text, quota_percent, quota_detail)) =
      crate::protocol_muse::parse_muse_subscription_response(body)
    else {
      return;
    };
    let key = AccountKey {
      provider_id: crate::providers::ProviderId::muse(),
      uuid: uuid.to_string(),
    };
    let _ = self
      .apply_detected_metadata(
        app,
        key,
        0,
        None,
        None,
        None,
        quota_text,
        quota_percent,
        Some(quota_detail),
      )
      .await;
  }

  /// Periodic usage refresh for every running docked Muse account, so
  /// pre-warmed hidden accounts show remaining token without selecting
  /// each one. Matches the 5-minute quota cadence used elsewhere.
  #[cfg(windows)]
  async fn refresh_all_chrome_usage(self: &Arc<Self>, app: &AppHandle) {
    let uuids: Vec<String> = {
      let locked = self.inner.lock().await;
      locked
        .store
        .accounts
        .iter()
        .filter(|a| a.provider_id.is_muse() && a.chrome_docked)
        .map(|a| a.uuid.clone())
        .collect()
    };
    for uuid in uuids {
      let running = match self.chrome_dock.lock() {
        Ok(state) => state
          .windows
          .get(&uuid)
          .is_some_and(|w| crate::chrome_dock::is_window(w.hwnd)),
        Err(_) => return,
      };
      if running {
        self.refresh_chrome_account_usage(app, &uuid).await;
      }
    }
  }

  #[cfg(windows)]
  async fn reconcile_chrome_dock(self: &Arc<Self>, app: &AppHandle) {
    // Desired docked account from app state.
    let (active_uuid, desired) = {
      let locked = self.inner.lock().await;
      let active_uuid = locked
        .active_slot
        .as_ref()
        .map(|slot| slot.account_key.uuid.clone());
      let desired = if locked.modal_active || locked.active_group_id.is_some() {
        None
      } else {
        locked.active_slot.as_ref().and_then(|slot| {
          if !slot.account_key.provider_id.is_muse() {
            return None;
          }
          locked
            .store
            .accounts
            .iter()
            .find(|a| {
              a.provider_id == slot.account_key.provider_id && a.uuid == slot.account_key.uuid
            })
            .filter(|a| a.chrome_docked)
            .map(|account| {
              let proxy = Self::resolve_account_effective_proxy(&locked.store, account)
                .ok()
                .flatten();
              (account.clone(), proxy)
            })
        })
      };
      (active_uuid, desired)
    };

    let main_hwnd = Self::main_window_hwnd(app);
    let main_visible = app
      .get_window("main")
      .map(|win| win.is_visible().unwrap_or(false) && !win.is_minimized().unwrap_or(false))
      .unwrap_or(false);

    // State transitions: activation change re-arms user-closed windows;
    // a vanished visible window counts as user-closed.
    let desired_uuid = desired.as_ref().map(|(account, _)| account.uuid.clone());
    {
      let mut state = match self.chrome_dock.lock() {
        Ok(state) => state,
        Err(_) => return,
      };
      if state.last_active_uuid != active_uuid {
        state.last_active_uuid = active_uuid.clone();
        state.closed_uuid = None;
      }
      let vanished: Vec<String> = state
        .windows
        .iter()
        .filter(|(_, window)| !crate::chrome_dock::is_window(window.hwnd))
        .map(|(uuid, _)| uuid.clone())
        .collect();
      for uuid in vanished {
        state.windows.remove(&uuid);
        if state.visible_uuid.as_deref() == Some(uuid.as_str()) {
          state.visible_uuid = None;
          state.closed_uuid = Some(uuid);
        }
      }
      // Hide every docked window that is not the desired one.
      for (uuid, window) in state.windows.iter() {
        if window.docked_style && Some(uuid) != desired_uuid.as_ref() {
          crate::chrome_dock::hide_window(window.hwnd);
        }
      }
      if desired_uuid.is_none() {
        state.visible_uuid = None;
      }
    }

    let Some((account, proxy)) = desired else {
      return;
    };
    let uuid = account.uuid.clone();

    // Classify the foreground window, then let the pure state logic
    // decide. Hiding while another app / the Start menu is in front
    // keeps the HWND alive, so regaining foreground re-shows (raised
    // above the app) within one tick; only a vanished HWND counts as
    // user-closed and blocks relaunch.
    let foreground_hwnd = crate::chrome_dock::foreground_hwnd();
    let docked_hwnd = match self.chrome_dock.lock() {
      Ok(state) => state.windows.get(&uuid).map(|w| w.hwnd),
      Err(_) => return,
    };
    let foreground = if foreground_hwnd == 0 {
      crate::chrome_dock::DockForeground::None
    } else if Some(foreground_hwnd) == docked_hwnd {
      crate::chrome_dock::DockForeground::DockedChrome
    } else if Some(foreground_hwnd) == main_hwnd
      || (main_hwnd.is_some()
        && crate::chrome_dock::root_window(foreground_hwnd) == main_hwnd.unwrap_or(0))
      || (main_hwnd.is_some()
        && crate::chrome_dock::window_owner(foreground_hwnd) == main_hwnd.unwrap_or(0))
    {
      crate::chrome_dock::DockForeground::App
    } else if docked_hwnd.is_some()
      && crate::chrome_dock::window_owner(foreground_hwnd) == docked_hwnd.unwrap_or(0)
    {
      crate::chrome_dock::DockForeground::ChromePopup
    } else if crate::chrome_dock::chrome_windows().contains_key(&foreground_hwnd) {
      // Another Chrome window (extension popup / separate profile).
      crate::chrome_dock::DockForeground::ChromePopup
    } else {
      crate::chrome_dock::DockForeground::Other
    };

    let rect = self.dock_rect_for_app(app).await;
    let (window_exists, window_visible, rect_matches, user_closed, launching) =
      match self.chrome_dock.lock() {
        Ok(state) => {
          let window = state.windows.get(&uuid);
          let exists = window.is_some_and(|w| crate::chrome_dock::is_window(w.hwnd));
          let visible = window.is_some_and(|w| crate::chrome_dock::is_visible(w.hwnd));
          let matches = match (window, rect) {
            (Some(w), Some(rect)) => {
              crate::chrome_dock::window_rect(w.hwnd)
                == Some((rect.x, rect.y, rect.width, rect.height))
            }
            _ => false,
          };
          (
            exists,
            visible,
            matches,
            state.closed_uuid.as_deref() == Some(uuid.as_str()),
            state.launching_uuid.is_some(),
          )
        }
        Err(_) => return,
      };

    let action = crate::chrome_dock::dock_tick_action(crate::chrome_dock::DockTickInput {
      desired: true,
      main_visible,
      foreground,
      window_exists,
      window_visible,
      user_closed,
      launching,
      rect_matches,
    });

    match action {
      crate::chrome_dock::DockAction::Wait => {}
      crate::chrome_dock::DockAction::Hide => {
        if let Ok(mut state) = self.chrome_dock.lock() {
          if let Some(window) = state.windows.get(&uuid) {
            if window.docked_style {
              crate::chrome_dock::hide_window(window.hwnd);
            }
          }
          if state.visible_uuid.as_deref() == Some(uuid.as_str()) {
            state.visible_uuid = None;
          }
        }
      }
      crate::chrome_dock::DockAction::Launch => {
        if let Err(err) = self
          .ensure_docked_chrome(app, &account, proxy.as_ref(), false, false, None)
          .await
        {
          if let Ok(mut state) = self.chrome_dock.lock() {
            state.closed_uuid = Some(uuid.clone());
          }
          let snap = {
            let mut locked = self.inner.lock().await;
            locked.notice = Some(format!(
              "专属 Chrome 停靠失败：{err}。可在账号设置中改为独立窗口。"
            ));
            Self::snapshot_from_locked(&locked)
          };
          self.emit_snapshot(app, &snap);
        }
      }
      crate::chrome_dock::DockAction::Show { raise } => {
        let (Some(main_hwnd), Some(rect)) = (main_hwnd, rect) else {
          return;
        };
        if let Ok(mut state) = self.chrome_dock.lock() {
          if let Some(window) = state.windows.get_mut(&uuid) {
            crate::chrome_dock::apply_docked_style(window, main_hwnd);
            crate::chrome_dock::move_window(
              window.hwnd,
              rect.x,
              rect.y,
              rect.width,
              rect.height,
              true,
              raise,
            );
            state.visible_uuid = Some(uuid.clone());
          }
        }
      }
    }
  }
}

/// JS run inside the profile's muse.ai tab: POST the subscription
/// server action with the page's own session (credentials stay in the
/// profile) and return only the response text for Rust-side parsing.
/// Falls back to discovering a rotated action id from the page scripts,
/// mirroring protocol_muse's WebView-side discovery.
#[cfg(windows)]
fn usage_evaluate_expression(action_id: &str) -> String {
  let safe_id: String = action_id
    .chars()
    .filter(|c| c.is_ascii_hexdigit())
    .collect();
  format!(
    r#"(async () => {{
  if (location.hostname !== 'muse.ai') return JSON.stringify({{error:'not-muse'}});
  const post = async (id) => {{
    const r = await fetch('/', {{method:'POST', credentials:'include',
      headers:{{'accept':'text/x-component','content-type':'text/plain;charset=UTF-8','next-action':id}},
      body:'[{{"includeAgreement":true}}]'}});
    return await r.text();
  }};
  try {{
    let body = await post('{safe_id}');
    if (body.includes('percentUsed') || body.includes('percent_used')) {{
      return JSON.stringify({{body: body.slice(0, 200000)}});
    }}
    const srcs = [...document.scripts].map(s => s.src)
      .filter(u => u.includes('/_next/static/') && u.endsWith('.js')).slice(0, 12);
    for (const src of srcs) {{
      try {{
        const js = await (await fetch(src, {{credentials:'include'}})).text();
        const pos = js.indexOf('fetchSubscriptionAction');
        if (pos < 0) continue;
        const slice = js.slice(Math.max(0, pos - 220), pos);
        const parts = slice.split('"').reverse();
        const id = parts.find(p => p.length >= 32 && p.length <= 64 && /^[0-9a-fA-F]+$/.test(p));
        if (!id || id === '{safe_id}') continue;
        body = await post(id);
        if (body.includes('percentUsed') || body.includes('percent_used')) {{
          return JSON.stringify({{body: body.slice(0, 200000), actionId: id}});
        }}
      }} catch (e) {{}}
    }}
    return JSON.stringify({{error:'no-usage'}});
  }} catch (e) {{
    return JSON.stringify({{error:'fetch-failed'}});
  }}
}})()"#
  )
}

/// Find the muse.ai page target's websocket URL on the profile's
/// localhost DevTools port. Plain HTTP/1.0 over a raw socket so no
/// proxy settings can interfere with a loopback request.
#[cfg(windows)]
async fn cdp_muse_page_ws_url(port: u16) -> Option<String> {
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  let mut stream = tokio::time::timeout(
    std::time::Duration::from_secs(3),
    tokio::net::TcpStream::connect(("127.0.0.1", port)),
  )
  .await
  .ok()?
  .ok()?;
  let request = format!(
    "GET /json/list HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
  );
  stream.write_all(request.as_bytes()).await.ok()?;
  let mut raw = Vec::new();
  tokio::time::timeout(
    std::time::Duration::from_secs(3),
    stream.read_to_end(&mut raw),
  )
  .await
  .ok()?
  .ok()?;
  let text = String::from_utf8_lossy(&raw);
  let body = text.split("\r\n\r\n").nth(1)?;
  let targets: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
  for target in targets.as_array()? {
    if target.get("type").and_then(|v| v.as_str()) != Some("page") {
      continue;
    }
    let url = target.get("url").and_then(|v| v.as_str()).unwrap_or("");
    if !url.starts_with("https://muse.ai") {
      continue;
    }
    let ws = target
      .get("webSocketDebuggerUrl")
      .and_then(|v| v.as_str())?;
    // Only ever talk to the loopback DevTools endpoint we launched.
    if ws.starts_with(&format!("ws://127.0.0.1:{port}/")) {
      return Some(ws.to_string());
    }
  }
  None
}

#[cfg(windows)]
async fn cdp_evaluate(ws_url: &str, expression: &str) -> Option<String> {
  use futures_util::{SinkExt, StreamExt};
  let (mut socket, _) = tokio::time::timeout(
    std::time::Duration::from_secs(5),
    tokio_tungstenite::connect_async(ws_url),
  )
  .await
  .ok()?
  .ok()?;
  let request = serde_json::json!({
    "id": 1,
    "method": "Runtime.evaluate",
    "params": {
      "expression": expression,
      "awaitPromise": true,
      "returnByValue": true,
    }
  });
  socket
    .send(tokio_tungstenite::tungstenite::Message::Text(
      request.to_string().into(),
    ))
    .await
    .ok()?;
  let deadline = std::time::Duration::from_secs(25);
  let read = async {
    while let Some(message) = socket.next().await {
      let message = message.ok()?;
      let text = match message {
        tokio_tungstenite::tungstenite::Message::Text(text) => text.to_string(),
        _ => continue,
      };
      let value: serde_json::Value = serde_json::from_str(&text).ok()?;
      if value.get("id").and_then(|v| v.as_u64()) != Some(1) {
        continue;
      }
      return value
        .get("result")?
        .get("result")?
        .get("value")?
        .as_str()
        .map(str::to_string);
    }
    None
  };
  tokio::time::timeout(deadline, read).await.ok()?
}
