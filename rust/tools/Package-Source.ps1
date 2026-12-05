#Requires -Version 7.0
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../../dist/rust'),
    [switch]$Flat
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$git = @('-c', "safe.directory=$($repo.Replace('\', '/'))", '-c', 'core.quotepath=false', '-C', $repo)
$commit = git @git rev-parse --verify 'HEAD^{commit}'
if ($LASTEXITCODE -ne 0) { throw 'Source export requires a committed Git checkout.' }
$manifest = (git @git show ($commit + ':Cargo.toml')) -join [char]10
if ($LASTEXITCODE -ne 0) { throw 'The committed Cargo manifest is unavailable.' }
$version = & (Join-Path $repo 'tools/Get-WorkspaceVersion.ps1') -ManifestText $manifest

$paths = @(
    'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml',
    'app.ico', 'app.manifest', 'WindowDock.integration.json', 'agent-status.ps1',
    '.editorconfig', '.gitattributes', '.gitignore', 'LICENSE', 'README.md',
    'CONTRIBUTING.md', 'CODE_OF_CONDUCT.md', 'SECURITY.md', 'OPTIMIZATION.md', 'build.ps1',
    'rust', 'tools', 'docs', 'assets', '.github'
)
$entries = @(git @git ls-tree -r --full-tree $commit -- @paths)
if ($LASTEXITCODE -ne 0) { throw 'Could not list the committed release source.' }
foreach ($entry in $entries) {
    if ($entry -notmatch '^100(644|755) blob [0-9a-f]+\t' -or
        $entry -match '(^|[\t/])(data|data-rust|target|artifacts|dist|\.agents|\.codex|\.git|\.tools|\.windowdock|\.env(?:\.[^/]*)?)(/|$)') {
        throw "Unexpected source entry: $entry"
    }
    $relative = ($entry -split "`t", 2)[1].Trim('"')
    if ($relative -match '^(docs|assets)/' -and [IO.Path]::GetExtension($relative) -notin '.md', '.png', '.svg', '.webp') {
        throw "Unexpected documentation or media file: $relative"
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
    $prefix = if ($Flat) { '' } else { 'WindowDock/' }
    git @git archive --format=zip "--prefix=$prefix" "--output=$temporary" $commit -- @paths
    if ($LASTEXITCODE -ne 0) { throw 'Git could not archive the committed Rust source.' }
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
