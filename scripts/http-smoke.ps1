<#
.SYNOPSIS
Smoke checks for mcp-parallax's HTTP transport (docs/decisions/http-transport.md).

.DESCRIPTION
Prints one PASS or FAIL line per check: no token gives 401, wrong token gives 401,
initialize gives 200 with serverInfo, tools/list includes verify, check and decide,
and a foreign Host gives 403 (skipped when -Url is not loopback). With -LogFile, also
checks that the token does not appear in that file. The token is never printed.

.EXAMPLE
.\scripts\http-smoke.ps1 -Url http://127.0.0.1:8787/mcp -TokenFile $env:USERPROFILE\.parallax-http\token
#>
param(
    [Parameter(Mandatory)] [string] $Url,
    [Parameter(Mandatory)] [string] $TokenFile,
    [string] $LogFile
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Net.Http
$token = (Get-Content -LiteralPath $TokenFile -Raw).Trim()
$client = [System.Net.Http.HttpClient]::new()
$failures = 0

function Send-Mcp([string] $Body, [string] $Bearer, [string] $Session, [string] $HostHeader) {
    $request = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Post, $Url)
    $request.Content = [System.Net.Http.StringContent]::new($Body, [System.Text.Encoding]::UTF8, 'application/json')
    [void] $request.Headers.TryAddWithoutValidation('Accept', 'application/json, text/event-stream')
    if ($Bearer) { [void] $request.Headers.TryAddWithoutValidation('Authorization', "Bearer $Bearer") }
    if ($Session) { [void] $request.Headers.TryAddWithoutValidation('Mcp-Session-Id', $Session) }
    if ($HostHeader) { $request.Headers.Host = $HostHeader }
    $client.SendAsync($request).GetAwaiter().GetResult()
}

function Report([string] $Name, [bool] $Ok, [string] $Detail) {
    if ($Ok) { Write-Output "PASS $Name" } else { Write-Output "FAIL $Name ($Detail)"; $script:failures++ }
}

$init = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"http-smoke","version":"0"}}}'

$r = Send-Mcp $init $null $null $null
Report 'no token gives 401' ([int] $r.StatusCode -eq 401) "got $([int] $r.StatusCode)"

$r = Send-Mcp $init ('f' * 64) $null $null
Report 'wrong token gives 401' ([int] $r.StatusCode -eq 401) "got $([int] $r.StatusCode)"

$r = Send-Mcp $init $token $null $null
$body = $r.Content.ReadAsStringAsync().GetAwaiter().GetResult()
Report 'initialize gives 200 with serverInfo' (([int] $r.StatusCode -eq 200) -and $body.Contains('serverInfo')) "got $([int] $r.StatusCode)"
$session = $null
if ($r.Headers.Contains('Mcp-Session-Id')) { $session = ($r.Headers.GetValues('Mcp-Session-Id') | Select-Object -First 1) }

[void] (Send-Mcp '{"jsonrpc":"2.0","method":"notifications/initialized"}' $token $session $null)
$r = Send-Mcp '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' $token $session $null
$body = $r.Content.ReadAsStringAsync().GetAwaiter().GetResult()
$missing = @('verify', 'check', 'decide') | Where-Object { -not $body.Contains("""name"":""$_""") }
Report 'tools/list includes verify, check and decide' (([int] $r.StatusCode -eq 200) -and -not $missing) "status $([int] $r.StatusCode); missing: $($missing -join ', ')"
Write-Output "INFO tools/list grounded_verify present: $($body.Contains('"name":"grounded_verify"'))"

$uri = [System.Uri] $Url
if ($uri.IsLoopback) {
    $r = Send-Mcp $init $token $null 'evil.example'
    Report 'Host: evil.example gives 403' ([int] $r.StatusCode -eq 403) "got $([int] $r.StatusCode)"
} else {
    Write-Output 'SKIP Host: evil.example gives 403 (the URL is not loopback)'
}

if ($LogFile) {
    # A missing or unreadable log is a FAIL: nothing was checked (review finding 3).
    $log = $null
    try { $log = Get-Content -LiteralPath $LogFile -Raw -ErrorAction Stop } catch { $log = $null }
    if ($null -eq $log) {
        Report 'token absent from the log file' $false 'the log file is missing or unreadable'
    } else {
        Report 'token absent from the log file' (-not $log.Contains($token)) 'the token appears in the log'
    }
}

$client.Dispose()
exit $failures
