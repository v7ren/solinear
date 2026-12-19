# Collects what the Windows installer ships into src-tauri/target/win-stage (see tauri.windows.conf.json):
# the network helper and our patched Apollo and Moonlight from bin/, without anything a run left behind there.
# Never shipped: Moonlight's settings folder (holds this PC's client private key), logs, portable.dat, caches,
# the *-original backups, and bin/tailscale (unused since the helper).
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
# Optional source folders (a worktree has no bin\): SOLINEAR_STAGE_BIN replaces <repo>\bin, SOLINEAR_STAGE_APOLLO replaces <bin>\apollo.
$bin = if ($env:SOLINEAR_STAGE_BIN) { $env:SOLINEAR_STAGE_BIN } else { "$repo\bin" }
$apollo = if ($env:SOLINEAR_STAGE_APOLLO) { $env:SOLINEAR_STAGE_APOLLO } else { "$bin\apollo" }
$stage = Join-Path $PSScriptRoot 'src-tauri\target\win-stage'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force "$stage\bin" | Out-Null

robocopy $apollo "$stage\bin\apollo" /E /NFL /NDL /NJH /NJS /XF '*-original.exe' '*.log' 'sunshine.conf' 'sunshine_state.json' 'state.json' '*.pem' | Out-Null
if ($LASTEXITCODE -ge 8) { throw "copy failed ($LASTEXITCODE)" }
robocopy "$bin\moonlight" "$stage\bin\moonlight" /E /NFL /NDL /NJH /NJS /XF '*.log' 'portable.dat' '*.ini' /XD 'Moonlight Game Streaming Project' 'cache' | Out-Null
if ($LASTEXITCODE -ge 8) { throw "copy failed ($LASTEXITCODE)" }

Push-Location "$PSScriptRoot\helper"
$go = (Get-Command go -ErrorAction SilentlyContinue).Source
if (-not $go) { $go = "$env:USERPROFILE\go-sdk\go\bin\go.exe" }
& $go build -ldflags='-s -w' -o "$stage\solinear-net.exe" .
Pop-Location
if (-not (Test-Path "$stage\solinear-net.exe")) { throw 'helper build failed' }

# Opt-in, experimental (the Settings switch "Experimental: use Solinear's own client"), not released: only with SOLINEAR_STAGE_SOLCLIENT set; release-windows.ps1 refuses it without -WithExperimentalClient.
. "$PSScriptRoot\stage-solclient.ps1"
Add-Solclient $env:SOLINEAR_STAGE_SOLCLIENT $stage
if ($env:SOLINEAR_STAGE_SOLCLIENT) { "staged solclient from $env:SOLINEAR_STAGE_SOLCLIENT" }

# a last check: nothing private made it in
$bad = Get-ChildItem -Recurse $stage | Where-Object { $_.Name -match '\.(ini|log|pem)$|portable\.dat|original' }
if ($bad) { throw "private or leftover files staged: $($bad.FullName -join ', ')" }
"staged: $([math]::Round((Get-ChildItem -Recurse $stage | Measure-Object Length -Sum).Sum / 1MB)) MB"
