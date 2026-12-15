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
    chrome_profiles::status(&app_data_dir, &account.uuid, false, None)
  }

  /// Open this Muse account's own real Chrome profile. The first open
  /// (or an explicit setup request) lands on the official Muse from Meta
  /// extension page inside that profile; later opens go to Muse directly.
  pub async fn open_account_chrome_profile(
    &self,
    raw_provider: &str,
    raw_uuid: &str,
    setup_extension: bool,
  ) -> Result<ChromeProfileStatus, String> {
    let (app_data_dir, account, proxy) =
      self.chrome_profile_context(raw_provider, raw_uuid).await?;
    chrome_profiles::launch(
      &app_data_dir,
      &account.uuid,
      &account.alias,
      account.created_at_ms,
      proxy.as_ref(),
      setup_extension,
    )
  }

  /// Called right after a Muse account is created on Windows: create its
  /// Chrome profile and open the extension setup page in it, so logging
  /// in to a new account provisions its real Chrome automatically.
  /// Returns a user-facing notice; never fails account creation.
  pub(crate) async fn auto_setup_chrome_profile_for_new_account(
    &self,
    key: &AccountKey,
  ) -> Option<String> {
    if !cfg!(windows) || !key.provider_id.is_muse() {
      return None;
    }
    match self
      .open_account_chrome_profile(key.provider_id.as_str(), &key.uuid, true)
      .await
    {
      Ok(status) => {
        let mut notice = "已为该 Muse 账号创建专属 Chrome 配置文件，并打开 Muse from Meta 扩展安装页；请在该 Chrome 窗口点击 Add to Chrome，并登录同一个 Muse 账号完成绑定。".to_string();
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
    let app_data_dir = { self.inner.lock().await.app_data_dir.clone() };
    chrome_profiles::delete_profile(&app_data_dir, &key.uuid);
  }
}
