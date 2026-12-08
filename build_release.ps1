# Reproducible Windows x64 release build script for Antigravity Session Manager
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$TauriDir = Join-Path $Root "src-tauri"
$ReleaseDir = Join-Path $Root "release"
$EnvFile = Join-Path $Root ".env"

# Load optional local .env variables for compile-time OAuth client configuration
if (Test-Path $EnvFile) {
    Write-Host "[0/3] Loading build environment from .env..." -ForegroundColor DarkCyan
    foreach ($rawLine in Get-Content -Path $EnvFile) {
        $line = $rawLine.Trim()
        if (-not $line -or $line.StartsWith("#")) { continue }
        $idx = $line.IndexOf("=")
        if ($idx -le 0) { continue }
        $key = $line.Substring(0, $idx).Trim()
        if ($key.StartsWith("export ")) {
            $key = $key.Substring(7).Trim()
        }
        $val = $line.Substring($idx + 1).Trim()
        if ($val.Length -ge 2 -and (
            ($val.StartsWith('"') -and $val.EndsWith('"')) -or
            ($val.StartsWith("'") -and $val.EndsWith("'"))
        )) {
            $val = $val.Substring(1, $val.Length - 2)
        }
        if ($key) {
            [Environment]::SetEnvironmentVariable($key, $val, "Process")
        }
    }
}

Write-Host "[1/3] Running Rust unit tests..." -ForegroundColor Cyan
Push-Location $TauriDir
try {
    cargo test
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/3] Compiling optimized native Windows x64 release binary..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
} finally {
    Pop-Location
}

Write-Host "[3/3] Staging release artifact and SHA-256 checksum..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $ReleaseDir | Out-Null
$BuiltExe = Join-Path $TauriDir "target\release\AntigravitySessionManager.exe"
$OutExe = Join-Path $ReleaseDir "AntigravitySessionManager.exe"
Copy-Item -Path $BuiltExe -Destination $OutExe -Force

$Hash = (Get-FileHash -Algorithm SHA256 -Path $OutExe).Hash.ToLowerInvariant()
Set-Content -Path (Join-Path $ReleaseDir "SHA256SUMS.txt") -Value "$Hash  AntigravitySessionManager.exe" -Encoding Ascii

$SizeMB = [math]::Round((Get-Item $OutExe).Length / 1MB, 2)
Write-Host "[OK] Release ready: $OutExe ($SizeMB MB, SHA256=$Hash)" -ForegroundColor Green
