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
  async fn low_ram_mode(&self) -> bool {
    self.inner.lock().await.store.settings.low_ram_mode
  }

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
    #[cfg(windows)]
    let usage_ext_dir = self
      .prepare_usage_extension(&app_data_dir, &account.uuid)
      .await;
    #[cfg(not(windows))]
    let usage_ext_dir: Option<PathBuf> = None;
    let status = chrome_profiles::launch(
      &app_data_dir,
      &account.uuid,
      &account.alias,
      account.created_at_ms,
      proxy.as_ref(),
      setup_extension,
      false,
      self.low_ram_mode().await,
      None,
      usage_ext_dir.as_deref(),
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
          format!("Docked {alias}'s dedicated Chrome into the app window's right pane")
        } else {
          format!("Switched {alias}'s dedicated Chrome to a separate window")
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

  /// 24/7 mode toggle + quiet hours (Windows). Persists settings,
  /// syncs the HKCU Run autostart entry, and applies keep-awake
  /// immediately (outside quiet hours). During quiet hours sleep is
  /// not prevented and the watchdog does not relaunch profiles.
  pub async fn set_always_on_mode(
    &self,
    app: &AppHandle,
    enabled: bool,
    quiet_start: &str,
    quiet_end: &str,
  ) -> Result<ManagerSnapshot, String> {
    let start = crate::always_on::parse_hhmm(quiet_start)
      .ok_or_else(|| "Quiet-hours start must be HH:MM".to_string())?;
    let end = crate::always_on::parse_hhmm(quiet_end)
      .ok_or_else(|| "Quiet-hours end must be HH:MM".to_string())?;
    let snap = {
      let mut locked = self.inner.lock().await;
      locked.store.settings.always_on_enabled = enabled;
      locked.store.settings.always_on_quiet_start = crate::always_on::format_hhmm(start);
      locked.store.settings.always_on_quiet_end = crate::always_on::format_hhmm(end);
      locked.persist_metadata()?;
      self.mark_store_dirty();
      locked.notice = Some(if enabled {
        format!(
          "24/7 mode on: outside quiet hours {}–{} sleep is prevented, MultiDeck starts at Windows login and guards Chrome profiles; during quiet hours sleep is not blocked. While the PC is fully off, local Chrome cannot work — use cloud scheduled tasks overnight.",
          crate::always_on::format_hhmm(start),
          crate::always_on::format_hhmm(end)
        )
      } else {
        "24/7 mode off: normal sleep restored, no autostart or Chrome watchdog.".to_string()
      });
      Self::snapshot_from_locked(&locked)
    };
    #[cfg(windows)]
    {
      // Autostart sync failure should not lose the saved setting;
      // surface it as a notice instead.
      if let Err(err) = crate::always_on::sync_autostart(enabled) {
        let snap = {
          let mut locked = self.inner.lock().await;
          locked.notice = Some(format!("24/7 settings saved, but autostart sync failed: {err}"));
          Self::snapshot_from_locked(&locked)
        };
        self.emit_snapshot(app, &snap);
        return Ok(snap);
      }
      crate::always_on::set_keep_awake(crate::always_on::protections_active(
        enabled,
        crate::always_on::local_minutes_now(),
        start,
        end,
      ));
      if let Ok(mut state) = self.chrome_dock.lock() {
        state.watchdog.clear();
        state.closed_uuid = None;
      }
    }
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

  /// Export a password-encrypted backup (account store + Chrome
  /// profiles) to `path`. Docked Chrome windows are closed first so
  /// profile files are consistent, then pre-warmed again.
  #[cfg(windows)]
  pub async fn export_account_backup(
    self: &Arc<Self>,
    app: &AppHandle,
    path: &Path,
    password: &str,
  ) -> Result<crate::account_backup::BackupSummary, String> {
    let (app_data_dir, store) = {
      let locked = self.inner.lock().await;
      (locked.app_data_dir.clone(), locked.store.clone())
    };
    self.shutdown_chrome_dock();
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    let mut profiles = Vec::new();
    let mut skipped_total = 0usize;
    for account in store.accounts.iter().filter(|a| a.provider_id.is_muse()) {
      if let Ok(dir) = chrome_profiles::profile_dir(&app_data_dir, &account.uuid) {
        if dir.exists() {
          let (files, skipped) = crate::account_backup::collect_profile(&dir);
          skipped_total += skipped;
          profiles.push(crate::account_backup::BackupProfile {
            uuid: account.uuid.clone(),
            files,
          });
        }
      }
    }
    let payload = crate::account_backup::BackupPayload {
      created_at_ms: now_ms(),
      store,
      profiles,
    };
    let summary = payload.summary();
    let bytes = crate::account_backup::encrypt_backup(&payload, password)?;
    std::fs::write(path, &bytes).map_err(|e| format!("Failed to write backup file: {e}"))?;
    let snap = {
      let mut locked = self.inner.lock().await;
      locked.notice = Some(format!(
        "Backup exported: {} account(s), {} Chrome profile(s){}. Treat this file like a password and never share it.",
        summary.account_count,
        summary.profile_count,
        if skipped_total > 0 {
          format!(", {skipped_total} locked file(s) skipped")
        } else {
          String::new()
        }
      ));
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    // Bring docked accounts back.
    let mgr = Arc::clone(self);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
      mgr.prewarm_docked_accounts(&app).await;
    });
    Ok(summary)
  }

  /// Decrypt a backup file and stash it pending confirmation;
  /// returns its summary. Nothing is overwritten yet.
  #[cfg(windows)]
  pub async fn inspect_account_backup(
    &self,
    path: &Path,
    password: &str,
  ) -> Result<crate::account_backup::BackupSummary, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Failed to read backup file: {e}"))?;
    let payload = crate::account_backup::decrypt_backup(&bytes, password)?;
    let summary = payload.summary();
    let mut state = self
      .chrome_dock
      .lock()
      .map_err(|_| "Backup state unavailable".to_string())?;
    state.pending_backup = Some(payload);
    Ok(summary)
  }

  /// Apply the inspected backup: merge accounts (same provider+uuid
  /// skipped unless `overwrite`), restore settings, swap profile
  /// directories from staging, then pre-warm.
  #[cfg(windows)]
  pub async fn apply_account_backup(
    self: &Arc<Self>,
    app: &AppHandle,
    overwrite: bool,
  ) -> Result<ManagerSnapshot, String> {
    let payload = {
      let mut state = self
        .chrome_dock
        .lock()
        .map_err(|_| "Backup state unavailable".to_string())?;
      state
        .pending_backup
        .take()
        .ok_or_else(|| "No backup inspected yet".to_string())?
    };
    let app_data_dir = { self.inner.lock().await.app_data_dir.clone() };
    // Stage every profile first; abort before touching live data
    // if staging fails.
    let staging_root = app_data_dir.join(format!(".import-staging-{}", now_ms()));
    let mut staged: Vec<(String, PathBuf)> = Vec::new();
    for profile in &payload.profiles {
      let staging = staging_root.join(&profile.uuid);
      if let Err(err) = crate::account_backup::write_profile_staging(profile, &staging) {
        let _ = std::fs::remove_dir_all(&staging_root);
        return Err(err);
      }
      staged.push((profile.uuid.clone(), staging));
    }
    // Close docked windows so profile dirs can be swapped.
    self.shutdown_chrome_dock();
    tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    let existing: std::collections::HashSet<(String, String)> = {
      let locked = self.inner.lock().await;
      locked
        .store
        .accounts
        .iter()
        .map(|a| (a.provider_id.as_str().to_string(), a.uuid.clone()))
        .collect()
    };
    let muse_uuids_existing: std::collections::HashSet<String> = existing
      .iter()
      .filter(|(provider, _)| provider == "muse")
      .map(|(_, uuid)| uuid.clone())
      .collect();
    for (uuid, staging) in &staged {
      if muse_uuids_existing.contains(uuid) && !overwrite {
        continue;
      }
      let target = chrome_profiles::profile_dir(&app_data_dir, uuid)?;
      if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
      }
      if target.exists() {
        let backup_dir = target.with_extension(format!("pre-import-{}", now_ms()));
        std::fs::rename(&target, &backup_dir)
          .map_err(|e| format!("Failed to move existing profile aside: {e}"))?;
        if let Err(err) = std::fs::rename(staging, &target) {
          let _ = std::fs::rename(&backup_dir, &target);
          return Err(format!("Failed to install imported profile: {err}"));
        }
        let _ = std::fs::remove_dir_all(&backup_dir);
      } else {
        std::fs::rename(staging, &target)
          .map_err(|e| format!("Failed to install imported profile: {e}"))?;
      }
    }
    let _ = std::fs::remove_dir_all(&staging_root);
    let snap = {
      let mut locked = self.inner.lock().await;
      let mut added = 0usize;
      let mut replaced = 0usize;
      for account in &payload.store.accounts {
        match locked
          .store
          .accounts
          .iter_mut()
          .find(|a| a.provider_id == account.provider_id && a.uuid == account.uuid)
        {
          Some(slot) => {
            if overwrite {
              *slot = account.clone();
              replaced += 1;
            }
          }
          None => {
            locked.store.accounts.push(account.clone());
            added += 1;
          }
        }
      }
      for pool in &payload.store.proxy_pools {
        if !locked.store.proxy_pools.iter().any(|p| p.id == pool.id) {
          locked.store.proxy_pools.push(pool.clone());
        }
      }
      locked.store.settings = payload.store.settings.clone();
      locked.persist_metadata()?;
      self.mark_store_dirty();
      locked.notice = Some(format!(
        "Backup imported: {added} account(s) added, {replaced} replaced. Accounts, extensions, history and settings carried over; some sites may ask to sign in again because Chrome sessions are bound to the old PC."
      ));
      Self::snapshot_from_locked(&locked)
    };
    // Re-apply 24/7 side effects from imported settings + pre-warm.
    let _ = crate::always_on::sync_autostart(payload.store.settings.always_on_enabled);
    self.emit_snapshot(app, &snap);
    let mgr = Arc::clone(self);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
      mgr.prewarm_docked_accounts(&app).await;
    });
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
    crate::always_on::set_keep_awake(false);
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
        state.watchdog.remove(&uuid);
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
      .launch_and_dock_chrome(
        app,
        account,
        proxy,
        setup_extension,
        foreground,
        rect,
        should_show,
      )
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
    // Companion usage extension (no automation flags, so Google
    // sign-in works in the profile like a normal Chrome profile).
    // If the endpoint is not up yet, launch without it: sign-in and
    // browsing must never wait on usage reporting.
    let usage_ext_dir = self.prepare_usage_extension(&app_data_dir, &uuid).await;
    let status = chrome_profiles::launch(
      &app_data_dir,
      &uuid,
      &account.alias,
      account.created_at_ms,
      proxy,
      setup_extension,
      true,
      self.low_ram_mode().await,
      Some(geometry),
      usage_ext_dir.as_deref(),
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
            crate::chrome_dock::move_window(
              hwnd,
              rect.x,
              rect.y,
              rect.width,
              rect.height,
              true,
              true,
            );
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
    // 24/7: sync the Windows-login autostart entry with the saved
    // toggle (also self-heals the exe path after an update/move),
    // so after a nightly shutdown or power outage the app starts
    // itself at login and pre-warm resumes the accounts.
    {
      let mgr = Arc::clone(self);
      tauri::async_runtime::spawn(async move {
        let enabled = {
          let locked = mgr.inner.lock().await;
          locked.store.settings.always_on_enabled
        };
        let _ = crate::always_on::sync_autostart(enabled);
      });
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
    // Localhost endpoint the per-profile companion extension posts
    // usage numbers to (replaces CDP, whose remote-debugging flag
    // made Google refuse sign-in in docked profiles).
    let mgr = Arc::clone(self);
    tauri::async_runtime::spawn(async move {
      mgr.run_usage_endpoint(&app).await;
    });
  }

  /// Launch docked Muse accounts hidden, staggered to avoid a CPU
  /// spike, capped (each is a full browser process tree). Respects
  /// separate-window mode and windows the user closed this session.
  #[cfg(windows)]
  async fn prewarm_docked_accounts(self: &Arc<Self>, app: &AppHandle) {
    let (accounts, active_uuid, low_ram) = {
      let locked = self.inner.lock().await;
      let low_ram = locked.store.settings.low_ram_mode;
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
      (accounts, active_uuid, low_ram)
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
      crate::chrome_dock::prewarm_cap(low_ram, crate::chrome_dock::total_ram_gb()),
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
        locked
          .store
          .accounts
          .iter()
          .any(|a| a.uuid == *uuid && a.provider_id.is_muse() && a.chrome_docked)
      };
      let closed = match self.chrome_dock.lock() {
        Ok(state) => state.closed_uuid.as_deref() == Some(uuid.as_str()),
        Err(_) => return,
      };
      if !still_docked || closed {
        continue;
      }
      if let Some((account, proxy)) = accounts.iter().find(|(a, _)| &a.uuid == uuid) {
        let is_active = active_uuid.as_deref() == Some(uuid.as_str());
        let _ = self
          .ensure_docked_chrome(
            app,
            account,
            proxy.as_ref(),
            false,
            is_active,
            if is_active { Some(true) } else { None },
          )
          .await;
        // Usage appears in the left pane without selecting the
        // account: its companion extension reports from the
        // pre-warmed muse.ai tab on its own schedule.
      }
    }
  }

  /// Instant dock handling in the switch path itself, before the
  /// WebView switch work: a pre-warmed account's Chrome is shown/raised
  /// immediately (no reconciliation-tick wait, no reload), other
  /// accounts hide immediately, and a not-yet-running account starts
  /// launching in the background right away.
  #[cfg(windows)]
  pub(crate) async fn instant_dock_on_switch(self: &Arc<Self>, app: &AppHandle, key: &AccountKey) {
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
        Ok(state) => state.windows.values().any(|w| w.hwnd == foreground_hwnd),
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
  /// Prepare this account's companion usage extension for launch:
  /// wait briefly for the localhost endpoint, mint/reuse the
  /// per-account token, and write the extension copy. Returns None
  /// (launch without usage reporting) rather than ever delaying or
  /// breaking the profile launch itself.
  #[cfg(windows)]
  async fn prepare_usage_extension(&self, app_data_dir: &Path, uuid: &str) -> Option<PathBuf> {
    let mut port = None;
    for _ in 0..20 {
      port = match self.chrome_dock.lock() {
        Ok(state) => state.usage_port,
        Err(_) => return None,
      };
      if port.is_some() {
        break;
      }
      tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let port = port?;
    let token = {
      let mut state = self.chrome_dock.lock().ok()?;
      state
        .usage_tokens
        .entry(uuid.to_string())
        .or_insert_with(|| uuid::Uuid::new_v4().simple().to_string())
        .clone()
    };
    let action_id = crate::protocol_muse::subscription_action_id();
    chrome_profiles::write_usage_extension(app_data_dir, uuid, port, &token, &action_id).ok()
  }

  /// Localhost-only endpoint receiving usage reports from each
  /// docked profile's companion extension. The extension extracts
  /// only whitelisted usage fields from its own logged-in muse.ai
  /// tab; cookies/tokens never leave the profile, and reports are
  /// accepted only with the per-account token minted for this run.
  /// No remote-debugging/automation flag is involved, so Google
  /// account sign-in in the profile works like a normal Chrome.
  #[cfg(windows)]
  async fn run_usage_endpoint(self: &Arc<Self>, app: &AppHandle) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", 0)).await {
      Ok(listener) => listener,
      Err(_) => return,
    };
    let Ok(addr) = listener.local_addr() else {
      return;
    };
    if let Ok(mut state) = self.chrome_dock.lock() {
      state.usage_port = Some(addr.port());
    }
    loop {
      let Ok((stream, peer)) = listener.accept().await else {
        continue;
      };
      if !peer.ip().is_loopback() {
        continue;
      }
      let mgr = Arc::clone(self);
      let app = app.clone();
      tauri::async_runtime::spawn(async move {
        mgr.handle_usage_connection(&app, stream).await;
      });
    }
  }

  #[cfg(windows)]
  async fn handle_usage_connection(
    self: &Arc<Self>,
    app: &AppHandle,
    mut stream: tokio::net::TcpStream,
  ) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Read headers, then exactly Content-Length bytes of body (capped).
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    let header_end = loop {
      if raw.len() > 16_384 {
        return;
      }
      match tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf)).await {
        Ok(Ok(0)) | Err(_) | Ok(Err(_)) => return,
        Ok(Ok(n)) => raw.extend_from_slice(&buf[..n]),
      }
      if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        break pos + 4;
      }
    };
    let headers = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let mut lines = headers.lines();
    let request_line = lines.next().unwrap_or_default();
    if !request_line.starts_with("POST /usage ") {
      let _ = stream
        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await;
      return;
    }
    let content_length = lines
      .filter_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
          value.trim().parse::<usize>().ok()
        } else {
          None
        }
      })
      .next()
      .unwrap_or(0);
    if content_length == 0 || content_length > 65_536 {
      let _ = stream
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        .await;
      return;
    }
    while raw.len() < header_end + content_length {
      match tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut buf)).await {
        Ok(Ok(0)) | Err(_) | Ok(Err(_)) => return,
        Ok(Ok(n)) => raw.extend_from_slice(&buf[..n]),
      }
    }
    let body = &raw[header_end..header_end + content_length];
    let accepted = self.accept_usage_report(app, body).await;
    let status = if accepted {
      "204 No Content"
    } else {
      "403 Forbidden"
    };
    let _ = stream
      .write_all(
        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
      )
      .await;
  }

  /// Validate a companion-extension usage report (token, account,
  /// throttle, whitelisted fields) and apply it to the account's
  /// quota display. Returns whether it was accepted.
  #[cfg(windows)]
  async fn accept_usage_report(self: &Arc<Self>, app: &AppHandle, body: &[u8]) -> bool {
    let Ok(report) = serde_json::from_slice::<serde_json::Value>(body) else {
      return false;
    };
    let Some((uuid, token, subscription, action_id)) =
      chrome_profiles::sanitize_usage_report(&report)
    else {
      return false;
    };
    {
      let mut state = match self.chrome_dock.lock() {
        Ok(state) => state,
        Err(_) => return false,
      };
      if state.usage_tokens.get(&uuid) != Some(&token) {
        return false;
      }
      let now = now_ms();
      if !crate::chrome_dock::usage_refresh_due(state.usage_last_ms.get(&uuid).copied(), now) {
        return true; // Valid but throttled; keep last known.
      }
      state.usage_last_ms.insert(uuid.clone(), now);
    }
    // Account must still exist as a docked Muse account.
    let known = {
      let locked = self.inner.lock().await;
      locked
        .store
        .accounts
        .iter()
        .any(|a| a.provider_id.is_muse() && a.uuid == uuid)
    };
    if !known {
      return false;
    }
    if let Some(fresh_id) = action_id {
      crate::protocol_muse::remember_subscription_action_id(&fresh_id);
    }
    let wrapped = serde_json::json!({ "subscription": subscription }).to_string();
    let Some((quota_text, quota_percent, quota_detail)) =
      crate::protocol_muse::parse_muse_subscription_response(&wrapped)
    else {
      return false; // Not signed in yet / no usage: keep last known.
    };
    let key = AccountKey {
      provider_id: crate::providers::ProviderId::muse(),
      uuid,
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
    true
  }

  #[cfg(windows)]
  async fn reconcile_chrome_dock(self: &Arc<Self>, app: &AppHandle) {
    // Desired docked account from app state.
    let (active_uuid, desired, always_on, docked_accounts) = {
      let locked = self.inner.lock().await;
      let low_ram = locked.store.settings.low_ram_mode;
      let warm_cap =
        crate::chrome_dock::prewarm_cap(low_ram, crate::chrome_dock::total_ram_gb());
      let always_on = (
        locked.store.settings.always_on_enabled,
        crate::always_on::parse_hhmm(&locked.store.settings.always_on_quiet_start)
          .unwrap_or(23 * 60),
        crate::always_on::parse_hhmm(&locked.store.settings.always_on_quiet_end)
          .unwrap_or(8 * 60),
      );
      // Watchdog scope follows the warm cap (active account first):
      // Low RAM mode must not relaunch every account's Chrome tree.
      let mut docked_sorted: Vec<&AccountRecord> = locked
        .store
        .accounts
        .iter()
        .filter(|a| a.provider_id.is_muse() && a.chrome_docked)
        .collect();
      let active_for_sort = locked
        .active_slot
        .as_ref()
        .map(|slot| slot.account_key.uuid.clone());
      docked_sorted.sort_by_key(|a| {
        if Some(&a.uuid) == active_for_sort.as_ref() {
          0
        } else {
          1
        }
      });
      let docked_accounts: Vec<(AccountRecord, Option<Url>)> = docked_sorted
        .into_iter()
        .take(warm_cap)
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
      (active_uuid, desired, always_on, docked_accounts)
    };

    // 24/7 mode: outside quiet hours prevent system sleep (display
    // may turn off) and watchdog-relaunch dead docked profiles.
    // During quiet hours (default 23:00-08:00, the user's nightly
    // PC-off period) neither applies: sleep/shutdown is never
    // fought and profiles are not relaunched.
    let protections_on = crate::always_on::protections_active(
      always_on.0,
      crate::always_on::local_minutes_now(),
      always_on.1,
      always_on.2,
    );
    crate::always_on::set_keep_awake(protections_on);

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

    // Watchdog (24/7, outside quiet hours): relaunch a docked
    // profile whose Chrome died or was closed, with backoff and a
    // retry cap. One launch per tick; separate-window and removed
    // accounts are not in docked_accounts, so they are respected.
    if protections_on {
      let now = now_ms();
      let mut launch_target: Option<(AccountRecord, Option<Url>)> = None;
      if let Ok(mut state) = self.chrome_dock.lock() {
        let launching = state.launching_uuid.is_some();
        let mut clear_closed: Option<String> = None;
        let alive_map: std::collections::HashMap<String, bool> = state
          .windows
          .iter()
          .map(|(uuid, w)| (uuid.clone(), crate::chrome_dock::is_window(w.hwnd)))
          .collect();
        for (account, proxy) in &docked_accounts {
          let alive = alive_map.get(&account.uuid).copied().unwrap_or(false);
          let entry = state.watchdog.entry(account.uuid.clone()).or_default();
          if alive {
            match entry.alive_since_ms {
              None => entry.alive_since_ms = Some(now),
              Some(since) if now.saturating_sub(since) >= 60_000 => {
                entry.attempts = 0;
                entry.next_retry_ms = 0;
              }
              _ => {}
            }
            continue;
          }
          entry.alive_since_ms = None;
          if launch_target.is_none()
            && !launching
            && crate::always_on::watchdog_should_relaunch(
              true,
              entry.attempts,
              entry.next_retry_ms,
              now,
            )
          {
            entry.next_retry_ms = now + crate::always_on::watchdog_delay_ms(entry.attempts);
            entry.attempts += 1;
            clear_closed = Some(account.uuid.clone());
            launch_target = Some((account.clone(), proxy.clone()));
          }
        }
        if let Some(uuid) = clear_closed {
          if state.closed_uuid.as_deref() == Some(uuid.as_str()) {
            state.closed_uuid = None;
          }
        }
      }
      if let Some((account, proxy)) = launch_target {
        let _ = self
          .ensure_docked_chrome(app, &account, proxy.as_ref(), false, false, None)
          .await;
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
            state.launching_uuid.is_some()
              || state
                .launch_retry_after_ms
                .get(&uuid)
                .is_some_and(|until| *until > now_ms()),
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
        match self
          .ensure_docked_chrome(app, &account, proxy.as_ref(), false, true, Some(true))
          .await
        {
          Ok(_) => {
            if let Ok(mut state) = self.chrome_dock.lock() {
              state.launch_failures.remove(&uuid);
              state.launch_retry_after_ms.remove(&uuid);
            }
          }
          Err(err) => {
          let failures = if let Ok(mut state) = self.chrome_dock.lock() {
            let failures = state.launch_failures.entry(uuid.clone()).or_default();
            *failures += 1;
            let count = *failures;
            if count >= 8 {
              state.closed_uuid = Some(uuid.clone());
            } else {
              state
                .launch_retry_after_ms
                .insert(uuid.clone(), now_ms() + 5_000);
            }
            count
          } else {
            8
          };
          if failures < 8 {
            return;
          }
          let snap = {
            let mut locked = self.inner.lock().await;
            locked.notice = Some(format!(
              "Dedicated Chrome docking failed: {err}. You can switch to a separate window in account settings."
            ));
            Self::snapshot_from_locked(&locked)
          };
          self.emit_snapshot(app, &snap);
          }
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
