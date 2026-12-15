//! 24/7 mode (Windows): keep the PC awake outside quiet hours,
//! auto-start MultiDeck at Windows login, and watchdog-relaunch docked
//! Chrome profiles that die. Quiet hours (default 23:00-08:00 local)
//! respect the user's nightly PC-off period: no sleep prevention and
//! no watchdog relaunches then. While the PC is fully off, local
//! Chrome profiles cannot work at all; overnight work belongs in
//! Muse cloud/scheduled tasks or on an always-on machine.

/// Parse "HH:MM" into minutes since local midnight.
pub fn parse_hhmm(raw: &str) -> Option<u16> {
  let (h, m) = raw.trim().split_once(':')?;
  if h.len() != 2 || m.len() != 2 {
    return None;
  }
  let hours: u16 = h.parse().ok()?;
  let minutes: u16 = m.parse().ok()?;
  if hours > 23 || minutes > 59 {
    return None;
  }
  Some(hours * 60 + minutes)
}

pub fn format_hhmm(minutes: u16) -> String {
  format!("{:02}:{:02}", (minutes / 60) % 24, minutes % 60)
}

/// Is `now` (minutes since local midnight) inside the quiet window
/// [start, end)? Windows crossing midnight (23:00-08:00) wrap.
/// start == end means no quiet window.
pub fn in_quiet_hours(now: u16, start: u16, end: u16) -> bool {
  if start == end {
    return false;
  }
  if start < end {
    now >= start && now < end
  } else {
    now >= start || now < end
  }
}

/// 24/7 protections (keep-awake + watchdog) are active only when the
/// mode is on and local time is outside quiet hours.
pub fn protections_active(enabled: bool, now: u16, quiet_start: u16, quiet_end: u16) -> bool {
  enabled && !in_quiet_hours(now, quiet_start, quiet_end)
}

/// Watchdog relaunch cap per account before giving up until the
/// account is selected/opened again (avoids fighting the user or a
/// crash-looping profile forever).
pub const WATCHDOG_MAX_ATTEMPTS: u32 = 5;

/// Backoff before watchdog relaunch attempt `attempt` (0-based):
/// 15s, 30s, 60s, 120s, 240s, then capped at 10 minutes.
pub fn watchdog_delay_ms(attempt: u32) -> u64 {
  let base = 15_000u64.saturating_mul(1u64 << attempt.min(6));
  base.min(600_000)
}

pub fn watchdog_should_relaunch(
  protections_on: bool,
  attempts: u32,
  next_retry_ms: u64,
  now_ms: u64,
) -> bool {
  protections_on && attempts < WATCHDOG_MAX_ATTEMPTS && now_ms >= next_retry_ms
}

