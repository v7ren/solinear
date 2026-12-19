# Builds solclient-experimental.apk: Rust library for both ABIs, then Gradle. Offline; debug key only; never installs anything.
# The APK lands in E:\solinear-build\solclient-android\solclient-experimental.apk
$ErrorActionPreference = 'Stop'
$out = 'E:\solinear-build\solclient-android'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$client = Split-Path -Parent $here
$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
$ndk = Join-Path $sdk 'ndk\27.1.12297006'
$abis = @(
    @{ Abi = 'arm64-v8a'; Triple = 'aarch64-linux-android' },
    @{ Abi = 'x86_64'; Triple = 'x86_64-linux-android' }
)

function Run($exe, $argList) {
    & $exe @argList
    if ($LASTEXITCODE -ne 0) { throw "$exe failed with exit code $LASTEXITCODE" }
}

$installed = (& rustup target list --installed) -join ' '
$missing = $abis | Where-Object { $installed -notmatch [regex]::Escape($_.Triple) } | ForEach-Object { $_.Triple }
if ($missing) {
    Write-Host "Missing Rust targets. Run this yourself, then run this script again:"
    Write-Host "  rustup target add $($missing -join ' ')"
    exit 1
}
$bin = Get-ChildItem (Join-Path $ndk 'toolchains\llvm\prebuilt') | Select-Object -First 1 | ForEach-Object { Join-Path $_.FullName 'bin' }
if (-not $bin -or -not (Test-Path $bin)) { throw "NDK 27.1.12297006 not found under $sdk" }

$env:CARGO_TARGET_DIR = 'E:\solinear-build\target-solinear-lab-android'
$env:AR_aarch64_linux_android = Join-Path $bin 'llvm-ar.exe'
$env:AR_x86_64_linux_android = $env:AR_aarch64_linux_android
foreach ($a in $abis) {
    $clang = Join-Path $bin "$($a.Triple)26-clang.cmd"
    $key = $a.Triple.ToUpper().Replace('-', '_')
    Set-Item "Env:CARGO_TARGET_${key}_LINKER" $clang
    Set-Item "Env:CC_$($a.Triple.Replace('-', '_'))" $clang
}

Push-Location $client
try {
    foreach ($a in $abis) {
        # 16 KB alignment: phones with 16 KB pages refuse libraries aligned to 4 KB.
        # cargo rustc, not [lib] crate-type: the Windows build of this crate stays exactly as it is.
        Run 'cargo' @('rustc', '--release', '--offline', '--lib', '--crate-type', 'cdylib', '--target', $a.Triple, '--', '-C', 'link-arg=-Wl,-z,max-page-size=16384')
        $dest = Join-Path $out "jniLibs\$($a.Abi)"
        New-Item -ItemType Directory -Force $dest | Out-Null
        Copy-Item (Join-Path $env:CARGO_TARGET_DIR "$($a.Triple)\release\libsolclient.so") (Join-Path $dest 'libsolclient.so') -Force
    }
} finally { Pop-Location }

$gradle = Get-ChildItem 'E:\solinear-android\gradle-home\wrapper\dists\gradle-*-bin\*\gradle-*\bin\gradle.bat' | Select-Object -First 1
if (-not $gradle) { throw 'No cached Gradle under E:\solinear-android\gradle-home' }
$env:GRADLE_USER_HOME = 'E:\solinear-android\gradle-home'
$env:ANDROID_HOME = $sdk
$env:JAVA_HOME = 'C:\Program Files\Java\jdk-17'
$env:PATH = "$env:JAVA_HOME\bin;$env:PATH"
Push-Location $here
try {
    Run $gradle.FullName @('--offline', '--no-daemon', '--project-cache-dir', "$out\gradle-project-cache", 'assembleDebug')
} finally { Pop-Location }

$apk = Join-Path $out 'solclient-experimental.apk'
Copy-Item (Join-Path $out 'gradle-build\app\outputs\apk\debug\app-debug.apk') $apk -Force

$tools = Get-ChildItem (Join-Path $sdk 'build-tools') | Sort-Object Name | Select-Object -Last 1
$badging = & (Join-Path $tools.FullName 'aapt2.exe') dump badging $apk
$badging | Where-Object { $_ -match '^package:|^application-label:|^native-code:' } | ForEach-Object { Write-Host $_ }
$certs = & (Join-Path $tools.FullName 'apksigner.bat') verify --print-certs $apk
$certs | Where-Object { $_ -match 'certificate DN' } | ForEach-Object { Write-Host $_ }
Write-Host ("size: {0} bytes" -f (Get-Item $apk).Length)
