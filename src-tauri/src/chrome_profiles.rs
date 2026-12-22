//! Per-account real Google Chrome profiles (Windows).
//!
//! Every Muse account gets its own Chrome user-data directory under
//! `<app_data_dir>/chrome-profiles/<account-uuid>`, so cookies, the Muse
//! sign-in and the official "Muse from Meta" extension are isolated per
//! account exactly like separate Chrome profiles created by hand.
//!
//! Chrome does not let a third-party app silently install a Chrome Web
//! Store extension into a normal profile, so first-time setup opens the
//! official extension page inside that account's profile and the user
//! clicks "Add to Chrome" once, then signs in to Muse in that profile.
//! After that the profile is permanent: reopening the account reuses it.

use serde::Serialize;
use std::path::{Path, PathBuf};

pub const MUSE_EXTENSION_URL: &str = "https://muse.ai/chrome-extension";

/// Single-login (chrome-only) accounts only exist where the docked real
/// browser exists: Windows Muse accounts flagged at creation time.
/// Everywhere else the flag is inert and the normal WebView flow applies.
pub fn chrome_only_effective(is_windows: bool, is_muse: bool, chrome_only: bool) -> bool {
  is_windows && is_muse && chrome_only
}
pub const MUSE_HOME_URL: &str = "https://muse.ai/";
const MARKER_FILE: &str = "diehao-account.json";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChromeProfileStatus {
  /// True only where this feature can launch a real Chrome (Windows).
  pub supported: bool,
  pub chrome_found: bool,
  pub chrome_path: Option<String>,
  /// "Google Chrome" or the "Microsoft Edge" fallback.
  pub browser_name: Option<String>,
  pub profile_dir: String,
  pub profile_exists: bool,
  /// The extension setup page has been opened in this profile at least once.
  pub extension_setup_started: bool,
  /// An account proxy without credentials was passed to Chrome.
  pub proxy_applied: bool,
  /// The profile window docks over the app's right pane.
  pub docked: bool,
  pub warning: Option<String>,
}

/// Account UUIDs come from our own store, but never trust them as a path
/// component without checking: only hex digits and hyphens are allowed.
pub fn validate_account_uuid(uuid: &str) -> Result<String, String> {
  let trimmed = uuid.trim();
  let valid = (8..=64).contains(&trimmed.len())
    && trimmed.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    && trimmed.chars().any(|c| c.is_ascii_hexdigit());
  if valid {
    Ok(trimmed.to_string())
  } else {
    Err("无效的账号 UUID".to_string())
  }
}

pub fn profile_dir(app_data_dir: &Path, uuid: &str) -> Result<PathBuf, String> {
  let uuid = validate_account_uuid(uuid)?;
  Ok(app_data_dir.join("chrome-profiles").join(uuid))
}

fn marker_path(profile_dir: &Path) -> PathBuf {
  profile_dir.join(MARKER_FILE)
}

fn read_marker(profile_dir: &Path) -> serde_json::Value {
  std::fs::read_to_string(marker_path(profile_dir))
    .ok()
    .and_then(|raw| serde_json::from_str(&raw).ok())
    .unwrap_or_else(|| serde_json::json!({}))
}

pub fn extension_setup_started(profile_dir: &Path) -> bool {
  read_marker(profile_dir)
    .get("extensionSetupStarted")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
}

/// Create the profile directory (idempotent) and drop a small marker that
/// records which account it belongs to. Existing profiles are untouched.
pub fn ensure_profile(
  app_data_dir: &Path,
  uuid: &str,
  alias: &str,
  created_at_ms: u64,
) -> Result<PathBuf, String> {
  let dir = profile_dir(app_data_dir, uuid)?;
  std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建专属 Chrome 配置文件目录：{e}"))?;
  let marker = marker_path(&dir);
  if !marker.exists() {
    let body = serde_json::json!({
      "provider": "muse",
      "accountUuid": validate_account_uuid(uuid)?,
      "alias": alias,
      "createdAtMs": created_at_ms,
      "extensionSetupStarted": false,
    });
    let _ = std::fs::write(
      &marker,
      serde_json::to_string_pretty(&body).unwrap_or_default(),
    );
  }
  Ok(dir)
}

fn mark_extension_setup_started(profile_dir: &Path) {
  let mut marker = read_marker(profile_dir);
  if let Some(obj) = marker.as_object_mut() {
    obj.insert(
      "extensionSetupStarted".to_string(),
      serde_json::Value::Bool(true),
    );
  }
  let _ = std::fs::write(
    marker_path(profile_dir),
    serde_json::to_string_pretty(&marker).unwrap_or_default(),
  );
}

/// Best-effort removal when the account itself is removed, so a signed-in
/// Chrome profile is never left orphaned. Fails silently while Chrome is
/// still running with that profile (files locked on Windows).
pub fn delete_profile(app_data_dir: &Path, uuid: &str) {
  if let Ok(dir) = profile_dir(app_data_dir, uuid) {
    if dir.exists() {
      let _ = std::fs::remove_dir_all(&dir);
    }
  }
  if let Ok(dir) = usage_extension_dir(app_data_dir, uuid) {
    if dir.exists() {
      let _ = std::fs::remove_dir_all(&dir);
    }
  }
}

