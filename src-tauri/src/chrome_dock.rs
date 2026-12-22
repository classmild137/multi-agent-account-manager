//! Docked Chrome window mechanics (Windows).
//!
//! Chrome cannot be embedded into another app's window, so docked mode
//! keeps the account's real Chrome profile window as an owned, captionless
//! top-level window glued exactly over the app's right pane. Switching
//! accounts hides/shows the per-account Chrome windows; the profile data
//! stays standalone in the app data directory and the user's own Chrome
//! profile is never touched.
//!
//! Raw Win32 FFI is used instead of the `windows` crate so the exact
//! signatures stay under our control across crate versions.

use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct DockWindow {
  pub hwnd: isize,
  pub original_style: isize,
  pub original_ex_style: isize,
  pub original_parent: isize,
  /// Caption stripped + owner set (docked) vs restored separate window.
  pub docked_style: bool,
}

#[derive(Debug, Default)]
pub struct ChromeDockState {
  pub windows: HashMap<String, DockWindow>,
  pub visible_uuid: Option<String>,
  /// Account whose docked window the user closed; do not relaunch until
  /// the account is re-selected or the Chrome button is pressed.
  pub closed_uuid: Option<String>,
  pub launching_uuid: Option<String>,
  pub last_active_uuid: Option<String>,
  pub loop_started: bool,
  /// Last usage report accepted per account (ms), for throttling.
  pub usage_last_ms: HashMap<String, u64>,
  /// Localhost port of the usage-report endpoint the companion
  /// extension posts to (bound once at dock-loop start).
  pub usage_port: Option<u16>,
  /// Per-account token the companion extension must present; generated
  /// per app run and written only into that account's extension copy.
  pub usage_tokens: HashMap<String, String>,
  /// 24/7 watchdog relaunch bookkeeping per account.
  pub watchdog: HashMap<String, WatchdogEntry>,
  /// Failed dock launches retry with cooldown instead of permanently
  /// requiring the placeholder button (startup race after PC restart).
  pub launch_failures: HashMap<String, u32>,
  pub launch_retry_after_ms: HashMap<String, u64>,
  /// Decrypted backup awaiting import confirmation.
  pub pending_backup: Option<crate::account_backup::BackupPayload>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WatchdogEntry {
  pub attempts: u32,
  pub next_retry_ms: u64,
  /// When the current window was first observed alive; attempts
  /// reset after a stable minute.
  pub alive_since_ms: Option<u64>,
}

#[cfg(not(windows))]
pub fn is_window(_hwnd: isize) -> bool {
  false
}

/// Which window family currently owns the foreground, from the dock's
/// point of view. `Other` covers the Start menu, taskbar, and any other
/// app; `None` is the transient no-foreground state during switches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockForeground {
  App,
  DockedChrome,
  ChromePopup,
  Other,
  None,
}

