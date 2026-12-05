#Requires -Version 7.0
param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '../dist'),
    [switch]$Offline
)

$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot '../rust/tools/Package-Windows.ps1') -OutputDirectory $OutputDirectory -Offline:$Offline
