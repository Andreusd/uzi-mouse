<#
.SYNOPSIS
    Builds and installs UziMouse on Windows.
.DESCRIPTION
    Builds the release binary, installs it to %LOCALAPPDATA%\UziMouse\uzimouse.exe,
    adds the directory to the user PATH, initializes config.toml, optionally registers
    autostart in HKCU\...\Run, and runs `uzimouse check`.
#>
[CmdletBinding()]
param(
    [switch]$Autostart,
    [switch]$AddFirewallRule,
    [switch]$StartNow
)

$ErrorActionPreference = "Stop"

$ProjectDir = Split-Path -Parent $PSScriptRoot
$InstallDir = Join-Path $env:LOCALAPPDATA "UziMouse"
$BinDest = Join-Path $InstallDir "uzimouse.exe"

# Ensure Cargo is on PATH if installed in default rustup location
$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if ((Test-Path $CargoBin) -and ($env:PATH -notlike "*$CargoBin*")) {
    $env:PATH = "$CargoBin;$env:PATH"
}

Write-Host "==> Building UziMouse (release)..." -ForegroundColor Cyan
Push-Location $ProjectDir
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}

# Stop any running instance cleanly before overwriting the binary
$existing = Get-Process -Name "uzimouse" -ErrorAction SilentlyContinue
if ($existing) {
    Write-Host "==> Stopping running UziMouse process..." -ForegroundColor Yellow
    $existing | Stop-Process -Force
    Start-Sleep -Milliseconds 300
}

Write-Host "==> Installing binary to $BinDest..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
Copy-Item -Force (Join-Path $ProjectDir "target\release\uzimouse.exe") $BinDest

# Add install directory to user PATH if missing
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ([string]::IsNullOrWhiteSpace($UserPath)) {
    [Environment]::SetEnvironmentVariable("Path", $InstallDir, "User")
} elseif ($UserPath -notlike "*$InstallDir*") {
    [Environment]::SetEnvironmentVariable("Path", "$UserPath;$InstallDir", "User")
    Write-Host "    Added $InstallDir to user PATH (open a new terminal to use `uzimouse` directly)." -ForegroundColor Gray
}

Write-Host "==> Creating default config (if not present)..." -ForegroundColor Cyan
& $BinDest init-config

if ($Autostart) {
    Write-Host "==> Enabling Start with Windows (HKCU Run)..." -ForegroundColor Cyan
    $RunKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
    Set-ItemProperty -Path $RunKey -Name "UziMouse" -Value "`"$BinDest`" run --hide-console"
}

if ($AddFirewallRule) {
    Write-Host "==> Adding Windows Firewall inbound rule for LAN Remote (TCP 8787, Private)..." -ForegroundColor Cyan
    try {
        $ruleName = "UziMouse LAN Remote"
        $existingRule = Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue
        if (-not $existingRule) {
            New-NetFirewallRule `
                -DisplayName $ruleName `
                -Direction Inbound `
                -Protocol TCP `
                -LocalPort 8787 `
                -Profile Private `
                -Action Allow | Out-Null
            Write-Host "    Firewall rule created." -ForegroundColor Green
        } else {
            Write-Host "    Firewall rule already exists." -ForegroundColor Gray
        }
    } catch {
        Write-Warning "Could not create Windows Firewall rule (run PowerShell as Administrator to apply): $_"
    }
}

Write-Host ""
Write-Host "==> Running diagnostics:" -ForegroundColor Cyan
& $BinDest check

if ($StartNow) {
    Write-Host ""
    Write-Host "==> Starting UziMouse in background..." -ForegroundColor Cyan
    Start-Process -FilePath $BinDest -ArgumentList "run", "--hide-console" -WindowStyle Hidden
}
