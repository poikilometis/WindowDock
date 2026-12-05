#Requires -Version 7.0
param(
    [Parameter(Mandatory)][string]$Archive,
    [string]$PackageTool = '',
    [string]$LegacyArchive = ''
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$zip = (Get-Item -LiteralPath $Archive).FullName
$version = [regex]::Match([IO.Path]::GetFileName($zip), '^WindowDock-(.+)-rust-win-x64\.zip$').Groups[1].Value
if (!$version) { throw 'Expected a WindowDock Windows x64 archive.' }
if (!$PackageTool) {
    Push-Location -LiteralPath $repo
    try { $metadata = cargo metadata --format-version 1 --no-deps --locked | ConvertFrom-Json }
    finally { Pop-Location }
    $PackageTool = Join-Path $metadata.target_directory 'x86_64-pc-windows-msvc/release/windowdock-package.exe'
}
$test = (New-Item -ItemType Directory -Path (Join-Path $repo ('artifacts/rust-portable-' + [Guid]::NewGuid().ToString('N')))).FullName
$active = Join-Path $test 'first installation'
$other = Join-Path $test 'second installation'
$separateProfile = (New-Item -ItemType Directory -Path (Join-Path $test 'custom profile')).FullName

if (-not ('WindowDockPortableChecks' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class WindowDockPortableChecks
{
    private delegate bool ChildCallback(IntPtr hwnd, IntPtr state);
    [DllImport("user32.dll")] private static extern bool EnumChildWindows(IntPtr hwnd, ChildCallback callback, IntPtr state);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint message, UIntPtr capacity,
        StringBuilder text, uint flags, uint timeout, out UIntPtr copied);

    public static bool ShowsNotes(IntPtr window, uint process)
    {
        bool found = false;
        if (window == IntPtr.Zero || GetWindowThreadProcessId(window, out uint owner) == 0 || owner != process)
            return false;
        EnumChildWindows(window, (hwnd, state) =>
        {
            if (GetWindowThreadProcessId(hwnd, out uint child) == 0 || child != process || !IsWindowVisible(hwnd))
                return true;
            var text = new StringBuilder(2048);
            IntPtr result = SendMessageTimeout(hwnd, 0x000D, (UIntPtr)(uint)text.Capacity, text, 2, 400, out _);
            found = result != IntPtr.Zero && text.ToString().Contains("Portable Rust update fixture", StringComparison.Ordinal);
            return !found;
        }, IntPtr.Zero);
        return found;
    }
}
'@
}

function Start-ProcessFixture([string]$Path, [string[]]$Arguments, [switch]$ConsoleOutput) {
    $info = [Diagnostics.ProcessStartInfo]::new($Path)
    $info.WorkingDirectory = [IO.Path]::GetDirectoryName($Path)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $ConsoleOutput
    $info.RedirectStandardError = $ConsoleOutput
    $null = $info.Environment.Remove('WINDOWDOCK_DATA_DIR')
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    [Diagnostics.Process]::Start($info)
}

function Invoke-ProcessFixture([string]$Path, [string[]]$Arguments, [switch]$ExpectFailure) {
    $process = Start-ProcessFixture $Path $Arguments -ConsoleOutput
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(60000)) { throw "Timed out waiting for $Path." }
        if (($process.ExitCode -ne 0) -ne $ExpectFailure.IsPresent) {
            throw "$Path exited with $($process.ExitCode). $($stderr.GetAwaiter().GetResult())"
        }
        if ($ExpectFailure) { return $stderr.GetAwaiter().GetResult().Trim() }
        $stdout.GetAwaiter().GetResult().Trim()
    } finally { $process.Dispose() }
}

function Wait-Until([scriptblock]$Ready, [string]$Failure) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt 25) {
        if (& $Ready) { return }
        Start-Sleep -Milliseconds 80
    }
    throw $Failure
}

function Find-Fixtures([string]$Path) {
    Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($Path)) -ErrorAction SilentlyContinue |
        Where-Object Path -EQ $Path
}

