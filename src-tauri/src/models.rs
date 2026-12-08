//! Data models for Antigravity OAuth sessions, quota snapshots, and the local DPAPI vault.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn utc_now_iso() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn epoch_to_rfc3339(epoch_secs: i64) -> String {
    DateTime::<Utc>::from_timestamp(epoch_secs, 0)
        .unwrap_or_else(Utc::now)
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

pub fn parse_rfc3339(ts: &str) -> Option<DateTime<Utc>> {
    let s = ts.trim();
    if s.is_empty() || s.starts_with("0001-01-01") {
        return None;
    }
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

pub fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn extract_email_from_jwt(id_token: &str) -> Option<String> {
    let mut parts = id_token.split('.');
    let _hdr = parts.next()?;
    let payload_b64 = parts.next()?;
    let raw = URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .ok()?;
    let val: Value = serde_json::from_slice(&raw).ok()?;
    let email = val.get("email")?.as_str()?.trim();
    if email.contains('@') {
        Some(email.to_string())
    } else {
        None
    }
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

fn default_bearer() -> String {
    "Bearer".to_string()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct OAuthToken {
    #[serde(default)]
    pub access_token: String,
    #[serde(default = "default_bearer", skip_serializing_if = "String::is_empty")]
    pub token_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub expiry: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub expires_in: i64,
}

impl OAuthToken {
    pub fn seconds_until_expiry(&self) -> Option<i64> {
        let dt = parse_rfc3339(&self.expiry)?;
        Some((dt - Utc::now()).num_seconds())
    }

    pub fn is_expired(&self, skew_seconds: i64) -> bool {
        match self.seconds_until_expiry() {
            Some(rem) => rem <= skew_seconds,
            None => self.access_token.is_empty(),
        }
    }
}

/// Serialized Antigravity OAuth session payload.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct StoredToken {
    #[serde(default)]
    pub token: Option<OAuthToken>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_method: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id_token_email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wif_provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub saved_wif_provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_tier: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tier_display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub writer_id: String,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub aicode_scope_sign_out_attempted_at: i64,
}

impl StoredToken {
    pub fn has_credentials(&self) -> bool {
        match &self.token {
            Some(t) => !t.access_token.is_empty() || !t.refresh_token.is_empty(),
            None => false,
        }
    }

    pub fn is_empty(&self) -> bool {
        !self.has_credentials()
            && self.auth_method.is_empty()
            && self.id_token_email.is_empty()
            && self.wif_provider.is_empty()
            && self.saved_wif_provider.is_empty()
            && self.project_id.is_empty()
            && self.region.is_empty()
            && self.user_tier.is_empty()
            && self.tier_display_name.is_empty()
            && self.writer_id.is_empty()
            && self.aicode_scope_sign_out_attempted_at == 0
    }

    pub fn infer_mode(&self) -> String {
        if !self.wif_provider.is_empty() || !self.saved_wif_provider.is_empty() {
            "wif".to_string()
        } else if self.auth_method.eq_ignore_ascii_case("gcp") {
            "business".to_string()
        } else {
            "personal".to_string()
        }
    }

    pub fn with_fresh_writer_id(&self) -> Self {
        let mut copy = self.clone();
        copy.writer_id = random_hex(16);
        copy
    }

    pub fn to_compact_json_bytes(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(self).map_err(|e| format!("Failed to serialize StoredToken: {e}"))
    }

    /// Parses either a StoredToken JSON object or a legacy bare OAuth token JSON object.
    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let val: Value =
            serde_json::from_str(raw).map_err(|e| format!("Invalid StoredToken JSON: {e}"))?;
        let obj = val
            .as_object()
            .ok_or_else(|| "StoredToken JSON must be an object".to_string())?;

        const STORED_KEYS: &[&str] = &[
            "token",
            "auth_method",
            "id_token_email",
            "wif_provider",
            "saved_wif_provider",
            "project_id",
            "region",
            "user_tier",
            "tier_display_name",
            "writer_id",
            "aicode_scope_sign_out_attempted_at",
        ];

        if STORED_KEYS.iter().any(|k| obj.contains_key(*k)) {
            let mut st: StoredToken = serde_json::from_value(val)
                .map_err(|e| format!("Failed to decode StoredToken: {e}"))?;
            if st.saved_wif_provider.is_empty() && !st.wif_provider.is_empty() {
                st.saved_wif_provider = st.wif_provider.clone();
            }
            return Ok(st);
        }

        if obj.contains_key("access_token") || obj.contains_key("refresh_token") {
            let tok: OAuthToken = serde_json::from_value(val.clone())
                .map_err(|e| format!("Failed to decode legacy oauth2.Token: {e}"))?;
            let id_email = obj
                .get("id_token")
                .and_then(|v| v.as_str())
                .and_then(extract_email_from_jwt)
                .unwrap_or_default();
            return Ok(StoredToken {
                token: Some(tok),
                id_token_email: id_email,
                ..Default::default()
            });
        }

        Ok(StoredToken::default())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct QuotaBucket {
    #[serde(default)]
    pub bucket_id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub remaining_fraction: Option<f64>,
    #[serde(default)]
    pub remaining_amount: Option<i64>,
    #[serde(default)]
    pub reset_time: String,
    #[serde(default)]
    pub window: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub group_name: String,
}

impl QuotaBucket {
    pub fn remaining_percent(&self) -> Option<f64> {
        self.remaining_fraction
            .map(|f| (f * 100.0).clamp(0.0, 100.0))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct QuotaSnapshot {
    #[serde(default)]
    pub checked_at: String,
    #[serde(default)]
    pub tier_id: String,
    #[serde(default)]
    pub tier_name: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub g1_tier: String,
    #[serde(default)]
    pub buckets: Vec<QuotaBucket>,
    #[serde(default)]
    pub error: String,
}

impl QuotaSnapshot {
    pub fn min_remaining_percent(&self) -> Option<f64> {
        self.buckets
            .iter()
            .filter(|b| !b.disabled)
            .filter_map(|b| b.remaining_percent())
            .reduce(f64::min)
    }

    /// Remaining percent for the Gemini weekly bucket (longest-horizon tiebreaker for Best Quota).
    pub fn gemini_weekly_percent(&self) -> Option<f64> {
        self.buckets
            .iter()
            .filter(|b| !b.disabled)
            .find(|b| {
                let hay = format!(
                    "{} {} {} {}",
                    b.group_name, b.display_name, b.bucket_id, b.window
                )
                .to_lowercase();
                hay.contains("gemini") && hay.contains("week")
            })
            .and_then(|b| b.remaining_percent())
    }

    pub fn avg_remaining_percent(&self) -> Option<f64> {
        let vals: Vec<f64> = self
            .buckets
            .iter()
            .filter(|b| !b.disabled)
            .filter_map(|b| b.remaining_percent())
            .collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>() / vals.len() as f64)
        }
    }

    /// Composite ranking score: (min_pct, gemini_weekly_pct, avg_pct) for deterministic Best Quota selection.
    pub fn rank_score(&self) -> (f64, f64, f64) {
        let min_p = self.min_remaining_percent().unwrap_or(-1.0);
        let wk_p = self.gemini_weekly_percent().unwrap_or(min_p);
        let avg_p = self.avg_remaining_percent().unwrap_or(min_p);
        (min_p, wk_p, avg_p)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccountRecord {
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub stored_token: StoredToken,
    #[serde(default = "utc_now_iso")]
    pub created_at: String,
    #[serde(default = "utc_now_iso")]
    pub updated_at: String,
    #[serde(default)]
    pub last_switched_at: String,
    #[serde(default)]
    pub quota: Option<QuotaSnapshot>,
    #[serde(default)]
    pub notes: String,
}

impl AccountRecord {
    pub fn matches_stored_token(&self, other: &StoredToken) -> bool {
        if !other.has_credentials() {
            return false;
        }
        if let (Some(mine), Some(theirs)) = (&self.stored_token.token, &other.token) {
            if !mine.refresh_token.is_empty()
                && !theirs.refresh_token.is_empty()
                && mine.refresh_token == theirs.refresh_token
            {
                return true;
            }
            if !mine.access_token.is_empty()
                && !theirs.access_token.is_empty()
                && mine.access_token == theirs.access_token
            {
                return true;
            }
        }
        if !self.email.is_empty()
            && !other.id_token_email.is_empty()
            && self.email.eq_ignore_ascii_case(&other.id_token_email)
            && self.mode == other.infer_mode()
        {
            return true;
        }
        false
    }
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct VaultSettings {
    #[serde(default = "default_true")]
    pub clear_plugin_scope: bool,
    #[serde(default = "default_true")]
    pub auto_backup_on_switch: bool,
    #[serde(default)]
    pub restart_on_switch: bool,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
}

impl Default for VaultSettings {
    fn default() -> Self {
        Self {
            clear_plugin_scope: true,
            auto_backup_on_switch: true,
            restart_on_switch: false,
            minimize_to_tray: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VaultData {
    #[serde(default = "default_vault_version")]
    pub version: u32,
    #[serde(default = "utc_now_iso")]
    pub updated_at: String,
    #[serde(default)]
    pub settings: VaultSettings,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
}

fn default_vault_version() -> u32 {
    1
}

impl Default for VaultData {
    fn default() -> Self {
        Self {
            version: 1,
            updated_at: utc_now_iso(),
            settings: VaultSettings::default(),
            accounts: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_token_go_json_roundtrip_and_omitempty() {
        let st = StoredToken {
            token: Some(OAuthToken {
                access_token: "ya29.test".into(),
                token_type: "Bearer".into(),
                refresh_token: "1//rt".into(),
                expiry: "2026-12-07T00:00:00.123456789Z".into(),
                expires_in: 3600,
            }),
            auth_method: "consumer".into(),
            id_token_email: "dev@gmail.com".into(),
            project_id: "proj-1".into(),
            user_tier: "g1-pro-tier".into(),
            tier_display_name: "Google AI Pro".into(),
            ..Default::default()
        };
        let bytes = st.to_compact_json_bytes().unwrap();
        let json_str = String::from_utf8(bytes).unwrap();
        assert!(!json_str.contains("wif_provider"));
        assert!(!json_str.contains("region"));
        let decoded = StoredToken::from_json_str(&json_str).unwrap();
        assert_eq!(decoded.id_token_email, "dev@gmail.com");
        assert!(parse_rfc3339(&decoded.token.as_ref().unwrap().expiry).is_some());
    }

    #[test]
    fn legacy_bare_token_and_jwt_email_parse() {
        let hdr = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
        let pay = URL_SAFE_NO_PAD.encode(br#"{"email":"legacy@gmail.com"}"#);
        let jwt = format!("{hdr}.{pay}.");
        let raw = serde_json::json!({
            "access_token": "ya29.leg",
            "refresh_token": "1//leg",
            "id_token": jwt
        })
        .to_string();
        let st = StoredToken::from_json_str(&raw).unwrap();
        assert_eq!(st.id_token_email, "legacy@gmail.com");
        assert_eq!(st.token.unwrap().refresh_token, "1//leg");
    }
}
