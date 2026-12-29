param([switch]$SideBySide)
$ErrorActionPreference = 'Stop'
$root = [System.IO.Path]::GetFullPath((Split-Path -Parent $PSScriptRoot))
$manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'rust-source-manifest.json') -Raw | ConvertFrom-Json
if (-not $manifest -or @($manifest | Select-Object -Unique).Count -ne $manifest.Count) { throw 'Invalid source manifest' }
Add-Type -AssemblyName System.IO.Compression
$outputDir = if ($SideBySide) { 'dist/updated' } else { 'dist' }
$dist = [System.IO.Directory]::CreateDirectory((Join-Path $root $outputDir)).FullName
$temporary = Join-Path $dist ([System.IO.Path]::GetRandomFileName())
try {
    $stream = [System.IO.File]::Open($temporary, [System.IO.FileMode]::CreateNew)
    $archive = [System.IO.Compression.ZipArchive]::new($stream, [System.IO.Compression.ZipArchiveMode]::Create, $false)
    try {
        foreach ($relative in $manifest) {
            if ($relative -match '(^/|\\|(^|/)\.\.(/|$))') { throw "Invalid source path $relative" }
            $path = [System.IO.Path]::GetFullPath((Join-Path $root $relative))
            if (-not $path.StartsWith($root + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) { throw "Source outside repository $relative" }
            $item = Get-Item -LiteralPath $path
            if ($item.PSIsContainer -or ($item.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) { throw "Redirected source $relative" }
            $entry = $archive.CreateEntry('Relay/' + $relative, [System.IO.Compression.CompressionLevel]::Optimal)
            $entry.LastWriteTime = [System.DateTimeOffset]::new(1980, 1, 1, 0, 0, 0, [System.TimeSpan]::Zero)
            $destination = $entry.Open()
            try { $bytes = [System.IO.File]::ReadAllBytes($path); $destination.Write($bytes, 0, $bytes.Length) } finally { $destination.Dispose() }
        }
    } finally { $archive.Dispose(); $stream.Dispose() }
    Move-Item -LiteralPath $temporary -Destination (Join-Path $dist 'Relay-source.zip') -Force
} finally { if (Test-Path -LiteralPath $temporary) { [System.IO.File]::Delete($temporary) } }
Write-Output ('Packaged ' + $manifest.Count + ' allowlisted source files')
