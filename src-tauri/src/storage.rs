//! Token storage layer supporting Windows Credential Manager with automatic file fallback.

#[cfg(test)]
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(test)]
use std::sync::Mutex;

use serde::Serialize;

use crate::config::{
    default_fallback_token_path, default_keyring_marker_path, default_plugin_user_scope_path,
    ENV_FORCE_FILE_TOKEN_STORAGE, KEYRING_USER, WINCRED_MAX_BLOB_BYTES, WINCRED_TARGET_NAME,
};
use crate::models::{random_hex, StoredToken};
use crate::win32_cred::{wincred_delete_generic, wincred_read_generic, wincred_write_generic};

pub trait KeyringBackend: Send + Sync {
    fn read(&self, target_name: &str) -> Result<Option<Vec<u8>>, String>;
    fn write(&self, target_name: &str, username: &str, secret_bytes: &[u8]) -> Result<(), String>;
    fn delete(&self, target_name: &str) -> Result<bool, String>;
}

pub struct WinCredKeyringBackend;

impl KeyringBackend for WinCredKeyringBackend {
    fn read(&self, target_name: &str) -> Result<Option<Vec<u8>>, String> {
        wincred_read_generic(target_name)
    }
    fn write(&self, target_name: &str, username: &str, secret_bytes: &[u8]) -> Result<(), String> {
        wincred_write_generic(target_name, username, secret_bytes)
    }
    fn delete(&self, target_name: &str) -> Result<bool, String> {
        wincred_delete_generic(target_name)
    }
}

#[cfg(test)]
#[derive(Default)]
pub struct MemoryKeyringBackend {
    store: Mutex<HashMap<String, Vec<u8>>>,
    pub fail_writes: Mutex<bool>,
}