/// A Chromium browser that can install the Muse from Meta extension.
/// Google Chrome is first choice; Microsoft Edge (present on every
/// Windows PC, same `--user-data-dir` standalone profiles, can install
/// Chrome Web Store extensions) is the automatic fallback so Muse can
/// still run docked inside the app when Chrome is not installed.
#[derive(Debug, Clone)]
pub struct BrowserExe {
  pub path: PathBuf,
  pub name: &'static str,
}

fn browser_name_for_path(path: &Path) -> &'static str {
  let file = path
    .file_name()
    .map(|n| n.to_string_lossy().to_ascii_lowercase())
    .unwrap_or_default();
  if file == "msedge.exe" {
    "Microsoft Edge"
  } else {
    "Google Chrome"
  }
}

fn browser_candidates() -> Vec<BrowserExe> {
  let mut candidates = Vec::new();
  if let Ok(custom) = std::env::var("DIEHAO_CHROME_PATH") {
    let custom = custom.trim();
    if !custom.is_empty() {
      let path = PathBuf::from(custom);
      candidates.push(BrowserExe {
        name: browser_name_for_path(&path),
        path,
      });
    }
  }
  for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
    if let Ok(base) = std::env::var(var) {
      if !base.trim().is_empty() {
        candidates.push(BrowserExe {
          path: PathBuf::from(&base)
            .join("Google")
            .join("Chrome")
            .join("Application")
            .join("chrome.exe"),
          name: "Google Chrome",
        });
      }
    }
  }
  for var in ["PROGRAMFILES(X86)", "PROGRAMFILES", "LOCALAPPDATA"] {
    if let Ok(base) = std::env::var(var) {
      if !base.trim().is_empty() {
        candidates.push(BrowserExe {
          path: PathBuf::from(&base)
            .join("Microsoft")
            .join("Edge")
            .join("Application")
            .join("msedge.exe"),
          name: "Microsoft Edge",
        });
      }
    }
  }
  candidates
}

#[cfg(windows)]
fn browser_path_from_registry(exe_name: &str) -> Option<PathBuf> {
  // App Paths is how Windows itself resolves `chrome.exe` / `msedge.exe`.
  for hive in ["HKLM", "HKCU"] {
    let key =
      format!("{hive}\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{exe_name}");
    let output = std::process::Command::new("reg.exe")
      .args(["query", &key, "/ve"])
      .output()
      .ok()?;
    if !output.status.success() {
      continue;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
      if let Some((_, value)) = line.split_once("REG_SZ") {
        let path = value.trim().trim_matches('"');
        if !path.is_empty() {
          return Some(PathBuf::from(path));
        }
      }
    }
  }
  None
}

pub fn find_browser() -> Option<BrowserExe> {
  for candidate in browser_candidates() {
    if candidate.path.is_file() {
      return Some(candidate);
    }
  }
  #[cfg(windows)]
  for (exe_name, name) in [
    ("chrome.exe", "Google Chrome"),
    ("msedge.exe", "Microsoft Edge"),
  ] {
    if let Some(path) = browser_path_from_registry(exe_name) {
      if path.is_file() {
        return Some(BrowserExe { path, name });
      }
    }
  }
  None
}

/// Chrome's `--proxy-server` cannot carry credentials (and process
/// arguments are visible to other local processes), so only credential-free
/// proxies are passed through. Returns `(arg, warning)`.
pub fn chrome_proxy_arg(proxy: Option<&url::Url>) -> (Option<String>, Option<String>) {
  let Some(proxy) = proxy else {
    return (None, None);
  };
  if !proxy.username().is_empty() || proxy.password().is_some() {
    return (
      None,
      Some(
        "该账号代理带账号密码，Chrome 无法通过启动参数安全传入，已按系统网络打开专属 Chrome"
          .to_string(),
      ),
    );
  }
  let scheme = match proxy.scheme() {
    "http" | "https" => proxy.scheme(),
    "socks5" | "socks5h" => "socks5",
    _ => {
      return (
        None,
        Some("该账号代理协议不受 Chrome 启动参数支持，已按系统网络打开专属 Chrome".to_string()),
      )
    }
  };
  match (proxy.host_str(), proxy.port()) {
    (Some(host), Some(port)) => (Some(format!("{scheme}://{host}:{port}")), None),
    _ => (
      None,
      Some("该账号代理地址不完整，已按系统网络打开专属 Chrome".to_string()),
    ),
  }
}

/// Chromium flags (valid in both Chrome and Edge) that keep a hidden or
/// occluded docked window's page and extension awake, so switching back
/// to the account does not wait for timers/renderers to un-throttle and
/// the Muse session to reconnect.
pub const KEEP_ALIVE_ARGS: [&str; 4] = [
  "--disable-background-timer-throttling",
  "--disable-backgrounding-occluded-windows",
  "--disable-renderer-backgrounding",
  "--disable-features=CalculateNativeWinOcclusion",
];

/// Flags that make Chrome look automated to Google (remote debugging
/// sets `navigator.webdriver`, `--enable-automation` broadcasts an
/// automation banner) and get Google account sign-in refused with
/// "This browser or app may not be secure". A docked profile must sign
/// in to Google (Gmail/YouTube/Muse-via-Google) like a normal Chrome
/// profile at any time, so launch args must never contain these.
pub const AUTOMATION_FLAG_PREFIXES: [&str; 4] = [
  "--remote-debugging",
  "--enable-automation",
  "--webdriver",
  "--disable-blink-features=AutomationControlled",
];

