#Requires -Version 7.0
param(
    [Parameter(Mandatory)] [string]$Directory,
    [switch]$IncludeMacOS
)

$ErrorActionPreference = 'Stop'
$version = & (Join-Path $PSScriptRoot 'Get-WorkspaceVersion.ps1')
$archives = @(
    "WindowDock-$version-rust-win-x64.zip"
    "WindowDock-$version-source.zip"
    "WindowDock-$version-linux-x64.tar.gz"
    "WindowDock-$version-linux-arm64.tar.gz"
    "windowdock_${version}_amd64.deb"
    "windowdock_${version}_arm64.deb"
)
if ($IncludeMacOS) {
    $archives += @("WindowDock-$version-macos-x64.zip", "WindowDock-$version-macos-arm64.zip")
}

$expected = @($archives | ForEach-Object {
    $_
    "$_.sha256"
})
$actual = @(Get-ChildItem -LiteralPath $Directory -Force)
if ($actual.Count -ne $expected.Count -or
    @($actual | Where-Object { $_.PSIsContainer -or $_.Name -CNotIn $expected }).Count) {
    throw 'The downloaded release files do not match the platform and architecture list.'
}

foreach ($archive in $archives) {
    $path = Join-Path $Directory $archive
    $checksum = (Get-Content -LiteralPath "$path.sha256" -Raw).Trim() -split '\s+', 2
    if ($checksum.Count -ne 2 -or $checksum[0] -cnotmatch '^[0-9a-f]{64}$' -or
        $checksum[1] -cne $archive -or
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ine $checksum[0]) {
        throw "Checksum mismatch: $archive"
    }
    Get-Item -LiteralPath $path, "$path.sha256"
}