#[cfg(test)]
impl KeyringBackend for MemoryKeyringBackend {
    fn read(&self, target_name: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.store.lock().unwrap().get(target_name).cloned())
    }
    fn write(&self, target_name: &str, _username: &str, secret_bytes: &[u8]) -> Result<(), String> {
        if *self.fail_writes.lock().unwrap() {
            return Err("Simulated keyring write failure".into());
        }
        if secret_bytes.len() > WINCRED_MAX_BLOB_BYTES {
            return Err(format!(
                "Credential blob ({} bytes) exceeds Windows limit ({WINCRED_MAX_BLOB_BYTES} bytes)",
                secret_bytes.len()
            ));
        }
        self.store
            .lock()
            .unwrap()
            .insert(target_name.to_string(), secret_bytes.to_vec());
        Ok(())
    }
    fn delete(&self, target_name: &str) -> Result<bool, String> {
        Ok(self.store.lock().unwrap().remove(target_name).is_some())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ActiveStorageState {
    pub stored_token: Option<StoredToken>,
    pub source: String,
    pub has_wincred: bool,
    pub has_fallback_file: bool,
    pub keyring_marker_exists: bool,
    pub force_file_env: bool,
    pub error: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WriteResult {
    pub backend_used: String,
    pub bytes_written: usize,
    pub cleared_plugin_scope: bool,
    pub warning: String,
}

pub fn atomic_write_bytes(path: &Path, payload: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    }
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data");
    let tmp_path = path.with_file_name(format!(".{fname}.{}.tmp", random_hex(6)));
    let write_res = (|| -> Result<(), String> {
        let mut f = fs::File::create(&tmp_path)
            .map_err(|e| format!("Failed to create temp file {}: {e}", tmp_path.display()))?;
        f.write_all(payload)
            .map_err(|e| format!("Failed to write temp file {}: {e}", tmp_path.display()))?;
        f.sync_all()
            .map_err(|e| format!("Failed to sync temp file {}: {e}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    let mut last_err = None;
    for delay_ms in [0u64, 25, 60, 120, 220] {
        if delay_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
        }
        match fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(e) => last_err = Some(e),
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(format!(
        "Failed to replace {}: {}",
        path.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

pub struct AntigravityTokenStore {
    pub keyring: Arc<dyn KeyringBackend>,
    pub fallback_file: PathBuf,
    pub keyring_marker: PathBuf,
    pub plugin_scope_file: PathBuf,
    pub target_name: String,
    pub username: String,
    pub force_file_override: Option<bool>,
}

impl AntigravityTokenStore {
    pub fn default_windows() -> Self {
        Self {
            keyring: Arc::new(WinCredKeyringBackend),
            fallback_file: default_fallback_token_path(),
            keyring_marker: default_keyring_marker_path(),
            plugin_scope_file: default_plugin_user_scope_path(),
            target_name: WINCRED_TARGET_NAME.to_string(),
            username: KEYRING_USER.to_string(),
            force_file_override: None,
        }
    }

    fn is_force_file_env(&self) -> bool {
        if let Some(v) = self.force_file_override {
            return v;
        }
        env::var(ENV_FORCE_FILE_TOKEN_STORAGE)
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }

    fn read_fallback_file(&self) -> Result<Option<StoredToken>, String> {
        if !self.fallback_file.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&self.fallback_file)
            .map_err(|e| format!("fallback file read error: {e}"))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let tok = StoredToken::from_json_str(trimmed)?;
        Ok(if tok.is_empty() { None } else { Some(tok) })
    }

    fn read_wincred(&self) -> Result<Option<StoredToken>, String> {
        let Some(blob) = self.keyring.read(&self.target_name)? else {
            return Ok(None);
        };
        let raw = String::from_utf8(blob).map_err(|e| format!("wincred UTF-8 decode error: {e}"))?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let tok = StoredToken::from_json_str(trimmed)?;
        Ok(if tok.is_empty() { None } else { Some(tok) })
    }

    pub fn read_active(&self) -> ActiveStorageState {
        let force_file = self.is_force_file_env();
        let marker_exists = self.keyring_marker.exists();
        let file_exists = self.fallback_file.exists();
        let mut errs: Vec<String> = Vec::new();

        let wincred_tok = if !force_file {
            match self.read_wincred() {
                Ok(t) => t,
                Err(e) => {
                    errs.push(e);
                    None
                }
            }
        } else {
            None
        };

        let file_tok = if file_exists {
            match self.read_fallback_file() {
                Ok(t) => t,
                Err(e) => {
                    errs.push(e);
                    None
                }
            }
        } else {
            None
        };

        let has_wincred = wincred_tok.as_ref().map(|t| t.has_credentials()).unwrap_or(false);
        let has_file = file_tok.as_ref().map(|t| t.has_credentials()).unwrap_or(false);
        let prefer_file = force_file || marker_exists;

        if prefer_file && has_file {
            return ActiveStorageState {
                stored_token: file_tok,
                source: "file".into(),
                has_wincred,
                has_fallback_file: file_exists,
                keyring_marker_exists: marker_exists,
                force_file_env: force_file,
                error: errs.join("; "),
            };
        }

        if !force_file {
            if has_wincred {
                return ActiveStorageState {
                    stored_token: wincred_tok,
                    source: "wincred".into(),
                    has_wincred: true,
                    has_fallback_file: file_exists,
                    keyring_marker_exists: marker_exists,
                    force_file_env: false,
                    error: errs.join("; "),
                };
            }
            if has_file {
                return ActiveStorageState {
                    stored_token: file_tok,
                    source: "file".into(),
                    has_wincred: false,
                    has_fallback_file: file_exists,
                    keyring_marker_exists: marker_exists,
                    force_file_env: false,
                    error: errs.join("; "),
                };
            }
        }

        let err_str = errs.join("; ");
        ActiveStorageState {
            stored_token: wincred_tok.or(file_tok),
            source: if err_str.is_empty() { "none" } else { "error" }.into(),
            has_wincred,
            has_fallback_file: file_exists,
            keyring_marker_exists: marker_exists,
            force_file_env: force_file,
            error: err_str,
        }
    }

    pub fn write_active(
        &self,
        stored_token: &StoredToken,
        clear_plugin_scope: bool,
    ) -> Result<WriteResult, String> {
        if !stored_token.has_credentials() {
            return Err("Refusing to write empty StoredToken without access_token or refresh_token".into());
        }
        let to_write = stored_token.with_fresh_writer_id();
        let payload = to_write.to_compact_json_bytes()?;
        let force_file = self.is_force_file_env();
        let marker_exists = self.keyring_marker.exists();
        let use_file_only = force_file || marker_exists || payload.len() > WINCRED_MAX_BLOB_BYTES;

        let mut warning = String::new();
        let backend_used: String;

        if !use_file_only {
            match self.keyring.write(&self.target_name, &self.username, &payload) {
                Ok(()) => {
                    if self.fallback_file.exists() {
                        atomic_write_bytes(&self.fallback_file, &payload)?;
                        backend_used = "wincred+file".into();
                    } else {
                        backend_used = "wincred".into();
                    }
                }
                Err(e) => {
                    warning = format!(
                        "WinCred write failed ({e}); fell back to {}",
                        self.fallback_file.display()
                    );
                    atomic_write_bytes(&self.fallback_file, &payload)?;
                    backend_used = "file".into();
                }
            }
        } else {
            if payload.len() > WINCRED_MAX_BLOB_BYTES {
                warning = format!(
                    "StoredToken JSON ({}B) exceeded WinCred {WINCRED_MAX_BLOB_BYTES}B cap; wrote fallback file",
                    payload.len()
                );
            }
            atomic_write_bytes(&self.fallback_file, &payload)?;
            let _ = self.keyring.delete(&self.target_name);
            backend_used = "file".into();
        }

        let cleared_scope = if clear_plugin_scope {
            self.clear_plugin_user_scope()
        } else {
            false
        };

        Ok(WriteResult {
            backend_used,
            bytes_written: payload.len(),
            cleared_plugin_scope: cleared_scope,
            warning,
        })
    }

    pub fn clear_active(&self, clear_plugin_scope: bool) -> bool {
        let mut removed = self.keyring.delete(&self.target_name).unwrap_or(false);
        if self.fallback_file.exists() && fs::remove_file(&self.fallback_file).is_ok() {
            removed = true;
        }
        if clear_plugin_scope {
            self.clear_plugin_user_scope();
        }
        removed
    }

    pub fn clear_plugin_user_scope(&self) -> bool {
        if self.plugin_scope_file.exists() {
            fs::remove_file(&self.plugin_scope_file).is_ok()
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::OAuthToken;

    #[test]
    fn composite_storage_primary_sync_overflow_and_scope() {
        let tmp = env::temp_dir().join(format!("agy_sm_store_test_{}", random_hex(6)));
        fs::create_dir_all(&tmp).unwrap();
        let mem = Arc::new(MemoryKeyringBackend::default());
        let fb = tmp.join(".gemini").join("jetski-standalone-oauth-token");
        let marker = tmp.join(".gemini").join("cache").join("marker");
        let scope = tmp.join("appdata").join("antigravity").join("credential-user-scope");
        fs::create_dir_all(scope.parent().unwrap()).unwrap();
        fs::write(&scope, "old-scope").unwrap();

        let store = AntigravityTokenStore {
            keyring: mem.clone(),
            fallback_file: fb.clone(),
            keyring_marker: marker,
            plugin_scope_file: scope.clone(),
            target_name: WINCRED_TARGET_NAME.into(),
            username: KEYRING_USER.into(),
            force_file_override: Some(false),
        };

        let st = StoredToken {
            token: Some(OAuthToken {
                access_token: "at1".into(),
                token_type: "Bearer".into(),
                refresh_token: "rt1".into(),
                expiry: "2030-01-01T00:00:00Z".into(),
                expires_in: 3600,
            }),
            auth_method: "consumer".into(),
            id_token_email: "one@gmail.com".into(),
            ..Default::default()
        };

        let r1 = store.write_active(&st, true).unwrap();
        assert_eq!(r1.backend_used, "wincred");
        assert!(r1.cleared_plugin_scope);
        assert!(!scope.exists());
        assert_eq!(store.read_active().source, "wincred");

        // Pre-existing fallback file stays synced
        fs::create_dir_all(fb.parent().unwrap()).unwrap();
        fs::write(&fb, "{}").unwrap();
        let r2 = store.write_active(&st, false).unwrap();
        assert_eq!(r2.backend_used, "wincred+file");

        // Overflow > 2560B falls back to file and clears keyring
        let big = StoredToken {
            token: Some(OAuthToken {
                access_token: "A".repeat(2700),
                refresh_token: "rt_big".into(),
                ..Default::default()
            }),
            auth_method: "consumer".into(),
            id_token_email: "big@gmail.com".into(),
            ..Default::default()
        };
        let r3 = store.write_active(&big, false).unwrap();
        assert_eq!(r3.backend_used, "file");
        assert!(mem.read(WINCRED_TARGET_NAME).unwrap().is_none());
        assert_eq!(store.read_active().source, "file");

        // When keyring_marker exists alongside a stale WinCred entry and a newer fallback file,
        // read_active must prefer the fallback file (matching write_active).
        let stale_wincred = StoredToken {
            token: Some(OAuthToken {
                access_token: "stale_at".into(),
                refresh_token: "stale_rt".into(),
                ..Default::default()
            }),
            id_token_email: "stale@gmail.com".into(),
            ..Default::default()
        };
        mem.write(
            WINCRED_TARGET_NAME,
            KEYRING_USER,
            &stale_wincred.to_compact_json_bytes().unwrap(),
        )
        .unwrap();
        fs::create_dir_all(store.keyring_marker.parent().unwrap()).unwrap();
        fs::write(&store.keyring_marker, "1").unwrap();
        let active_marked = store.read_active();
        assert_eq!(active_marked.source, "file");
        assert_eq!(active_marked.stored_token.unwrap().id_token_email, "big@gmail.com");

        let _ = fs::remove_dir_all(&tmp);
    }
}
