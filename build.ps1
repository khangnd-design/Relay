param([switch]$BundleInstaller, [switch]$SkipTests, [switch]$SideBySide)
& (Join-Path $PSScriptRoot 'scripts/Build-RustRelay.ps1') @PSBoundParameters
