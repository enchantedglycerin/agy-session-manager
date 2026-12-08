//! Google UserInfo and CloudCode quota summary client (tier, project ID, and 5h/Weekly limits).

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{json, Value};

use crate::config::{
    cloudcode_client_metadata, cloudcode_endpoints_for_mode, cloudcode_user_agent,
    GOOGLE_USERINFO_URL,
};
use crate::models::{utc_now_iso, QuotaBucket, QuotaSnapshot};

#[derive(Clone, Debug, Default)]
pub struct UserProfile {
    pub email: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct CodeAssistInfo {
    pub tier_id: String,
    pub tier_name: String,
    pub project_id: String,
    pub g1_tier: String,
    pub endpoint_used: String,
}

pub async fn fetch_google_userinfo(
    http: &reqwest::Client,
    access_token: &str,
) -> Result<UserProfile, String> {
    let resp = http
        .get(GOOGLE_USERINFO_URL)
        .bearer_auth(access_token)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| format!("UserInfo request failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("UserInfo read failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("UserInfo HTTP {}", status.as_u16()));
    }
    let val: Value = serde_json::from_str(&text).map_err(|e| format!("UserInfo JSON error: {e}"))?;
    Ok(UserProfile {
        email: val
            .get("email")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        name: val
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

async fn cloudcode_post(
    http: &reqwest::Client,
    endpoint: &str,
    method: &str,
    access_token: &str,
    payload: &Value,
) -> (u16, Value) {
    let url = format!("{}/v1internal:{method}", endpoint.trim_end_matches('/'));
    let res = http
        .post(&url)
        .bearer_auth(access_token)
        .header("User-Agent", cloudcode_user_agent())
        .json(payload)
        .timeout(Duration::from_secs(15))
        .send()
        .await;

    match res {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let parsed = if text.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }))
            };
            (code, parsed)
        }
        Err(e) => (0, json!({ "transport_error": e.to_string() })),
    }
}

