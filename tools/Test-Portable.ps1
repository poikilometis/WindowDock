param([string]$Archive = '', [switch]$RunDesktopChecks)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = ([xml](Get-Content (Join-Path $root 'Directory.Build.props') -Raw)).Project.PropertyGroup.Version
if ($Archive -eq '') { $Archive = Join-Path $root "dist\WindowDock-$version-win-x64.zip" }
$folder = Join-Path $root ('artifacts\portable-test-' + [Guid]::NewGuid().ToString('N'))
[IO.Compression.ZipFile]::ExtractToDirectory([IO.Path]::GetFullPath($Archive), $folder)
$executable = Join-Path $folder 'WindowDock.exe'
$start = [Diagnostics.ProcessStartInfo]::new($executable)
$start.UseShellExecute = $false; $start.CreateNoWindow = $true; $start.RedirectStandardOutput = $true
$start.ArgumentList.Add('--version')
$probe = [Diagnostics.Process]::Start($start)
try {
    $output = $probe.StandardOutput.ReadToEndAsync()
    if (-not $probe.WaitForExit(10000)) { $probe.Kill(); throw 'Portable version probe timed out.' }
    if ($probe.ExitCode -ne 0 -or $output.GetAwaiter().GetResult().Trim() -ne $version) { throw 'Extracted portable app reported the wrong version.' }
} finally { $probe.Dispose() }
if (Test-Path (Join-Path $folder 'data')) { throw '--version unexpectedly wrote user data.' }
if ($RunDesktopChecks) {
    $process = Start-Process -FilePath $executable -ArgumentList '--self-test' -WorkingDirectory $folder -WindowStyle Hidden -PassThru
    if (-not $process.WaitForExit(240000)) { $process.Kill(); throw 'Portable desktop checks timed out.' }
    $report = Join-Path $folder 'artifacts\avalonia-tests.txt'
    if ($process.ExitCode -ne 0 -or -not (Test-Path $report) -or (Get-Content $report -Raw) -notmatch 'ALL AVALONIA CHECKS PASSED') { throw 'Portable desktop checks failed.' }
    Get-Content $report
}

$uninstallManifest = Get-Content -LiteralPath (Join-Path $folder 'WindowDock.uninstall.json') -Raw | ConvertFrom-Json
$zip = [IO.Compression.ZipFile]::OpenRead([IO.Path]::GetFullPath($Archive))
try {
    $zipFiles = @($zip.Entries | Where-Object Name | ForEach-Object { $_.FullName.Replace('\', '/') })
} finally { $zip.Dispose() }
if (Compare-Object -ReferenceObject ($uninstallManifest.files + 'WindowDock.uninstall.json') -DifferenceObject $zipFiles) {
    throw 'The Windows ZIP and its uninstall manifest list different files.'
}
if ((Get-FileHash -LiteralPath $executable).Hash -ne $uninstallManifest.executableSha256) {
    throw 'The portable executable digest differs from its uninstall manifest.'
}

$fresh = $folder + '-clean'
[IO.Compression.ZipFile]::ExtractToDirectory([IO.Path]::GetFullPath($Archive), $fresh)
$data = Join-Path $folder 'data'
$kept = Join-Path $data 'workspace.txt'
$custom = Join-Path $folder 'local-file.txt'
New-Item -ItemType Directory -Path $data | Out-Null
Set-Content -LiteralPath $kept -Value 'saved user data'
Set-Content -LiteralPath $custom -Value 'unlisted file'
$uninstall = Join-Path $folder 'Uninstall-WindowDock.ps1'
& $uninstall -RemoveData -WhatIf
if (!(Test-Path -LiteralPath $executable) -or !(Test-Path -LiteralPath $kept) -or
    (Test-Path -LiteralPath (Join-Path $folder '.windowdock-update.lock'))) {
    throw 'Uninstall preview changed the extracted package or its profile.'
}

function Start-PortableFixture([string]$Path, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($Path)
    $info.WorkingDirectory = [IO.Path]::GetDirectoryName($Path)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    return [Diagnostics.Process]::Start($info)
}

function Wait-PortableProbe([Diagnostics.Process]$Process, [scriptblock]$Ready) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $Process.Refresh()
        if ($Process.HasExited) { throw 'A portable uninstall fixture exited during startup.' }
        if (& $Ready) { return }
        Start-Sleep -Milliseconds 100
    } while ($clock.Elapsed.TotalSeconds -lt 12)
    throw 'A portable uninstall fixture did not start in time.'
}

$fixture = $null
$dock = $null
try {
    if ($RunDesktopChecks) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class WindowDockUninstallCheck
{
    [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr window, uint command);
}
'@
        $fixture = Start-PortableFixture (Join-Path $fresh 'WindowDock.exe') @('--test-window', 'uninstall-fixture')
        Wait-PortableProbe $fixture { $fixture.MainWindowHandle -ne 0 }
        $handle = $fixture.MainWindowHandle
        $owner = [WindowDockUninstallCheck]::GetWindow($handle, 4)
        $dock = Start-PortableFixture $executable @('--crash-probe', $data, $handle.ToInt64().ToString(), $fixture.Id.ToString())
        Wait-PortableProbe $dock { Test-Path -LiteralPath (Join-Path $data 'ready.txt') }
        if ([WindowDockUninstallCheck]::GetWindow($handle, 4) -eq $owner) { throw 'The uninstall fixture did not dock.' }
    }

    $windowsPowerShell = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    & $windowsPowerShell -NoProfile -NonInteractive -File $uninstall
    if ($LASTEXITCODE -ne 0) { throw 'The portable uninstaller failed in Windows PowerShell.' }
    if ($fixture) {
        $fixture.Refresh()
        if (!$dock.HasExited -or $fixture.HasExited -or $fixture.MainWindowHandle -ne $handle -or
            [WindowDockUninstallCheck]::GetWindow($handle, 4) -ne $owner) {
            throw 'Uninstall did not release the docked window back to its original owner.'
        }
    }
} finally {
    foreach ($process in @($dock, $fixture)) {
        if (!$process) { continue }
        if (!$process.HasExited) {
            $null = $process.CloseMainWindow()
            if (!$process.WaitForExit(3000)) { $process.Kill() }
        }
        $process.Dispose()
    }
}
foreach ($file in $zipFiles) {
    if (Test-Path -LiteralPath (Join-Path $folder $file)) { throw "Uninstall left a packaged file: $file" }
}
if (!(Test-Path -LiteralPath $kept) -or !(Test-Path -LiteralPath $custom)) {
    throw 'Uninstall removed the saved profile or an unlisted file.'
}

$cleanData = Join-Path $fresh 'data'
$nested = Join-Path $cleanData 'terminal-history'
New-Item -ItemType Directory -Path $nested | Out-Null
Set-Content -LiteralPath (Join-Path $nested 'snapshot.txt') -Value 'saved history'
$originalExe = (Get-Item -LiteralPath (Join-Path $fresh 'WindowDock.exe')).FullName
$renamedExe = Join-Path $fresh 'Custom WindowDock.exe'
[IO.File]::Move($originalExe, $renamedExe)
& (Join-Path $fresh 'Uninstall-WindowDock.ps1') -RemoveData
if ((Test-Path -LiteralPath $cleanData) -or @(Get-ChildItem -LiteralPath $fresh -Force).Count) {
    throw 'Clean uninstall left saved workspace data or program files.'
}
Write-Host "PASS extracted portable WindowDock $version"
