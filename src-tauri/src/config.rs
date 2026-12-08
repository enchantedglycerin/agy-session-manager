//! Application configuration, storage paths, and OAuth/API client settings.

use std::env;
use std::path::PathBuf;

pub const APP_TARGET_VERSION: &str = "2.36.0";

pub const KEYRING_USER: &str = "antigravity";
pub const WINCRED_TARGET_NAME: &str = "gemini:antigravity";
pub const WINCRED_MAX_BLOB_BYTES: usize = 2560;

pub const ENV_FORCE_FILE_TOKEN_STORAGE: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
pub const OAUTH_CALLBACK_PATH: &str = "/auth/callback";

pub const GOOGLE_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";

const DEFAULT_CLOUDCODE_USER_AGENT: &str =
    "antigravity/2.36.0/hub (os_type=WINDOWS; arch=amd64; aidev_client; cl=1031268331; auth_method=oauth2; datacollection_opt_in=false)";

#[derive(Clone, Debug)]
pub struct OAuthClientConfig {
    pub mode: &'static str,
    pub authorize_url: &'static str,
    pub token_url: &'static str,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: &'static [&'static str],
    pub default_prompt: Option<&'static str>,
}

const PERSONAL_SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/cloud-platform",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/cclog",
    "https://www.googleapis.com/auth/experimentsandconfigs",
    "https://www.googleapis.com/auth/aicode",
];

const BUSINESS_SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/cloud-platform",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/cclog",
    "https://www.googleapis.com/auth/experimentsandconfigs",
];

const WIF_SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/cloud-platform",
    "openid",
    "email",
    "profile",
    "offline_access",
];

fn resolve_setting(env_key: &str, compile_time: Option<&'static str>) -> String {
    if let Ok(v) = env::var(env_key) {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    compile_time
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
        .to_string()
}

pub fn cloudcode_user_agent() -> String {
    let custom = resolve_setting("AGY_USER_AGENT", option_env!("AGY_USER_AGENT"));
    if custom.is_empty() {
        DEFAULT_CLOUDCODE_USER_AGENT.to_string()
    } else {
        custom
    }
}

pub fn auth_method_for_mode(mode: &str) -> &'static str {
    match mode {
        "business" | "wif" => "gcp",
        _ => "consumer",
    }
}

pub fn oauth_client_for_mode(mode: &str) -> Result<OAuthClientConfig, String> {
    match mode {
        "personal" => {
            let client_id = resolve_setting(
                "AGY_OAUTH_PERSONAL_CLIENT_ID",
                option_env!("AGY_OAUTH_PERSONAL_CLIENT_ID"),
            );
            let client_secret = resolve_setting(
                "AGY_OAUTH_PERSONAL_CLIENT_SECRET",
                option_env!("AGY_OAUTH_PERSONAL_CLIENT_SECRET"),
            );
            if client_id.is_empty() || client_secret.is_empty() {
                return Err(
                    "Personal OAuth client is not configured. Set AGY_OAUTH_PERSONAL_CLIENT_ID and AGY_OAUTH_PERSONAL_CLIENT_SECRET (see .env.example)."
                        .to_string(),
                );
            }
            Ok(OAuthClientConfig {
                mode: "personal",
                authorize_url: "https://accounts.google.com/o/oauth2/v2/auth",
                token_url: "https://oauth2.googleapis.com/token",
                client_id,
                client_secret,
                scopes: PERSONAL_SCOPES,
                default_prompt: Some("select_account consent"),
            })
        }
        "business" => {
            let client_id = resolve_setting(
                "AGY_OAUTH_BUSINESS_CLIENT_ID",
                option_env!("AGY_OAUTH_BUSINESS_CLIENT_ID"),
            );
            let client_secret = resolve_setting(
                "AGY_OAUTH_BUSINESS_CLIENT_SECRET",
                option_env!("AGY_OAUTH_BUSINESS_CLIENT_SECRET"),
            );
            if client_id.is_empty() || client_secret.is_empty() {
                return Err(
                    "Business OAuth client is not configured. Set AGY_OAUTH_BUSINESS_CLIENT_ID and AGY_OAUTH_BUSINESS_CLIENT_SECRET (see .env.example)."
                        .to_string(),
                );
            }
            Ok(OAuthClientConfig {
                mode: "business",
                authorize_url: "https://accounts.google.com/o/oauth2/v2/auth",
                token_url: "https://oauth2.googleapis.com/token",
                client_id,
                client_secret,
                scopes: BUSINESS_SCOPES,
                default_prompt: Some("select_account consent"),
            })
        }
        "wif" => {
            let client_id = resolve_setting(
                "AGY_OAUTH_WIF_CLIENT_ID",
                option_env!("AGY_OAUTH_WIF_CLIENT_ID"),
            );
            if client_id.is_empty() {
                return Err(
                    "Workforce (WIF) OAuth client is not configured. Set AGY_OAUTH_WIF_CLIENT_ID (see .env.example)."
                        .to_string(),
                );
            }
            Ok(OAuthClientConfig {
                mode: "wif",
                authorize_url: "https://auth.cloud.google/authorize",
                token_url: "https://auth.cloud.google/token",
                client_id,
                client_secret: String::new(),
                scopes: WIF_SCOPES,
                default_prompt: None,
            })
        }
        other => Err(format!("Unsupported auth mode '{other}'")),
    }
}

