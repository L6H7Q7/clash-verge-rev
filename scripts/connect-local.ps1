<#
.SYNOPSIS
Connects the running Windows Clash Verge instance through its local control endpoint.
.PARAMETER Development
Use the separate profile directory of the Windows test build.
.EXAMPLE
.\connect-local.ps1 -Development
#>
[CmdletBinding()]
param([switch]$Development)

$ErrorActionPreference = 'Stop'
$appId = 'io.github.clash-verge-rev.clash-verge-rev'
if ($Development) {
    $appId += '.dev'
}
$recordPath = Join-Path ([Environment]::GetFolderPath('ApplicationData')) "$appId\singleton-instance.json"
if (-not (Test-Path -LiteralPath $recordPath -PathType Leaf)) {
    throw 'Start Clash Verge before calling the local connect command.'
}
$instance = Get-Content -LiteralPath $recordPath -Raw | ConvertFrom-Json
$port = 0
if (-not [int]::TryParse([string]$instance.port, [ref]$port) -or $port -lt 1 -or $port -gt 65535 -or
    [string]::IsNullOrWhiteSpace($instance.token)) {
    throw 'The local Clash Verge instance record is invalid.'
}

Add-Type -AssemblyName System.Net.Http
$handler = [Net.Http.HttpClientHandler]::new()
$handler.UseProxy = $false
$handler.AllowAutoRedirect = $false
$client = [Net.Http.HttpClient]::new($handler)
$client.Timeout = [TimeSpan]::FromMinutes(2)
try {
    $client.DefaultRequestHeaders.Add('x-instance-token', [string]$instance.token)
    $response = $client.PostAsync("http://127.0.0.1:$port/commands/connect", $null).GetAwaiter().GetResult()
    try {
        if (-not $response.IsSuccessStatusCode) {
            throw "Local connect failed (HTTP $([int]$response.StatusCode)). Check the Clash Verge log."
        }
        $response.Content.ReadAsStringAsync().GetAwaiter().GetResult()
    } finally {
        $response.Dispose()
    }
} finally {
    $client.Dispose()
}
