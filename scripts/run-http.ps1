<#
.SYNOPSIS
Starts mcp-parallax's HTTP instance for the claude.ai connector (Stage B).

.DESCRIPTION
Runs %USERPROFILE%\.parallax-http\bin\mcp-parallax.exe, a copy outside target\ so
cargo clean cannot remove it, with the settings in docs/decisions/http-transport.md:
the claude_cli backend on the operator's own sign-in, its own database (D4), no
grounded_verify root (D3) and no Voyage key (D7). stderr is appended to
%USERPROFILE%\.parallax-http\http.log. The token is read from the token file and
never printed. Exits with the server's exit code.
#>

# The program's stderr must not end this script, and must reach the log as written.
$ErrorActionPreference = 'Continue'

$dir = Join-Path $env:USERPROFILE '.parallax-http'

# Calls run on the operator's subscription, never an API key; no memory tools (D7)
# and no file reads through grounded_verify (D3) on this instance.
Remove-Item Env:ANTHROPIC_API_KEY -ErrorAction SilentlyContinue
Remove-Item Env:VOYAGE_API_KEY -ErrorAction SilentlyContinue
Remove-Item Env:GROUNDED_VERIFY_ROOT -ErrorAction SilentlyContinue

$env:PARALLAX_TRANSPORT = 'http'
$env:PARALLAX_BACKEND = 'claude_cli'
$env:CLAUDE_CLI_PATH = (Get-Command claude -ErrorAction Stop).Source
$env:CLAUDE_CLI_CONCURRENCY = '2'
$env:PARALLAX_HTTP_BIND = '127.0.0.1:8787'
$env:PARALLAX_HTTP_TOKEN = (Get-Content -LiteralPath (Join-Path $dir 'token') -Raw -ErrorAction Stop).Trim()
$env:PARALLAX_HTTP_ALLOWED_HOSTS = 'parallax.quanticsoul.dev'
$env:DATABASE_PATH = Join-Path $dir 'parallax.db'
$env:LOG_LEVEL = 'info'

# cmd.exe appends stderr bytes unchanged (PowerShell 5.1's own 2>> would write
# UTF-16 and wrap each line). The paths go through environment variables so no
# quoting passes through PowerShell's native-argument handling.
$env:PARALLAX_RUN_EXE = Join-Path $dir 'bin\mcp-parallax.exe'
$env:PARALLAX_RUN_LOG = Join-Path $dir 'http.log'
Add-Content -LiteralPath $env:PARALLAX_RUN_LOG -Value "ANTHROPIC_API_KEY present: $(Test-Path Env:ANTHROPIC_API_KEY)"
cmd.exe /d /s /c --% ""%PARALLAX_RUN_EXE%" 2>>"%PARALLAX_RUN_LOG%""
exit $LASTEXITCODE
