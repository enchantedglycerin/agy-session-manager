//! Windows DPAPI-encrypted multi-account session vault.
//!
//! File format: `b"AGYV1\n"` + Windows DPAPI ciphertext.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::config::default_vault_dir;
use crate::models::{random_hex, utc_now_iso, AccountRecord, StoredToken, VaultData, VaultSettings};
use crate::storage::atomic_write_bytes;
use crate::win32_cred::{dpapi_protect, dpapi_unprotect};

pub const VAULT_MAGIC: &[u8] = b"AGYV1\n";
pub const VAULT_DPAPI_ENTROPY: &[u8] = b"agy-session-manager-vault-v1";
const MAX_BACKUPS: usize = 30;

pub trait VaultCrypto: Send + Sync {
    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, String>;
    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, String>;
}

pub struct DpapiVaultCrypto;

impl VaultCrypto for DpapiVaultCrypto {
    fn encrypt(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        dpapi_protect(plaintext, VAULT_DPAPI_ENTROPY)
    }
    fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
        dpapi_unprotect(ciphertext, VAULT_DPAPI_ENTROPY)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BackupEnvelope {
    created_at: String,
    reason: String,
    stored_token: StoredToken,
}

#[derive(Clone, Debug, Serialize)]
pub struct BackupEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub created_at: String,
    pub reason: String,
    pub email: String,
}

pub struct SessionVault {
    #[allow(dead_code)]
    pub vault_dir: PathBuf,
    pub vault_file: PathBuf,
    pub backups_dir: PathBuf,
    pub crypto: Arc<dyn VaultCrypto>,
    io_lock: Mutex<()>,
}

impl SessionVault {
    pub fn new(vault_dir: Option<PathBuf>) -> Self {
        let dir = vault_dir.unwrap_or_else(default_vault_dir);
        Self {
            vault_file: dir.join("vault.dpapi"),
            backups_dir: dir.join("backups"),
            vault_dir: dir,
            crypto: Arc::new(DpapiVaultCrypto),
            io_lock: Mutex::new(()),
        }
    }

    fn load_unlocked(&self) -> Result<VaultData, String> {
        if !self.vault_file.exists() {
            return Ok(VaultData::default());
        }
        let raw = fs::read(&self.vault_file)
            .map_err(|e| format!("Failed to read {}: {e}", self.vault_file.display()))?;
        if raw.is_empty() {
            return Ok(VaultData::default());
        }
        if !raw.starts_with(VAULT_MAGIC) {
            return Err(format!(
                "Vault file {} has unrecognized header",
                self.vault_file.display()
            ));
        }
        let plain = self.crypto.decrypt(&raw[VAULT_MAGIC.len()..])?;
        serde_json::from_slice(&plain).map_err(|e| format!("Failed to parse vault JSON: {e}"))
    }

    fn save_unlocked(&self, data: &mut VaultData) -> Result<(), String> {
        data.updated_at = utc_now_iso();
        let plain = serde_json::to_vec_pretty(data)
            .map_err(|e| format!("Failed to serialize vault JSON: {e}"))?;
        let ct = self.crypto.encrypt(&plain)?;
        let mut out = Vec::with_capacity(VAULT_MAGIC.len() + ct.len());
        out.extend_from_slice(VAULT_MAGIC);
        out.extend_from_slice(&ct);
        atomic_write_bytes(&self.vault_file, &out)
    }

