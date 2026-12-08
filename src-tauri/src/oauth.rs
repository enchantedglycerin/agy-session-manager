//! Async OAuth 2.0 + PKCE (S256) loopback listener, manual callback fallback, and token refresh.

use std::collections::HashMap;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use rand::RngCore;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Mutex, OwnedSemaphorePermit, Semaphore};
use url::Url;

use crate::config::{
    auth_method_for_mode, oauth_client_for_mode, OAuthClientConfig, OAUTH_CALLBACK_PATH,
};
use crate::models::{epoch_to_rfc3339, extract_email_from_jwt, OAuthToken, StoredToken};

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn generate_code_verifier() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn generate_state() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn compute_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn build_authorization_url(
    cfg: &OAuthClientConfig,
    callback_port: u16,
    code_challenge: &str,
    state: &str,
    wif_provider: &str,
) -> Result<String, String> {
    let redirect_uri = format!("http://localhost:{callback_port}{OAUTH_CALLBACK_PATH}");
    let mut u = Url::parse(cfg.authorize_url).map_err(|e| format!("Invalid authorize_url: {e}"))?;
    {
        let mut pairs = u.query_pairs_mut();
        pairs.append_pair("access_type", "offline");
        pairs.append_pair("client_id", &cfg.client_id);
        pairs.append_pair("code_challenge", code_challenge);
        pairs.append_pair("code_challenge_method", "S256");
        pairs.append_pair("redirect_uri", &redirect_uri);
        pairs.append_pair("response_type", "code");
        pairs.append_pair("scope", &cfg.scopes.join(" "));
        pairs.append_pair("state", state);
        if let Some(prompt) = cfg.default_prompt {
            pairs.append_pair("prompt", prompt);
        }
        if cfg.mode == "wif" && !wif_provider.trim().is_empty() {
            pairs.append_pair("provider_name", wif_provider.trim());
        }
    }
    Ok(u.to_string())
}

pub fn parse_auth_code_input(
    raw_input: &str,
    expected_state: Option<&str>,
) -> Result<(String, Option<u16>), String> {
    let text = raw_input.trim();
    if text.is_empty() {
        return Err("Authorization code or redirect URL is empty".into());
    }
    if text.contains("://") || text.contains("code=") {
        let candidate = if text.contains("://") {
            text.to_string()
        } else {
            format!("http://localhost/?{}", text.trim_start_matches('?'))
        };
        let parsed = Url::parse(&candidate).map_err(|e| format!("Invalid redirect URL: {e}"))?;
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        if let Some(err) = params.get("error") {
            return Err(format!("OAuth provider returned error: {err}"));
        }
        if let Some(exp) = expected_state {
            if let Some(got) = params.get("state") {
                if got != exp {
                    return Err("OAuth state mismatch — pasted URL belongs to a different login attempt".into());
                }
            }
        }
        let code = params
            .get("code")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Redirect URL does not contain a 'code' parameter".to_string())?;
        return Ok((code, parsed.port()));
    }
    Ok((text.to_string(), None))
}

#[derive(Clone, Debug)]
pub struct OAuthLoginResult {
    pub mode: String,
    pub oauth_token: OAuthToken,
    pub id_token_email: String,
    pub wif_provider: String,
    #[allow(dead_code)]
    pub granted_scopes: String,
}

