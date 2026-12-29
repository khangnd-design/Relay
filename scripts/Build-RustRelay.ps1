param([switch]$BundleInstaller, [switch]$SkipTests, [switch]$SideBySide)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $root
try {
    if (-not $SkipTests) {
        & cargo fmt --manifest-path src-tauri/Cargo.toml --check
        if ($LASTEXITCODE -ne 0) { throw 'Rust formatting check failed' }
        & cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets --locked -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw 'Rust lint check failed' }
        & cargo test --manifest-path src-tauri/Cargo.toml --locked
        if ($LASTEXITCODE -ne 0) { throw 'Rust tests failed' }
    }
    $outputDir = if ($SideBySide) { 'dist/updated' } else { 'dist' }
    $dist = [System.IO.Directory]::CreateDirectory((Join-Path $root $outputDir)).FullName
    if ($BundleInstaller) {
        & npm ci --ignore-scripts --no-audit --no-fund
        if ($LASTEXITCODE -ne 0) { throw 'Installer dependencies failed' }
        & npm run bundle -- --bundles nsis
        if ($LASTEXITCODE -ne 0) { throw 'NSIS installer build failed' }
        $installer = Get-ChildItem -LiteralPath 'src-tauri/target/release/bundle/nsis' -Filter '*.exe' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if (-not $installer) { throw 'NSIS installer was not produced' }
        Copy-Item -LiteralPath $installer.FullName -Destination (Join-Path $dist 'Relay-setup.exe') -Force
    } else {
        & cargo build --release --locked --manifest-path src-tauri/Cargo.toml
        if ($LASTEXITCODE -ne 0) { throw 'Rust release build failed' }
    }
    Copy-Item -LiteralPath 'src-tauri/target/release/relay.exe' -Destination (Join-Path $dist 'Relay.exe') -Force
    & (Join-Path $PSScriptRoot 'Package-RustSource.ps1') -SideBySide:$SideBySide
    $exeHash = (Get-FileHash -LiteralPath (Join-Path $dist 'Relay.exe') -Algorithm SHA256).Hash
    $zipHash = (Get-FileHash -LiteralPath (Join-Path $dist 'Relay-source.zip') -Algorithm SHA256).Hash
    $template = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Verify-RustRelay.template.ps1'))
    $verifier = $template.Replace('@@EXE_SHA256@@', $exeHash).Replace('@@ZIP_SHA256@@', $zipHash)
    [System.IO.File]::WriteAllText((Join-Path $dist 'Verify-Relay.ps1'), $verifier)
    & (Join-Path $dist 'Verify-Relay.ps1')
    if ($LASTEXITCODE -ne 0) { throw 'Packaged application verification failed' }
    Write-Output "Created $outputDir/Relay.exe and $outputDir/Relay-source.zip with SHA256 $exeHash"
} finally { Pop-Location }
