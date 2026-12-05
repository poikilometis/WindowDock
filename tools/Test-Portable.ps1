#Requires -Version 7.0
param(
    [string]$Archive = '',
    [switch]$RunDesktopChecks,
    [string]$LegacyArchive = '',
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = Split-Path -Parent $PSScriptRoot
if (!$Archive) {
    $version = & (Join-Path $PSScriptRoot 'Get-WorkspaceVersion.ps1')
    $Archive = Join-Path $repo "dist/WindowDock-$version-rust-win-x64.zip"
}
$Archive = (Get-Item -LiteralPath $Archive).FullName
if ($LegacyArchive) { $LegacyArchive = (Get-Item -LiteralPath $LegacyArchive).FullName }
$locked = @('--locked')
if ($Offline) { $locked += '--offline' }

Push-Location -LiteralPath $repo
try {
    $metadata = cargo metadata @locked --format-version 1 --no-deps | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Could not locate Rust package tools.' }
    $packageTool = Join-Path $metadata.target_directory 'x86_64-pc-windows-msvc/release/windowdock-package.exe'
    & (Join-Path $repo 'rust/tools/Test-Portable.ps1') -Archive $Archive -PackageTool $packageTool -LegacyArchive $LegacyArchive
    if ($RunDesktopChecks) {
        $minimum = ($metadata.packages | Where-Object name -CEQ 'windowdock-desktop').rust_version
        $fixture = Join-Path $repo ('artifacts/rust-native-' + [Guid]::NewGuid().ToString('N'))
        & $packageTool verify $Archive $fixture
        if ($LASTEXITCODE -ne 0) { throw 'Verification of the native test fixture failed.' }
        $previousPackagedExe = $env:WINDOWDOCK_TEST_PACKAGED_EXE
        try {
            $env:WINDOWDOCK_TEST_PACKAGED_EXE = Join-Path $fixture 'WindowDock.exe'
            cargo test @locked -p windowdock-desktop --test desktop -- --test-threads=1
            if ($LASTEXITCODE -ne 0) { throw 'The packaged desktop checks failed.' }
            cargo "+$minimum" test @locked -p windowdock-desktop --test desktop -- --test-threads=1
            if ($LASTEXITCODE -ne 0) { throw "The packaged desktop checks failed on Rust $minimum." }
        } finally {
            $env:WINDOWDOCK_TEST_PACKAGED_EXE = $previousPackagedExe
        }
    }
} finally {
    Pop-Location
}