impl OAuthLoginResult {
    pub fn to_stored_token(&self) -> StoredToken {
        StoredToken {
            token: Some(self.oauth_token.clone()),
            auth_method: auth_method_for_mode(&self.mode).to_string(),
            id_token_email: self.id_token_email.clone(),
            wif_provider: if self.mode == "wif" {
                self.wif_provider.clone()
            } else {
                String::new()
            },
            saved_wif_provider: if self.mode == "wif" {
                self.wif_provider.clone()
            } else {
                String::new()
            },
            ..Default::default()
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingLoginInfo {
    pub session_id: String,
    pub mode: String,
    pub callback_port: u16,
    pub auth_url: String,
}

#[derive(Debug)]
pub enum CallbackSignal {
    Code { code: String, port_override: Option<u16> },
    Error(String),
    Canceled,
}

pub struct ActiveOAuthLogin {
    pub session_id: String,
    pub mode: String,
    pub wif_provider: String,
    pub code_verifier: String,
    pub state: String,
    pub callback_port: u16,
    pub auth_url: String,
    signal_tx: Arc<Mutex<Option<oneshot::Sender<CallbackSignal>>>>,
    shutdown_tx: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

async fn accept_optional(
    listener: Option<&TcpListener>,
) -> std::io::Result<(TcpStream, SocketAddr)> {
    match listener {
        Some(l) => l.accept().await,
        None => std::future::pending().await,
    }
}

async fn handle_oauth_http_connection(
    mut stream: TcpStream,
    expected_state: String,
    tx_for_task: Arc<Mutex<Option<oneshot::Sender<CallbackSignal>>>>,
    shut_for_task: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    _permit: OwnedSemaphorePermit,
) {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let read_res = tokio::time::timeout(Duration::from_secs(5), async {
        while buf.len() < 8192 {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            let take = n.min(8192 - buf.len());
            buf.extend_from_slice(&chunk[..take]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    if read_res.is_err() || buf.is_empty() {
        return;
    }

    let req_str = String::from_utf8_lossy(&buf);
    let first_line = req_str.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path_and_query = parts.next().unwrap_or("/");

    if method != "GET" {
        let _ = stream
            .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }

    let full_url = format!("http://localhost{path_and_query}");
    let parsed = match Url::parse(&full_url) {
        Ok(u) => u,
        Err(_) => {
            let _ = stream
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            return;
        }
    };

    let qs: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    let state_ok = parsed.path() == OAUTH_CALLBACK_PATH
        && qs.get("state").map(|s| s == &expected_state).unwrap_or(false);

    if !state_ok {
        let body = b"Not found\n";
        let resp = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.write_all(body).await;
        return;
    }

    let err = qs.get("error").cloned();
    let code = qs.get("code").cloned();

    let (title, msg) = if let Some(ref e) = err {
        (
            "Authentication failed",
            format!("OAuth error: {e}. You can close this tab and try again."),
        )
    } else if code.as_deref().unwrap_or("").is_empty() {
        (
            "Authentication failed",
            "Missing authorization code. You can close this tab.".to_string(),
        )
    } else {
        (
            "Antigravity Session Added",
            "Authentication succeeded. You can close this tab and return to Antigravity Session Manager.".to_string(),
        )
    };

    let safe_title = escape_html(title);
    let safe_msg = escape_html(&msg);
    let html = format!(
        "<!doctype html><html lang='en'><head><meta charset='utf-8'><title>{safe_title}</title>\
        <style>body{{font-family:'Segoe UI Variable','Segoe UI',system-ui,sans-serif;background:#0b0c0f;color:#f3f4f6;\
        display:flex;align-items:center;justify-content:center;height:100vh;margin:0;}}\
        main{{background:#13161c;border:1px solid rgba(255,255,255,.09);border-radius:12px;padding:32px 40px;\
        max-width:440px;text-align:center;box-shadow:0 24px 60px rgba(0,0,0,.55);}}h1{{font-size:18px;font-weight:600;margin:0 0 8px;color:#f9fafb;}}\
        p{{color:#9ca3af;font-size:13.5px;margin:0;line-height:1.55;}}</style></head>\
        <body><main><h1>{safe_title}</h1><p>{safe_msg}</p></main></body></html>\n"
    );
    let resp = format!(
        "HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
         Referrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.shutdown().await;

    if let Some(tx) = tx_for_task.lock().await.take() {
        if let Some(e) = err {
            let _ = tx.send(CallbackSignal::Error(format!("OAuth provider error: {e}")));
        } else if let Some(c) = code.filter(|s| !s.is_empty()) {
            let _ = tx.send(CallbackSignal::Code {
                code: c,
                port_override: None,
            });
        } else {
            let _ = tx.send(CallbackSignal::Error("Missing authorization code".into()));
        }
        if let Some(shut) = shut_for_task.lock().await.take() {
            let _ = shut.send(());
        }
    }
}

impl ActiveOAuthLogin {
    pub async fn start(
        mode: &str,
        wif_provider: &str,
    ) -> Result<(Arc<Self>, oneshot::Receiver<CallbackSignal>), String> {
        let cfg = oauth_client_for_mode(mode)?;
        Self::start_with_config(&cfg, wif_provider).await
    }

    pub async fn start_with_config(
        cfg: &OAuthClientConfig,
        wif_provider: &str,
    ) -> Result<(Arc<Self>, oneshot::Receiver<CallbackSignal>), String> {
        let mode = cfg.mode;
        let v4_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Failed to bind local OAuth callback port: {e}"))?;
        let port = v4_listener
            .local_addr()
            .map_err(|e| format!("Failed to read bound port: {e}"))?
            .port();
        // Best-effort IPv6 loopback on the same port so Windows `localhost` resolves immediately.
        let v6_listener = TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port)))
            .await
            .ok();

        let verifier = generate_code_verifier();
        let challenge = compute_s256_challenge(&verifier);
        let state = generate_state();
        let auth_url = build_authorization_url(cfg, port, &challenge, &state, wif_provider)?;
        let session_id = crate::models::random_hex(8);

        let (sig_tx, sig_rx) = oneshot::channel::<CallbackSignal>();
        let (shut_tx, mut shut_rx) = oneshot::channel::<()>();

        let sig_tx_shared = Arc::new(Mutex::new(Some(sig_tx)));
        let shut_tx_shared = Arc::new(Mutex::new(Some(shut_tx)));

        let expected_state = state.clone();
        let tx_for_task = sig_tx_shared.clone();
        let shut_for_task = shut_tx_shared.clone();
        let conn_sem = Arc::new(Semaphore::new(16));

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shut_rx => break,
                    accept_res = v4_listener.accept() => {
                        let Ok((stream, _addr)) = accept_res else {
                            break;
                        };
                        if let Ok(permit) = conn_sem.clone().try_acquire_owned() {
                            tokio::spawn(handle_oauth_http_connection(
                                stream,
                                expected_state.clone(),
                                tx_for_task.clone(),
                                shut_for_task.clone(),
                                permit,
                            ));
                        }
                    }
                    accept_res = accept_optional(v6_listener.as_ref()) => {
                        if let Ok((stream, _addr)) = accept_res {
                            if let Ok(permit) = conn_sem.clone().try_acquire_owned() {
                                tokio::spawn(handle_oauth_http_connection(
                                    stream,
                                    expected_state.clone(),
                                    tx_for_task.clone(),
                                    shut_for_task.clone(),
                                    permit,
                                ));
                            }
                        }
                    }
                }
            }
        });

        let handle = Arc::new(Self {
            session_id,
            mode: mode.to_string(),
            wif_provider: wif_provider.trim().to_string(),
            code_verifier: verifier,
            state,
            callback_port: port,
            auth_url,
            signal_tx: sig_tx_shared,
            shutdown_tx: shut_tx_shared,
        });

        Ok((handle, sig_rx))
    }

    pub fn info(&self) -> PendingLoginInfo {
        PendingLoginInfo {
            session_id: self.session_id.clone(),
            mode: self.mode.clone(),
            callback_port: self.callback_port,
            auth_url: self.auth_url.clone(),
        }
    }

    pub async fn submit_manual_code(&self, code_or_url: &str) -> Result<(), String> {
        let (code, port_override) = parse_auth_code_input(code_or_url, Some(&self.state))?;
        if let Some(tx) = self.signal_tx.lock().await.take() {
            let _ = tx.send(CallbackSignal::Code { code, port_override });
            self.shutdown_listener().await;
            Ok(())
        } else {
            Err("Login session is no longer waiting for a code".into())
        }
    }

    pub async fn cancel(&self) {
        if let Some(tx) = self.signal_tx.lock().await.take() {
            let _ = tx.send(CallbackSignal::Canceled);
        }
        self.shutdown_listener().await;
    }

    async fn shutdown_listener(&self) {
        if let Some(tx) = self.shutdown_tx.lock().await.take() {
            let _ = tx.send(());
        }
    }

    pub async fn wait_and_exchange(
        &self,
        rx: oneshot::Receiver<CallbackSignal>,
        timeout_sec: u64,
        http: &reqwest::Client,
    ) -> Result<OAuthLoginResult, String> {
        let sig = match tokio::time::timeout(Duration::from_secs(timeout_sec), rx).await {
            Ok(Ok(s)) => s,
            Ok(Err(_)) => return Err("OAuth login canceled".into()),
            Err(_) => {
                self.shutdown_listener().await;
                return Err(format!("Login timed out after {timeout_sec}s"));
            }
        };
        self.shutdown_listener().await;

        let (code, port_override) = match sig {
            CallbackSignal::Code { code, port_override } => (code, port_override),
            CallbackSignal::Error(e) => return Err(e),
            CallbackSignal::Canceled => return Err("Login canceled".into()),
        };

        self.exchange_code(&code, port_override.unwrap_or(self.callback_port), http)
            .await
    }

    pub async fn exchange_code(
        &self,
        auth_code: &str,
        callback_port: u16,
        http: &reqwest::Client,
    ) -> Result<OAuthLoginResult, String> {
        let cfg = oauth_client_for_mode(&self.mode)?;
        let redirect_uri = format!("http://localhost:{callback_port}{OAUTH_CALLBACK_PATH}");
        let mut form: Vec<(&str, String)> = vec![
            ("client_id", cfg.client_id.clone()),
            ("code", auth_code.to_string()),
            ("code_verifier", self.code_verifier.clone()),
            ("grant_type", "authorization_code".to_string()),
            ("redirect_uri", redirect_uri),
        ];
        if !cfg.client_secret.is_empty() {
            form.push(("client_secret", cfg.client_secret.clone()));
        }

        let resp = http
            .post(cfg.token_url)
            .form(&form)
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("Token exchange request failed: {e}"))?;

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| format!("Failed reading token response: {e}"))?;
        if !status.is_success() {
            return Err(format!("Token endpoint HTTP {}: {}", status.as_u16(), text));
        }
        let val: Value =
            serde_json::from_str(&text).map_err(|e| format!("Invalid token JSON: {e}"))?;
        let access_token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if access_token.is_empty() {
            return Err("Token response missing access_token".into());
        }
        let expires_in = val.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(3600);
        let expiry = epoch_to_rfc3339(Utc::now().timestamp() + expires_in);
        let id_email = val
            .get("id_token")
            .and_then(|v| v.as_str())
            .and_then(extract_email_from_jwt)
            .unwrap_or_default();

        Ok(OAuthLoginResult {
            mode: self.mode.clone(),
            oauth_token: OAuthToken {
                access_token,
                token_type: val
                    .get("token_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Bearer")
                    .to_string(),
                refresh_token: val
                    .get("refresh_token")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                expiry,
                expires_in,
            },
            id_token_email: id_email,
            wif_provider: self.wif_provider.clone(),
            granted_scopes: val
                .get("scope")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
        })
    }
}

