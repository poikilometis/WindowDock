#Requires -Version 7.0

$ErrorActionPreference = 'Stop'
if (!$IsWindows -or $env:GITHUB_ACTIONS -cne 'true' -or
    $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or $env:RUNNER_OS -ne 'Windows' -or
    [string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
    throw 'The screen reader fixture requires a disposable GitHub-hosted Windows runner.'
}
if (Get-Process -Name nvda -ErrorAction SilentlyContinue) {
    throw 'The fixture requires a runner with no active NVDA instance.'
}

$scratch = Join-Path $env:RUNNER_TEMP 'windowdock-screen-reader'
New-Item -ItemType Directory -Path $scratch | Out-Null
$installer = Join-Path $scratch 'nvda_2026.3.2.exe'
$portable = Join-Path $scratch 'portable'
$config = Join-Path $scratch 'profile'
# Release and published SHA-256 from NV Access.
# https://www.nvaccess.org/post/nvda-2026-3-2/
$digest = 'daf2abfe6f94ba4cb842d39f1a65224a6c6954ad1cb965332d554b70169bd13e'
Invoke-WebRequest -Uri 'https://download.nvaccess.org/releases/2026.3.2/nvda_2026.3.2.exe' -OutFile $installer -TimeoutSec 120
if ((Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash -ine $digest) {
    throw 'The NVDA download differs from the release published by NV Access.'
}
Write-Host 'Creating the verified NVDA 2026.3.2 portable copy.'
$prepare = Start-Process -FilePath $installer -ArgumentList @('--create-portable-silent', "--portable-path=`"$portable`"") -WindowStyle Hidden -PassThru
try {
    if (!$prepare.WaitForExit(90000)) {
        throw 'NVDA did not finish creating its portable copy.'
    }
    if ($prepare.ExitCode -ne 0) {
        throw "NVDA portable preparation exited with code $($prepare.ExitCode)."
    }
} finally {
    if (!$prepare.HasExited) { $prepare.Kill($true) }
    $prepare.Dispose()
}
$reader = Join-Path $portable 'nvda.exe'
if (!(Test-Path -LiteralPath $reader -PathType Leaf)) {
    throw 'Expected nvda.exe at the root of the portable copy.'
}

New-Item -ItemType Directory -Path $config | Out-Null
@'
[general]
language = en
saveConfigurationOnExit = False
askToExit = False
playStartAndExitSounds = False
showWelcomeDialogAtStartup = False
preventDisplayTurningOff = False
[speechViewer]
showSpeechViewerAtStartup = True
[mouse]
enableMouseTracking = False
[update]
autoCheck = False
startupNotification = False
allowUsageStats = False
askedAllowUsageStats = True
'@ | Set-Content -LiteralPath (Join-Path $config 'nvda.ini') -Encoding utf8NoBOM

$env:WINDOWDOCK_NVDA_FIXTURE_EXE = $reader
$env:WINDOWDOCK_NVDA_FIXTURE_CONFIG = $config
$env:WINDOWDOCK_NVDA_FIXTURE_REPORT = Join-Path $scratch 'announcements.json'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    cargo test --locked -p windowdock-desktop --test desktop accessibility::nvda_announces_workspace_controls -- --ignored --exact --nocapture --test-threads=1
    if ($LASTEXITCODE -ne 0) { throw 'The NVDA workspace accessibility check failed.' }
} finally {
    Pop-Location
    Remove-Item Env:WINDOWDOCK_NVDA_FIXTURE_EXE, Env:WINDOWDOCK_NVDA_FIXTURE_CONFIG, Env:WINDOWDOCK_NVDA_FIXTURE_REPORT
}
