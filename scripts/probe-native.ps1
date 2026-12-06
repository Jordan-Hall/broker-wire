param(
    [Parameter(Mandatory)][string]$ConfigPath,
    [Parameter(Mandatory)][string]$LoginProfilePath,
    [Parameter(Mandatory)][string]$Address,
    [string]$Executable
)

$ErrorActionPreference = 'Stop'
$config = @{}
foreach ($line in Get-Content -LiteralPath $ConfigPath) {
    if ($line -match '^([A-Z][A-Z0-9_]+)=(.*)$') {
        $config[$Matches[1]] = $Matches[2].Trim()
    }
}
$account = $config['WIRE_LOGIN']
if (-not $account) { $account = $config['WIRE_ACCOUNT'] }
if (-not $account -or -not $config['WIRE_PASSWORD'] -or -not $config['WIRE_SERVER']) {
    throw 'Config must contain WIRE_LOGIN or WIRE_ACCOUNT, WIRE_PASSWORD, and WIRE_SERVER.'
}
$values = @{
    WIRE_LOGIN = $account
    WIRE_PASSWORD = $config['WIRE_PASSWORD']
    WIRE_SERVER = $config['WIRE_SERVER']
    WIRE_ADDRESS = $Address
    WIRE_LOGIN_PROFILE = (Resolve-Path -LiteralPath $LoginProfilePath).Path
}
$previous = @{}
foreach ($name in $values.Keys) {
    $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
    [Environment]::SetEnvironmentVariable($name, $values[$name], 'Process')
}
try {
    if ($Executable) {
        & $Executable
    } else {
        Push-Location (Split-Path $PSScriptRoot -Parent)
        try { cargo run --locked -p broker-wire-session --features live --example auth_probe -j1 }
        finally { Pop-Location }
    }
    if ($LASTEXITCODE -ne 0) { throw 'Native authentication or synchronization failed.' }
} finally {
    foreach ($name in $values.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
    }
}
