#Requires -Version 7.0
param([Parameter(Mandatory)][string]$Destination)

$ErrorActionPreference = 'Stop'
$output = [IO.Path]::GetFullPath($Destination)
if (Test-Path -LiteralPath $output) { throw 'Choose a new source export directory.' }
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('windowdock-source-' + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $temporary
$archive = $null
try {
    $archive = & (Join-Path $PSScriptRoot '../rust/tools/Package-Source.ps1') -OutputDirectory $temporary -Flat
    [IO.Compression.ZipFile]::ExtractToDirectory($archive, $output)
    Write-Output $output
} finally {
    if ($archive) {
        [IO.File]::Delete($archive)
        [IO.File]::Delete("$archive.sha256")
    }
    [IO.Directory]::Delete($temporary)
}