pub fn has_automation_flag(args: &[String]) -> bool {
  args.iter().any(|arg| {
    AUTOMATION_FLAG_PREFIXES
      .iter()
      .any(|prefix| arg.starts_with(prefix))
  })
}

/// Per-account companion extension (unpacked, loaded with
/// `--load-extension`, which does not mark the browser as automated)
/// that reads the account's Muse usage from its own logged-in
/// muse.ai tab and posts only usage numbers to the app's
/// localhost-only endpoint. This replaces the old CDP approach, whose
/// remote-debugging flag broke Google sign-in in the profile.
pub fn usage_extension_dir(app_data_dir: &Path, uuid: &str) -> Result<PathBuf, String> {
  let uuid = validate_account_uuid(uuid)?;
  Ok(app_data_dir.join("chrome-usage-extension").join(uuid))
}

const USAGE_EXTENSION_MANIFEST: &str = r#"{
  "manifest_version": 3,
  "name": "MultiDeck Usage",
  "version": "1.1.0",
  "description": "Reports this profile's Muse usage numbers to the MultiDeck app on this PC.",
  "permissions": ["alarms", "tabs"],
  "host_permissions": ["https://muse.ai/*", "http://127.0.0.1/*"],
  "background": { "service_worker": "background.js" },
  "content_scripts": [
    {
      "matches": ["https://muse.ai/*"],
      "js": ["content.js"],
      "run_at": "document_idle"
    }
  ]
}
"#;

// Content script: same subscription server-action fetch the WebView
// flow uses, run same-origin in the profile's own muse.ai tab so the
// session never leaves the profile. Only whitelisted usage fields are
// extracted and handed to the service worker.
const USAGE_EXTENSION_CONTENT_JS: &str = r#"
(() => {
  const ACTION_ID = "__ACTION_ID__";
  const pick = (obj, keys) => {
    const out = {};
    if (!obj || typeof obj !== 'object') return out;
    for (const k of keys) {
      const v = obj[k];
      if (typeof v === 'string') out[k] = v.slice(0, 120);
      else if (typeof v === 'number' && Number.isFinite(v)) out[k] = v;
    }
    return out;
  };
  const findSubscription = (node, depth) => {
    if (!node || typeof node !== 'object' || depth > 4) return null;
    const s = node.subscription && node.subscription.usage ? node.subscription : node;
    if (s && s.usage && typeof s.usage === 'object' &&
        ('percentUsed' in s.usage || 'percent_used' in s.usage ||
         'quotaStatus' in s.usage || 'quota_status' in s.usage ||
         'state' in s.usage)) {
      const sub = pick(s, ['subscriptionType','subscription_type','usageRowLabel',
        'usage_row_label','usageRowValueLabel','usage_row_value_label',
        'usageRowFooter','usage_row_footer','statusSubtitle','status_subtitle',
        'topupRowLabel','topup_row_label','topupRowValueLabel',
        'topup_row_value_label','topupBalance','topup_balance','topupTotal',
        'topup_total']);
      sub.usage = pick(s.usage, ['state','percentUsed','percent_used',
        'quotaStatus','quota_status','resetsAt','resets_at']);
      if (s.tier && typeof s.tier.name === 'string') {
        sub.tier = { name: s.tier.name.slice(0, 120) };
      }
      return sub;
    }
    for (const v of Object.values(node)) {
      const found = findSubscription(v, depth + 1);
      if (found) return found;
    }
    return null;
  };
  const parseBody = (body) => {
    for (const line of body.split('\n')) {
      const start = line.search(/[{\[]/);
      if (start < 0) continue;
      try {
        const found = findSubscription(JSON.parse(line.slice(start)), 0);
        if (found) return found;
      } catch (e) {}
    }
    return null;
  };
  const post = async (id) => {
    const r = await fetch('/', { method: 'POST', credentials: 'include',
      headers: { 'accept': 'text/x-component',
        'content-type': 'text/plain;charset=UTF-8', 'next-action': id },
      body: '[{"includeAgreement":true}]' });
    return await r.text();
  };
  const report = async () => {
    try {
      if (location.hostname !== 'muse.ai') return;
      let subscription = parseBody(await post(ACTION_ID));
      let actionId = null;
      if (!subscription) {
        const srcs = [...document.scripts].map(s => s.src)
          .filter(u => u.includes('/_next/static/') && u.endsWith('.js'))
          .slice(0, 12);
        for (const src of srcs) {
          try {
            const js = await (await fetch(src, { credentials: 'include' })).text();
            const pos = js.indexOf('fetchSubscriptionAction');
            if (pos < 0) continue;
            const slice = js.slice(Math.max(0, pos - 220), pos);
            const id = slice.split('"').reverse()
              .find(p => p.length >= 32 && p.length <= 64 && /^[0-9a-fA-F]+$/.test(p));
            if (!id || id === ACTION_ID) continue;
            subscription = parseBody(await post(id));
            if (subscription) { actionId = id; break; }
          } catch (e) {}
        }
      }
      if (subscription) {
        chrome.runtime.sendMessage({ type: 'multideck-usage', subscription, actionId });
      }
    } catch (e) {}
  };
  report();
  setTimeout(report, 3000);
  setTimeout(report, 15000);
  setTimeout(report, 60000);
  setInterval(report, 5 * 60 * 1000);
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') report();
  });
  window.addEventListener('focus', report);
  chrome.runtime.onMessage.addListener((msg) => {
    if (msg && msg.type === 'multideck-usage-refresh') report();
  });
})();
"#;