/// HKCU Run registry value: quoted exe path so spaces survive.
pub fn autostart_value(exe_path: &str) -> String {
  format!("\"{}\"", exe_path.trim_matches('"'))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parse_hhmm_validates() {
    assert_eq!(parse_hhmm("23:00"), Some(23 * 60));
    assert_eq!(parse_hhmm("07:00"), Some(7 * 60));
    assert_eq!(parse_hhmm("00:00"), Some(0));
    assert_eq!(parse_hhmm("23:59"), Some(23 * 60 + 59));
    assert_eq!(parse_hhmm("24:00"), None);
    assert_eq!(parse_hhmm("7:00"), None);
    assert_eq!(parse_hhmm("23:60"), None);
    assert_eq!(parse_hhmm(""), None);
    assert_eq!(parse_hhmm("night"), None);
    assert_eq!(format_hhmm(23 * 60), "23:00");
    assert_eq!(format_hhmm(7 * 60 + 5), "07:05");
  }

  #[test]
  fn quiet_hours_crossing_midnight() {
    let start = parse_hhmm("23:00").unwrap();
    let end = parse_hhmm("08:00").unwrap();
    assert!(in_quiet_hours(parse_hhmm("23:00").unwrap(), start, end));
    assert!(in_quiet_hours(parse_hhmm("23:59").unwrap(), start, end));
    assert!(in_quiet_hours(parse_hhmm("00:00").unwrap(), start, end));
    assert!(in_quiet_hours(parse_hhmm("03:30").unwrap(), start, end));
    assert!(in_quiet_hours(parse_hhmm("07:59").unwrap(), start, end));
    assert!(!in_quiet_hours(parse_hhmm("08:00").unwrap(), start, end));
    assert!(!in_quiet_hours(parse_hhmm("12:00").unwrap(), start, end));
    assert!(!in_quiet_hours(parse_hhmm("22:59").unwrap(), start, end));
  }

  #[test]
  fn quiet_hours_same_day_and_disabled() {
    let start = parse_hhmm("01:00").unwrap();
    let end = parse_hhmm("05:00").unwrap();
    assert!(in_quiet_hours(parse_hhmm("01:00").unwrap(), start, end));
    assert!(in_quiet_hours(parse_hhmm("04:59").unwrap(), start, end));
    assert!(!in_quiet_hours(parse_hhmm("05:00").unwrap(), start, end));
    assert!(!in_quiet_hours(parse_hhmm("00:59").unwrap(), start, end));
    // start == end: no quiet window at all.
    assert!(!in_quiet_hours(0, start, start));
    assert!(!in_quiet_hours(start, start, start));
  }

  #[test]
  fn protections_respect_toggle_and_quiet() {
    let start = parse_hhmm("23:00").unwrap();
    let end = parse_hhmm("08:00").unwrap();
    assert!(protections_active(true, 12 * 60, start, end));
    assert!(!protections_active(true, 23 * 60 + 30, start, end));
    assert!(!protections_active(true, 7 * 60, start, end));
    assert!(protections_active(true, 8 * 60, start, end));
    assert!(!protections_active(false, 12 * 60, start, end));
  }

  #[test]
  fn watchdog_backoff_and_cap() {
    assert_eq!(watchdog_delay_ms(0), 15_000);
    assert_eq!(watchdog_delay_ms(1), 30_000);
    assert_eq!(watchdog_delay_ms(2), 60_000);
    assert_eq!(watchdog_delay_ms(3), 120_000);
    assert_eq!(watchdog_delay_ms(4), 240_000);
    assert_eq!(watchdog_delay_ms(10), 600_000);
    assert!(watchdog_should_relaunch(true, 0, 1_000, 1_000));
    assert!(!watchdog_should_relaunch(true, 0, 2_000, 1_000));
    assert!(!watchdog_should_relaunch(
      true,
      WATCHDOG_MAX_ATTEMPTS,
      0,
      999_999
    ));
    assert!(!watchdog_should_relaunch(false, 0, 0, 999_999));
  }

  #[test]
  fn autostart_value_quotes_path() {
    assert_eq!(
      autostart_value("C:\\Program Files\\Diehao\\Diehao.exe"),
      "\"C:\\Program Files\\Diehao\\Diehao.exe\""
    );
    assert_eq!(autostart_value("\"C:\\Diehao.exe\""), "\"C:\\Diehao.exe\"");
  }
}

#[cfg(windows)]
mod imp {
  use std::ffi::c_void;
  use std::sync::atomic::{AtomicBool, Ordering};

  const ES_CONTINUOUS: u32 = 0x8000_0000;
  const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
  const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
  const KEY_SET_VALUE: u32 = 0x0002;
  const REG_SZ: u32 = 1;

