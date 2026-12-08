#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cloudcode;
mod config;
mod manager;
mod models;
mod oauth;
mod process_ctrl;
mod storage;
mod vault;
mod win32_cred;

use std::sync::Arc;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};
use tokio::sync::Mutex;

use crate::manager::{
    AccountActionOutcome, ManagerStatus, RestoreBackupOutcome, SessionManager, SignOutOutcome,
    SwitchOutcome,
};
use crate::models::{AccountRecord, VaultSettings};
use crate::oauth::{ActiveOAuthLogin, PendingLoginInfo};
use crate::process_ctrl::restart_antigravity;
use crate::vault::BackupEntry;
use crate::win32_cred::open_external_url;

const TRAY_ID: &str = "agy-sm-tray";

struct AppState {
    manager: Arc<SessionManager>,
    active_oauth: Arc<Mutex<Option<Arc<ActiveOAuthLogin>>>>,
}

#[derive(Clone, Serialize)]
struct OAuthCompletePayload {
    account_id: String,
    alias: String,
    email: String,
    activated: bool,
    warnings: Vec<String>,
}

#[derive(Clone, Serialize)]
struct StateChangedPayload {
    message: String,
    kind: String,
}

fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn rebuild_tray_menu_from_status(app: &AppHandle, st: &ManagerStatus) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let Ok(menu) = Menu::new(app) else {
        return;
    };

    if let Ok(item) = MenuItem::with_id(app, "tray:open", "Open Antigravity Session Manager", true, None::<&str>) {
        let _ = menu.append(&item);
    }
    if let Ok(sep) = PredefinedMenuItem::separator(app) {
        let _ = menu.append(&sep);
    }

    if st.accounts.is_empty() {
        if let Ok(empty) = MenuItem::with_id(app, "tray:none", "(No saved accounts)", false, None::<&str>) {
            let _ = menu.append(&empty);
        }
    } else {
        let mut sorted = st.accounts.clone();
        sorted.sort_by(|a, b| {
            let aa = if st.active_account_id.as_deref() == Some(a.account_id.as_str()) { 0 } else { 1 };
            let bb = if st.active_account_id.as_deref() == Some(b.account_id.as_str()) { 0 } else { 1 };
            aa.cmp(&bb).then_with(|| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()))
        });
        for acc in sorted {
            let is_active = st.active_account_id.as_deref() == Some(acc.account_id.as_str());
            let prefix = if is_active { "● " } else { "   " };
            let tier_lbl = acc.plan_tier().short_label();
            let q_str = match (
                tier_lbl.is_empty(),
                acc.quota.as_ref().and_then(|q| q.min_remaining_percent()),
            ) {
                (false, Some(p)) => format!(" ({tier_lbl} · {p:.0}%)"),
                (true, Some(p)) => format!(" ({p:.0}%)"),
                (false, None) => format!(" ({tier_lbl})"),
                (true, None) => String::new(),
            };
            let escaped_alias = acc.alias.replace('&', "&&");
            let label = format!("{prefix}{escaped_alias}{q_str}");
            let id = format!("switch:{}", acc.account_id);
            if let Ok(item) = MenuItem::with_id(app, id, label, true, None::<&str>) {
                let _ = menu.append(&item);
            }
        }
    }

    if let Ok(sep) = PredefinedMenuItem::separator(app) {
        let _ = menu.append(&sep);
    }
    if let Ok(item) = MenuItem::with_id(app, "tray:best", "Switch to Best Quota", !st.accounts.is_empty(), None::<&str>) {
        let _ = menu.append(&item);
    }
    if let Ok(item) = MenuItem::with_id(app, "tray:capture", "Capture Current Session", true, None::<&str>) {
        let _ = menu.append(&item);
    }
    if let Ok(item) = MenuItem::with_id(app, "tray:restart", "Restart Antigravity", true, None::<&str>) {
        let _ = menu.append(&item);
    }
    if let Ok(sep) = PredefinedMenuItem::separator(app) {
        let _ = menu.append(&sep);
    }
    if let Ok(item) = MenuItem::with_id(app, "tray:quit", "Quit", true, None::<&str>) {
        let _ = menu.append(&item);
    }

    let _ = tray.set_menu(Some(menu));
}

async fn rebuild_tray_menu_async(app: &AppHandle, mgr: &Arc<SessionManager>) {
    let m = Arc::clone(mgr);
    if let Ok(Ok(st)) = tokio::task::spawn_blocking(move || m.get_status(false)).await {
        rebuild_tray_menu_from_status(app, &st);
    }
}

#[tauri::command]
async fn get_status(app: AppHandle, state: State<'_, AppState>) -> Result<ManagerStatus, String> {
    let mgr = state.manager.clone();
    let st = tokio::task::spawn_blocking(move || mgr.get_status(true))
        .await
        .map_err(|e| format!("Status task error: {e}"))??;
    rebuild_tray_menu_from_status(&app, &st);
    Ok(st)
}