// Service worker: forwards the extracted usage numbers (plus the
// per-account token) to the app's localhost-only endpoint. Extension
// context + host_permissions, so no CORS/private-network preflight
// from the muse.ai page is involved.
const USAGE_EXTENSION_BACKGROUND_JS: &str = r#"
const ENDPOINT = "http://127.0.0.1:__PORT__/usage";
const TOKEN = "__TOKEN__";
const UUID = "__UUID__";
chrome.runtime.onMessage.addListener((msg) => {
  if (!msg || msg.type !== 'multideck-usage' || !msg.subscription) return;
  fetch(ENDPOINT, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      uuid: UUID,
      token: TOKEN,
      subscription: msg.subscription,
      actionId: msg.actionId || null,
    }),
  }).catch(() => {});
});
const nudgeTabs = () => {
  chrome.tabs.query({ url: 'https://muse.ai/*' }, (tabs) => {
    for (const tab of tabs || []) {
      if (tab.id != null) {
        chrome.tabs.sendMessage(tab.id, { type: 'multideck-usage-refresh' }).catch(() => {});
      }
    }
  });
};
chrome.alarms.create('multideck-usage', { periodInMinutes: 5 });
chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === 'multideck-usage') nudgeTabs();
});
chrome.runtime.onInstalled.addListener(nudgeTabs);
chrome.runtime.onStartup.addListener(nudgeTabs);
"#;

/// Write (or refresh) this account's companion extension with the
/// current endpoint port, per-account token, and subscription
/// action id. Regenerated before every docked launch; the token and
/// port are per app run, so a stale copy from a previous run is
/// harmless (its endpoint is gone and its token no longer matches).
pub fn write_usage_extension(
  app_data_dir: &Path,
  uuid: &str,
  port: u16,
  token: &str,
  action_id: &str,
) -> Result<PathBuf, String> {
  let uuid = validate_account_uuid(uuid)?;
  let safe_token: String = token.chars().filter(|c| c.is_ascii_hexdigit()).collect();
  let safe_action: String = action_id
    .chars()
    .filter(|c| c.is_ascii_hexdigit())
    .collect();
  if safe_token.len() < 16 || safe_action.is_empty() || port == 0 {
    return Err("usage extension config invalid".to_string());
  }
  let dir = usage_extension_dir(app_data_dir, &uuid)?;
  std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建 usage 扩展目录：{e}"))?;
  let content = USAGE_EXTENSION_CONTENT_JS.replace("__ACTION_ID__", &safe_action);
  let background = USAGE_EXTENSION_BACKGROUND_JS
    .replace("__PORT__", &port.to_string())
    .replace("__TOKEN__", &safe_token)
    .replace("__UUID__", &uuid);
  for (name, body) in [
    ("manifest.json", USAGE_EXTENSION_MANIFEST.to_string()),
    ("content.js", content),
    ("background.js", background),
  ] {
    std::fs::write(dir.join(name), body)
      .map_err(|e| format!("无法写入 usage 扩展文件 {name}：{e}"))?;
  }
  Ok(dir)
}

/// Validate + sanitize a usage report posted by the companion
/// extension. Returns `(uuid, token, subscription, action_id)` with
/// only whitelisted usage fields (strings length-capped, numbers
/// finite), so nothing else from the profile can reach the app.
pub fn sanitize_usage_report(
  report: &serde_json::Value,
) -> Option<(String, String, serde_json::Value, Option<String>)> {
  let uuid = validate_account_uuid(report.get("uuid")?.as_str()?).ok()?;
  let token = report.get("token")?.as_str()?;
  if token.len() < 16 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
    return None;
  }
  let sub = report.get("subscription")?.as_object()?;
  const STR_KEYS: [&str; 16] = [
    "subscriptionType",
    "subscription_type",
    "usageRowLabel",
    "usage_row_label",
    "usageRowValueLabel",
    "usage_row_value_label",
    "usageRowFooter",
    "usage_row_footer",
    "statusSubtitle",
    "status_subtitle",
    "topupRowLabel",
    "topup_row_label",
    "topupRowValueLabel",
    "topup_row_value_label",
    "state",
    "quotaStatus",
  ];
  const NUM_KEYS: [&str; 6] = [
    "topupBalance",
    "topup_balance",
    "topupTotal",
    "topup_total",
    "percentUsed",
    "percent_used",
  ];
  let mut clean = serde_json::Map::new();
  for key in STR_KEYS {
    if let Some(v) = sub.get(key).and_then(|v| v.as_str()) {
      clean.insert(
        key.to_string(),
        serde_json::Value::String(v.chars().take(120).collect()),
      );
    }
  }
  for key in NUM_KEYS {
    if let Some(v) = sub
      .get(key)
      .and_then(|v| v.as_f64())
      .filter(|v| v.is_finite())
    {
      clean.insert(key.to_string(), serde_json::json!(v));
    }
  }
  if let Some(name) = sub
    .get("tier")
    .and_then(|t| t.get("name"))
    .and_then(|v| v.as_str())
  {
    clean.insert(
      "tier".to_string(),
      serde_json::json!({ "name": name.chars().take(120).collect::<String>() }),
    );
  }
  let usage = sub.get("usage")?.as_object()?;
  let mut clean_usage = serde_json::Map::new();
  for key in ["state", "quotaStatus", "quota_status"] {
    if let Some(v) = usage.get(key).and_then(|v| v.as_str()) {
      clean_usage.insert(
        key.to_string(),
        serde_json::Value::String(v.chars().take(120).collect()),
      );
    }
  }
  for key in ["percentUsed", "percent_used", "resetsAt", "resets_at"] {
    if let Some(v) = usage
      .get(key)
      .and_then(|v| v.as_f64())
      .filter(|v| v.is_finite())
    {
      clean_usage.insert(key.to_string(), serde_json::json!(v));
    }
  }
  if clean_usage.is_empty() {
    return None;
  }
  clean.insert("usage".to_string(), serde_json::Value::Object(clean_usage));
  let action_id = report
    .get("actionId")
    .and_then(|v| v.as_str())
    .filter(|id| (32..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit()))
    .map(str::to_string);
  Some((
    uuid,
    token.to_string(),
    serde_json::Value::Object(clean),
    action_id,
  ))
}

