param(
    [switch]$SendTest,
    [string]$Python
)

$ErrorActionPreference = 'Stop'
$relayDir = Split-Path -Parent $PSScriptRoot
$localVenvPy = Join-Path $relayDir '.venv\Scripts\python.exe'
if (-not $Python) {
    $Python = if (Test-Path -LiteralPath $localVenvPy -PathType Leaf) { $localVenvPy } else { 'python' }
} elseif (Test-Path -LiteralPath $Python -PathType Leaf) {
    $Python = (Resolve-Path -LiteralPath $Python).ProviderPath
}

$sendFlag = if ($SendTest) { '1' } else { '0' }
$code = @'
import json, sys
import muse_mcp as mcp

send_test = sys.argv[1] == '1'
ex = mcp.Exchange()
try:
    health = ex.request()
except Exception as exc:
    print(f'FAIL | /health: {exc}')
    sys.exit(2)

safe = {
    'ok': health.get('ok'),
    'browserRunning': health.get('browserRunning'),
    'loggedIn': health.get('loggedIn'),
    'composerReady': health.get('composerReady'),
    'models': health.get('models'),
}
print('HEALTH | ' + json.dumps(safe, ensure_ascii=False))

try:
    info = mcp.status(mcp.Exchange())
except Exception as exc:
    print(f'NOT_READY | {exc}')
    sys.exit(1)

print(f"STATUS_OK | model={info['model']} | endpoint={info['endpoint']}")

if send_test:
    reply = mcp.send('Tr\u1ea3 l\u1eddi \u0111\u00fang 1 t\u1eeb: OK', mcp.Exchange())
    print(f'SEND_OK | replyChars={len(reply)} | expectedOK={reply.strip() == "OK"}')
'@

Push-Location -LiteralPath $relayDir
try {
    $code | & $Python -B -X utf8 - $sendFlag
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