#[derive(Debug, Clone, Copy)]
pub struct DockTickInput {
  /// Active account wants its Chrome docked right now (not modal/group).
  pub desired: bool,
  pub main_visible: bool,
  pub foreground: DockForeground,
  /// Tracked HWND still exists (IsWindow). A hidden window exists.
  pub window_exists: bool,
  pub window_visible: bool,
  /// User closed the docked window (HWND gone while it was visible).
  pub user_closed: bool,
  pub launching: bool,
  pub rect_matches: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockAction {
  /// Desired window should be on screen at the dock rect. `raise`
  /// forces it above the app window: after another app (or the Start
  /// menu) took the foreground, a merely re-shown owned window can
  /// stay behind the app in z-order, leaving a blank pane.
  Show {
    raise: bool,
  },
  Hide,
  Launch,
  /// Do nothing this tick (user-closed, launching, or already correct).
  Wait,
}

pub fn dock_tick_action(input: DockTickInput) -> DockAction {
  if !input.desired {
    return if input.window_exists && input.window_visible {
      DockAction::Hide
    } else {
      DockAction::Wait
    };
  }
  // Permanent-open model: the active account's docked Chrome is never
  // hidden for foreground changes. Windows key / Start menu / Alt-Tab
  // to another app leaves it open; the other app covers Diehao and its
  // owned Chrome through normal z-order (never HWND_TOPMOST), and
  // returning shows the pane already there. Minimized: the owned
  // window follows the app automatically. Only modal / group /
  // non-Muse selection (desired=false above) and account switches
  // hide it.
  // Launch even if another app/Start has foreground or app minimized
  // (autostart after PC restart): owned window follows app z-order.
  if !input.window_exists {
    if input.user_closed || input.launching {
      return DockAction::Wait;
    }
    return DockAction::Launch;
  }
  if !input.main_visible
    || matches!(
      input.foreground,
      DockForeground::Other | DockForeground::None
    )
  {
    return DockAction::Wait;
  }
  if input.window_visible && input.rect_matches && input.foreground != DockForeground::App {
    return DockAction::Wait;
  }
  // Hidden, misplaced, or the app just came back to the foreground:
  // (re)show at the dock rect and raise above the app window.
  DockAction::Show { raise: true }
}

/// Cap on accounts pre-warmed at startup: every pre-warmed account is a
/// full Chrome/Edge process tree, so beyond this the RAM cost outweighs
/// the instant-switch benefit; the rest launch on first selection.
pub const PREWARM_CAP: usize = 8;

/// Effective pre-warm cap. Low RAM mode keeps only the active account
/// plus one warm neighbour (instant switch for the common back-and-
/// forth, lazy cold launch for the rest). With it off, scale by
/// installed RAM: each warm profile is a full Chrome tree.
pub fn prewarm_cap(low_ram_mode: bool, total_ram_gb: Option<u64>) -> usize {
  if low_ram_mode {
    return 2;
  }
  match total_ram_gb {
    Some(gb) if gb >= 32 => PREWARM_CAP,
    Some(gb) if gb >= 16 => 4,
    _ => 2,
  }
}

/// Installed physical RAM in GiB (Windows), for the adaptive cap.
#[cfg(windows)]
pub fn total_ram_gb() -> Option<u64> {
  #[repr(C)]
  struct MemoryStatusEx {
    dw_length: u32,
    dw_memory_load: u32,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
  }
  extern "system" {
    fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> i32;
  }
  let mut status = MemoryStatusEx {
    dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
    dw_memory_load: 0,
    ull_total_phys: 0,
    ull_avail_phys: 0,
    ull_total_page_file: 0,
    ull_avail_page_file: 0,
    ull_total_virtual: 0,
    ull_avail_virtual: 0,
    ull_avail_extended_virtual: 0,
  };
  if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 || status.ull_total_phys == 0 {
    return None;
  }
  Some(status.ull_total_phys / (1024 * 1024 * 1024))
}

#[cfg(not(windows))]
pub fn total_ram_gb() -> Option<u64> {
  None
}

/// Which docked Muse accounts to launch hidden at startup so switching
/// to them is instant. Active account first, then store order; skips
/// non-Muse, separate-window, already-running, and user-closed (this
/// session) accounts; capped at `cap`.
pub fn prewarm_candidates(
  accounts: &[(String, bool, bool)], // (uuid, is_muse, chrome_docked)
  active_uuid: Option<&str>,
  running: &std::collections::HashSet<String>,
  user_closed: Option<&str>,
  cap: usize,
) -> Vec<String> {
  let mut ordered: Vec<&(String, bool, bool)> = accounts.iter().collect();
  ordered.sort_by_key(|(uuid, _, _)| {
    if Some(uuid.as_str()) == active_uuid {
      0
    } else {
      1
    }
  });
  let mut out: Vec<String> = Vec::new();
  for (uuid, is_muse, chrome_docked) in ordered {
    if out.len() >= cap {
      break;
    }
    if !is_muse || !chrome_docked {
      continue;
    }
    if running.contains(uuid) || Some(uuid.as_str()) == user_closed {
      continue;
    }
    if !out.contains(uuid) {
      out.push(uuid.clone());
    }
  }
  out
}

/// Usage report throttle: first report always accepted, then at most
/// one per 4 minutes per account (extension reports every 5).
pub fn usage_refresh_due(last_ms: Option<u64>, now_ms: u64) -> bool {
  match last_ms {
    None => true,
    Some(last) => now_ms.saturating_sub(last) >= 30_000,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn base() -> DockTickInput {
    DockTickInput {
      desired: true,
      main_visible: true,
      foreground: DockForeground::App,
      window_exists: true,
      window_visible: true,
      user_closed: false,
      launching: false,
      rect_matches: true,
    }
  }

  #[test]
  fn other_app_never_hides_docked_chrome() {
    // Permanent-open: switching to another app leaves the pane open;
    // the other app covers it via normal z-order.
    let away = DockTickInput {
      foreground: DockForeground::Other,
      ..base()
    };
    assert_eq!(dock_tick_action(away), DockAction::Wait);
    // Back to the app: pane already there, raised above the app.
    assert_eq!(dock_tick_action(base()), DockAction::Show { raise: true });
  }

  #[test]
  fn start_menu_never_hides_docked_chrome() {
    // Windows key / Start menu: pane stays open behind the menu.
    let start_open = DockTickInput {
      foreground: DockForeground::Other,
      ..base()
    };
    assert_eq!(dock_tick_action(start_open), DockAction::Wait);
    let transient = DockTickInput {
      foreground: DockForeground::None,
      ..base()
    };
    assert_eq!(dock_tick_action(transient), DockAction::Wait);
    // Menu closed, app in front again: already there, raised.
    assert_eq!(dock_tick_action(base()), DockAction::Show { raise: true });
  }

  #[test]
  fn minimize_never_hides_docked_chrome() {
    // Owned window follows the app's minimize automatically; no
    // explicit hide (that caused blank panes on restore).
    let minimized = DockTickInput {
      main_visible: false,
      foreground: DockForeground::Other,
      ..base()
    };
    assert_eq!(dock_tick_action(minimized), DockAction::Wait);
    assert_eq!(dock_tick_action(base()), DockAction::Show { raise: true });
  }

  #[test]
  fn user_closed_window_is_not_relaunched() {
    let closed = DockTickInput {
      window_exists: false,
      window_visible: false,
      user_closed: true,
      ..base()
    };
    assert_eq!(dock_tick_action(closed), DockAction::Wait);
    // Vanished while intentionally hidden (not user-closed): relaunch.
    let crashed_hidden = DockTickInput {
      window_exists: false,
      window_visible: false,
      user_closed: false,
      ..base()
    };
    assert_eq!(dock_tick_action(crashed_hidden), DockAction::Launch);
  }

  #[test]
  fn startup_launches_even_when_not_foreground() {
    let autostart = DockTickInput {
      main_visible: false,
      foreground: DockForeground::Other,
      window_exists: false,
      window_visible: false,
      ..base()
    };
    assert_eq!(dock_tick_action(autostart), DockAction::Launch);
  }

  #[test]
  fn visible_at_rect_waits_unless_app_foreground() {
    let chrome_front = DockTickInput {
      foreground: DockForeground::DockedChrome,
      ..base()
    };
    assert_eq!(dock_tick_action(chrome_front), DockAction::Wait);
    // App foreground + visible at rect can still be behind the app in
    // z-order after a switch back, so raise it.
    assert_eq!(dock_tick_action(base()), DockAction::Show { raise: true });
    let modal = DockTickInput {
      desired: false,
      ..base()
    };
    assert_eq!(dock_tick_action(modal), DockAction::Hide);
  }

  fn acct(uuid: &str, muse: bool, docked: bool) -> (String, bool, bool) {
    (uuid.to_string(), muse, docked)
  }

  #[test]
  fn prewarm_active_first_skips_ineligible() {
    let accounts = vec![
      acct("a", true, true),
      acct("b", true, false), // separate window
      acct("c", false, true), // non-Muse
      acct("d", true, true),
      acct("e", true, true), // already running
      acct("f", true, true), // user-closed this session
    ];
    let running: std::collections::HashSet<String> = ["e".to_string()].into_iter().collect();
    let picked = prewarm_candidates(&accounts, Some("d"), &running, Some("f"), PREWARM_CAP);
    assert_eq!(picked, vec!["d".to_string(), "a".to_string()]);
  }

  #[test]
  fn usage_refresh_throttles_per_account() {
    assert!(usage_refresh_due(None, 1_000));
    assert!(!usage_refresh_due(Some(1_000), 1_000 + 29_999));
    assert!(usage_refresh_due(Some(1_000), 1_000 + 30_000));
    assert!(!usage_refresh_due(Some(5_000), 4_000)); // clock skew
  }

  #[test]
  fn prewarm_cap_low_ram_and_adaptive() {
    assert_eq!(prewarm_cap(true, Some(64)), 2);
    assert_eq!(prewarm_cap(true, None), 2);
    assert_eq!(prewarm_cap(false, Some(32)), PREWARM_CAP);
    assert_eq!(prewarm_cap(false, Some(16)), 4);
    assert_eq!(prewarm_cap(false, Some(8)), 2);
    assert_eq!(prewarm_cap(false, None), 2);
  }

  #[test]
  fn prewarm_respects_cap_and_dedupes() {
    let accounts: Vec<_> = (0..12)
      .map(|i| acct(&format!("u{i}"), true, true))
      .chain([acct("u0", true, true)])
      .collect();
    let running = std::collections::HashSet::new();
    let picked = prewarm_candidates(&accounts, None, &running, None, PREWARM_CAP);
    assert_eq!(picked.len(), PREWARM_CAP);
    assert_eq!(picked[0], "u0");
    assert_eq!(picked[PREWARM_CAP - 1], format!("u{}", PREWARM_CAP - 1));
  }
}

#[cfg(windows)]
mod imp {
  use super::DockWindow;
  use std::collections::HashMap;
  use std::ffi::c_void;

  type Hwnd = isize;
  type Bool = i32;

  const GWLP_HWNDPARENT: i32 = -8;
  const GWLP_STYLE: i32 = -16;
  const GWLP_EXSTYLE: i32 = -20;
  const WS_CAPTION: isize = 0x00C0_0000;
  const WS_THICKFRAME: isize = 0x0004_0000;
  const WS_MINIMIZEBOX: isize = 0x0002_0000;
  const WS_MAXIMIZEBOX: isize = 0x0001_0000;
  const WS_SYSMENU: isize = 0x0008_0000;
  const WS_EX_APPWINDOW: isize = 0x0004_0000;
  const SW_HIDE: i32 = 0;
  const SW_SHOWNA: i32 = 8;
  const SW_RESTORE: i32 = 9;
  const SWP_NOSIZE: u32 = 0x0001;
  const SWP_NOMOVE: u32 = 0x0002;
  const SWP_NOZORDER: u32 = 0x0004;
  const SWP_NOACTIVATE: u32 = 0x0010;
  const SWP_FRAMECHANGED: u32 = 0x0020;
  const SWP_SHOWWINDOW: u32 = 0x0040;
  const WM_CLOSE: u32 = 0x0010;
  const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

  #[repr(C)]
  #[derive(Default, Clone, Copy)]
  struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
  }

  extern "system" {
    fn EnumWindows(callback: extern "system" fn(Hwnd, isize) -> Bool, lparam: isize) -> Bool;
    fn GetClassNameW(hwnd: Hwnd, buf: *mut u16, max: i32) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
    fn IsWindow(hwnd: Hwnd) -> Bool;
    fn IsWindowVisible(hwnd: Hwnd) -> Bool;
    fn IsIconic(hwnd: Hwnd) -> Bool;
    fn GetForegroundWindow() -> Hwnd;
    fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> Bool;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn SetWindowPos(
      hwnd: Hwnd,
      insert_after: Hwnd,
      x: i32,
      y: i32,
      cx: i32,
      cy: i32,
      flags: u32,
    ) -> Bool;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> Bool;
    fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> Bool;
    fn SetForegroundWindow(hwnd: Hwnd) -> Bool;
    fn BringWindowToTop(hwnd: Hwnd) -> Bool;
    fn GetWindow(hwnd: Hwnd, cmd: u32) -> Hwnd;
    fn GetAncestor(hwnd: Hwnd, flags: u32) -> Hwnd;
    fn OpenProcess(access: u32, inherit: Bool, pid: u32) -> *mut c_void;
    fn QueryFullProcessImageNameW(
      process: *mut c_void,
      flags: u32,
      buf: *mut u16,
      size: *mut u32,
    ) -> Bool;
    fn CloseHandle(handle: *mut c_void) -> Bool;
  }

  pub fn is_window(hwnd: Hwnd) -> bool {
    hwnd != 0 && unsafe { IsWindow(hwnd) != 0 }
  }

  pub fn is_visible(hwnd: Hwnd) -> bool {
    is_window(hwnd) && unsafe { IsWindowVisible(hwnd) != 0 }
  }

  pub fn is_minimized(hwnd: Hwnd) -> bool {
    is_window(hwnd) && unsafe { IsIconic(hwnd) != 0 }
  }

  pub fn foreground_hwnd() -> Hwnd {
    unsafe { GetForegroundWindow() }
  }

  /// Root ancestor (GA_ROOT): foreground child windows of the app
  /// (WebView2 hosts) still count as the app being in front.
  pub fn root_window(hwnd: Hwnd) -> Hwnd {
    if hwnd == 0 {
      return 0;
    }
    unsafe { GetAncestor(hwnd, 2) }
  }

  /// Owner window (GW_OWNER), for dialogs/popups owned by docked Chrome.
  pub fn window_owner(hwnd: Hwnd) -> Hwnd {
    if hwnd == 0 {
      return 0;
    }
    unsafe { GetWindow(hwnd, 4) }
  }

  fn process_image_is_browser(pid: u32) -> bool {
    if pid == 0 {
      return false;
    }
    unsafe {
      let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
      if process.is_null() {
        return false;
      }
      let mut buf = [0u16; 1024];
      let mut size = buf.len() as u32;
      let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut size);
      CloseHandle(process);
      if ok == 0 {
        return false;
      }
      let path = String::from_utf16_lossy(&buf[..size as usize]).to_ascii_lowercase();
      path.ends_with("\\chrome.exe")
        || path.ends_with("/chrome.exe")
        || path.ends_with("\\msedge.exe")
        || path.ends_with("/msedge.exe")
    }
  }

