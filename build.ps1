#Requires -Version 7.0
param(
    [switch]$Test,
    [switch]$Publish,
    [Alias('NoRestore')][switch]$Offline,
    [ValidateSet('win-x64')][string]$RuntimeIdentifier = 'win-x64',
    [string]$OutputDirectory = '',
    [string]$LegacyArchive = ''
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'Build the portable WindowDock desktop application on Windows x64.'
}
$root = $PSScriptRoot
$locked = @('--locked')
if ($Offline) { $locked += '--offline' }
if ($OutputDirectory) { $OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory) }
if ($LegacyArchive) { $LegacyArchive = (Get-Item -LiteralPath $LegacyArchive).FullName }

function Invoke-CheckedCargo {
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed (exit $LASTEXITCODE)." }
}

Push-Location -LiteralPath $root
try {
    if ($Test) {
        $metadata = Invoke-CheckedCargo metadata --format-version 1 --no-deps @locked | ConvertFrom-Json
        $package = $metadata.packages | Where-Object name -CEQ 'windowdock-desktop'
        foreach ($toolchain in @('', ('+' + $package.rust_version))) {
            $prefix = @()
            if ($toolchain) { $prefix += $toolchain }
            Invoke-CheckedCargo @prefix test @locked --workspace --exclude windowdock-desktop
            Invoke-CheckedCargo @prefix test @locked -p windowdock-desktop --bin windowdock '--' --test-threads=1
        }
    }

    if ($Publish -or $Test) {
        $packageDirectory = if ($Publish) {
            if ($OutputDirectory) { $OutputDirectory } else { Join-Path $root 'dist' }
        } else {
            Join-Path $root ('artifacts/rust-build-' + [Guid]::NewGuid().ToString('N'))
        }
        $archive = & (Join-Path $root 'tools/Package-Windows.ps1') -OutputDirectory $packageDirectory -Offline:$Offline
        if ($Test) {
            & (Join-Path $root 'tools/Test-Portable.ps1') -Archive $archive -RunDesktopChecks -LegacyArchive $LegacyArchive -Offline:$Offline
        }
        if ($Publish -or !$OutputDirectory) {
            Write-Output $archive
            return
        }
    }

    Invoke-CheckedCargo build @locked --release -p windowdock-desktop
    $metadata = Invoke-CheckedCargo metadata --format-version 1 --no-deps @locked | ConvertFrom-Json
    $exe = Join-Path $metadata.target_directory 'release/windowdock.exe'
    if ($OutputDirectory) {
        $output = (New-Item -ItemType Directory -Force -Path $OutputDirectory).FullName
        $destination = Join-Path $output 'WindowDock.exe'
        if ([IO.Path]::GetFullPath($exe) -ine [IO.Path]::GetFullPath($destination)) {
            Copy-Item -LiteralPath $exe -Destination $destination -Force
        }
        foreach ($asset in 'WindowDock.integration.json', 'agent-status.ps1') {
            Copy-Item -LiteralPath (Join-Path $root $asset) -Destination $output -Force
        }
        $exe = $destination
    }
    Write-Output $exe
} finally {
    Pop-Location
}