/// Memory-saver flags for Low RAM mode: one renderer process budget,
/// no GPU process pile-up per profile, background tabs may discard.
/// Valid in Chrome and Edge; none marks the browser as automated.
pub const LOW_RAM_ARGS: [&str; 11] = [
  "--renderer-process-limit=2",
  "--process-per-site",
  "--in-process-gpu",
  "--num-raster-threads=2",
  "--disk-cache-size=67108864",
  "--media-cache-size=16777216",
  "--js-flags=--max-old-space-size=512",
  "--aggressive-cache-discard",
  "--no-pings",
  "--enable-features=TabDiscarding,MemorySaverMode",
  // Unused built-in features off (user extensions, incl. Muse from
  // Meta, are untouched; no automation flags, Google sign-in safe).
  "--disable-features=Translate,MediaRouter,OptimizationHints,AutofillServerCommunication,InterestFeedContentSuggestions,ChromeWhatsNewUI,SideSearch,ShoppingList,PriceTracking,ReadAnything,DomainReliability",
];

pub fn chrome_args(
  profile_dir: &Path,
  proxy_arg: Option<&str>,
  urls: &[&str],
  keep_alive: bool,
  low_ram: bool,
  geometry: Option<DockRect>,
  usage_extension_dir: Option<&Path>,
) -> Vec<String> {
  let mut args = vec![
    format!("--user-data-dir={}", profile_dir.display()),
    "--profile-directory=Default".to_string(),
    "--no-first-run".to_string(),
    "--no-default-browser-check".to_string(),
    // Power-loss resilience: restore previous tabs after an unclean
    // shutdown (outage) instead of a fresh start, without the
    // crash-restore bubble blocking the docked pane.
    "--restore-last-session".to_string(),
    "--hide-crash-restore-bubble".to_string(),
  ];
  if keep_alive && !low_ram {
    for flag in KEEP_ALIVE_ARGS.iter() {
      args.push(flag.to_string());
    }
  }
  if low_ram {
    // Hidden profiles throttle/discards like a normal Chrome instead
    // of every warm account burning CPU with anti-throttling flags.
    for flag in LOW_RAM_ARGS.iter() {
      args.push(flag.to_string());
    }
  }
  if let Some(ext_dir) = usage_extension_dir {
    // Companion usage extension. Unlike remote debugging this does
    // not mark the browser as automated, so Google sign-in keeps
    // working in the profile like a normal Chrome profile.
    args.push(format!("--load-extension={}", ext_dir.display()));
  }
  if let Some(rect) = geometry {
    // Start at (or offscreen from) the dock geometry so a pre-warmed
    // hidden account does not flash a default-sized window first.
    args.push(format!("--window-position={},{}", rect.x, rect.y));
    args.push(format!(
      "--window-size={},{}",
      rect.width.max(320),
      rect.height.max(240)
    ));
  }
  if let Some(proxy) = proxy_arg {
    args.push(format!("--proxy-server={proxy}"));
  }
  for url in urls {
    args.push((*url).to_string());
  }
  args
}

pub fn status(
  app_data_dir: &Path,
  uuid: &str,
  proxy_applied: bool,
  docked: bool,
  warning: Option<String>,
) -> Result<ChromeProfileStatus, String> {
  let dir = profile_dir(app_data_dir, uuid)?;
  let browser = find_browser();
  Ok(ChromeProfileStatus {
    supported: cfg!(windows),
    chrome_found: browser.is_some(),
    chrome_path: browser.as_ref().map(|b| b.path.display().to_string()),
    browser_name: browser.map(|b| b.name.to_string()),
    profile_exists: dir.exists(),
    extension_setup_started: extension_setup_started(&dir),
    profile_dir: dir.display().to_string(),
    proxy_applied,
    docked,
    warning,
  })
}

