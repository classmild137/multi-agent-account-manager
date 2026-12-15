//! Password-encrypted account backup (export/import) for moving to
//! another PC or reinstalling. Contains the account store plus each
//! account's standalone Chrome profile directory (caches excluded).
//! The file is sensitive like a password: it carries browser
//! profiles. Chrome cookies/sessions are encrypted bound to the old
//! PC/Windows user, so after moving PCs some sites may ask to sign
//! in again; accounts, extensions, history and settings carry over.
//! No raw cookie extraction is involved.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use pbkdf2::pbkdf2_hmac;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::{Component, Path, PathBuf};

use crate::storage::AccountsStoreFile;

pub const BACKUP_MAGIC: &str = "MULTIDECK-BACKUP";
pub const BACKUP_VERSION: u32 = 1;
const PBKDF2_ITERATIONS: u32 = 310_000;
pub const MAX_BACKUP_BYTES: usize = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileEntry {
  /// Path relative to the profile directory, forward slashes.
  pub path: String,
  pub data_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupProfile {
  pub uuid: String,
  pub files: Vec<BackupFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPayload {
  pub created_at_ms: u64,
  pub store: AccountsStoreFile,
  pub profiles: Vec<BackupProfile>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupSummary {
  pub account_count: usize,
  pub labels: Vec<String>,
  pub profile_count: usize,
  pub created_at_ms: u64,
}

impl BackupPayload {
  pub fn summary(&self) -> BackupSummary {
    BackupSummary {
      account_count: self.store.accounts.len(),
      labels: self
        .store
        .accounts
        .iter()
        .map(|a| format!("{} ({})", a.alias, a.provider_id.as_str()))
        .collect(),
      profile_count: self.profiles.len(),
      created_at_ms: self.created_at_ms,
    }
  }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackupEnvelope {
  magic: String,
  version: u32,
  kdf: String,
  iterations: u32,
  cipher: String,
  salt_b64: String,
  nonce_b64: String,
  ciphertext_b64: String,
}

fn validate_password(password: &str) -> Result<&str, String> {
  let trimmed = password.trim();
  if trimmed.chars().count() < 8 {
    return Err("Backup password must be at least 8 characters".to_string());
  }
  if trimmed.len() > 256 {
    return Err("Backup password is too long".to_string());
  }
  Ok(trimmed)
}

pub fn encrypt_backup(payload: &BackupPayload, password: &str) -> Result<Vec<u8>, String> {
  let pass = validate_password(password)?;
  let plaintext =
    serde_json::to_vec(payload).map_err(|e| format!("Failed to serialize backup: {e}"))?;
  let mut salt = [0u8; 16];
  let mut nonce_bytes = [0u8; 12];
  OsRng.fill_bytes(&mut salt);
  OsRng.fill_bytes(&mut nonce_bytes);
  let mut key = [0u8; 32];
  pbkdf2_hmac::<Sha256>(pass.as_bytes(), &salt, PBKDF2_ITERATIONS, &mut key);
  let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "Encryption init failed".to_string())?;
  let ciphertext = cipher
    .encrypt(Nonce::from_slice(&nonce_bytes), plaintext.as_ref())
    .map_err(|_| "Backup encryption failed".to_string())?;
  let env = BackupEnvelope {
    magic: BACKUP_MAGIC.to_string(),
    version: BACKUP_VERSION,
    kdf: "pbkdf2-sha256".to_string(),
    iterations: PBKDF2_ITERATIONS,
    cipher: "aes-256-gcm".to_string(),
    salt_b64: B64.encode(salt),
    nonce_b64: B64.encode(nonce_bytes),
    ciphertext_b64: B64.encode(ciphertext),
  };
  serde_json::to_vec(&env).map_err(|e| format!("Failed to build backup file: {e}"))
}

pub fn decrypt_backup(bytes: &[u8], password: &str) -> Result<BackupPayload, String> {
  let pass = validate_password(password)?;
  if bytes.len() > MAX_BACKUP_BYTES {
    return Err("Backup file is too large".to_string());
  }
  let env: BackupEnvelope = serde_json::from_slice(bytes)
    .map_err(|_| "Invalid backup file format".to_string())?;
  if env.magic != BACKUP_MAGIC || env.version != BACKUP_VERSION {
    return Err("Unsupported backup version".to_string());
  }
  if env.cipher != "aes-256-gcm" || env.kdf != "pbkdf2-sha256" {
    return Err("Unsupported backup encryption".to_string());
  }
  if !(10_000..=2_000_000).contains(&env.iterations) {
    return Err("Invalid backup encryption parameters".to_string());
  }
  let salt = B64
    .decode(env.salt_b64.trim())
    .map_err(|_| "Corrupted backup file (salt)".to_string())?;
  let nonce_bytes = B64
    .decode(env.nonce_b64.trim())
    .map_err(|_| "Corrupted backup file (nonce)".to_string())?;
  let ciphertext = B64
    .decode(env.ciphertext_b64.trim())
    .map_err(|_| "Corrupted backup file (ciphertext)".to_string())?;
  if nonce_bytes.len() != 12 {
    return Err("Corrupted backup file (nonce length)".to_string());
  }
  let mut key = [0u8; 32];
  pbkdf2_hmac::<Sha256>(pass.as_bytes(), &salt, env.iterations, &mut key);
  let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "Decryption init failed".to_string())?;
  let plaintext = cipher
    .decrypt(Nonce::from_slice(&nonce_bytes), ciphertext.as_ref())
    .map_err(|_| "Wrong backup password or corrupted backup file".to_string())?;
  let payload: BackupPayload =
    serde_json::from_slice(&plaintext).map_err(|_| "Backup contents are invalid".to_string())?;
  validate_payload(&payload)?;
  Ok(payload)
}

/// Reject entries that could escape the target profile directory.
pub fn validate_relative_path(raw: &str) -> Result<PathBuf, String> {
  let normalized = raw.replace('\\', "/");
  if normalized.is_empty() || normalized.starts_with('/') || normalized.contains(':') {
    return Err(format!("Unsafe path in backup: {raw}"));
  }
  let mut out = PathBuf::new();
  for component in Path::new(&normalized).components() {
    match component {
      Component::Normal(part) => out.push(part),
      _ => return Err(format!("Unsafe path in backup: {raw}")),
    }
  }
  if out.as_os_str().is_empty() {
    return Err(format!("Unsafe path in backup: {raw}"));
  }
  Ok(out)
}

fn validate_payload(payload: &BackupPayload) -> Result<(), String> {
  for profile in &payload.profiles {
    if crate::storage::normalize_uuid(&profile.uuid).as_deref() != Some(profile.uuid.as_str()) {
      return Err("Backup contains an invalid account id".to_string());
    }
    for file in &profile.files {
      validate_relative_path(&file.path)?;
    }
  }
  Ok(())
}

const SKIP_DIRS: &[&str] = &[
  "cache",
  "code cache",
  "gpucache",
  "shadercache",
  "grshadercache",
  "crashpad",
  "component_crx_cache",
  "extensions_crx_cache",
  "safe browsing",
  "certificate revocation",
  "origin trials",
  "zxcvbn data",
  "crowd deny",
  "filetype policies",
  "meipreload",
  "sslerrorassistant",
  "subresource filter",
  "browsermetrics",
  "segmentation platform",
  "ondeviceheadsuggestmodel",
  "optimizationhints",
  "trusttokenkeycommitments",
  "firstparty sets preloaded",
  "privacy sandbox attestation preloaded",
  "hyphen-data",
  "dictionaries",
  "webrtc logs",
];

fn skip_file(name: &str) -> bool {
  let lower = name.to_ascii_lowercase();
  lower.starts_with("singleton")
    || lower.ends_with(".tmp")
    || lower.ends_with(".lock")
    || lower == "lockfile"
    || lower == "first run"
    || lower == "last version"
    || lower == "last browser"
}

/// Collect a Chrome profile directory (user-data-dir) for backup:
/// Local State + Default/** minus caches/temp/locks. Locked files
/// are skipped and counted, never fatal.
pub fn collect_profile(dir: &Path) -> (Vec<BackupFileEntry>, usize) {
  let mut files = Vec::new();
  let mut skipped = 0usize;
  let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
  while let Some(current) = stack.pop() {
    let Ok(entries) = std::fs::read_dir(&current) else {
      continue;
    };
    for entry in entries.flatten() {
      let path = entry.path();
      let name = entry.file_name().to_string_lossy().to_string();
      let Ok(file_type) = entry.file_type() else {
        continue;
      };
      if file_type.is_dir() {
        if SKIP_DIRS.contains(&name.to_ascii_lowercase().as_str()) {
          continue;
        }
        // Only Local State and the Default profile matter; other
        // top-level component dirs are re-downloaded by Chrome.
        if current == dir && name != "Default" {
          continue;
        }
        stack.push(path);
      } else if file_type.is_file() {
        if skip_file(&name) {
          continue;
        }
        if current == dir && name != "Local State" {
          continue;
        }
        let Ok(rel) = path.strip_prefix(dir) else {
          continue;
        };
        match std::fs::read(&path) {
          Ok(bytes) => files.push(BackupFileEntry {
            path: rel.to_string_lossy().replace('\\', "/"),
            data_b64: B64.encode(bytes),
          }),
          Err(_) => skipped += 1,
        }
      }
    }
  }
  files.sort_by(|a, b| a.path.cmp(&b.path));
  (files, skipped)
}

/// Write a profile's files into `staging_dir` (must not be the live
/// profile dir; caller swaps atomically afterwards).
pub fn write_profile_staging(profile: &BackupProfile, staging_dir: &Path) -> Result<(), String> {
  for file in &profile.files {
    let rel = validate_relative_path(&file.path)?;
    let target = staging_dir.join(rel);
    if let Some(parent) = target.parent() {
      std::fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create import staging folder: {e}"))?;
    }
    let bytes = B64
      .decode(file.data_b64.trim())
      .map_err(|_| "Corrupted backup file (profile data)".to_string())?;
    std::fs::write(&target, bytes)
      .map_err(|e| format!("Failed to write imported profile file: {e}"))?;
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sample_payload() -> BackupPayload {
    BackupPayload {
      created_at_ms: 1_700_000_000_000,
      store: AccountsStoreFile::default(),
      profiles: vec![BackupProfile {
        uuid: "123e4567-e89b-12d3-a456-426614174000".to_string(),
        files: vec![BackupFileEntry {
          path: "Default/Preferences".to_string(),
          data_b64: B64.encode(b"{}"),
        }],
      }],
    }
  }

  #[test]
  fn encrypt_decrypt_roundtrip() {
    let payload = sample_payload();
    let bytes = encrypt_backup(&payload, "correct horse battery").unwrap();
    let back = decrypt_backup(&bytes, "correct horse battery").unwrap();
    assert_eq!(back.created_at_ms, payload.created_at_ms);
    assert_eq!(back.profiles.len(), 1);
    assert_eq!(back.profiles[0].files[0].path, "Default/Preferences");
    assert_eq!(back.summary().profile_count, 1);
  }

  #[test]
  fn wrong_password_and_short_password_fail() {
    let bytes = encrypt_backup(&sample_payload(), "correct horse battery").unwrap();
    assert!(decrypt_backup(&bytes, "wrong password here").is_err());
    assert!(encrypt_backup(&sample_payload(), "short").is_err());
    assert!(decrypt_backup(b"not a backup", "correct horse battery").is_err());
  }

  #[test]
  fn path_traversal_rejected() {
    for bad in [
      "../evil",
      "Default/../../evil",
      "/absolute/path",
      "C:\\windows\\evil",
      "..\\evil",
      "",
      ".",
    ] {
      assert!(validate_relative_path(bad).is_err(), "should reject {bad}");
    }
    assert!(validate_relative_path("Default/Preferences").is_ok());
    assert!(validate_relative_path("Local State").is_ok());
    // Payload-level validation catches traversal inside a backup.
    let mut payload = sample_payload();
    payload.profiles[0].files[0].path = "../evil".to_string();
    let bytes = encrypt_backup(&payload, "correct horse battery").unwrap();
    assert!(decrypt_backup(&bytes, "correct horse battery").is_err());
  }

  #[test]
  fn collect_profile_skips_caches_and_locks() {
    let base = std::env::temp_dir().join(format!("multideck-backup-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("Default/Cache")).unwrap();
    std::fs::create_dir_all(base.join("Default/Network")).unwrap();
    std::fs::write(base.join("Local State"), b"{}").unwrap();
    std::fs::write(base.join("Default/Preferences"), b"{}").unwrap();
    std::fs::write(base.join("Default/Network/Cookies"), b"secret").unwrap();
    std::fs::write(base.join("Default/Cache/data_0"), b"cache").unwrap();
    std::fs::write(base.join("SingletonLock"), b"lock").unwrap();
    let (files, skipped) = collect_profile(&base);
    let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"Local State"));
    assert!(paths.contains(&"Default/Preferences"));
    assert!(paths.contains(&"Default/Network/Cookies"));
    assert!(!paths.iter().any(|p| p.contains("Cache")));
    assert!(!paths.iter().any(|p| p.contains("Singleton")));
    assert_eq!(skipped, 0);
    // Staging write roundtrip.
    let staging = base.join("staging");
    let profile = BackupProfile {
      uuid: "123e4567-e89b-12d3-a456-426614174000".to_string(),
      files,
    };
    write_profile_staging(&profile, &staging).unwrap();
    assert!(staging.join("Default/Network/Cookies").exists());
    let _ = std::fs::remove_dir_all(&base);
  }
}