pub async fn refresh_oauth_token(
    mode: &str,
    refresh_token: &str,
    http: &reqwest::Client,
) -> Result<(OAuthToken, String), String> {
    if refresh_token.is_empty() {
        return Err("Account has no refresh_token; re-login is required".into());
    }
    let cfg = oauth_client_for_mode(mode)?;
    let mut form: Vec<(&str, &str)> = vec![
        ("client_id", cfg.client_id.as_str()),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];
    if !cfg.client_secret.is_empty() {
        form.push(("client_secret", cfg.client_secret.as_str()));
    }

    let resp = http
        .post(cfg.token_url)
        .form(&form)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("Token refresh failed: {e}"))?;

    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed reading refresh response: {e}"))?;
    if !status.is_success() {
        return Err(format!("Token refresh HTTP {}: {}", status.as_u16(), text));
    }
    let val: Value =
        serde_json::from_str(&text).map_err(|e| format!("Invalid refresh JSON: {e}"))?;
    let access_token = val
        .get("access_token")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    if access_token.is_empty() {
        return Err("Refresh response missing access_token".into());
    }
    let expires_in = val.get("expires_in").and_then(|v| v.as_i64()).unwrap_or(3600);
    let expiry = epoch_to_rfc3339(Utc::now().timestamp() + expires_in);
    let new_rt = val
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(refresh_token)
        .to_string();
    let id_email = val
        .get("id_token")
        .and_then(|v| v.as_str())
        .and_then(extract_email_from_jwt)
        .unwrap_or_default();

    Ok((
        OAuthToken {
            access_token,
            token_type: val
                .get("token_type")
                .and_then(|v| v.as_str())
                .unwrap_or("Bearer")
                .to_string(),
            refresh_token: new_rt,
            expiry,
            expires_in,
        },
        id_email,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(compute_s256_challenge(verifier), expected);
    }

    #[test]
    fn manual_auth_code_parser_validates_state() {
        let (code, port) = parse_auth_code_input(
            "http://localhost:54123/auth/callback?code=ABC123&state=OK",
            Some("OK"),
        )
        .unwrap();
        assert_eq!(code, "ABC123");
        assert_eq!(port, Some(54123));
        assert!(parse_auth_code_input(
            "http://localhost:54123/auth/callback?code=ABC123&state=BAD",
            Some("OK"),
        )
        .is_err());
    }

    #[tokio::test]
    async fn loopback_callback_rejects_bad_state_and_accepts_good_state() {
        let test_cfg = OAuthClientConfig {
            mode: "personal",
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth",
            token_url: "https://oauth2.googleapis.com/token",
            client_id: "test-client-id.apps.googleusercontent.com".into(),
            client_secret: "test-client-secret".into(),
            scopes: &["openid", "email"],
            default_prompt: Some("select_account consent"),
        };
        let (sess, rx) = ActiveOAuthLogin::start_with_config(&test_cfg, "").await.unwrap();
        let port = sess.callback_port;
        let state = sess.state.clone();
        let http = reqwest::Client::new();

        // Wrong state -> 404
        let bad = http
            .get(format!("http://127.0.0.1:{port}/auth/callback?code=x&state=wrong"))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status().as_u16(), 404);

        // Valid state -> 200
        let good = http
            .get(format!(
                "http://127.0.0.1:{port}/auth/callback?code=VALID_CODE&state={state}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(good.status().as_u16(), 200);

        match rx.await.unwrap() {
            CallbackSignal::Code { code, .. } => assert_eq!(code, "VALID_CODE"),
            other => panic!("unexpected callback signal: {other:?}"),
        }
    }

    #[tokio::test]
    async fn idle_preconnect_socket_does_not_stall_real_callback() {
        let test_cfg = OAuthClientConfig {
            mode: "personal",
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth",
            token_url: "https://oauth2.googleapis.com/token",
            client_id: "test-client-id.apps.googleusercontent.com".into(),
            client_secret: "test-client-secret".into(),
            scopes: &["openid", "email"],
            default_prompt: Some("select_account consent"),
        };
        let (sess, rx) = ActiveOAuthLogin::start_with_config(&test_cfg, "").await.unwrap();
        let port = sess.callback_port;
        let state = sess.state.clone();

        // Hold open an idle TCP connection (browser speculative preconnect) without sending bytes.
        let _idle = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();

        let started = std::time::Instant::now();
        let http = reqwest::Client::new();
        let resp = http
            .get(format!(
                "http://127.0.0.1:{port}/auth/callback?code=FAST_CODE&state={state}"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "Idle preconnect stalled OAuth callback for {:?}",
            started.elapsed()
        );

        match rx.await.unwrap() {
            CallbackSignal::Code { code, .. } => assert_eq!(code, "FAST_CODE"),
            other => panic!("unexpected callback signal: {other:?}"),
        }
    }
}
