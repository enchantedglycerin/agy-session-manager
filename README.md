# Antigravity Session Manager

A lightweight native Windows desktop app (Rust + Tauri v2) for managing and switching between multiple Google Antigravity accounts with encrypted local storage, automatic pre-switch backups, system tray quick-switching, and live 5-hour / weekly quota visibility.

## Features

- **Native Windows desktop UI**: Frameless Light & Dark themes (Light by default) with a clean Master-Detail accounts workspace, top-level navigation tabs (`Accounts`, `Backups`, `Settings`, `Activity`), search, sorting (`Active`, `Quota`, `A–Z`), and full keyboard navigation.
- **One-click account switching & Best Quota switcher**: Switches Antigravity's active Windows Credential Manager session, auto-refreshes expired tokens prior to switching (when OAuth credentials are configured), syncs rotated tokens back into the vault, and optionally clears plugin user scope when changing emails.
- **Live quota overview**: Displays Gemini (`5h` & `Weekly`) and Claude & GPT (`5h` & `Weekly`) remaining percentages and reset countdowns using `loadCodeAssist` and `retrieveUserQuotaSummary`.
- **Encrypted local vault & automatic backups**: Stores saved accounts and up to 30 pre-switch / pre-sign-out snapshots encrypted with Windows DPAPI (`%LOCALAPPDATA%\agy-session-manager\vault.dpapi`).
- **System tray quick-switcher**: Right-click the Windows system tray icon from anywhere to switch accounts, switch to the highest-quota account, capture the active session, or restart Antigravity Desktop.
- **OAuth 2.0 + PKCE login**: Supports Personal, Business / GCP, and Workforce (WIF) login flows via a loopback callback listener, Incognito URL copy, and manual callback paste fallback.

## Requirements

- **Runtime**: Windows 10 / 11 (x64) with Microsoft Edge WebView2 Runtime (pre-installed on Windows 11).
- **Building from source**: Rust toolchain (`rustc` + `cargo` with the `x86_64-pc-windows-msvc` target) and MSVC Build Tools.

## Configuration

Local session capture, switching, encrypted backups, and quota viewing for valid tokens work out of the box.

To enable **Add account** (OAuth 2.0 + PKCE sign-in) and automatic refresh-token renewal, configure your OAuth client credentials via environment variables or a local `.env` file before building:

1. Copy `.env.example` to `.env` (`.env` is gitignored and never committed).
2. Fill in the `AGY_OAUTH_*` variables for the login modes you use (`PERSONAL`, `BUSINESS`, and/or `WIF`).
3. Run `.\build_release.ps1` (loads `.env` into compile-time defaults) or set the same `AGY_OAUTH_*` variables in your environment at runtime (runtime variables take precedence).

## Building from Source

```powershell
git clone https://github.com/enchantedglycerin/antigravity-session-manager.git
cd antigravity-session-manager
.\build_release.ps1
```

The build script runs all unit tests, compiles the optimized release executable, and stages:

- `release\AntigravitySessionManager.exe`
- `release\SHA256SUMS.txt`

## Local Storage

| Data | Location |
| --- | --- |
| Active Antigravity credential | Windows Credential Manager (`gemini:antigravity`) with automatic file fallback at `%USERPROFILE%\.gemini\jetski-standalone-oauth-token` |
| Plugin user scope | `%APPDATA%\antigravity\credential-user-scope` (optionally cleared on email change) |
| Encrypted multi-account vault | `%LOCALAPPDATA%\agy-session-manager\vault.dpapi` (override directory via `AGY_SESSION_MANAGER_DIR`) |
| Encrypted session backups | `%LOCALAPPDATA%\agy-session-manager\backups\backup-*.dpapi` (last 30 kept) |

## Keyboard Shortcuts

- `Ctrl+K` or `/` — Focus account search
- `↑` / `↓` — Move selection across saved accounts
- `Ctrl+R` — Refresh quotas for all saved accounts
- `Alt+1`–`Alt+4` — Switch between `Accounts`, `Backups`, `Settings`, and `Activity`
- `Esc` — Close dialogs or clear search filter
