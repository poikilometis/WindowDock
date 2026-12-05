#Requires -Version 7.0
param([string]$OutputDirectory = (Join-Path $PSScriptRoot '../../dist/rust'))

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$git = @('-c', "safe.directory=$($repo.Replace('\', '/'))", '-C', $repo)
$commit = git @git rev-parse --verify 'HEAD^{commit}'
$manifest = (git @git show ($commit + ':Cargo.toml')) -join [char]10
$version = [regex]::Match($manifest, '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+(?:-[a-z]+\.[0-9]+)?)"\s*$').Groups[1].Value
if (!$version) { throw 'The committed Cargo workspace version is missing.' }

$paths = @(
    'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml',
    'app.ico', 'app.manifest', 'WindowDock.integration.json', 'agent-status.ps1',
    'LICENSE', 'rust'
)
$entries = @(git @git ls-tree -r --full-tree $commit -- @paths)
foreach ($entry in $entries) {
    if ($entry -notmatch '^100(644|755) blob [0-9a-f]+\t' -or
        $entry -match '(^|[\t/])(data|data-rust|target|artifacts|dist|\.agents|\.codex|\.git|\.tools|\.windowdock)(/|$)') {
        throw "Unexpected source entry: $entry"
    }
}
$output = (New-Item -ItemType Directory -Force -Path $OutputDirectory).FullName
$archive = Join-Path $output "WindowDock-$version-source.zip"
if ((Test-Path -LiteralPath $archive) -or (Test-Path -LiteralPath "$archive.sha256")) {
    throw 'Choose a new source-archive output path.'
}
$temporary = Join-Path $output ('.source-' + [Guid]::NewGuid().ToString('N') + '.zip')
$archiveWritten = $false
try {
    git @git archive --format=zip --prefix=WindowDock/ "--output=$temporary" $commit -- @paths
    $hash = (Get-FileHash -LiteralPath $temporary -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$temporary.sha256", "$hash  $([IO.Path]::GetFileName($archive))$([char]10)")
    [IO.File]::Move($temporary, $archive)
    $archiveWritten = $true
    [IO.File]::Move("$temporary.sha256", "$archive.sha256")
} catch {
    if ($archiveWritten) { [IO.File]::Delete($archive) }
    throw
} finally {
    [IO.File]::Delete($temporary)
    [IO.File]::Delete("$temporary.sha256")
}
Write-Output $archive
