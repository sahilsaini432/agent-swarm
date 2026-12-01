<#
.SYNOPSIS
Builds the release binary and installs it with a command name that you select.

.EXAMPLE
./scripts/install.ps1                       # installs agent-swarm.exe
./scripts/install.ps1 -Name crew            # installs crew.exe
./scripts/install.ps1 -Name crew -Dir C:\tools
#>
param(
    [string]$Name = "agent-swarm",
    [string]$Dir = $(if ($env:CARGO_HOME) { Join-Path $env:CARGO_HOME "bin" } else { Join-Path $HOME ".cargo\bin" })
)
$ErrorActionPreference = "Stop"

if ($Name -notmatch '^[A-Za-z0-9_-]+$') {
    throw "The name '$Name' is not valid. Use only letters, digits, '-' and '_'."
}

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    # The build-time name becomes the default name in the binary.
    $env:AGENT_SWARM_NAME = $Name
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed." }
} finally {
    Remove-Item Env:AGENT_SWARM_NAME -ErrorAction SilentlyContinue
    Pop-Location
}

New-Item -ItemType Directory -Force $Dir | Out-Null
$target = Join-Path $Dir "$Name.exe"
Copy-Item (Join-Path $root "target\release\agent-swarm.exe") $target -Force
Write-Host "Installed $target"

$onPath = ($env:Path -split ';') | Where-Object { $_.TrimEnd('\') -ieq $Dir.TrimEnd('\') }
if (-not $onPath) {
    Write-Host "The folder $Dir is not on PATH. Add it to PATH to run '$Name' from any folder."
}
