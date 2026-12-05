@@marker@@; provider=@@provider@@; event=@@event@@
$ErrorActionPreference='Stop'
try {
    $reader=[IO.StreamReader]::new([Console]::OpenStandardInput(),[Text.UTF8Encoding]::new($false),$true)
    $buffer=[char[]]::new(4096)
    $payload=[Text.StringBuilder]::new()
    try {
        while (($n=$reader.Read($buffer,0,$buffer.Length)) -gt 0) {
            if ($payload.Length+$n -gt 2097152) { [Console]::Out.Write('{}'); exit 0 }
            [void]$payload.Append($buffer,0,$n)
        }
    } finally { $reader.Dispose() }
    $manifest=Get-Content -LiteralPath @@manifest@@ -Raw | ConvertFrom-Json
    if ($manifest.product -ne 'WindowDock' -or $manifest.hookProtocol -ne @@protocol@@) { [Console]::Out.Write('{}'); exit 0 }
    $p=[Diagnostics.Process]::new()
    $p.StartInfo.FileName=@@executable@@
    $ticks=(Get-Process -Id $PID).StartTime.ToUniversalTime().Ticks
    $p.StartInfo.Arguments='--agent-hook @@provider@@ --event @@event@@ --event-ticks '+$ticks
    $p.StartInfo.UseShellExecute=$false
    $p.StartInfo.CreateNoWindow=$true
    if ([string]::IsNullOrWhiteSpace($env:WINDOWDOCK_DATA_DIR)) {
        $p.StartInfo.EnvironmentVariables['WINDOWDOCK_DATA_DIR']=@@profile@@
    }
    $p.StartInfo.RedirectStandardInput=$true
    $p.StartInfo.RedirectStandardOutput=$true
    $p.StartInfo.RedirectStandardError=$true
    try {
        [void]$p.Start()
        $bytes=[Text.Encoding]::UTF8.GetBytes($payload.ToString())
        $stream=$p.StandardInput.BaseStream
        $stream.Write($bytes,0,$bytes.Length)
        $stream.Flush()
        $stream.Close()
        if (-not $p.WaitForExit(2200)) { try { $p.Kill() } catch {} }
    } finally { $p.Dispose() }
} catch {}
[Console]::Out.Write('{}')
exit 0