#[tauri::command]
async fn capture_current(
    app: AppHandle,
    state: State<'_, AppState>,
    alias: String,
) -> Result<AccountActionOutcome, String> {
    let out = state.manager.capture_current(&alias, true).await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(out)
}

#[tauri::command]
async fn switch_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<SwitchOutcome, String> {
    let out = state.manager.switch_to(&account_id, true, None).await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(out)
}

#[tauri::command]
async fn switch_best_quota(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<SwitchOutcome, String> {
    let out = state.manager.switch_to_best_quota().await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(out)
}

#[tauri::command]
async fn refresh_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    force_token_refresh: bool,
) -> Result<AccountActionOutcome, String> {
    let out = state
        .manager
        .refresh_account(&account_id, force_token_refresh)
        .await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(out)
}

#[tauri::command]
async fn refresh_all_accounts(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let lines = state.manager.refresh_all_accounts().await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(lines)
}

#[tauri::command]
async fn rename_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    new_alias: String,
) -> Result<AccountRecord, String> {
    let mgr = state.manager.clone();
    let rec = tokio::task::spawn_blocking(move || mgr.vault.rename_account(&account_id, &new_alias))
        .await
        .map_err(|e| format!("Rename task error: {e}"))??;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(rec)
}

#[tauri::command]
async fn delete_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<AccountRecord, String> {
    let mgr = state.manager.clone();
    let rec = tokio::task::spawn_blocking(move || mgr.vault.delete_account(&account_id))
        .await
        .map_err(|e| format!("Delete task error: {e}"))??;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(rec)
}

#[tauri::command]
async fn update_settings(
    state: State<'_, AppState>,
    settings: VaultSettings,
) -> Result<VaultSettings, String> {
    let mgr = state.manager.clone();
    tokio::task::spawn_blocking(move || mgr.update_settings(settings))
        .await
        .map_err(|e| format!("Settings task error: {e}"))?
}

#[tauri::command]
async fn list_backups(state: State<'_, AppState>) -> Result<Vec<BackupEntry>, String> {
    let mgr = state.manager.clone();
    tokio::task::spawn_blocking(move || mgr.list_backups())
        .await
        .map_err(|e| format!("Backups task error: {e}"))
}

#[tauri::command]
async fn restore_backup(
    app: AppHandle,
    state: State<'_, AppState>,
    backup_path: Option<String>,
) -> Result<RestoreBackupOutcome, String> {
    let out = state
        .manager
        .restore_backup(backup_path.as_deref())
        .await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(out)
}

#[tauri::command]
async fn sign_out_active(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<SignOutOutcome, String> {
    let out = state.manager.sign_out_active().await?;
    rebuild_tray_menu_async(&app, &state.manager).await;
    Ok(out)
}

#[tauri::command]
async fn restart_antigravity_app() -> Result<String, String> {
    tokio::task::spawn_blocking(|| restart_antigravity(8))
        .await
        .map_err(|e| format!("Restart task error: {e}"))?
}

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    open_external_url(&url)
}

#[tauri::command]
async fn start_oauth_login(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: String,
    alias: String,
    wif_provider: String,
    activate: bool,
    open_browser: bool,
) -> Result<PendingLoginInfo, String> {
    // Cancel any existing in-flight login
    if let Some(prev) = state.active_oauth.lock().await.take() {
        prev.cancel().await;
    }

    let (login_handle, rx) = ActiveOAuthLogin::start(&mode, &wif_provider).await?;
    let info = login_handle.info();

    *state.active_oauth.lock().await = Some(login_handle.clone());

    if open_browser {
        let _ = open_external_url(&info.auth_url);
    }

    let mgr = state.manager.clone();
    let slot = state.active_oauth.clone();
    let app_clone = app.clone();

    tokio::spawn(async move {
        let outcome = login_handle.wait_and_exchange(rx, 300, &mgr.http).await;
        // Clear active slot if it still points to this login
        {
            let mut guard = slot.lock().await;
            if guard
                .as_ref()
                .map(|cur| cur.session_id == login_handle.session_id)
                .unwrap_or(false)
            {
                *guard = None;
            }
        }

        match outcome {
            Ok(oauth_res) => match mgr.add_from_oauth_result(oauth_res, &alias, activate).await {
                Ok((rec, warnings, sw)) => {
                    rebuild_tray_menu_async(&app_clone, &mgr).await;
                    let _ = app_clone.emit(
                        "oauth:complete",
                        OAuthCompletePayload {
                            account_id: rec.account_id,
                            alias: rec.alias,
                            email: rec.email,
                            activated: sw.is_some(),
                            warnings,
                        },
                    );
                }
                Err(e) => {
                    let _ = app_clone.emit("oauth:error", e);
                }
            },
            Err(e) => {
                let _ = app_clone.emit("oauth:error", e);
            }
        }
    });

    Ok(info)
}