  #[repr(C)]
  #[derive(Default)]
  struct SystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
  }

  extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
    fn GetLocalTime(time: *mut SystemTime);
    fn RegCreateKeyExW(
      key: isize,
      sub_key: *const u16,
      reserved: u32,
      class: *const u16,
      options: u32,
      access: u32,
      security: *mut c_void,
      result: *mut isize,
      disposition: *mut u32,
    ) -> i32;
    fn RegSetValueExW(
      key: isize,
      name: *const u16,
      reserved: u32,
      kind: u32,
      data: *const u8,
      len: u32,
    ) -> i32;
    fn RegDeleteValueW(key: isize, name: *const u16) -> i32;
    fn RegCloseKey(key: isize) -> i32;
  }

  fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
  }

  /// Minutes since local midnight.
  pub fn local_minutes_now() -> u16 {
    let mut time = SystemTime::default();
    unsafe { GetLocalTime(&mut time) };
    time.hour * 60 + time.minute
  }

  static KEEP_AWAKE_DESIRED: AtomicBool = AtomicBool::new(false);
  static KEEP_AWAKE_THREAD: AtomicBool = AtomicBool::new(false);

  /// Prevent system sleep (display may still turn off) while
  /// `desired`. Execution state is per-thread, so a dedicated thread
  /// owns it and re-applies on change; releasing restores normal
  /// sleep behavior cleanly.
  pub fn set_keep_awake(desired: bool) {
    KEEP_AWAKE_DESIRED.store(desired, Ordering::SeqCst);
    if !KEEP_AWAKE_THREAD.swap(true, Ordering::SeqCst) {
      std::thread::spawn(|| {
        let mut applied: Option<bool> = None;
        loop {
          let want = KEEP_AWAKE_DESIRED.load(Ordering::SeqCst);
          if applied != Some(want) {
            let flags = if want {
              ES_CONTINUOUS | ES_SYSTEM_REQUIRED
            } else {
              ES_CONTINUOUS
            };
            unsafe { SetThreadExecutionState(flags) };
            applied = Some(want);
          }
          std::thread::sleep(std::time::Duration::from_millis(500));
        }
      });
    }
  }

  /// Sync the HKCU Run entry with the toggle: set (current exe path,
  /// so a moved install self-heals on next launch) or remove.
  pub fn sync_autostart(enabled: bool) -> Result<(), String> {
    let sub_key = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = wide("MultiDeck");
    let legacy_name = wide("Diehao");
    unsafe {
      let mut key: isize = 0;
      let rc = RegCreateKeyExW(
        HKEY_CURRENT_USER,
        sub_key.as_ptr(),
        0,
        std::ptr::null(),
        0,
        KEY_SET_VALUE,
        std::ptr::null_mut(),
        &mut key,
        std::ptr::null_mut(),
      );
      if rc != 0 {
        return Err(format!("无法打开开机启动注册表项（{rc}）"));
      }
      // Remove the pre-rebrand entry so Windows does not launch both.
      unsafe { RegDeleteValueW(key, legacy_name.as_ptr()) };
      let result = if enabled {
        let exe = std::env::current_exe()
          .map_err(|err| format!("无法获取程序路径：{err}"))?;
        let value = wide(&super::autostart_value(&exe.to_string_lossy()));
        let rc = RegSetValueExW(
          key,
          name.as_ptr(),
          0,
          REG_SZ,
          value.as_ptr() as *const u8,
          (value.len() * 2) as u32,
        );
        if rc == 0 {
          Ok(())
        } else {
          Err(format!("无法写入开机启动项（{rc}）"))
        }
      } else {
        let rc = RegDeleteValueW(key, name.as_ptr());
        // 2 = value not found: already off.
        if rc == 0 || rc == 2 {
          Ok(())
        } else {
          Err(format!("无法移除开机启动项（{rc}）"))
        }
      };
      RegCloseKey(key);
      result
    }
  }
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
pub fn local_minutes_now() -> u16 {
  12 * 60
}

#[cfg(not(windows))]
pub fn set_keep_awake(_desired: bool) {}

#[cfg(not(windows))]
pub fn sync_autostart(_enabled: bool) -> Result<(), String> {
  Ok(())
}
