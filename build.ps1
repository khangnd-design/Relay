param([switch]$BundleInstaller, [switch]$SkipTests)
& (Join-Path $PSScriptRoot 'scripts/Build-RustRelay.ps1') @PSBoundParameters
