#Requires -Version 7.0
param([string]$OutputDirectory = (Join-Path $PSScriptRoot '../dist'))

$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot '../rust/tools/Package-Source.ps1') -OutputDirectory $OutputDirectory
