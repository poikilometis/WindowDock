#Requires -Version 5.1
[CmdletBinding(SupportsShouldProcess)]
param([switch]$RemoveData)

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($PSScriptRoot)
$prefix = $root.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
$originalExe = Join-Path $root 'WindowDock.exe'
$manifestPath = Join-Path $root 'WindowDock.uninstall.json'
$lockPath = Join-Path $root '.windowdock-update.lock'
$data = Join-Path $root 'data'
$reparsePoint = [IO.FileAttributes]::ReparsePoint
$directory = [IO.FileAttributes]::Directory
$comparison = [StringComparison]::OrdinalIgnoreCase

function Get-PlainAttributes([string]$Path) {
    if (!$Path.StartsWith($prefix, $comparison)) { throw "Path outside the install folder: $Path" }
    $current = $root
    foreach ($part in $Path.Substring($prefix.Length).Split([IO.Path]::DirectorySeparatorChar)) {
        $current = Join-Path $current $part
        try {
            $attributes = [IO.File]::GetAttributes($current)
        } catch [IO.FileNotFoundException], [IO.DirectoryNotFoundException] {
            return $null
        }
        if ($attributes -band $reparsePoint) { throw "The install path contains a link: $current" }
    }
    return $attributes
}

function Get-PackagePath([string]$Relative) {
    $parts = $Relative -split '[\\/]'
    $invalid = [IO.Path]::GetInvalidFileNameChars()
    foreach ($part in $parts) {
        if ($part -in '', '.', '..' -or $part.IndexOfAny($invalid) -ge 0 -or
            $part -cne $part.TrimEnd(' ', '.') -or
            $part -match '^(CON|PRN|AUX|NUL|COM[1-9\u00B9\u00B2\u00B3]|LPT[1-9\u00B9\u00B2\u00B3])(?:\.|$)') {
            throw "Invalid package path: $Relative"
        }
    }
    if ($parts[0] -in 'data', '.git', 'WindowDock.uninstall.json' -or
        $parts[0].StartsWith('.windowdock-update', $comparison)) {
        throw "Reserved package path: $Relative"
    }
    return Join-Path $root ($parts -join '\')
}

function Find-Executable([string]$Digest) {
    # The portable updater preserves an apphost that has been renamed.
    $appHosts = @(Get-ChildItem -LiteralPath $root -File -Filter '*.exe' -Force | Where-Object {
        !($_.Attributes -band $reparsePoint) -and
        ($_.FullName -eq $originalExe -or $_.VersionInfo.OriginalFilename -eq 'WindowDock.dll')
    })
    if (!$appHosts.Count) { return $originalExe }
    if ($appHosts.Count -ne 1) { throw 'Several WindowDock executables share this folder. Use a separate folder for each copy.' }
    if ((Get-FileHash -LiteralPath $appHosts[0].FullName).Hash -ne $Digest) {
        throw 'The WindowDock executable differs from this package.'
    }
    return $appHosts[0].FullName
}

function Get-InstallProcesses([string]$Executable) {
    Get-CimInstance Win32_Process -Property ProcessId, ExecutablePath, CreationDate |
        Where-Object { $_.ExecutablePath -and $_.ExecutablePath.Equals($Executable, $comparison) }
}

function Close-WindowDock([string]$Executable) {
    $processName = [IO.Path]::GetFileNameWithoutExtension($Executable)
    foreach ($entry in @(Get-InstallProcesses $Executable)) {
        $app = Get-Process -Id $entry.ProcessId -ErrorAction SilentlyContinue
        if (!$app) { continue }
        try {
            if ($app.HasExited -or $app.ProcessName -ne $processName -or
                [Math]::Abs(($app.StartTime - $entry.CreationDate).TotalMilliseconds) -gt 1) { continue }
            if ($app.MainWindowHandle -ne [IntPtr]::Zero -and !$app.CloseMainWindow() -and !$app.HasExited) {
                throw 'Close this WindowDock window before uninstalling.'
            }
        } finally { $app.Dispose() }
    }

    $timer = [Diagnostics.Stopwatch]::StartNew()
    while (@(Get-InstallProcesses $Executable).Count -gt 0) {
        if ($timer.Elapsed.TotalSeconds -ge 15) {
            throw 'WindowDock is still running. Close it and run the uninstaller again.'
        }
        Start-Sleep -Milliseconds 250
    }
}

function Read-ProfileTree([string]$Path) {
    foreach ($child in [IO.Directory]::EnumerateFileSystemEntries($Path)) {
        if ((Get-PlainAttributes $child) -band $directory) { Read-ProfileTree $child }
        else { [pscustomobject]@{ Path = $child; Directory = $false } }
    }
    [pscustomobject]@{ Path = $Path; Directory = $true }
}

function Remove-PackageFile([string]$Path) {
    $attributes = Get-PlainAttributes $Path
    if ($null -eq $attributes) { return }
    if ($attributes -band $directory) { throw "Expected a package file: $Path" }
    [IO.File]::Delete($Path)
}

function Remove-EmptyDirectory([string]$Path) {
    if ((Get-PlainAttributes $Path) -band $directory) {
        $firstChild = [IO.Directory]::EnumerateFileSystemEntries($Path) | Select-Object -First 1
        if (!$firstChild) { [IO.Directory]::Delete($Path) }
    }
}

if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { throw 'This uninstaller runs on Windows.' }
if ([IO.File]::GetAttributes($root) -band $reparsePoint) { throw 'Use the actual install folder to run the uninstaller.' }
if (Test-Path -LiteralPath (Join-Path $root 'WindowDock.sln')) { throw 'Run this script from an extracted Windows ZIP.' }

$action = if ($RemoveData) { 'Remove WindowDock and its saved workspace data' } else { 'Remove WindowDock' }
if (!$PSCmdlet.ShouldProcess($root, $action)) { return }

# The desktop app uses this lock to avoid starting during a portable update.
$null = Get-PlainAttributes $lockPath
$lock = [IO.FileStream]::new($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite,
    [IO.FileShare]::None, 1, [IO.FileOptions]::DeleteOnClose)
try {
    $null = Get-PlainAttributes $manifestPath
    $manifest = [IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
    if ($manifest.product -cne 'WindowDock' -or $manifest.format -ne 1 -or
        $manifest.files -isnot [array] -or $manifest.executableSha256 -notmatch '\A[0-9a-f]{64}\z') {
        throw 'The portable package manifest is invalid.'
    }
    $paths = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    $directories = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
    foreach ($relative in $manifest.files) {
        if ($relative -isnot [string]) { throw 'The portable package manifest contains an invalid entry.' }
        $path = Get-PackagePath $relative
        if (!$paths.Add($path)) { throw "Duplicate package path: $relative" }
        if ((Get-PlainAttributes $path) -band $directory) { throw "Expected a package file: $path" }
        for ($parent = [IO.Path]::GetDirectoryName($path); $parent -ne $root; $parent = [IO.Path]::GetDirectoryName($parent)) {
            $null = $directories.Add($parent)
        }
    }
    foreach ($required in 'WindowDock.exe', 'WindowDock.dll', 'WindowDock.integration.json', 'Uninstall-WindowDock.ps1') {
        if (!$paths.Contains((Join-Path $root $required))) { throw "Missing package entry: $required" }
    }
    $exe = Find-Executable $manifest.executableSha256
    Close-WindowDock $exe
    $profileEntries = @()
    if ($RemoveData) {
        $attributes = Get-PlainAttributes $data
        if ($null -ne $attributes) {
            if (!($attributes -band $directory)) { throw "Expected a profile folder: $data" }
            $profileEntries = @(Read-ProfileTree $data)
        }
    }

    # Delete the executable first. Windows keeps a running executable locked.
    Remove-PackageFile $exe
    $scriptPath = Join-Path $root 'Uninstall-WindowDock.ps1'
    foreach ($path in $paths) {
        if ($path -ne $exe -and $path -ne $scriptPath) { Remove-PackageFile $path }
    }
    foreach ($folder in $directories | Sort-Object -Property Length -Descending) {
        Remove-EmptyDirectory $folder
    }
    foreach ($entry in $profileEntries) {
        if ($entry.Directory) { Remove-EmptyDirectory $entry.Path }
        else { Remove-PackageFile $entry.Path }
    }
    if ($RemoveData -and (Test-Path -LiteralPath $data)) { throw "Saved workspace data still exists in $data" }
    Remove-PackageFile $manifestPath
    Remove-PackageFile $scriptPath
    Write-Host "WindowDock removed from $root"
} finally { $lock.Dispose() }