function Close-Fixture([Diagnostics.Process]$Process) {
    if (!$Process -or $Process.HasExited) { return }
    $null = $Process.CloseMainWindow()
    if (!$Process.WaitForExit(6000)) {
        $Process.Kill()
        $null = $Process.WaitForExit(2000)
    }
}

& $PackageTool verify $zip $active
& $PackageTool verify $zip $other
$exe = Join-Path $active 'Custom WindowDock.exe'
$second = Join-Path $other 'WindowDock.exe'
Move-Item -LiteralPath (Join-Path $active 'WindowDock.exe') -Destination $exe
if ((Invoke-ProcessFixture $exe @('--version')) -cne $version -or
    (Test-Path -LiteralPath (Join-Path $active 'data')) -or
    (Get-ChildItem -LiteralPath $active -Recurse -Filter '*.dll' -File -Force)) {
    throw 'The verified portable package should report its version and run without .NET libraries.'
}

$old = $null
$secondApp = $null
$installer = $null
try {
    Set-Content -LiteralPath (Join-Path $separateProfile 'keep.txt') -Value 'custom profile'
    $old = Start-ProcessFixture $exe @('--data-dir', $separateProfile, '--language', 'en')
    Wait-Until { $old.Refresh(); $old.MainWindowHandle -ne 0 } 'The first isolated app did not open.'
    $secondApp = Start-ProcessFixture $second @('--language', 'en')
    Wait-Until { $secondApp.Refresh(); $secondApp.MainWindowHandle -ne 0 } 'The second isolated app did not open.'

    $job = (New-Item -ItemType Directory -Path (Join-Path $active ('.windowdock-update-' + [Guid]::NewGuid().ToString('N')))).FullName
    $worker = (New-Item -ItemType Directory -Path (Join-Path $job 'worker')).FullName
    $workerExe = Join-Path $worker 'WindowDock.exe'
    Copy-Item -LiteralPath $exe -Destination $workerExe
    Copy-Item -LiteralPath $zip -Destination (Join-Path $job 'release.zip')
    $request = [ordered]@{
        ProcessId = $old.Id
        StartedAt = $old.StartTime.ToUniversalTime().Ticks
        Executable = [IO.Path]::GetFileName($exe)
        Profile = $separateProfile
        Language = 'en'
        Digest = (Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant()
        Notes = @{ Version = $version; Notes = 'Portable Rust update fixture' }
    }
    $request | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $job 'job.json') -Encoding utf8
    $readme = Join-Path $active 'README.md'
    Set-Content -LiteralPath $readme -Value 'previous package contents'
    Set-Content -LiteralPath (Join-Path $active 'extra.txt') -Value 'unlisted file'
    $installer = Start-ProcessFixture $workerExe @('--apply-update') -ConsoleOutput
    $installerError = $installer.StandardError.ReadToEndAsync()
    Wait-Until { Test-Path -LiteralPath (Join-Path $active '.windowdock-update.lock') } 'The update worker did not acquire the install lock.'
    if (!$old.CloseMainWindow() -or !$old.WaitForExit(12000)) { throw 'The update target did not close normally.' }
    if (!$installer.WaitForExit(50000)) { throw 'The Rust update worker timed out.' }
    if ($installer.ExitCode -ne 0) {
        $failure = Get-Content -LiteralPath (Join-Path $separateProfile 'update-failed.txt') -ErrorAction SilentlyContinue
        $detail = if ($installerError.IsCompleted) { $installerError.GetAwaiter().GetResult() }
        throw "The Rust update worker failed. $failure $detail"
    }
    Wait-Until {
        $restarted = @(Find-Fixtures $exe | Where-Object MainWindowHandle -NE ([IntPtr]::Zero))
        $restarted.Count -eq 1 -and [WindowDockPortableChecks]::ShowsNotes($restarted[0].MainWindowHandle, $restarted[0].Id)
    } "The verified package did not restart WindowDock with the What's new tab visible."
    if ((Get-FileHash -LiteralPath $readme).Hash -ne (Get-FileHash -LiteralPath (Join-Path $other 'README.md')).Hash -or
        !(Test-Path -LiteralPath (Join-Path $separateProfile 'groups.json')) -or
        (Get-Content -LiteralPath (Join-Path $separateProfile 'keep.txt')) -ne 'custom profile') {
        throw 'The update did not install the package or keep the custom profile.'
    }
    Write-Output "PASS Rust portable update worker, GUI restart and What's new tab with a renamed executable and custom profile."

    $data = (New-Item -ItemType Directory -Path (Join-Path $active 'data')).FullName
    Set-Content -LiteralPath (Join-Path $data 'keep.txt') -Value 'default profile'
    $uninstall = Join-Path $active 'Uninstall-WindowDock.ps1'
    $windowsPowerShell = Join-Path $env:SystemRoot 'System32/WindowsPowerShell/v1.0/powershell.exe'
    Invoke-ProcessFixture $windowsPowerShell @('-NoProfile', '-NonInteractive', '-File', $uninstall, '-RemoveData', '-WhatIf') | Out-Null
    if (!(Test-Path -LiteralPath $exe) -or !(Test-Path -LiteralPath (Join-Path $data 'keep.txt'))) {
        throw 'The uninstaller preview changed the installation.'
    }
    Invoke-ProcessFixture $windowsPowerShell @('-NoProfile', '-NonInteractive', '-File', $uninstall)
    if ((Test-Path -LiteralPath $exe) -or (Test-Path -LiteralPath $uninstall) -or
        (Test-Path -LiteralPath (Join-Path $active 'WindowDock.uninstall.json')) -or
        !(Test-Path -LiteralPath (Join-Path $active 'extra.txt')) -or
        !(Test-Path -LiteralPath (Join-Path $data 'keep.txt')) -or
        !(Test-Path -LiteralPath (Join-Path $separateProfile 'keep.txt')) -or $secondApp.HasExited) {
        throw 'Uninstall must preserve both profiles, other files, and the second installation.'
    }
    Write-Output 'PASS isolated uninstall and preservation of default and custom profiles.'

    $secondData = Join-Path $other 'data'
    Wait-Until { Test-Path -LiteralPath $secondData } 'The unpackaged development profile was used instead of data/.'
    $outside = (New-Item -ItemType Directory -Path (Join-Path $test 'outside profile')).FullName
    $sentinel = Join-Path $outside 'keep.txt'
    Set-Content -LiteralPath $sentinel -Value 'outside profile'
    $junction = Join-Path $secondData 'linked-history'
    $null = New-Item -ItemType Junction -Path $junction -Target $outside
    $secondUninstall = Join-Path $other 'Uninstall-WindowDock.ps1'
    $denial = Invoke-ProcessFixture $windowsPowerShell @('-NoProfile', '-NonInteractive', '-File', $secondUninstall, '-RemoveData') -ExpectFailure
    if ($denial -notmatch 'link' -or !(Test-Path -LiteralPath $second) -or !(Test-Path -LiteralPath $sentinel)) {
        throw 'Uninstall accepted a linked profile entry.'
    }
    $expectedJunction = Get-Item -LiteralPath $junction
    if ($expectedJunction.Parent.FullName -ne $secondData -or $expectedJunction.LinkType -ne 'Junction') {
        throw 'Unexpected uninstall test junction.'
    }
    [IO.Directory]::Delete($junction)
    Invoke-ProcessFixture $windowsPowerShell @('-NoProfile', '-NonInteractive', '-File', $secondUninstall, '-RemoveData')
    if ((Get-ChildItem -LiteralPath $other -Force) -or !(Test-Path -LiteralPath $sentinel)) {
        throw 'Clean uninstall left package files or removed unrelated data.'
    }
    Write-Output 'PASS default profile removal and rejection of linked profile entries.'
} finally {
    foreach ($process in @(Find-Fixtures $exe) + @($old, $secondApp, $installer)) {
        if ($process) { Close-Fixture $process; $process.Dispose() }
    }
}

