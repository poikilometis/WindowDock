#Requires -Version 5.1
[CmdletBinding(SupportsShouldProcess)]
param([switch]$RemoveData)

$ErrorActionPreference = 'Stop'

function Get-PackageDigest([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    $hash = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '') }
    finally { $hash.Dispose(); $stream.Dispose() }
}

$directory = Get-Item -LiteralPath $PSScriptRoot
$manifestPath = Join-Path $directory.FullName 'WindowDock.uninstall.json'
$manifestFile = Get-Item -LiteralPath $manifestPath
$link = [IO.FileAttributes]::ReparsePoint
if (($directory.Attributes -band $link) -or ($manifestFile.Attributes -band $link) -or $manifestFile.Length -gt 2MB) {
    throw 'Run this script from the extracted portable install directory.'
}
$manifest = [IO.File]::ReadAllText($manifestPath) | ConvertFrom-Json
if ($manifest.product -cne 'WindowDock' -or $manifest.runtime -cne 'rust' -or
    $manifest.format -ne 1 -or $manifest.executableSha256 -notmatch '\A[0-9a-fA-F]{64}\z') {
    throw 'The Rust portable package inventory is invalid.'
}

$candidates = @(Get-ChildItem -LiteralPath $directory.FullName -File -Filter '*.exe' -Force | Where-Object {
    !($_.Attributes -band $link) -and $_.VersionInfo.ProductName -ceq 'WindowDock' -and
    $_.VersionInfo.OriginalFilename -ceq 'WindowDock.exe'
})
if ($candidates.Count -ne 1 -or (Get-PackageDigest $candidates[0].FullName) -ne $manifest.executableSha256) {
    throw 'Expected one WindowDock executable matching this package.'
}
$exe = $candidates[0].FullName
$action = if ($RemoveData) { 'Remove the portable program and its default data folder' } else { 'Remove the portable program' }
if (!$PSCmdlet.ShouldProcess($directory.FullName, $action)) { return }

# Windows keeps the running executable open. Run the package's own Rust worker from
# a private temporary location so it can move and delete the installed executable.
$temp = Join-Path ([IO.Path]::GetTempPath()) ('windowdock-uninstall-' + [Guid]::NewGuid().ToString('N'))
$null = [IO.Directory]::CreateDirectory($temp)
$worker = Join-Path $temp 'WindowDock-worker.exe'
try {
    [IO.File]::Copy($exe, $worker)
    if ((Get-PackageDigest $worker) -ne $manifest.executableSha256) {
        throw 'The copied uninstall worker differs from the package.'
    }
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $worker
    $start.Arguments = '--uninstall-portable "' + $exe + '"'
    if ($RemoveData) { $start.Arguments += ' --remove-data' }
    $start.WorkingDirectory = $temp
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($start)
    try {
        $output = $process.StandardOutput.ReadToEndAsync()
        $errorOutput = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) { throw $errorOutput.GetAwaiter().GetResult().Trim() }
        Write-Output $output.GetAwaiter().GetResult().Trim()
    } finally { $process.Dispose() }
} finally {
    if (Test-Path -LiteralPath $worker -PathType Leaf) { Remove-Item -LiteralPath $worker -Force }
    Remove-Item -LiteralPath $temp
}