/// Physical-pixel layout of the app's right pane, shared by the account
/// WebView placement and the docked Chrome window so both occupy exactly
/// the same rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneLayout {
  pub left_phys: u32,
  pub top_phys: u32,
  pub right_phys: u32,
  pub height_phys: u32,
  pub drawer_open: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn pane_layout(
  phys_width: u32,
  phys_height: u32,
  scale: f64,
  left_pane_width: f64,
  top_offset: f64,
  right_inset: f64,
  bottom_inset: f64,
  zoom_x: f64,
  zoom_y: f64,
  drawer_open_flag: bool,
  drawer_width: f64,
) -> PaneLayout {
  let scale = if scale.is_finite() && scale > 0.0 {
    scale
  } else {
    1.0
  };
  let win_w = phys_width as f64 / scale;
  let win_h = phys_height as f64 / scale;
  let zoom_x = zoom_x.clamp(0.5, 3.0);
  let zoom_y = zoom_y.clamp(0.5, 3.0);
  let left_pane_w = (left_pane_width * zoom_x).clamp(0.0, (win_w - 240.0).max(0.0));
  let top_offset_w = (top_offset * zoom_y).clamp(0.0, (win_h - 120.0).max(0.0));
  let left_phys = ((left_pane_w * scale).round().max(0.0) as u32).min(phys_width);
  let top_phys = ((top_offset_w * scale).round().max(0.0) as u32).min(phys_height);
  let right_inset_phys = ((right_inset * zoom_x * scale).round().max(0.0) as u32)
    .min(phys_width.saturating_sub(left_phys));
  let bottom_inset_phys = ((bottom_inset * zoom_y * scale).round().max(0.0) as u32)
    .min(phys_height.saturating_sub(top_phys));
  let drawer_open = drawer_open_flag && (win_w - left_pane_w) >= 620.0;
  let drawer_phys = if drawer_open {
    (((drawer_width * zoom_x) * scale).round().max(0.0) as u32).min(
      phys_width
        .saturating_sub(left_phys)
        .saturating_sub(right_inset_phys),
    )
  } else {
    0
  };
  PaneLayout {
    left_phys,
    top_phys,
    right_phys: phys_width
      .saturating_sub(left_phys)
      .saturating_sub(drawer_phys)
      .saturating_sub(right_inset_phys),
    height_phys: phys_height
      .saturating_sub(top_phys)
      .saturating_sub(bottom_inset_phys),
    drawer_open,
  }
}

/// Screen-space rectangle for the docked Chrome window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DockRect {
  pub x: i32,
  pub y: i32,
  pub width: i32,
  pub height: i32,
}

pub fn dock_rect(main_inner_x: i32, main_inner_y: i32, pane: &PaneLayout) -> DockRect {
  DockRect {
    x: main_inner_x + pane.left_phys as i32,
    y: main_inner_y + pane.top_phys as i32,
    width: pane.right_phys as i32,
    height: pane.height_phys as i32,
  }
}

/// Seed Memory Saver + quiet background prefs into the profile's
/// Preferences (merged, other prefs untouched). Memory Saver state 2
/// = enabled, aggressiveness 2 = maximum, discard inactive tabs
/// after 10 minutes; switching back reloads the discarded tab from
/// the server while the warm window itself stays instant. Written
/// before launch; if Chrome is already running it may overwrite on
/// exit, which is harmless (re-seeded next cold launch).
pub fn apply_memory_saver_prefs(profile_dir: &Path) {
  let default_dir = profile_dir.join("Default");
  let _ = std::fs::create_dir_all(&default_dir);
  let path = default_dir.join("Preferences");
  let mut prefs: serde_json::Value = std::fs::read_to_string(&path)
    .ok()
    .and_then(|raw| serde_json::from_str(&raw).ok())
    .unwrap_or_else(|| serde_json::json!({}));
  let Some(root) = prefs.as_object_mut() else {
    return;
  };
  let tuning = root
    .entry("performance_tuning".to_string())
    .or_insert_with(|| serde_json::json!({}));
  if let Some(tuning) = tuning.as_object_mut() {
    tuning.insert(
      "high_efficiency_mode".to_string(),
      serde_json::json!({
        "state": 2,
        "enabled": true,
        "aggressiveness": 2,
        "time_before_discard_in_minutes": 10
      }),
    );
  }
  root.insert(
    "background_mode".to_string(),
    serde_json::json!({ "enabled": false }),
  );
  let translate = root
    .entry("translate".to_string())
    .or_insert_with(|| serde_json::json!({}));
  if let Some(translate) = translate.as_object_mut() {
    translate.insert("enabled".to_string(), serde_json::Value::Bool(false));
  }
  if let Ok(body) = serde_json::to_string(&prefs) {
    let _ = std::fs::write(&path, body);
  }
}