pub fn parse_load_code_assist_response(resp: &Value, endpoint_used: &str) -> CodeAssistInfo {
    let paid = resp.get("paidTier").and_then(|v| v.as_object());
    let curr = resp.get("currentTier").and_then(|v| v.as_object());
    let chosen = paid
        .filter(|m| {
            m.get("id")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false)
        })
        .or(curr);

    let tier_id = chosen
        .and_then(|m| m.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let tier_name = chosen
        .and_then(|m| m.get("name"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&tier_id)
        .to_string();
    let project_id = resp
        .get("cloudaicompanionProject")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let g1_tier = resp
        .get("g1Tier")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    CodeAssistInfo {
        tier_id,
        tier_name,
        project_id,
        g1_tier,
        endpoint_used: endpoint_used.to_string(),
    }
}

fn normalize_summary_label(disp: &str, window: &str) -> String {
    let low = disp.trim().to_lowercase();
    if low == "five hour limit remaining"
        || low == "five-hour limit remaining"
        || low == "5 hour limit remaining"
        || low == "5-hour limit remaining"
        || low == "5h limit remaining"
    {
        return "5h Limit".to_string();
    }
    if low == "weekly limit remaining" {
        return "Weekly Limit".to_string();
    }
    if !window.is_empty() && !low.contains(&window.to_lowercase()) {
        format!("{} ({})", disp.trim(), window.trim())
    } else {
        disp.trim().to_string()
    }
}

fn family_priority(b: &QuotaBucket) -> u8 {
    let hay = format!(
        "{} {} {}",
        b.group_name.to_lowercase(),
        b.display_name.to_lowercase(),
        b.bucket_id.to_lowercase()
    );
    if hay.contains("gemini") {
        0
    } else if hay.contains("claude")
        || hay.contains("gpt")
        || hay.contains("3p")
        || hay.contains("openai")
    {
        1
    } else {
        2
    }
}

fn window_priority(b: &QuotaBucket) -> u8 {
    let w = b.window.to_lowercase();
    let d = b.display_name.to_lowercase();
    let id = b.bucket_id.to_lowercase();
    if w.contains("5h")
        || w.contains("5-hour")
        || w.contains("5 hour")
        || d.contains("5h")
        || d.contains("5-hour")
        || d.contains("5 hour")
        || id.ends_with("-5h")
    {
        0
    } else if w.contains("week") || d.contains("week") || id.ends_with("-weekly") {
        2
    } else {
        1
    }
}

pub fn parse_quota_summary_response(resp: &Value) -> Vec<QuotaBucket> {
    let mut out = Vec::new();
    let mut seen: HashSet<(String, String, String, String)> = HashSet::new();

    let mut push_bucket = |b: &Value, group_name: &str| {
        let Some(obj) = b.as_object() else { return };
        let bid = obj
            .get("bucketId")
            .or_else(|| obj.get("bucket_id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let disp = obj
            .get("displayName")
            .or_else(|| obj.get("display_name"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(if bid.is_empty() { "Quota" } else { bid });
        let window = obj
            .get("window")
            .or_else(|| obj.get("refreshWindowLabel"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let key = (
            group_name.to_string(),
            bid.to_string(),
            disp.to_string(),
            window.clone(),
        );
        if !seen.insert(key) {
            return;
        }
        let mut reset_time = obj
            .get("resetTime")
            .or_else(|| obj.get("reset_time"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let description = obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .trim();
        let mut rf = obj
            .get("remainingFraction")
            .or_else(|| obj.get("remaining_fraction"))
            .and_then(|v| v.as_f64());
        let ra = obj
            .get("remainingAmount")
            .or_else(|| obj.get("remaining_amount"))
            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));

        // Depleted buckets may omit zero-valued remainingFraction while still returning resetTime.
        if rf.is_none() && ra.is_none() && !reset_time.is_empty() {
            rf = Some(0.0);
        }
        // Hide rolling placeholder resetTime when an untouched bucket is at 100% with no description.
        if rf.map(|f| f >= 0.9999).unwrap_or(false) && description.is_empty() {
            reset_time.clear();
        }
        let disabled = obj.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false);

        let clean_group = if group_name.eq_ignore_ascii_case("Claude and GPT models") {
            "Claude & GPT".to_string()
        } else if group_name.eq_ignore_ascii_case("Gemini Models") {
            "Gemini".to_string()
        } else {
            group_name.trim().to_string()
        };

        out.push(QuotaBucket {
            bucket_id: if bid.is_empty() {
                disp.to_string()
            } else {
                bid.to_string()
            },
            display_name: normalize_summary_label(disp, &window),
            remaining_fraction: rf,
            remaining_amount: ra,
            reset_time,
            window,
            disabled,
            group_name: clean_group,
        });
    };

    if let Some(groups) = resp.get("groups").and_then(|v| v.as_array()) {
        for g in groups {
            let gname = g
                .get("displayName")
                .or_else(|| g.get("display_name"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if let Some(buckets) = g.get("buckets").and_then(|v| v.as_array()) {
                for b in buckets {
                    push_bucket(b, gname);
                }
            }
        }
    }
    if let Some(buckets) = resp.get("buckets").and_then(|v| v.as_array()) {
        for b in buckets {
            push_bucket(b, "");
        }
    }

    // Order deterministically: Gemini (5h then Weekly) followed by Claude & GPT (5h then Weekly).
    out.sort_by_key(|b| (family_priority(b), window_priority(b)));
    out
}

pub async fn load_code_assist(
    http: &reqwest::Client,
    access_token: &str,
    mode: &str,
    project_id: &str,
) -> Result<CodeAssistInfo, String> {
    let endpoints = cloudcode_endpoints_for_mode(mode);
    let mut body = json!({
        "metadata": cloudcode_client_metadata(),
        "mode": "FULL_ELIGIBILITY_CHECK"
    });
    if !project_id.is_empty() {
        body["cloudaicompanionProject"] = json!(project_id);
    }

    let mut last_err = String::new();
    for ep in endpoints {
        let (st, resp) = cloudcode_post(http, ep, "loadCodeAssist", access_token, &body).await;
        if st == 200 {
            return Ok(parse_load_code_assist_response(&resp, ep));
        }
        last_err = format!("{ep} HTTP {st}");
        if st == 401 || st == 403 {
            break;
        }
    }
    Err(format!("loadCodeAssist failed ({last_err})"))
}

pub async fn fetch_account_quota(
    http: &reqwest::Client,
    access_token: &str,
    mode: &str,
    project_id: &str,
) -> QuotaSnapshot {
    let checked_at = utc_now_iso();
    let ca = match load_code_assist(http, access_token, mode, project_id).await {
        Ok(c) => c,
        Err(e) => {
            return QuotaSnapshot {
                checked_at,
                project_id: project_id.to_string(),
                error: e,
                ..Default::default()
            }
        }
    };

    let resolved_project = if !ca.project_id.is_empty() {
        ca.project_id.clone()
    } else {
        project_id.to_string()
    };
    let proj_arg = if resolved_project.is_empty() {
        "aicode-consumers"
    } else {
        &resolved_project
    };
    let req = json!({ "project": proj_arg });
    let mut candidate_eps: Vec<&str> = Vec::new();
    if !ca.endpoint_used.is_empty() {
        candidate_eps.push(ca.endpoint_used.as_str());
    }
    for ep in cloudcode_endpoints_for_mode(mode) {
        if !candidate_eps.contains(ep) {
            candidate_eps.push(ep);
        }
    }

    let mut buckets = Vec::new();
    let mut error = String::new();
    for ep in candidate_eps {
        let (status, resp) =
            cloudcode_post(http, ep, "retrieveUserQuotaSummary", access_token, &req).await;
        if status == 200 {
            buckets = parse_quota_summary_response(&resp);
            error.clear();
            break;
        }
        error = format!("retrieveUserQuotaSummary HTTP {status}");
        if status != 0 && status < 500 {
            break;
        }
    }

    QuotaSnapshot {
        checked_at,
        tier_id: ca.tier_id,
        tier_name: ca.tier_name,
        project_id: resolved_project,
        g1_tier: ca.g1_tier,
        error,
        buckets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_paid_tier_and_extracts_project() {
        let ca = parse_load_code_assist_response(
            &json!({
                "currentTier": {"id": "free-tier", "name": "Free"},
                "paidTier": {"id": "g1-pro-tier", "name": "Google AI Pro"},
                "cloudaicompanionProject": "aicode-consumers"
            }),
            "https://daily-cloudcode-pa.googleapis.com",
        );
        assert_eq!(ca.tier_id, "g1-pro-tier");
        assert_eq!(ca.tier_name, "Google AI Pro");
        assert_eq!(ca.project_id, "aicode-consumers");
    }

    #[test]
    fn parses_summary_groups_orders_windows_and_handles_depleted_and_untouched() {
        let summary = parse_quota_summary_response(&json!({
            "groups": [
                {
                    "displayName": "Claude and GPT models",
                    "buckets": [
                        {
                            "bucketId": "3p-weekly",
                            "displayName": "Weekly Limit Remaining",
                            "window": "weekly",
                            "remainingFraction": 0.95,
                            "resetTime": "2026-12-14T14:17:54Z",
                            "description": "Weekly usage active."
                        },
                        {
                            "bucketId": "3p-5h",
                            "displayName": "Five Hour Limit Remaining",
                            "window": "5h",
                            "remainingFraction": 0.90,
                            "resetTime": "2026-12-07T19:17:54Z",
                            "description": "5-hour usage active."
                        }
                    ]
                },
                {
                    "displayName": "Gemini Models",
                    "buckets": [
                        {
                            "bucketId": "gemini-weekly",
                            "displayName": "Weekly Limit Remaining",
                            "window": "weekly",
                            "remainingFraction": 1.0,
                            "resetTime": "2026-12-14T14:30:25Z"
                        },
                        {
                            "bucketId": "gemini-5h",
                            "displayName": "Five Hour Limit Remaining",
                            "window": "5h",
                            "resetTime": "2026-12-07T15:06:06Z",
                            "description": "Limit reached."
                        }
                    ]
                }
            ]
        }));

        assert_eq!(summary.len(), 4);
        assert_eq!(summary[0].group_name, "Gemini");
        assert_eq!(summary[0].display_name, "5h Limit");
        assert_eq!(summary[0].remaining_fraction, Some(0.0));
        assert_eq!(summary[0].reset_time, "2026-12-07T15:06:06Z");

        assert_eq!(summary[1].group_name, "Gemini");
        assert_eq!(summary[1].display_name, "Weekly Limit");
        assert_eq!(summary[1].remaining_fraction, Some(1.0));
        assert_eq!(summary[1].reset_time, "");

        assert_eq!(summary[2].group_name, "Claude & GPT");
        assert_eq!(summary[2].display_name, "5h Limit");
        assert_eq!(summary[2].reset_time, "2026-12-07T19:17:54Z");

        assert_eq!(summary[3].group_name, "Claude & GPT");
        assert_eq!(summary[3].display_name, "Weekly Limit");
        assert_eq!(summary[3].reset_time, "2026-12-14T14:17:54Z");
    }
}