pub fn cloudcode_endpoints_for_mode(mode: &str) -> &'static [&'static str] {
    match mode {
        "business" | "wif" => &[
            "https://cloudcode-pa.googleapis.com",
            "https://daily-cloudcode-pa.googleapis.com",
        ],
        _ => &[
            "https://daily-cloudcode-pa.googleapis.com",
            "https://cloudcode-pa.googleapis.com",
        ],
    }
}

pub fn cloudcode_client_metadata() -> serde_json::Value {
    serde_json::json!({
        "ideType": "ANTIGRAVITY",
        "ideVersion": APP_TARGET_VERSION,
        "pluginVersion": APP_TARGET_VERSION,
        "platform": "WINDOWS_AMD64",
        "pluginType": "GEMINI",
        "ideName": "antigravity"
    })
}

pub fn default_home_dir() -> PathBuf {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_appdata_roaming() -> PathBuf {
    env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| default_home_dir().join("AppData").join("Roaming"))
}

pub fn default_appdata_local() -> PathBuf {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| default_home_dir().join("AppData").join("Local"))
}

pub fn default_vault_dir() -> PathBuf {
    if let Some(ov) = env::var_os("AGY_SESSION_MANAGER_DIR") {
        if !ov.is_empty() {
            return PathBuf::from(ov);
        }
    }
    default_appdata_local().join("agy-session-manager")
}

pub fn default_fallback_token_path() -> PathBuf {
    default_home_dir()
        .join(".gemini")
        .join("jetski-standalone-oauth-token")
}

pub fn default_keyring_marker_path() -> PathBuf {
    default_home_dir()
        .join(".gemini")
        .join("cache")
        .join("antigravity-keyring-unavailable")
}

pub fn default_plugin_user_scope_path() -> PathBuf {
    default_appdata_roaming()
        .join("antigravity")
        .join("credential-user-scope")
}

pub fn antigravity_exe_candidates() -> Vec<PathBuf> {
    let local = default_appdata_local();
    vec![
        local.join("Programs").join("antigravity").join("Antigravity.exe"),
        local.join("Programs").join("Antigravity").join("Antigravity.exe"),
        PathBuf::from(r"C:\Program Files\Antigravity\Antigravity.exe"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_method_and_unconfigured_oauth_error() {
        assert_eq!(auth_method_for_mode("personal"), "consumer");
        assert_eq!(auth_method_for_mode("business"), "gcp");
        assert_eq!(auth_method_for_mode("wif"), "gcp");
        if env::var("AGY_OAUTH_PERSONAL_CLIENT_ID").is_err()
            && option_env!("AGY_OAUTH_PERSONAL_CLIENT_ID").is_none()
        {
            let err = oauth_client_for_mode("personal").unwrap_err();
            assert!(err.contains("AGY_OAUTH_PERSONAL_CLIENT_ID"));
        } else {
            let cfg = oauth_client_for_mode("personal").unwrap();
            assert!(!cfg.client_id.is_empty());
            assert!(!cfg.client_secret.is_empty());
        }
    }
}
