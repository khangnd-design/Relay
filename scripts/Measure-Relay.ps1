param(
    [Parameter(Mandatory=$true)][string]$Executable,
    [string]$Label = 'Relay',
    [string[]]$Arguments = @('--no-quota-refresh'),
    [string]$Output = '',
    [int]$IdleSeconds = 10
)
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Executable).ProviderPath
$started = [Diagnostics.Stopwatch]::StartNew()
$process = Start-Process -FilePath $exe -ArgumentList $Arguments -PassThru -WindowStyle Hidden
$ownedIds = @($process.Id)
try {
    $ready = $null
    while ($started.Elapsed.TotalSeconds -lt 45) {
        $all = @(Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name)
        do {
            $before = $ownedIds.Count
            $ownedIds = @($ownedIds + @($all | Where-Object {$ownedIds -contains [int]$_.ParentProcessId} | ForEach-Object {[int]$_.ProcessId}) | Select-Object -Unique)
        } while ($ownedIds.Count -gt $before)
        $children = @($all | Where-Object {$ownedIds -contains [int]$_.ProcessId -and $_.Name -eq 'msedgewebview2.exe'})
        if ($children.Count -ge 2) { $ready = [Math]::Round($started.Elapsed.TotalMilliseconds); break }
        if ($process.HasExited) { throw 'Application exited before WebView2 started' }
        Start-Sleep -Milliseconds 100
    }
    if ($null -eq $ready) { throw 'WebView2 startup timed out' }
    Start-Sleep -Seconds $IdleSeconds
    $all = @(Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId)
    do {
        $before = $ownedIds.Count
        $ownedIds = @($ownedIds + @($all | Where-Object {$ownedIds -contains [int]$_.ParentProcessId} | ForEach-Object {[int]$_.ProcessId}) | Select-Object -Unique)
    } while ($ownedIds.Count -gt $before)
    $running = @(Get-Process -Id $ownedIds -ErrorAction SilentlyContinue)
    $result = [pscustomobject]@{
        label = $Label
        executableBytes = (Get-Item -LiteralPath $exe).Length
        webviewStartedMs = $ready
        idleSeconds = $IdleSeconds
        processCount = $running.Count
        workingSetMiB = [Math]::Round(($running | Measure-Object WorkingSet64 -Sum).Sum / 1MB, 2)
        privateMemoryMiB = [Math]::Round(($running | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB, 2)
        measuredAt = (Get-Date).ToString('o')
        startupDefinition = 'At least two WebView2 child processes observed. This is not a first-render measurement.'
    }
    $json = $result | ConvertTo-Json -Depth 4
    if ($Output) { [IO.File]::WriteAllText([IO.Path]::GetFullPath($Output), $json) }
    $json
} finally {
    & (Join-Path $env:SystemRoot 'System32/taskkill.exe') /PID $process.Id /T /F 2>$null | Out-Null
}
