//! High-level async SessionManager service shared by Tauri IPC commands and the system tray.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;

use crate::cloudcode::{fetch_account_quota, fetch_google_userinfo};
use crate::config::{auth_method_for_mode, APP_TARGET_VERSION, WINCRED_TARGET_NAME};
use crate::models::{random_hex, utc_now_iso, AccountRecord, VaultSettings};
use crate::oauth::{refresh_oauth_token, OAuthLoginResult};
use crate::process_ctrl::{get_process_status, restart_antigravity, AppProcessStatus};
use crate::storage::{ActiveStorageState, AntigravityTokenStore, WriteResult};
use crate::vault::{BackupEntry, SessionVault};

#[derive(Clone, Debug, Serialize)]
pub struct DiagnosticsInfo {
    pub target_version: String,
    pub wincred_target: String,
    pub fallback_file: String,
    pub plugin_scope_file: String,
    pub vault_file: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ManagerStatus {
    pub active_storage: ActiveStorageState,
    pub active_account_id: Option<String>,
    pub accounts: Vec<AccountRecord>,
    pub settings: VaultSettings,
    pub process_status: AppProcessStatus,
    pub diagnostics: DiagnosticsInfo,
}

#[derive(Clone, Debug, Serialize)]
pub struct SwitchOutcome {
    pub account: AccountRecord,
    pub write_result: WriteResult,
    pub backup_path: Option<String>,
    pub refreshed_token: bool,
    pub restarted_app: bool,
    pub restart_message: String,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AccountActionOutcome {
    pub account: AccountRecord,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SignOutOutcome {
    pub cleared: bool,
    pub backup_path: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RestoreBackupOutcome {
    pub backup_name: String,
    pub write_result: WriteResult,
}

pub struct SessionManager {
    pub vault: Arc<SessionVault>,
    pub token_store: Arc<AntigravityTokenStore>,
    pub http: reqwest::Client,
    op_lock: tokio::sync::Mutex<()>,
    minimize_to_tray_cache: AtomicBool,
}

impl SessionManager {
    pub fn new_default(vault_dir: Option<PathBuf>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("Failed to construct reqwest native-tls HTTP client");
        let vault = Arc::new(SessionVault::new(vault_dir));
        let min_tray = vault
            .load()
            .map(|d| d.settings.minimize_to_tray)
            .unwrap_or(true);
        Self {
            vault,
            token_store: Arc::new(AntigravityTokenStore::default_windows()),
            http,
            op_lock: tokio::sync::Mutex::new(()),
            minimize_to_tray_cache: AtomicBool::new(min_tray),
        }
    }

    pub fn minimize_to_tray(&self) -> bool {
        self.minimize_to_tray_cache.load(Ordering::Relaxed)
    }

    pub fn update_settings(&self, settings: VaultSettings) -> Result<VaultSettings, String> {
        let saved = self.vault.update_settings(settings)?;
        self.minimize_to_tray_cache
            .store(saved.minimize_to_tray, Ordering::Relaxed);
        Ok(saved)
    }

    pub fn diagnostics(&self) -> DiagnosticsInfo {
        DiagnosticsInfo {
            target_version: APP_TARGET_VERSION.to_string(),
            wincred_target: WINCRED_TARGET_NAME.to_string(),
            fallback_file: self.token_store.fallback_file.to_string_lossy().to_string(),
            plugin_scope_file: self.token_store.plugin_scope_file.to_string_lossy().to_string(),
            vault_file: self.vault.vault_file.to_string_lossy().to_string(),
        }
    }

    pub fn get_status(&self, include_process: bool) -> Result<ManagerStatus, String> {
        let data = self.vault.load()?;
        self.minimize_to_tray_cache
            .store(data.settings.minimize_to_tray, Ordering::Relaxed);
        let active_storage = self.token_store.read_active();
        let active_account_id = active_storage
            .stored_token
            .as_ref()
            .filter(|st| st.has_credentials())
            .and_then(|active_tok| {
                data.accounts
                    .iter()
                    .find(|acc| acc.matches_stored_token(active_tok))
                    .map(|acc| acc.account_id.clone())
            });
        let process_status = if include_process {
            get_process_status()
        } else {
            AppProcessStatus::default()
        };

        Ok(ManagerStatus {
            active_storage,
            active_account_id,
            accounts: data.accounts,
            settings: data.settings,
            process_status,
            diagnostics: self.diagnostics(),
        })
    }

    async fn ensure_fresh_access_token(
        &self,
        record: &mut AccountRecord,
        force_refresh: bool,
    ) -> Result<bool, String> {
        let tok = record
            .stored_token
            .token
            .as_ref()
            .ok_or_else(|| "Account has no OAuth token stored".to_string())?;
        if !force_refresh && !tok.access_token.is_empty() && !tok.is_expired(90) {
            return Ok(false);
        }
        if tok.refresh_token.is_empty() {
            if !tok.access_token.is_empty() && !tok.is_expired(0) {
                return Ok(false);
            }
            return Err(format!(
                "Access token for '{}' is expired and no refresh_token is stored",
                record.alias
            ));
        }

        let (new_tok, id_email) =
            refresh_oauth_token(&record.mode, &tok.refresh_token, &self.http).await?;
        record.stored_token.token = Some(new_tok);
        if !id_email.is_empty() {
            record.stored_token.id_token_email = id_email.clone();
            if record.email.is_empty() {
                record.email = id_email;
            }
        }
        record.updated_at = utc_now_iso();
        Ok(true)
    }

    /// Query Google UserInfo and CloudCode quota in parallel.
    /// Returns `(warnings, got_http_401)` and preserves previously cached buckets if a transient error occurs.
    async fn enrich_record_online(&self, record: &mut AccountRecord) -> (Vec<String>, bool) {
        let mut warnings = Vec::new();
        let access_token = match record.stored_token.token.as_ref() {
            Some(t) if !t.access_token.is_empty() => t.access_token.clone(),
            _ => return (vec!["No access_token available for online refresh".into()], false),
        };

        let (userinfo_res, snap) = tokio::join!(
            fetch_google_userinfo(&self.http, &access_token),
            fetch_account_quota(
                &self.http,
                &access_token,
                &record.mode,
                &record.stored_token.project_id,
            ),
        );

        let mut saw_401 = false;
        match userinfo_res {
            Ok(profile) => {
                if !profile.email.is_empty() {
                    record.email = profile.email.clone();
                    record.stored_token.id_token_email = profile.email;
                }
                if !profile.name.is_empty() {
                    record.display_name = profile.name;
                }
            }
            Err(e) => {
                if e.contains("HTTP 401") {
                    saw_401 = true;
                }
                warnings.push(format!("UserInfo fetch failed: {e}"));
            }
        }

        if !snap.project_id.is_empty() {
            record.stored_token.project_id = snap.project_id.clone();
        }
        if !snap.tier_id.is_empty() {
            record.stored_token.user_tier = snap.tier_id.clone();
        }
        if !snap.tier_name.is_empty() {
            record.stored_token.tier_display_name = snap.tier_name.clone();
        }
        if snap.error.contains("HTTP 401") {
            saw_401 = true;
        }
        if !snap.error.is_empty() {
            warnings.push(format!("Quota query notice: {}", snap.error));
        }

        // Preserve existing cached buckets if this refresh returned no buckets due to a transient error.
        if snap.buckets.is_empty() && !snap.error.is_empty() {
            if let Some(prev) = record.quota.as_mut() {
                if !prev.buckets.is_empty() {
                    prev.error = snap.error;
                    return (warnings, saw_401);
                }
            }
        }
        record.quota = Some(snap);
        (warnings, saw_401)
    }

    pub async fn capture_current(
        &self,
        alias: &str,
        fetch_online: bool,
    ) -> Result<AccountActionOutcome, String> {
        let state = self.token_store.read_active();
        let st = state
            .stored_token
            .filter(|t| t.has_credentials())
            .ok_or_else(|| {
                if state.error.is_empty() {
                    "No active Antigravity session found in WinCred or fallback file".to_string()
                } else {
                    format!("No active Antigravity session found ({})", state.error)
                }
            })?;

        let mode = st.infer_mode();
        let email = st.id_token_email.clone();
        // Keep alias empty when caller omitted it so upsert_account preserves any user-renamed alias.
        let mut record = AccountRecord {
            account_id: random_hex(8),
            alias: alias.trim().to_string(),
            email,
            display_name: String::new(),
            mode: mode.clone(),
            stored_token: st,
            created_at: utc_now_iso(),
            updated_at: utc_now_iso(),
            last_switched_at: String::new(),
            quota: None,
            notes: String::new(),
        };

        let mut warnings = Vec::new();
        if fetch_online {
            match self.ensure_fresh_access_token(&mut record, false).await {
                Ok(refreshed) => {
                    let (w, saw_401) = self.enrich_record_online(&mut record).await;
                    if saw_401 && !refreshed {
                        if let Ok(true) = self.ensure_fresh_access_token(&mut record, true).await {
                            let (w2, _) = self.enrich_record_online(&mut record).await;
                            warnings.extend(w2);
                        } else {
                            warnings.extend(w);
                        }
                    } else {
                        warnings.extend(w);
                    }
                }
                Err(e) => warnings.push(format!("Online refresh skipped: {e}")),
            }
        }

        let saved = self.vault.upsert_account(record)?;
        Ok(AccountActionOutcome {
            account: saved,
            warnings,
        })
    }

    pub async fn add_from_oauth_result(
        &self,
        result: OAuthLoginResult,
        alias: &str,
        activate: bool,
    ) -> Result<(AccountRecord, Vec<String>, Option<SwitchOutcome>), String> {
        let st = result.to_stored_token();
        // Leave alias empty when omitted so re-authenticating an existing account preserves its custom alias.
        let mut record = AccountRecord {
            account_id: random_hex(8),
            alias: alias.trim().to_string(),
            email: result.id_token_email.clone(),
            display_name: String::new(),
            mode: result.mode.clone(),
            stored_token: st,
            created_at: utc_now_iso(),
            updated_at: utc_now_iso(),
            last_switched_at: String::new(),
            quota: None,
            notes: String::new(),
        };

        let (mut warnings, _) = self.enrich_record_online(&mut record).await;

        let saved = self.vault.upsert_account(record)?;
        let switch_out = if activate {
            let sw = self.switch_to(&saved.account_id, false, None).await?;
            warnings.extend(sw.warnings.clone());
            Some(sw)
        } else {
            None
        };
        let final_record = switch_out
            .as_ref()
            .map(|sw| sw.account.clone())
            .unwrap_or(saved);
        Ok((final_record, warnings, switch_out))
    }

    async fn refresh_record_in_memory(
        &self,
        mut record: AccountRecord,
        force_token_refresh: bool,
    ) -> (AccountRecord, Vec<String>) {
        let mut warnings = Vec::new();
        let refreshed_already = match self
            .ensure_fresh_access_token(&mut record, force_token_refresh)
            .await
        {
            Ok(did) => did,
            Err(e) => {
                warnings.push(format!("Token refresh failed: {e}"));
                false
            }
        };

        let (w1, saw_401) = self.enrich_record_online(&mut record).await;
        if saw_401 && !refreshed_already {
            match self.ensure_fresh_access_token(&mut record, true).await {
                Ok(true) => {
                    let (w2, _) = self.enrich_record_online(&mut record).await;
                    warnings.extend(w2);
                }
                Ok(false) => warnings.extend(w1),
                Err(e) => {
                    warnings.extend(w1);
                    warnings.push(format!("401 retry token refresh failed: {e}"));
                }
            }
        } else {
            warnings.extend(w1);
        }

        (record, warnings)
    }

    pub async fn refresh_account(
        &self,
        selector: &str,
        force_token_refresh: bool,
    ) -> Result<AccountActionOutcome, String> {
        let record = self
            .vault
            .find_account(selector)?
            .ok_or_else(|| format!("Account not found: {selector}"))?;
        let (updated, warnings) = self
            .refresh_record_in_memory(record, force_token_refresh)
            .await;
        let saved = self
            .vault
            .update_existing_account(updated, false)?
            .ok_or_else(|| "Account was removed while refreshing".to_string())?;
        Ok(AccountActionOutcome {
            account: saved,
            warnings,
        })
    }

    /// Fetch all saved accounts concurrently, then persist all results in one atomic vault write.
    pub async fn refresh_all_accounts(self: &Arc<Self>) -> Result<Vec<String>, String> {
        let data = self.vault.load()?;
        if data.accounts.is_empty() {
            return Ok(Vec::new());
        }

        let mut handles = Vec::with_capacity(data.accounts.len());
        for acc in data.accounts {
            let mgr = Arc::clone(self);
            handles.push(tokio::spawn(async move {
                let alias = acc.alias.clone();
                let (updated, warnings) = mgr.refresh_record_in_memory(acc, false).await;
                (alias, updated, warnings)
            }));
        }

        let mut to_save = Vec::with_capacity(handles.len());
        let mut lines = Vec::with_capacity(handles.len());
        for h in handles {
            match h.await {
                Ok((alias, updated, warnings)) => {
                    let n = updated.quota.as_ref().map(|q| q.buckets.len()).unwrap_or(0);
                    let had_err = updated
                        .quota
                        .as_ref()
                        .map(|q| !q.error.is_empty())
                        .unwrap_or(false);
                    if had_err && !warnings.is_empty() {
                        lines.push(format!("Failed refreshing '{alias}': {}", warnings.join("; ")));
                    } else {
                        lines.push(format!("Refreshed '{}' ({n} quota buckets)", updated.alias));
                    }
                    to_save.push(updated);
                }
                Err(e) => lines.push(format!("Failed refreshing task: {e}")),
            }
        }

        self.vault.update_existing_accounts_batch(to_save)?;
        Ok(lines)
    }

    pub async fn switch_to(
        &self,
        selector: &str,
        refresh_before_switch: bool,
        restart_override: Option<bool>,
    ) -> Result<SwitchOutcome, String> {
        let _op = self.op_lock.lock().await;
        self.switch_to_locked(selector, refresh_before_switch, restart_override)
            .await
    }

    async fn switch_to_locked(
        &self,
        selector: &str,
        refresh_before_switch: bool,
        restart_override: Option<bool>,
    ) -> Result<SwitchOutcome, String> {
        let mut target = self
            .vault
            .find_account(selector)?
            .ok_or_else(|| format!("Account not found: {selector}"))?;

        let mut warnings = Vec::new();
        let mut refreshed = false;

        if refresh_before_switch {
            match self.ensure_fresh_access_token(&mut target, false).await {
                Ok(did) => refreshed = did,
                Err(e) => warnings.push(format!(
                    "Pre-switch token refresh failed (writing stored token anyway): {e}"
                )),
            }
        }

        // Load fresh vault state after any network wait so settings and outgoing accounts are current.
        let data = self.vault.load()?;
        let settings = data.settings.clone();

        // Backup currently active token & sync back fresher token rotated by Antigravity
        let prev_state = self.token_store.read_active();
        let mut backup_path: Option<String> = None;
        let mut same_email = false;

        if let Some(prev_tok) = prev_state.stored_token.filter(|t| t.has_credentials()) {
            same_email = (!prev_tok.id_token_email.is_empty()
                && !target.email.is_empty()
                && prev_tok.id_token_email.eq_ignore_ascii_case(&target.email))
                || target.matches_stored_token(&prev_tok);
            if settings.auto_backup_on_switch {
                match self.vault.save_active_backup(&prev_tok, "pre_switch") {
                    Ok(p) => backup_path = Some(p.to_string_lossy().to_string()),
                    Err(e) => warnings.push(format!("Backup failed: {e}")),
                }
            }
            if let Some(p_tok) = prev_tok.token.as_ref() {
                for acc in &data.accounts {
                    if acc.account_id != target.account_id && acc.matches_stored_token(&prev_tok) {
                        let _ = self.vault.sync_token_if_newer(&acc.account_id, p_tok);
                        break;
                    }
                }
            }
        }

        if target.stored_token.auth_method.is_empty() {
            target.stored_token.auth_method = auth_method_for_mode(&target.mode).to_string();
        }
        if !target.email.is_empty() && target.stored_token.id_token_email.is_empty() {
            target.stored_token.id_token_email = target.email.clone();
        }

        let write_result = self.token_store.write_active(
            &target.stored_token,
            settings.clear_plugin_scope && !same_email,
        )?;
        if !write_result.warning.is_empty() {
            warnings.push(write_result.warning.clone());
        }

        target.last_switched_at = utc_now_iso();
        let saved = self
            .vault
            .update_existing_account(target.clone(), true)?
            .unwrap_or(target);

        let do_restart = restart_override.unwrap_or(settings.restart_on_switch);
        let (restarted_app, restart_message) = if do_restart {
            match tokio::task::spawn_blocking(|| restart_antigravity(8)).await {
                Ok(Ok(msg)) => (true, msg),
                Ok(Err(e)) => {
                    warnings.push(e.clone());
                    (false, e)
                }
                Err(e) => {
                    let msg = format!("Restart worker error: {e}");
                    warnings.push(msg.clone());
                    (false, msg)
                }
            }
        } else {
            (false, String::new())
        };

        Ok(SwitchOutcome {
            account: saved,
            write_result,
            backup_path,
            refreshed_token: refreshed,
            restarted_app,
            restart_message,
            warnings,
        })
    }

    pub async fn switch_to_best_quota(&self) -> Result<SwitchOutcome, String> {
        let _op = self.op_lock.lock().await;
        let st = self.get_status(false)?;
        if st.accounts.is_empty() {
            return Err("No saved accounts in vault".into());
        }

        let cmp_score = |a: (i8, f64, f64, f64, u8), b: (i8, f64, f64, f64, u8)| -> std::cmp::Ordering {
            a.0.cmp(&b.0)
                .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal))
                .then_with(|| a.4.cmp(&b.4))
        };

        let best = st
            .accounts
            .iter()
            .max_by(|a, b| cmp_score(a.effective_rank_score(), b.effective_rank_score()))
            .ok_or_else(|| "No eligible account found".to_string())?;
        let best_score = best.effective_rank_score();
        if best_score.0 < 0 {
            return Err("Refresh quotas first so Best Quota can rank your accounts".into());
        }

        if let Some(active_id) = st.active_account_id.as_deref() {
            if let Some(active_acc) = st.accounts.iter().find(|a| a.account_id == active_id) {
                let active_score = active_acc.effective_rank_score();
                if active_acc.account_id == best.account_id
                    || (active_score.0 == best_score.0
                        && active_score.1 >= best_score.1 - 0.5
                        && active_score.2 >= best_score.2 - 0.5
                        && active_score.3 >= best_score.3 - 0.5
                        && active_score.4 >= best_score.4)
                {
                    let pct = active_acc
                        .quota
                        .as_ref()
                        .and_then(|q| q.min_remaining_percent())
                        .unwrap_or(0.0);
                    let tier_lbl = active_acc.plan_tier().short_label();
                    let detail = if tier_lbl.is_empty() {
                        format!("{pct:.0}%")
                    } else {
                        format!("{tier_lbl} at {pct:.0}%")
                    };
                    return Err(format!(
                        "Already using the highest-capacity account ('{}' — {detail})",
                        active_acc.alias
                    ));
                }
            }
        }

        self.switch_to_locked(&best.account_id, true, None).await
    }

    pub fn list_backups(&self) -> Vec<BackupEntry> {
        self.vault.list_backups()
    }

    pub async fn restore_backup(&self, backup_path: Option<&str>) -> Result<RestoreBackupOutcome, String> {
        let _op = self.op_lock.lock().await;
        let vault = self.vault.clone();
        let store = self.token_store.clone();
        let path_owned = backup_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        tokio::task::spawn_blocking(move || {
            let target_path = if let Some(p) = path_owned {
                p
            } else {
                let list = vault.list_backups();
                let first = list
                    .first()
                    .ok_or_else(|| "No encrypted session backups found".to_string())?;
                PathBuf::from(&first.path)
            };
            let stored = vault.load_backup(&target_path)?;
            let write_result = store.write_active(&stored, true)?;
            let name = target_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            Ok(RestoreBackupOutcome {
                backup_name: name,
                write_result,
            })
        })
        .await
        .map_err(|e| format!("Restore worker error: {e}"))?
    }

    pub async fn sign_out_active(&self) -> Result<SignOutOutcome, String> {
        let _op = self.op_lock.lock().await;
        let vault = self.vault.clone();
        let store = self.token_store.clone();
        tokio::task::spawn_blocking(move || {
            let settings = vault.load()?.settings;
            let state = store.read_active();
            let mut backup_path = None;
            if settings.auto_backup_on_switch {
                if let Some(st) = state.stored_token.filter(|t| t.has_credentials()) {
                    let p = vault.save_active_backup(&st, "signout")?;
                    backup_path = Some(p.to_string_lossy().to_string());
                }
            }
            let cleared = store.clear_active(true);
            Ok(SignOutOutcome {
                cleared,
                backup_path,
            })
        })
        .await
        .map_err(|e| format!("Sign-out worker error: {e}"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{KEYRING_USER, WINCRED_TARGET_NAME};
    use crate::models::{OAuthToken, QuotaSnapshot, StoredToken};
    use crate::storage::MemoryKeyringBackend;
    use std::{env, fs};

    #[tokio::test]
    async fn full_switch_backup_and_restore_isolated() {
        let tmp = env::temp_dir().join(format!("agy_sm_mgr_test_{}", random_hex(6)));
        fs::create_dir_all(&tmp).unwrap();

        let vault = Arc::new(SessionVault::new(Some(tmp.join("vault"))));
        let mem = Arc::new(MemoryKeyringBackend::default());
        let scope = tmp.join("appdata").join("antigravity").join("credential-user-scope");
        fs::create_dir_all(scope.parent().unwrap()).unwrap();
        fs::write(&scope, "scope-a").unwrap();

        let store = Arc::new(AntigravityTokenStore {
            keyring: mem,
            fallback_file: tmp.join(".gemini").join("jetski-standalone-oauth-token"),
            keyring_marker: tmp.join(".gemini").join("cache").join("marker"),
            plugin_scope_file: scope.clone(),
            target_name: WINCRED_TARGET_NAME.into(),
            username: KEYRING_USER.into(),
            force_file_override: Some(false),
        });

        let mgr = SessionManager {
            vault: vault.clone(),
            token_store: store.clone(),
            http: reqwest::Client::new(),
            op_lock: tokio::sync::Mutex::new(()),
            minimize_to_tray_cache: AtomicBool::new(true),
        };

        let st_a = StoredToken {
            token: Some(OAuthToken {
                access_token: "at_a".into(),
                token_type: "Bearer".into(),
                refresh_token: "rt_a".into(),
                expiry: "2030-01-01T00:00:00Z".into(),
                expires_in: 3600,
            }),
            auth_method: "consumer".into(),
            id_token_email: "alpha@gmail.com".into(),
            ..Default::default()
        };
        store.write_active(&st_a, false).unwrap();

        let cap = mgr.capture_current("Main", false).await.unwrap();
        assert_eq!(cap.account.alias, "Main");

        let acc_b = AccountRecord {
            account_id: "b_id".into(),
            alias: "Alt Pro".into(),
            email: "beta@gmail.com".into(),
            mode: "personal".into(),
            stored_token: StoredToken {
                token: Some(OAuthToken {
                    access_token: "at_b".into(),
                    token_type: "Bearer".into(),
                    refresh_token: "rt_b".into(),
                    expiry: "2030-01-01T00:00:00Z".into(),
                    expires_in: 3600,
                }),
                auth_method: "consumer".into(),
                id_token_email: "beta@gmail.com".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        vault.upsert_account(acc_b).unwrap();

        let sw = mgr.switch_to("Alt Pro", false, Some(false)).await.unwrap();
        assert_eq!(sw.account.email, "beta@gmail.com");
        assert!(sw.backup_path.is_some());
        assert!(!scope.exists());
        assert_eq!(
            store.read_active().stored_token.unwrap().id_token_email,
            "beta@gmail.com"
        );

        let restored = mgr.restore_backup(None).await.unwrap();
        assert_eq!(restored.write_result.backend_used, "wincred");
        assert_eq!(
            store.read_active().stored_token.unwrap().id_token_email,
            "alpha@gmail.com"
        );

        // Re-capturing active session with empty alias MUST preserve user alias "Main"
        let recap = mgr.capture_current("", false).await.unwrap();
        assert_eq!(recap.account.alias, "Main");

        // Ranking & Best Quota: prefer higher Gemini Weekly on equal min, and refuse redundant switch when already best
        let mut a_rec = vault.find_account("Main").unwrap().unwrap();
        a_rec.quota = Some(QuotaSnapshot {
            buckets: vec![
                crate::models::QuotaBucket {
                    bucket_id: "gemini-5h".into(),
                    display_name: "5h Limit".into(),
                    group_name: "Gemini".into(),
                    remaining_fraction: Some(1.0),
                    ..Default::default()
                },
                crate::models::QuotaBucket {
                    bucket_id: "gemini-weekly".into(),
                    display_name: "Weekly Limit".into(),
                    group_name: "Gemini".into(),
                    remaining_fraction: Some(0.55),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let mut b_rec = vault.find_account("Alt Pro").unwrap().unwrap();
        b_rec.quota = Some(QuotaSnapshot {
            buckets: vec![
                crate::models::QuotaBucket {
                    bucket_id: "gemini-5h".into(),
                    display_name: "5h Limit".into(),
                    group_name: "Gemini".into(),
                    remaining_fraction: Some(1.0),
                    ..Default::default()
                },
                crate::models::QuotaBucket {
                    bucket_id: "gemini-weekly".into(),
                    display_name: "Weekly Limit".into(),
                    group_name: "Gemini".into(),
                    remaining_fraction: Some(0.92),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        vault.upsert_accounts_batch(vec![a_rec, b_rec]).unwrap();

        let sw_best = mgr.switch_to_best_quota().await.unwrap();
        assert_eq!(sw_best.account.alias, "Alt Pro");
        // Calling again when Alt Pro is already active & highest returns an informative message instead of rewriting
        let dup_err = mgr.switch_to_best_quota().await.unwrap_err();
        assert!(dup_err.contains("Already using the highest-capacity account"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn concurrent_vault_upserts_do_not_drop_accounts() {
        let tmp = env::temp_dir().join(format!("agy_sm_race_test_{}", random_hex(6)));
        fs::create_dir_all(&tmp).unwrap();
        let vault = Arc::new(SessionVault::new(Some(tmp.join("vault"))));

        let mut threads = Vec::new();
        for i in 0..8 {
            let v = Arc::clone(&vault);
            threads.push(std::thread::spawn(move || {
                let rec = AccountRecord {
                    account_id: format!("acc_{i}"),
                    alias: format!("User {i}"),
                    email: format!("user{i}@example.com"),
                    mode: "personal".into(),
                    stored_token: StoredToken {
                        token: Some(OAuthToken {
                            access_token: format!("at_{i}"),
                            refresh_token: format!("rt_{i}"),
                            ..Default::default()
                        }),
                        id_token_email: format!("user{i}@example.com"),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                v.upsert_account(rec).unwrap();
            }));
        }
        for t in threads {
            t.join().unwrap();
        }
        let data = vault.load().unwrap();
        assert_eq!(data.accounts.len(), 8);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn refresh_batch_preserves_renames_skips_deleted_and_keeps_cached_quota() {
        let tmp = env::temp_dir().join(format!("agy_sm_reg_test_{}", random_hex(6)));
        fs::create_dir_all(&tmp).unwrap();

        let vault = Arc::new(SessionVault::new(Some(tmp.join("vault"))));
        let mem = Arc::new(MemoryKeyringBackend::default());
        let scope = tmp.join("appdata").join("antigravity").join("credential-user-scope");
        fs::create_dir_all(scope.parent().unwrap()).unwrap();
        fs::write(&scope, "scope-keep").unwrap();

        let store = Arc::new(AntigravityTokenStore {
            keyring: mem,
            fallback_file: tmp.join(".gemini").join("jetski-standalone-oauth-token"),
            keyring_marker: tmp.join(".gemini").join("cache").join("marker"),
            plugin_scope_file: scope.clone(),
            target_name: WINCRED_TARGET_NAME.into(),
            username: KEYRING_USER.into(),
            force_file_override: Some(false),
        });
        let mgr = SessionManager {
            vault: vault.clone(),
            token_store: store.clone(),
            http: reqwest::Client::new(),
            op_lock: tokio::sync::Mutex::new(()),
            minimize_to_tray_cache: AtomicBool::new(true),
        };

        let make_rec = |id: &str, alias: &str, email: &str, rt: &str| AccountRecord {
            account_id: id.into(),
            alias: alias.into(),
            email: email.into(),
            mode: "personal".into(),
            stored_token: StoredToken {
                token: Some(OAuthToken {
                    access_token: format!("at_{id}"),
                    refresh_token: rt.into(),
                    expiry: "2030-01-01T00:00:00Z".into(),
                    ..Default::default()
                }),
                id_token_email: email.into(),
                ..Default::default()
            },
            quota: Some(QuotaSnapshot {
                checked_at: "2026-12-08T00:00:00Z".into(),
                buckets: vec![crate::models::QuotaBucket {
                    bucket_id: "gemini-5h".into(),
                    group_name: "Gemini".into(),
                    display_name: "5h Limit".into(),
                    remaining_fraction: Some(0.8),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let a1 = vault
            .upsert_account(make_rec("a1", "Old Alias", "a1@gmail.com", "rt_1"))
            .unwrap();
        let a2 = vault
            .upsert_account(make_rec("a2", "To Delete", "a2@gmail.com", "rt_2"))
            .unwrap();

        // Simulate user renaming a1 and deleting a2 while a background refresh held pre-edit snapshots.
        vault.rename_account("a1", "Renamed Live").unwrap();
        vault.delete_account("a2").unwrap();

        let mut stale_a1 = a1.clone();
        stale_a1.quota = Some(QuotaSnapshot {
            checked_at: "2026-12-08T01:00:00Z".into(),
            buckets: Vec::new(),
            error: "retrieveUserQuotaSummary HTTP 503".into(),
            ..Default::default()
        });
        vault
            .update_existing_accounts_batch(vec![stale_a1, a2])
            .unwrap();

        let loaded = vault.load().unwrap();
        assert_eq!(loaded.accounts.len(), 1, "deleted account must not be resurrected");
        assert_eq!(loaded.accounts[0].alias, "Renamed Live", "live alias must not be clobbered");
        let kept_q = loaded.accounts[0].quota.as_ref().unwrap();
        assert_eq!(kept_q.buckets.len(), 1, "cached quota buckets must survive transient error");
        assert!(kept_q.error.contains("HTTP 503"));

        // Failed capture upsert must also preserve cached buckets.
        let mut capture_rec = make_rec("new_id", "", "a1@gmail.com", "rt_1");
        capture_rec.quota = Some(QuotaSnapshot {
            buckets: Vec::new(),
            error: "loadCodeAssist failed (HTTP 0)".into(),
            ..Default::default()
        });
        let saved_cap = vault.upsert_account(capture_rec).unwrap();
        assert_eq!(saved_cap.quota.as_ref().unwrap().buckets.len(), 1);
        assert!(saved_cap.quota.as_ref().unwrap().error.contains("HTTP 0"));

        // Re-applying active session when active StoredToken lacks id_token_email still matches by token
        // and must NOT delete credential-user-scope.
        let active_no_email = StoredToken {
            token: Some(OAuthToken {
                access_token: "at_a1".into(),
                refresh_token: "rt_1".into(),
                expiry: "2030-01-01T00:00:00Z".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        store.write_active(&active_no_email, false).unwrap();
        let sw = mgr.switch_to("a1", false, Some(false)).await.unwrap();
        assert!(!sw.write_result.cleared_plugin_scope);
        assert!(scope.exists());

        // Path traversal / outside-directory backup restore must be rejected.
        let outside = tmp.join("backup-evil.dpapi");
        fs::write(&outside, b"AGYV1\nfake").unwrap();
        let err = mgr
            .restore_backup(Some(outside.to_str().unwrap()))
            .await
            .unwrap_err();
        assert!(err.contains("outside the vault backups directory"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
