<div align="center">

<img src="src-tauri/icons/128x128.png" alt="Antigravity Session Manager" width="60" height="60" />

# Antigravity Session Manager

**Switch between multiple Google Antigravity accounts on Windows without logging out.**  
Track live 5-hour & weekly quotas, jump to your highest-quota account in one click, and keep every session encrypted locally.

<p>
  <a href="https://github.com/enchantedglycerin/agy-session-manager/releases/latest">
    <img src="https://img.shields.io/github/v/release/enchantedglycerin/agy-session-manager?label=Download&style=for-the-badge&color=1b1a17" alt="Download Latest Release" />
  </a>
  <img src="https://img.shields.io/badge/Windows%2010%2F11-x64-15803d?style=for-the-badge" alt="Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/Portable%20EXE-~4.4%20MB-5d5b54?style=for-the-badge" alt="Portable EXE" />
</p>

[**Download AntigravitySessionManager.exe**](https://github.com/enchantedglycerin/agy-session-manager/releases/latest) · [All Releases](https://github.com/enchantedglycerin/agy-session-manager/releases)

</div>

<br />

<p align="center">
  <img src="docs/preview-light.png" alt="Antigravity Session Manager — Light Theme" width="100%" />
</p>

<details>
<summary>Dark mode preview</summary>
<br />
<p align="center">
  <img src="docs/preview-dark.png" alt="Antigravity Session Manager — Dark Theme" width="100%" />
</p>
</details>

---

## Quick Start

1. Download **`AntigravitySessionManager.exe`** from the [**Latest Release**](https://github.com/enchantedglycerin/agy-session-manager/releases/latest) and double-click to launch — no installer, no dependencies, no setup.
2. Click **Capture active** (bottom-right) to import your currently signed-in Antigravity account, or **+ Add** to sign in with another Google account.
3. Click any account — or right-click the **system tray icon** — to switch immediately, or hit **Best quota** to switch to the account with the most remaining capacity.

> Requires Windows 10/11 (x64) with Microsoft Edge WebView2 Runtime (already pre-installed on Windows 11).

## Highlights

- **Live 5h & weekly quotas** — view remaining percentages and reset countdowns for Gemini and Claude & GPT side by side.
- **One-click & Best Quota switching** — refreshes expired tokens automatically, keeps rotated tokens in sync, and isolates plugin credentials when changing emails.
- **System tray quick-switcher** — switch accounts, capture the active session, or restart Antigravity from anywhere.
- **Automatic encrypted backups** — saves a restorable snapshot before every switch or sign-out (last 30 kept).
- **Incognito-friendly login** — sign in via Personal, Business / GCP, or Workforce (WIF) OAuth, or copy the login URL into any browser profile.
- **Light & Dark themes** — warm paper Light theme by default with instant Dark mode toggle in the titlebar.

## How Credentials Are Stored

Everything stays local on your PC — there is no external server, telemetry, or plaintext token storage.

- **Saved accounts & backups**: Encrypted at rest with **Windows DPAPI** (tied to your Windows user account) in `%LOCALAPPDATA%\agy-session-manager\vault.dpapi` and `backups\backup-*.dpapi`.
- **Active Antigravity session**: Written directly to **Windows Credential Manager** (`gemini:antigravity`), with automatic fallback to `%USERPROFILE%\.gemini\jetski-standalone-oauth-token` if needed.
- **Plugin scope isolation**: Optionally clears `%APPDATA%\antigravity\credential-user-scope` when switching to a different email so plugin sessions stay separate.

---

<details>
<summary><strong>Keyboard Shortcuts</strong></summary>

<br />

| Shortcut | Action |
| --- | --- |
| `Ctrl+K` or `/` | Focus account search |
| `↑` / `↓` | Move selection across accounts |
| `Ctrl+R` | Refresh quotas for all accounts |
| `Alt+1` – `Alt+4` | Switch between Accounts, Backups, Settings, and Activity |
| `Esc` | Close dialogs or clear search |

</details>

<details>
<summary><strong>Build from Source</strong></summary>

<br />

Requires the Rust toolchain (`x86_64-pc-windows-msvc`) and MSVC Build Tools:

```powershell
git clone https://github.com/enchantedglycerin/agy-session-manager.git
cd agy-session-manager
.\build_release.ps1
```

This runs all unit tests, builds the release binary, and outputs `release\AntigravitySessionManager.exe` and `release\SHA256SUMS.txt`.

> **Self-build OAuth note**: OAuth client credentials are not stored in source control. If you want OAuth sign-in and refresh-token renewal in a custom build, copy `.env.example` to `.env` and fill in `AGY_OAUTH_*` before running `.\build_release.ps1`. The pre-built binary on [Releases](https://github.com/enchantedglycerin/agy-session-manager/releases/latest) works out of the box with zero configuration.

</details>
