param([string]$Python)

$ErrorActionPreference = 'Stop'
if (-not $Python) {
    $localPython = Join-Path $PSScriptRoot '.venv\Scripts\python.exe'
    $Python = if (Test-Path -LiteralPath $localPython -PathType Leaf) { $localPython } else { 'python' }
} elseif (Test-Path -LiteralPath $Python -PathType Leaf) {
    $Python = (Resolve-Path -LiteralPath $Python).ProviderPath
}

Push-Location -LiteralPath $PSScriptRoot
try {
    # Pass only individually allowlisted assets, never the entire frontend tree.
    $frontendFiles = @(& $Python -B -X utf8 package_source.py --frontend)
    if ($LASTEXITCODE -ne 0 -or -not $frontendFiles.Count) { throw 'Missing release sources' }
    $assets = @('--add-data', 'relay.ico;.')
    foreach ($asset in $frontendFiles) {
        if ($asset -notmatch '^frontend/[a-zA-Z0-9_.-]+\.(html|css|js)$') { throw "Invalid UI asset $asset" }
        $assets += @('--add-data', "$asset;frontend")
    }
    & $Python -B -X utf8 -m PyInstaller --noconfirm --onefile --windowed --name Relay --icon relay.ico @assets --workpath build --distpath dist --specpath . --log-level WARN relay.py
    if ($LASTEXITCODE -ne 0) { throw 'PyInstaller failed' }

    & $Python -B -X utf8 package_source.py
    if ($LASTEXITCODE -ne 0) { throw 'Source packaging failed' }

    $dist = Join-Path $PSScriptRoot 'dist'
    $exeHash = (Get-FileHash -LiteralPath (Join-Path $dist 'Relay.exe') -Algorithm SHA256).Hash
    $zipHash = (Get-FileHash -LiteralPath (Join-Path $dist 'Relay-source.zip') -Algorithm SHA256).Hash
    $template = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot 'scripts\Verify-Relay.template.ps1'))
    if (-not $template.Contains('@@EXE_SHA256@@') -or -not $template.Contains('@@ZIP_SHA256@@')) {
        throw 'Verifier template is missing SHA256 placeholders'
    }
    $verifier = $template.Replace('@@EXE_SHA256@@', $exeHash).Replace('@@ZIP_SHA256@@', $zipHash)
    $temporary = Join-Path $dist ([System.IO.Path]::GetRandomFileName())
    try {
        [System.IO.File]::WriteAllText($temporary, $verifier)
        Move-Item -LiteralPath $temporary -Destination (Join-Path $dist 'Verify-Relay.ps1') -Force
    } finally {
        [System.IO.File]::Delete($temporary)
    }
    Write-Output "Created dist\Verify-Relay.ps1 for Relay.exe ($exeHash) and Relay-source.zip ($zipHash)"
} finally { Pop-Location }