if ($LegacyArchive) {
    $legacy = (Get-Item -LiteralPath $LegacyArchive).FullName
    $expected = ((Get-Content -LiteralPath "$legacy.sha256" -Raw).Trim() -split '\s+')[0]
    if ($expected -notmatch '^[0-9a-f]{64}$' -or $expected -ine (Get-FileHash -LiteralPath $legacy).Hash) {
        throw 'The legacy fixture archive differs from its published SHA-256.'
    }
    $prior = Join-Path $test 'legacy installation'
    $source = Join-Path $test 'new Rust package'
    [IO.Compression.ZipFile]::ExtractToDirectory($legacy, $prior)
    & $PackageTool verify $zip $source
    $legacyExe = Join-Path $prior 'My Legacy WindowDock.exe'
    $rustExe = Join-Path $source 'WindowDock.exe'
    Move-Item -LiteralPath (Join-Path $prior 'WindowDock.exe') -Destination $legacyExe
    $keptProfile = (New-Item -ItemType Directory -Path (Join-Path $prior 'data')).FullName
    $kept = Join-Path $keptProfile 'fixture.txt'
    Set-Content -LiteralPath $kept -Value 'legacy profile'
    $before = (Get-FileHash -LiteralPath $legacyExe).Hash
    if ($before -eq (Get-FileHash -LiteralPath $rustExe).Hash) { throw 'The migration fixture must use a real old executable.' }

    $collision = (New-Item -ItemType Directory -Path (Join-Path $prior 'rust-runtime-notices')).FullName
    $unlisted = Join-Path $collision 'COPYRIGHT-library.html'
    Set-Content -LiteralPath $unlisted -Value 'user-owned file'
    $denial = Invoke-ProcessFixture $rustExe @('--migrate-portable', $legacyExe) -ExpectFailure
    if ($denial -notmatch 'unlisted file' -or (Get-FileHash -LiteralPath $legacyExe).Hash -ne $before) {
        throw 'Migration should preserve unlisted conflicts and the previous executable.'
    }
    Remove-Item -LiteralPath $unlisted
    [IO.Directory]::Delete($collision)

    $locked = [IO.File]::Open((Join-Path $prior 'WindowDock.dll'), 'Open', 'Read', 'Read')
    try { Invoke-ProcessFixture $rustExe @('--migrate-portable', $legacyExe) -ExpectFailure | Out-Null }
    finally { $locked.Dispose() }
    if ((Get-FileHash -LiteralPath $legacyExe).Hash -ne $before -or
        !(Test-Path -LiteralPath (Join-Path $prior 'WindowDock.uninstall.json')) -or
        (Get-ChildItem -LiteralPath $prior -Directory -Force -Filter '.windowdock-legacy-backup-*')) {
        throw 'Migration did not roll back a replacement blocked by a locked program file.'
    }

    Invoke-ProcessFixture $rustExe @('--migrate-portable', $legacyExe)
    $backup = @(Get-ChildItem -LiteralPath $prior -Directory -Force -Filter '.windowdock-legacy-backup-*')
    if ($backup.Count -ne 1 -or
        (Get-FileHash -LiteralPath (Join-Path $backup[0].FullName "previous/$([IO.Path]::GetFileName($legacyExe))")).Hash -ne $before -or
        (Get-FileHash -LiteralPath $legacyExe).Hash -ne (Get-FileHash -LiteralPath $rustExe).Hash -or
        (Get-Content -LiteralPath $kept) -ne 'legacy profile' -or
        (Test-Path -LiteralPath (Join-Path $prior 'WindowDock.dll')) -or
        (Test-Path -LiteralPath (Join-Path $prior 'WindowDock.exe'))) {
        throw 'Migration did not preserve the profile, hook entry path, and a backup of the old program.'
    }
    $migrated = Start-ProcessFixture $legacyExe @('--language', 'en')
    try {
        Wait-Until { $migrated.Refresh(); $migrated.MainWindowHandle -ne 0 } 'The migrated application did not open.'
    } finally { Close-Fixture $migrated; $migrated.Dispose() }
    if (!(Test-Path -LiteralPath (Join-Path $keptProfile 'groups.json')) -or (Test-Path -LiteralPath (Join-Path $prior 'data-rust'))) {
        throw 'The migrated application did not use the installed profile.'
    }
    Write-Output 'PASS migration of a real .NET portable archive with an original renamed executable and profile.'
}
