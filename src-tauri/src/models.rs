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
            .filter(|f| f.is_finite())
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
}

/// Subscription plan hierarchy used for honest cross-account quota comparison.
/// Relative capacities are normalized to Google AI Pro = 1.0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PlanTier {
    Unknown,
    Free,
    Edu,
    Plus,
    ProTrial,
    Pro,
    Enterprise,
    Ultra5x,
    Ultra20x,
}

impl PlanTier {
    pub fn classify(tier_id: &str, tier_name: &str, g1_tier: &str) -> Self {
        let id = tier_id.trim().to_lowercase();
        let name = tier_name.trim().to_lowercase();
        let g1 = g1_tier.trim().to_lowercase();
        let hay = format!("{id} {name} {g1}");
        let tokens: Vec<&str> = hay
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            return Self::Unknown;
        }
        let has = |word: &str| tokens.iter().any(|&t| t == word);
        let name_tokens: Vec<&str> = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();
        let name_has = |word: &str| name_tokens.iter().any(|&t| t == word);

        if has("ultra") && (has("lite") || has("light") || has("5x")) {
            return Self::Ultra5x;
        }
        if has("ultra") {
            return Self::Ultra20x;
        }
        if has("enterprise") || has("googler") {
            return Self::Enterprise;
        }
        if has("trial") && (has("pro") || has("business")) {
            return Self::ProTrial;
        }
        if (has("edu") && has("pro"))
            || has("pro")
            || hay.contains("gcp-ge-plus")
            || hay.contains("workspace-business")
            || hay.contains("ge-business")
            || hay.contains("standard-tier")
            || hay.contains("gdp-premium")
            || name_has("business")
        {
            return Self::Pro;
        }
        if has("plus") {
            return Self::Plus;
        }
        if has("edu") || has("education") || has("student") {
            return Self::Edu;
        }
        if has("free") || has("legacy") || has("unlicensed") {
            return Self::Free;
        }
        Self::Unknown
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Ultra20x => "Ultra 20x",
            Self::Ultra5x => "Ultra 5x",
            Self::Enterprise => "Enterprise",
            Self::Pro => "Pro",
            Self::ProTrial => "Pro Trial",
            Self::Plus => "Plus",
            Self::Edu => "Edu",
            Self::Free => "Free",
            Self::Unknown => "",
        }
    }

    pub fn capacity_weight(self) -> f64 {
        match self {
            Self::Ultra20x => 20.0,
            Self::Ultra5x => 5.0,
            Self::Enterprise => 1.5,
            Self::Pro => 1.0,
            Self::ProTrial => 0.5,
            Self::Plus | Self::Edu | Self::Free | Self::Unknown => 0.25,
        }
    }

    pub fn rank_order(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Free => 1,
            Self::Edu => 2,
            Self::Plus => 3,
            Self::ProTrial => 4,
            Self::Pro => 5,
            Self::Enterprise => 6,
            Self::Ultra5x => 7,
            Self::Ultra20x => 8,
        }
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
    pub fn plan_tier(&self) -> PlanTier {
        let tid = self
            .quota
            .as_ref()
            .map(|q| q.tier_id.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(self.stored_token.user_tier.as_str());
        let tname = self
            .quota
            .as_ref()
            .map(|q| q.tier_name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(self.stored_token.tier_display_name.as_str());
        let g1 = self
            .quota
            .as_ref()
            .map(|q| q.g1_tier.as_str())
            .unwrap_or_default();
        PlanTier::classify(tid, tname, g1)
    }

    /// Plan-aware ranking tuple:
    /// (usable: 1 if >0.5% else 0 else -1 if no snapshot, eff_min, eff_weekly, eff_avg, tier_rank).
    pub fn effective_rank_score(&self) -> (i8, f64, f64, f64, u8) {
        let tier = self.plan_tier();
        let Some(q) = self.quota.as_ref() else {
            return (-1, -1.0, -1.0, -1.0, tier.rank_order());
        };
        let Some(min_p) = q.min_remaining_percent() else {
            return (-1, -1.0, -1.0, -1.0, tier.rank_order());
        };
        let wk_p = q.gemini_weekly_percent().unwrap_or(min_p);
        let avg_p = q.avg_remaining_percent().unwrap_or(min_p);
        let usable = if min_p > 0.5 { 1 } else { 0 };
        let w = tier.capacity_weight();
        (usable, w * min_p, w * wk_p, w * avg_p, tier.rank_order())
    }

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

    #[test]
    fn plan_tier_classification_and_cross_tier_ranking() {
        assert_eq!(PlanTier::classify("free-tier", "Free", ""), PlanTier::Free);
        assert_eq!(PlanTier::classify("gcp-ge-edu-tier", "Education", ""), PlanTier::Edu);
        assert_eq!(PlanTier::classify("g1-plus-tier", "Google AI Plus", ""), PlanTier::Plus);
        assert_eq!(PlanTier::classify("g1-pro-tier", "Google AI Pro (Trial)", ""), PlanTier::ProTrial);
        assert_eq!(PlanTier::classify("g1-pro-tier", "Google AI Pro", ""), PlanTier::Pro);
        assert_eq!(PlanTier::classify("gcp-ge-edu-pro-tier", "Edu Pro", ""), PlanTier::Pro);
        assert_eq!(PlanTier::classify("g1-ultra-lite-tier", "Google AI Ultra 5x", ""), PlanTier::Ultra5x);
        assert_eq!(PlanTier::classify("g1-ultra-tier", "Google AI Ultra", ""), PlanTier::Ultra20x);
        assert_eq!(PlanTier::classify("ws-ai-ultra-business-tier", "", ""), PlanTier::Ultra20x);

        let make_acc = |tier_id: &str, tier_name: &str, frac: f64| AccountRecord {
            stored_token: StoredToken {
                user_tier: tier_id.into(),
                tier_display_name: tier_name.into(),
                ..Default::default()
            },
            quota: Some(QuotaSnapshot {
                tier_id: tier_id.into(),
                tier_name: tier_name.into(),
                buckets: vec![QuotaBucket {
                    bucket_id: "gemini-5h".into(),
                    group_name: "Gemini".into(),
                    display_name: "5h Limit".into(),
                    remaining_fraction: Some(frac),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        };

        let ultra20_half = make_acc("g1-ultra-tier", "Google AI Ultra", 0.50);
        let ultra5_full = make_acc("g1-ultra-lite-tier", "Google AI Ultra 5x", 1.00);
        let pro_full = make_acc("g1-pro-tier", "Google AI Pro", 1.00);
        let pro_half = make_acc("g1-pro-tier", "Google AI Pro", 0.50);
        let plus_full = make_acc("g1-plus-tier", "Google AI Plus", 1.00);
        let free_full = make_acc("free-tier", "Free", 1.00);
        let ultra20_empty = make_acc("g1-ultra-tier", "Google AI Ultra", 0.00);

        // Ultra 20x at 50% (10x Pro) beats Ultra 5x at 100% (5x Pro) and Pro at 100%
        assert!(ultra20_half.effective_rank_score() > ultra5_full.effective_rank_score());
        assert!(ultra5_full.effective_rank_score() > pro_full.effective_rank_score());
        // Pro at 50% beats Free/Plus at 100%
        assert!(pro_half.effective_rank_score() > plus_full.effective_rank_score());
        assert!(plus_full.effective_rank_score() > free_full.effective_rank_score());
        // A non-depleted Free account beats a depleted (0%) Ultra account right now
        assert!(free_full.effective_rank_score() > ultra20_empty.effective_rank_score());

        // Word-boundary check: reject substring false positives
        assert_eq!(PlanTier::classify("scheduled-tier", "Reduced", ""), PlanTier::Unknown);
        assert_eq!(PlanTier::classify("custom", "My Project", ""), PlanTier::Unknown);
        assert_eq!(PlanTier::classify("profile-v1", "User Profile", ""), PlanTier::Unknown);
        assert_eq!(PlanTier::classify("freedom-tier", "", ""), PlanTier::Unknown);

        // Non-finite remaining_fraction must return None instead of NaN
        let nan_bucket = QuotaBucket {
            remaining_fraction: Some(f64::NAN),
            ..Default::default()
        };
        assert_eq!(nan_bucket.remaining_percent(), None);
        let inf_bucket = QuotaBucket {
            remaining_fraction: Some(f64::INFINITY),
            ..Default::default()
        };
        assert_eq!(inf_bucket.remaining_percent(), None);
    }
}
