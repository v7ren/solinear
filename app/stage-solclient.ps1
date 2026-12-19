# Functions only (dot-sourced by stage-windows.ps1 and release-windows.ps1, run by the solclient.rs tests): the experimental client's packaging.
function Add-Solclient($src, $stage) {
    if (-not $src) { return }
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { throw "SOLINEAR_STAGE_SOLCLIENT is not a file: $src" }
    New-Item -ItemType Directory -Force "$stage\bin\solclient" | Out-Null
    Copy-Item -LiteralPath $src "$stage\bin\solclient\solclient.exe"
}

# A release must not carry the experimental client by accident (a variable left set in the shell).
function Assert-SolclientReleaseOk($withExperimentalClient) {
    if ($env:SOLINEAR_STAGE_SOLCLIENT -and -not $withExperimentalClient) {
        throw "SOLINEAR_STAGE_SOLCLIENT is set, so this release would carry the experimental client. For a normal release clear it: Remove-Item Env:SOLINEAR_STAGE_SOLCLIENT. To ship the experimental client on purpose, pass -WithExperimentalClient."
    }
}