    pub fn load(&self) -> Result<VaultData, String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.load_unlocked()
    }

    #[allow(dead_code)]
    pub fn save(&self, data: &mut VaultData) -> Result<(), String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.save_unlocked(data)
    }

    fn merge_record_into(data: &mut VaultData, mut record: AccountRecord) -> AccountRecord {
        record.updated_at = utc_now_iso();

        let matched_idx = data.accounts.iter().position(|existing| {
            if !record.account_id.is_empty() && existing.account_id == record.account_id {
                return true;
            }
            if !record.email.is_empty()
                && !existing.email.is_empty()
                && existing.email.eq_ignore_ascii_case(&record.email)
                && existing.mode == record.mode
            {
                return true;
            }
            if let (Some(rt_new), Some(rt_old)) = (
                record.stored_token.token.as_ref().map(|t| &t.refresh_token),
                existing.stored_token.token.as_ref().map(|t| &t.refresh_token),
            ) {
                if !rt_new.is_empty() && rt_new == rt_old {
                    return true;
                }
            }
            false
        });

        if let Some(idx) = matched_idx {
            let existing = &data.accounts[idx];
            record.account_id = existing.account_id.clone();
            record.created_at = existing.created_at.clone();
            if record.alias.is_empty() {
                record.alias = existing.alias.clone();
            }
            if record.display_name.is_empty() {
                record.display_name = existing.display_name.clone();
            }
            if record.notes.is_empty() {
                record.notes = existing.notes.clone();
            }
            if record.last_switched_at.is_empty() {
                record.last_switched_at = existing.last_switched_at.clone();
            }
            if record.quota.is_none() && existing.quota.is_some() {
                record.quota = existing.quota.clone();
            }
            data.accounts[idx] = record.clone();
        } else {
            if record.account_id.is_empty() {
                record.account_id = random_hex(8);
            }
            if record.alias.is_empty() {
                record.alias = if !record.email.is_empty() {
                    record.email.clone()
                } else {
                    format!("Account {}", data.accounts.len() + 1)
                };
            }
            data.accounts.push(record.clone());
        }

        record
    }

    pub fn upsert_account(&self, record: AccountRecord) -> Result<AccountRecord, String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_unlocked()?;
        let saved = Self::merge_record_into(&mut data, record);
        self.save_unlocked(&mut data)?;
        Ok(saved)
    }

    /// Atomically merge and persist multiple refreshed accounts in a single DPAPI write.
    pub fn upsert_accounts_batch(
        &self,
        records: Vec<AccountRecord>,
    ) -> Result<Vec<AccountRecord>, String> {
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_unlocked()?;
        let saved: Vec<AccountRecord> = records
            .into_iter()
            .map(|rec| Self::merge_record_into(&mut data, rec))
            .collect();
        self.save_unlocked(&mut data)?;
        Ok(saved)
    }

    fn find_account_in(data: &VaultData, selector: &str) -> Option<AccountRecord> {
        let sel = selector.trim();
        if sel.is_empty() {
            return None;
        }
        let sel_low = sel.to_lowercase();

        for acc in &data.accounts {
            if acc.account_id == sel
                || acc.email.eq_ignore_ascii_case(sel)
                || acc.alias.eq_ignore_ascii_case(sel)
            {
                return Some(acc.clone());
            }
        }
        if let Ok(num) = sel.parse::<usize>() {
            if num >= 1 && num <= data.accounts.len() {
                return Some(data.accounts[num - 1].clone());
            }
        }
        let partials: Vec<&AccountRecord> = data
            .accounts
            .iter()
            .filter(|a| {
                a.email.to_lowercase().contains(&sel_low)
                    || a.alias.to_lowercase().contains(&sel_low)
                    || a.account_id.to_lowercase().starts_with(&sel_low)
            })
            .collect();
        if partials.len() == 1 {
            return Some(partials[0].clone());
        }
        None
    }

    pub fn find_account(&self, selector: &str) -> Result<Option<AccountRecord>, String> {
        let data = self.load()?;
        Ok(Self::find_account_in(&data, selector))
    }

    pub fn rename_account(&self, selector: &str, new_alias: &str) -> Result<AccountRecord, String> {
        let alias = new_alias.trim();
        if alias.is_empty() {
            return Err("Alias cannot be empty".into());
        }
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_unlocked()?;
        let target = Self::find_account_in(&data, selector)
            .ok_or_else(|| format!("Account not found: {selector}"))?;
        for acc in &mut data.accounts {
            if acc.account_id == target.account_id {
                acc.alias = alias.to_string();
                acc.updated_at = utc_now_iso();
                let updated = acc.clone();
                self.save_unlocked(&mut data)?;
                return Ok(updated);
            }
        }
        Err(format!("Account not found: {selector}"))
    }

    pub fn delete_account(&self, selector: &str) -> Result<AccountRecord, String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_unlocked()?;
        let target = Self::find_account_in(&data, selector)
            .ok_or_else(|| format!("Account not found: {selector}"))?;
        data.accounts.retain(|a| a.account_id != target.account_id);
        self.save_unlocked(&mut data)?;
        Ok(target)
    }

    pub fn update_settings(&self, settings: VaultSettings) -> Result<VaultSettings, String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.load_unlocked()?;
        data.settings = settings.clone();
        self.save_unlocked(&mut data)?;
        Ok(settings)
    }

    pub fn save_active_backup(&self, stored_token: &StoredToken, reason: &str) -> Result<PathBuf, String> {
        let _guard = self.io_lock.lock().unwrap_or_else(|e| e.into_inner());
        fs::create_dir_all(&self.backups_dir)
            .map_err(|e| format!("Failed to create backups dir: {e}"))?;
        let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
        let safe_reason: String = reason
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
            .take(24)
            .collect();
        let path = self
            .backups_dir
            .join(format!("backup-{ts}-{safe_reason}-{}.dpapi", random_hex(3)));

        let env = BackupEnvelope {
            created_at: utc_now_iso(),
            reason: reason.to_string(),
            stored_token: stored_token.clone(),
        };
        let plain = serde_json::to_vec_pretty(&env)
            .map_err(|e| format!("Failed to serialize backup: {e}"))?;
        let ct = self.crypto.encrypt(&plain)?;
        let mut out = Vec::with_capacity(VAULT_MAGIC.len() + ct.len());
        out.extend_from_slice(VAULT_MAGIC);
        out.extend_from_slice(&ct);
        atomic_write_bytes(&path, &out)?;
        self.prune_old_backups_unlocked();
        Ok(path)
    }

    fn sorted_backup_files(&self) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
        let Ok(rd) = fs::read_dir(&self.backups_dir) else {
            return Vec::new();
        };
        let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .map(|n| n.starts_with("backup-") && n.ends_with(".dpapi"))
                    .unwrap_or(false)
            })
            .filter_map(|p| {
                let md = fs::metadata(&p).ok()?;
                let mtime = md.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                Some((p, md.len(), mtime))
            })
            .collect();

        files.sort_by(|a, b| b.2.cmp(&a.2));
        files
    }

    pub fn list_backups(&self) -> Vec<BackupEntry> {
        let files = self.sorted_backup_files();
        files
            .into_iter()
            .map(|(p, size_bytes, _)| {
                let name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                let (created_at, reason, email) = self
                    .load_backup_envelope(&p)
                    .map(|env| (env.created_at, env.reason, env.stored_token.id_token_email))
                    .unwrap_or_else(|_| (String::new(), "encrypted".into(), String::new()));
                BackupEntry {
                    name,
                    path: p.to_string_lossy().to_string(),
                    size_bytes,
                    created_at,
                    reason,
                    email,
                }
            })
            .collect()
    }

    fn load_backup_envelope(&self, path: &Path) -> Result<BackupEnvelope, String> {
        let raw = fs::read(path).map_err(|e| format!("Failed to read backup {}: {e}", path.display()))?;
        if !raw.starts_with(VAULT_MAGIC) {
            return Err("Backup file has unrecognized header".into());
        }
        let plain = self.crypto.decrypt(&raw[VAULT_MAGIC.len()..])?;
        serde_json::from_slice(&plain).map_err(|e| format!("Invalid backup JSON: {e}"))
    }

    pub fn load_backup(&self, path: &Path) -> Result<StoredToken, String> {
        Ok(self.load_backup_envelope(path)?.stored_token)
    }

    fn prune_old_backups_unlocked(&self) {
        for (old_path, _, _) in self.sorted_backup_files().into_iter().skip(MAX_BACKUPS) {
            let _ = fs::remove_file(old_path);
        }
    }
}
