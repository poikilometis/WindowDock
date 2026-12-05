#Requires -Version 7.0
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../../dist/rust'),
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$target = 'x86_64-pc-windows-msvc'
$staticRuntime = "target.$target.rustflags=['-C','target-feature=+crt-static']"
$locked = @('--locked')
if ($Offline) { $locked += '--offline' }
$output = (New-Item -ItemType Directory -Force -Path $OutputDirectory).FullName
if ((Get-Item -LiteralPath $output).Attributes -band [IO.FileAttributes]::ReparsePoint) {
    throw 'Choose a regular output directory.'
}

function Write-ThirdPartyNotices($Metadata, [string]$Directory) {
    $package = $Metadata.packages | Where-Object name -eq 'windowdock-desktop'
    $nodes = @{}
    foreach ($node in $Metadata.resolve.nodes) { $nodes[$node.id] = $node }
    $dependencies = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $remaining = [Collections.Generic.Queue[string]]::new()
    $remaining.Enqueue($package.id)
    while ($remaining.Count) {
        $id = $remaining.Dequeue()
        if (!$dependencies.Add($id)) { continue }
        foreach ($dep in $nodes[$id].deps) {
            # Proc macros may produce code embedded in the binary. Include normal and
            # build dependencies from the selected target and exclude test-only crates.
            if ($dep.dep_kinds | Where-Object kind -ne 'dev') { $remaining.Enqueue($dep.pkg) }
        }
    }
    $notices = [Text.StringBuilder]::new()
    $null = $notices.AppendLine('WindowDock third-party notices for Windows x64')
    $null = $notices.AppendLine('Rust standard library notices are in rust-runtime-notices/.')
    foreach ($item in $Metadata.packages | Where-Object { $_.source -and $dependencies.Contains($_.id) } | Sort-Object name, version) {
        $manifestDirectory = [IO.Path]::GetDirectoryName($item.manifest_path)
        $null = $notices.AppendLine().AppendLine("$($item.name) $($item.version) — $($item.license)")
        $null = $notices.AppendLine("https://crates.io/crates/$($item.name)/$($item.version)")
        $files = @(Get-ChildItem -LiteralPath $manifestDirectory -File |
            Where-Object Name -Match '^(license|copyright|notice|copying|unlicense)([._-]|$)' |
            Select-Object -ExpandProperty FullName)
        if ($item.license_file) { $files += Join-Path $manifestDirectory $item.license_file }
        foreach ($file in $files | Sort-Object -Unique) {
            $null = $notices.AppendLine([IO.Path]::GetFileName($file)).AppendLine([IO.File]::ReadAllText($file))
        }
    }
    [IO.File]::WriteAllText((Join-Path $Directory 'THIRD-PARTY-NOTICES.txt'), $notices.ToString())

    $sysroot = rustc --print sysroot
    $standard = Join-Path $sysroot 'share/doc/rust'
    $runtimeNotices = (New-Item -ItemType Directory -Path (Join-Path $Directory 'rust-runtime-notices')).FullName
    Copy-Item -LiteralPath (Join-Path $standard 'COPYRIGHT-library.html') -Destination $runtimeNotices
    $licences = (New-Item -ItemType Directory -Path (Join-Path $runtimeNotices 'licenses')).FullName
    foreach ($file in Get-ChildItem -LiteralPath (Join-Path $standard 'licenses') -File) {
        Copy-Item -LiteralPath $file.FullName -Destination $licences
    }
}

$stage = Join-Path $output ('.stage-' + [Guid]::NewGuid().ToString('N'))
Push-Location -LiteralPath $repo
try {
    cargo build @locked --release --target $target --config $staticRuntime -p windowdock-desktop -p windowdock-updates --bins
    if ($LASTEXITCODE -ne 0) { throw 'The Rust portable build failed.' }
    $metadata = cargo metadata @locked --format-version 1 --filter-platform $target | ConvertFrom-Json -AsHashtable
    if ($LASTEXITCODE -ne 0) { throw 'Could not inspect the locked Rust dependencies.' }
    $build = Join-Path $metadata.target_directory "$target/release"
    New-Item -ItemType Directory -Path $stage | Out-Null
    Copy-Item -LiteralPath (Join-Path $build 'windowdock.exe') -Destination (Join-Path $stage 'WindowDock.exe')
    foreach ($asset in 'LICENSE', 'WindowDock.integration.json', 'agent-status.ps1') {
        Copy-Item -LiteralPath (Join-Path $repo $asset) -Destination $stage
    }
    Copy-Item -LiteralPath (Join-Path $repo 'rust/PORTABLE.md') -Destination (Join-Path $stage 'README.md')
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Uninstall-WindowDock.ps1') -Destination $stage
    Write-ThirdPartyNotices $metadata $stage
    & (Join-Path $build 'windowdock-package.exe') build $stage $output
    if ($LASTEXITCODE -ne 0) { throw 'The Rust portable package could not be written.' }
} finally {
    Pop-Location
    if (Test-Path -LiteralPath $stage) {
        $temporary = Get-Item -LiteralPath $stage
        if ($temporary.Parent.FullName -eq $output -and $temporary.Name -match '^\.stage-[0-9a-f]{32}$' -and
            !($temporary.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $temporary.FullName -Recurse -Force
        }
    }
}
