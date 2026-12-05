#Requires -Version 7.0
param([Parameter(Mandatory)][string]$OutputPath)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$version = & (Join-Path $PSScriptRoot 'Get-WorkspaceVersion.ps1')
$changelog = [IO.File]::ReadAllText((Join-Path $root 'docs/CHANGELOG.md')).Replace("`r`n", "`n")
$pattern = '(?ms)^##[ \t]+' + [regex]::Escape($version) + '(?:[ \t]+[^\n]*)?\n(.*?)(?=^##[ \t]|\z)'
$entry = [regex]::Match($changelog, $pattern)
if (-not $entry.Success) { throw "No changelog entry for $version." }
$downloadNotes = @(
    '## Downloads', '',
    '- **Windows x64 portable ZIP.** Extract the entire archive and run `WindowDock.exe`. The Rust executable includes all interface locales.',
    '- **Source ZIP.** Committed Rust source and build scripts for this release.',
    '- **SHA-256 files.** Verify the archives before extracting them. Build provenance is available through GitHub artifact attestations.', '',
    'If you use a .NET portable build, migrate from a separate extraction of the new ZIP so your existing executable path, profile and hooks are preserved. [Migration guide](https://github.com/poikilometis/WindowDock/blob/main/rust/PORTABLE.md#migrate-a-net-portable-installation)', '',
    'Native docking currently supports Windows x64. Linux and macOS native backends remain on the roadmap. This Windows build is unsigned.'
) -join "`n"
$body = $entry.Groups[1].Value.Trim() + "`n`n" + $downloadNotes
$path = [IO.Path]::GetFullPath($OutputPath)
New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($path)) -Force | Out-Null
[IO.File]::WriteAllText($path, $body + "`n", [Text.UTF8Encoding]::new($false))