/// Ensure the account profile exists and open real Chrome with it.
/// `setup_extension` forces the extension install page; otherwise the
/// setup page is opened automatically only the first time, and later
/// opens go straight to Muse in the same profile.
pub fn launch(
  app_data_dir: &Path,
  uuid: &str,
  alias: &str,
  created_at_ms: u64,
  proxy: Option<&url::Url>,
  setup_extension: bool,
  docked: bool,
  low_ram: bool,
  geometry: Option<DockRect>,
  usage_extension_dir: Option<&Path>,
) -> Result<ChromeProfileStatus, String> {
  if !cfg!(windows) {
    return Err("专属 Chrome 配置文件目前仅支持 Windows".to_string());
  }
  let dir = ensure_profile(app_data_dir, uuid, alias, created_at_ms)?;
  let browser = find_browser().ok_or_else(|| {
    "未找到 Google Chrome 或 Microsoft Edge，请先安装其中之一后再打开该账号的专属配置文件"
      .to_string()
  })?;
  let first_setup = !extension_setup_started(&dir);
  let open_setup = setup_extension || first_setup;
  let urls: Vec<&str> = if open_setup {
    vec![MUSE_EXTENSION_URL, MUSE_HOME_URL]
  } else {
    vec![MUSE_HOME_URL]
  };
  if low_ram {
    apply_memory_saver_prefs(&dir);
  }
  let (proxy_arg, warning) = chrome_proxy_arg(proxy);
  let args = chrome_args(
    &dir,
    proxy_arg.as_deref(),
    &urls,
    docked,
    low_ram,
    geometry,
    usage_extension_dir,
  );
  std::process::Command::new(&browser.path)
    .args(&args)
    .spawn()
    .map_err(|e| format!("无法启动 {}：{e}", browser.name))?;
  if open_setup {
    mark_extension_setup_started(&dir);
  }
  status(app_data_dir, uuid, proxy_arg.is_some(), docked, warning)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn chrome_only_only_effective_on_windows_muse() {
    assert!(chrome_only_effective(true, true, true));
    assert!(!chrome_only_effective(false, true, true));
    assert!(!chrome_only_effective(true, false, true));
    assert!(!chrome_only_effective(true, true, false));
  }

  #[test]
  fn rejects_path_traversal_uuid() {
    assert!(validate_account_uuid("../evil").is_err());
    assert!(validate_account_uuid("a/b").is_err());
    assert!(validate_account_uuid("").is_err());
    assert!(validate_account_uuid("123e4567-e89b-12d3-a456-426614174000").is_ok());
  }

  #[test]
  fn profile_dir_is_per_account() {
    let base = Path::new("C:\\data");
    let a = profile_dir(base, "aaaaaaaa-1111-2222-3333-444444444444").unwrap();
    let b = profile_dir(base, "bbbbbbbb-1111-2222-3333-444444444444").unwrap();
    assert_ne!(a, b);
    assert!(
      a.ends_with("chrome-profiles\\aaaaaaaa-1111-2222-3333-444444444444")
        || a.ends_with("chrome-profiles/aaaaaaaa-1111-2222-3333-444444444444")
    );
  }

  #[test]
  fn args_isolate_profile_and_open_setup_first() {
    let dir = Path::new("C:\\data\\chrome-profiles\\abc");
    let ext = Path::new("C:\\data\\chrome-usage-extension\\abc");
    let args = chrome_args(
      dir,
      None,
      &[MUSE_EXTENSION_URL, MUSE_HOME_URL],
      true,
      false,
      None,
      Some(ext),
    );
    assert!(args[0].starts_with("--user-data-dir="));
    assert!(args.contains(&"--profile-directory=Default".to_string()));
    for flag in KEEP_ALIVE_ARGS.iter() {
      assert!(args.contains(&flag.to_string()), "missing {flag}");
    }
    assert!(args
      .iter()
      .any(|a| a.starts_with("--load-extension=") && a.contains("chrome-usage-extension")));
    // Power-loss resilience: restore previous tabs, no crash bubble.
    assert!(args.contains(&"--restore-last-session".to_string()));
    assert!(args.contains(&"--hide-crash-restore-bubble".to_string()));
    // Google sign-in must work in the profile: no automation flags.
    assert!(!has_automation_flag(&args));
    assert_eq!(args[args.len() - 2], MUSE_EXTENSION_URL);
    assert_eq!(args[args.len() - 1], MUSE_HOME_URL);
    // Separate-window launches stay a normal browser window.
    let plain = chrome_args(dir, None, &[MUSE_HOME_URL], false, false, None, None);
    assert!(!has_automation_flag(&plain));
    assert!(!plain.iter().any(|a| a.starts_with("--load-extension")));
    assert!(!plain.iter().any(|a| a.starts_with("--disable-background")));
    // Pre-warm geometry is passed through before the URLs.
    let geo = chrome_args(
      dir,
      None,
      &[MUSE_HOME_URL],
      true,
      false,
      Some(DockRect {
        x: -1400,
        y: 80,
        width: 900,
        height: 748,
      }),
      None,
    );
    assert!(geo.contains(&"--window-position=-1400,80".to_string()));
    assert!(geo.contains(&"--window-size=900,748".to_string()));
    // Low RAM: memory-saver flags, no anti-throttling keep-alive.
    let low = chrome_args(dir, None, &[MUSE_HOME_URL], true, true, None, None);
    for flag in LOW_RAM_ARGS.iter() {
      assert!(low.contains(&flag.to_string()), "missing {flag}");
    }
    assert!(!low.iter().any(|a| a.starts_with("--disable-background")));
    assert!(!has_automation_flag(&low));
  }

  #[test]
  fn credential_proxy_is_never_passed_to_chrome() {
    let with_creds = url::Url::parse("http://user:secret@127.0.0.1:8080").unwrap();
    let (arg, warning) = chrome_proxy_arg(Some(&with_creds));
    assert!(arg.is_none());
    assert!(warning.is_some());

    let plain = url::Url::parse("socks5://127.0.0.1:1080").unwrap();
    let (arg, warning) = chrome_proxy_arg(Some(&plain));
    assert_eq!(arg.as_deref(), Some("socks5://127.0.0.1:1080"));
    assert!(warning.is_none());
  }
  #[test]
  fn pane_layout_matches_right_pane() {
    // 1240x800 logical at scale 1, 340 left pane, 52 top offset.
    let pane = pane_layout(
      1240, 800, 1.0, 340.0, 52.0, 0.0, 0.0, 1.0, 1.0, false, 258.0,
    );
    assert_eq!(pane.left_phys, 340);
    assert_eq!(pane.top_phys, 52);
    assert_eq!(pane.right_phys, 900);
    assert_eq!(pane.height_phys, 748);
    let rect = dock_rect(100, 50, &pane);
    assert_eq!(
      rect,
      DockRect {
        x: 440,
        y: 102,
        width: 900,
        height: 748
      }
    );
  }

  #[test]
  fn pane_layout_scales_and_excludes_drawer() {
    // 2480x1600 physical at scale 2 = same logical window, drawer open.
    let pane = pane_layout(
      2480, 1600, 2.0, 340.0, 52.0, 0.0, 0.0, 1.0, 1.0, true, 258.0,
    );
    assert!(pane.drawer_open);
    assert_eq!(pane.left_phys, 680);
    assert_eq!(pane.top_phys, 104);
    assert_eq!(pane.right_phys, 2480 - 680 - 516);
    assert_eq!(pane.height_phys, 1600 - 104);
  }

  #[test]
  fn pane_layout_clamps_tiny_windows() {
    let pane = pane_layout(300, 200, 1.0, 340.0, 52.0, 0.0, 0.0, 1.0, 1.0, true, 258.0);
    assert!(!pane.drawer_open);
    assert!(pane.left_phys <= 300);
    assert!(pane.right_phys >= 240 || pane.left_phys + pane.right_phys <= 300);
    assert!(pane.top_phys + pane.height_phys <= 200);
  }

  #[test]
  fn automation_flags_are_detected() {
    assert!(has_automation_flag(&[
      "--remote-debugging-port=0".to_string()
    ]));
    assert!(has_automation_flag(&["--enable-automation".to_string()]));
    assert!(!has_automation_flag(&[
      "--user-data-dir=C:\\data".to_string(),
      "--load-extension=C:\\data\\ext".to_string(),
      "--disable-background-timer-throttling".to_string(),
    ]));
  }

  #[test]
  fn usage_extension_files_are_written_with_config() {
    let base = std::env::temp_dir().join(format!("diehao-usage-ext-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let uuid = "aaaaaaaa-1111-2222-3333-444444444444";
    let dir = write_usage_extension(&base, uuid, 54321, "0123456789abcdef0123", "abc123")
      .expect("write extension");
    let manifest = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
    assert!(manifest.contains("https://muse.ai/*"));
    assert!(manifest.contains("http://127.0.0.1/*"));
    assert!(!manifest.contains("<all_urls>"));
    let content = std::fs::read_to_string(dir.join("content.js")).unwrap();
    assert!(content.contains("abc123"));
    assert!(!content.contains("document.cookie"));
    let background = std::fs::read_to_string(dir.join("background.js")).unwrap();
    assert!(background.contains("http://127.0.0.1:54321/usage"));
    assert!(background.contains("0123456789abcdef0123"));
    assert!(background.contains(uuid));
    let _ = std::fs::remove_dir_all(&base);
  }

  #[test]
  fn usage_report_is_sanitized_to_whitelisted_fields() {
    let report = serde_json::json!({
      "uuid": "aaaaaaaa-1111-2222-3333-444444444444",
      "token": "0123456789abcdef0123",
      "actionId": "0123456789abcdef0123456789abcdef",
      "subscription": {
        "usageRowLabel": "Weekly limit",
        "usageRowValueLabel": "Used 72%",
        "email": "should-not-pass@example.com",
        "usage": { "state": "ACTIVE", "percentUsed": 72.0,
                   "quotaStatus": "NORMAL", "resetsAt": 4102444800.0,
                   "sessionToken": "secret" }
      }
    });
    let (uuid, _token, sub, action) = sanitize_usage_report(&report).expect("valid report");
    assert_eq!(uuid, "aaaaaaaa-1111-2222-3333-444444444444");
    assert!(action.is_some());
    assert_eq!(sub["usage"]["percentUsed"], serde_json::json!(72.0));
    assert!(sub.get("email").is_none());
    assert!(sub["usage"].get("sessionToken").is_none());
    // Bad token / missing usage rejected.
    let mut bad = report.clone();
    bad["token"] = serde_json::json!("nope");
    assert!(sanitize_usage_report(&bad).is_none());
    let mut bad2 = report.clone();
    bad2["subscription"]["usage"] = serde_json::json!({});
    assert!(sanitize_usage_report(&bad2).is_none());
  }
}