#[tauri::command]
async fn submit_oauth_manual_code(
    state: State<'_, AppState>,
    code_or_url: String,
) -> Result<(), String> {
    let handle = state
        .active_oauth
        .lock()
        .await
        .clone()
        .ok_or_else(|| "No active OAuth login session".to_string())?;
    handle.submit_manual_code(&code_or_url).await
}

#[tauri::command]
async fn cancel_oauth_login(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(prev) = state.active_oauth.lock().await.take() {
        prev.cancel().await;
    }
    Ok(())
}

fn main() {
    let mgr = Arc::new(SessionManager::new_default(None));
    let app_state = AppState {
        manager: mgr.clone(),
        active_oauth: Arc::new(Mutex::new(None)),
    };

    tauri::Builder::default()
        .manage(app_state)
        .setup(move |app| {
            let mut tray_builder = TrayIconBuilder::with_id(TRAY_ID)
                .tooltip("Antigravity Session Manager")
                .show_menu_on_left_click(false);

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }

            let mgr_menu = mgr.clone();
            tray_builder
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .on_menu_event(move |app, event| {
                    let id = event.id().as_ref().to_string();
                    if id == "tray:open" {
                        show_main_window(app);
                    } else if id == "tray:quit" {
                        app.exit(0);
                    } else if id == "tray:capture" {
                        let m = mgr_menu.clone();
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            match m.capture_current("", true).await {
                                Ok(res) => {
                                    rebuild_tray_menu_async(&ah, &m).await;
                                    let _ = ah.emit(
                                        "state:changed",
                                        StateChangedPayload {
                                            message: format!("Captured '{}' from tray", res.account.alias),
                                            kind: "ok".into(),
                                        },
                                    );
                                }
                                Err(e) => {
                                    let _ = ah.emit(
                                        "state:changed",
                                        StateChangedPayload {
                                            message: format!("Tray capture failed: {e}"),
                                            kind: "err".into(),
                                        },
                                    );
                                }
                            }
                        });
                    } else if id == "tray:best" {
                        let m = mgr_menu.clone();
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            match m.switch_to_best_quota().await {
                                Ok(out) => {
                                    rebuild_tray_menu_async(&ah, &m).await;
                                    let _ = ah.emit(
                                        "state:changed",
                                        StateChangedPayload {
                                            message: format!("Switched to best quota: '{}'", out.account.alias),
                                            kind: "ok".into(),
                                        },
                                    );
                                }
                                Err(e) => {
                                    let _ = ah.emit(
                                        "state:changed",
                                        StateChangedPayload {
                                            message: format!("Tray switch failed: {e}"),
                                            kind: "err".into(),
                                        },
                                    );
                                }
                            }
                        });
                    } else if id == "tray:restart" {
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let res = tokio::task::spawn_blocking(|| restart_antigravity(8)).await;
                            let (msg, kind) = match res {
                                Ok(Ok(m)) => (m, "ok"),
                                Ok(Err(e)) => (e, "err"),
                                Err(e) => (e.to_string(), "err"),
                            };
                            let _ = ah.emit(
                                "state:changed",
                                StateChangedPayload {
                                    message: msg,
                                    kind: kind.into(),
                                },
                            );
                        });
                    } else if let Some(aid) = id.strip_prefix("switch:") {
                        let aid = aid.to_string();
                        let m = mgr_menu.clone();
                        let ah = app.clone();
                        tauri::async_runtime::spawn(async move {
                            match m.switch_to(&aid, true, None).await {
                                Ok(out) => {
                                    rebuild_tray_menu_async(&ah, &m).await;
                                    let _ = ah.emit(
                                        "state:changed",
                                        StateChangedPayload {
                                            message: format!("Switched to '{}' from tray", out.account.alias),
                                            kind: "ok".into(),
                                        },
                                    );
                                }
                                Err(e) => {
                                    let _ = ah.emit(
                                        "state:changed",
                                        StateChangedPayload {
                                            message: format!("Tray switch failed: {e}"),
                                            kind: "err".into(),
                                        },
                                    );
                                }
                            }
                        });
                    }
                })
                .build(app)?;

            let init_app = app.handle().clone();
            let init_mgr = mgr.clone();
            tauri::async_runtime::spawn(async move {
                rebuild_tray_menu_async(&init_app, &init_mgr).await;
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                if state.manager.minimize_to_tray() {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            capture_current,
            switch_account,
            switch_best_quota,
            refresh_account,
            refresh_all_accounts,
            rename_account,
            delete_account,
            update_settings,
            list_backups,
            restore_backup,
            sign_out_active,
            restart_antigravity_app,
            open_url,
            start_oauth_login,
            submit_oauth_manual_code,
            cancel_oauth_login,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Antigravity Session Manager");
}