  extern "system" fn enum_callback(hwnd: Hwnd, lparam: isize) -> Bool {
    let out = unsafe { &mut *(lparam as *mut HashMap<Hwnd, bool>) };
    let mut class_buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32) };
    if len <= 0 {
      return 1;
    }
    let class = String::from_utf16_lossy(&class_buf[..len as usize]);
    if class != "Chrome_WidgetWin_1" {
      return 1;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if !process_image_is_browser(pid) {
      return 1;
    }
    // Skip Chrome's tiny hidden helper windows; real browser windows and
    // our hidden docked windows keep a dock-sized rectangle.
    let mut rect = Rect::default();
    let has_rect = unsafe { GetWindowRect(hwnd, &mut rect) != 0 };
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if has_rect && width < 200 && height < 200 {
      return 1;
    }
    out.insert(hwnd, unsafe { IsWindowVisible(hwnd) != 0 });
    1
  }

  /// All top-level Chrome browser windows: hwnd -> visible.
  pub fn chrome_windows() -> HashMap<Hwnd, bool> {
    let mut out: HashMap<Hwnd, bool> = HashMap::new();
    unsafe {
      EnumWindows(enum_callback, &mut out as *mut _ as isize);
    }
    out
  }

  /// Window that appeared (or became visible) since `before`, excluding
  /// windows already tracked for other accounts.
  pub fn find_launched_window(
    before: &HashMap<Hwnd, bool>,
    known: &std::collections::HashSet<Hwnd>,
  ) -> Option<Hwnd> {
    let now = chrome_windows();
    let mut candidates: Vec<Hwnd> = now
      .iter()
      .filter(|(hwnd, visible)| {
        **visible && !known.contains(hwnd) && before.get(hwnd).copied() != Some(true)
      })
      .map(|(hwnd, _)| *hwnd)
      .collect();
    candidates.sort_unstable();
    candidates.into_iter().next()
  }

  pub fn capture_window(hwnd: Hwnd) -> DockWindow {
    unsafe {
      DockWindow {
        hwnd,
        original_style: GetWindowLongPtrW(hwnd, GWLP_STYLE),
        original_ex_style: GetWindowLongPtrW(hwnd, GWLP_EXSTYLE),
        original_parent: GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT),
        docked_style: false,
      }
    }
  }

  fn set_style(hwnd: Hwnd, style: isize, ex_style: isize, parent: Hwnd) {
    unsafe {
      ShowWindow(hwnd, SW_HIDE);
      SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, parent);
      SetWindowLongPtrW(hwnd, GWLP_STYLE, style);
      SetWindowLongPtrW(hwnd, GWLP_EXSTYLE, ex_style);
      SetWindowPos(
        hwnd,
        0,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
      );
    }
  }

  /// Strip caption/frame and make the Chrome window owned by the app so
  /// it stays above the app window and minimizes with it.
  pub fn apply_docked_style(window: &mut DockWindow, main_hwnd: Hwnd) {
    if !is_window(window.hwnd) || window.docked_style {
      return;
    }
    let style = window.original_style
      & !(WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU);
    let ex_style = window.original_ex_style & !WS_EX_APPWINDOW;
    set_style(window.hwnd, style, ex_style, main_hwnd);
    window.docked_style = true;
  }

  /// Restore a docked window to a normal separate Chrome window.
  pub fn restore_window(window: &mut DockWindow) {
    if !is_window(window.hwnd) || !window.docked_style {
      return;
    }
    set_style(
      window.hwnd,
      window.original_style,
      window.original_ex_style,
      window.original_parent,
    );
    window.docked_style = false;
  }

  pub fn hide_window(hwnd: Hwnd) {
    if is_window(hwnd) {
      unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
  }

  pub fn show_window_noactivate(hwnd: Hwnd) {
    if is_window(hwnd) {
      unsafe { ShowWindow(hwnd, SW_SHOWNA) };
    }
  }

  pub fn show_window_foreground(hwnd: Hwnd) {
    if is_window(hwnd) {
      unsafe {
        if IsIconic(hwnd) != 0 {
          ShowWindow(hwnd, SW_RESTORE);
        } else {
          ShowWindow(hwnd, SW_SHOWNA);
        }
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
      }
    }
  }

  pub fn window_rect(hwnd: Hwnd) -> Option<(i32, i32, i32, i32)> {
    if !is_window(hwnd) {
      return None;
    }
    let mut rect = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
      return None;
    }
    Some((
      rect.left,
      rect.top,
      rect.right - rect.left,
      rect.bottom - rect.top,
    ))
  }

  pub fn move_window(hwnd: Hwnd, x: i32, y: i32, width: i32, height: i32, show: bool, raise: bool) {
    if !is_window(hwnd) || width <= 1 || height <= 1 {
      return;
    }
    if !raise && window_rect(hwnd) == Some((x, y, width, height)) && (!show || is_visible(hwnd)) {
      return;
    }
    if show && !is_visible(hwnd) {
      unsafe { ShowWindow(hwnd, SW_SHOWNA) };
    }
    // HWND_TOP (0) without SWP_NOZORDER raises the owned Chrome window
    // above the app; with NOZORDER a re-shown window can stay behind
    // the app after Alt-Tab / Start menu, leaving a blank pane.
    let mut flags = SWP_NOACTIVATE;
    if !raise {
      flags |= SWP_NOZORDER;
    }
    if show {
      flags |= SWP_SHOWWINDOW;
    }
    unsafe {
      SetWindowPos(hwnd, 0, x, y, width, height, flags);
    }
  }

  pub fn close_window(window: &mut DockWindow) {
    if !is_window(window.hwnd) {
      return;
    }
    restore_window(window);
    unsafe {
      PostMessageW(window.hwnd, WM_CLOSE, 0, 0);
    }
  }
}

#[cfg(windows)]
pub use imp::*;
