#Requires -Version 7.0
param(
    [string]$ManifestPath = (Join-Path $PSScriptRoot '../Cargo.toml'),
    [string]$ManifestText
)

$ErrorActionPreference = 'Stop'
if (!$PSBoundParameters.ContainsKey('ManifestText')) {
    $ManifestText = [IO.File]::ReadAllText((Get-Item -LiteralPath $ManifestPath).FullName)
}
$section = [regex]::Match($ManifestText, '(?ms)^[ \t]*\[workspace\.package\][ \t]*(?:#[^\r\n]*)?\r?\n(.*?)(?=^[ \t]*\[|\z)')
$version = [regex]::Match($section.Groups[1].Value, '(?m)^[ \t]*version[ \t]*=[ \t]*"([^"\r\n]+)"[ \t]*(?:\#[^\r\n]*)?\r?$').Groups[1].Value
if ($version -cnotmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(?:-(?:alpha|beta|rc)\.(0|[1-9][0-9]*))?\z') {
    throw 'Set the WindowDock version in Cargo.toml under [workspace.package].'
}
$version
