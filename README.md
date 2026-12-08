# Antigravity Session Manager

A lightweight native Windows desktop app (Rust + Tauri v2) for managing and switching between multiple Google Antigravity accounts with encrypted local storage, automatic pre-switch backups, system tray quick-switching, and live 5-hour / weekly quota visibility.

## Download (Ready to Use)

1. Download **`AntigravitySessionManager.exe`** from the [**Latest Release**](https://github.com/enchantedglycerin/agy-session-manager/releases/latest).
2. Double-click to run — standalone Windows x64 executable (~4.4 MB), zero dependencies, zero environment variables or setup required.
3. Click **Capture active** to import your current Antigravity account, or **+ Add** to sign in with additional Google accounts.

*(Requires Windows 10/11 x64 with Microsoft Edge WebView2 Runtime, pre-installed on Windows 11.)*

## Features

- **Native Windows desktop UI**: Frameless Light & Dark themes (Light by default) with a clean Master-Detail accounts workspace, top-level navigation tabs (`Accounts`, `Backups`, `Settings`, `Activity`), search, sorting (`Active`, `Quota`, `A–Z`), and full keyboard navigation.
- **One-click account switching & Best Quota switcher**: Switches Antigravity's active Windows Credential Manager session, auto-refreshes expired tokens prior to switching, syncs rotated tokens back into the vault, and optionally clears plugin user scope when changing emails.
- **Live quota overview**: Displays Gemini (`5h` & `Weekly`) and Claude & GPT (`5h` & `Weekly`) remaining percentages and reset countdowns.
- **Encrypted local vault & automatic backups**: Stores saved accounts and up to 30 pre-switch / pre-sign-out snapshots encrypted with Windows DPAPI (`%LOCALAPPDATA%\agy-session-manager\vault.dpapi`).
- **System tray quick-switcher**: Right-click the Windows system tray icon from anywhere to switch accounts, switch to the highest-quota account, capture the active session, or restart Antigravity Desktop.
- **OAuth 2.0 + PKCE login**: Supports Personal, Business / GCP, and Workforce (WIF) login flows via a loopback callback listener, Incognito URL copy, and manual callback paste fallback.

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

## Building from Source

Requires the Rust toolchain (`x86_64-pc-windows-msvc`) and MSVC Build Tools:

```powershell
git clone https://github.com/enchantedglycerin/agy-session-manager.git
cd agy-session-manager
.\build_release.ps1
```

This runs all unit tests, compiles the release executable, and stages `release\AntigravitySessionManager.exe` and `release\SHA256SUMS.txt`.

> **Note for self-builds**: OAuth client credentials are not checked into source control. Copy `.env.example` to `.env` and populate the `AGY_OAUTH_*` variables before running `.\build_release.ps1` if you want OAuth sign-in and refresh-token renewal compiled into your custom build (the pre-built binary on [Releases](https://github.com/enchantedglycerin/agy-session-manager/releases/latest) already works out of the box).
