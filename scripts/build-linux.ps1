<#
.SYNOPSIS
Cross-compile `ash` for x86_64-unknown-linux-gnu from Windows using `zig cc`
and static OpenSSL 3.0.2 staged from WSL Ubuntu-22.04, with optional SCP deploy
to the Aunix VM (`visus@192.168.29.131`).
#>
param(
    [ValidateSet("debug", "release")]
    [string]$Profile = "release",
    [string]$TargetDir = "d:\autostack\auto-shell\target",
    [string]$ZigExe = "D:\soft\zig\zig.exe",
    [string]$WslDistro = "Ubuntu-22.04",
    [string]$RemoteHost = "visus@192.168.29.131",
    [string]$RemotePath = "~/ash-test/ash",
    [switch]$Deploy
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $ZigExe)) {
    throw "Zig binary not found at '$ZigExe'"
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$Manifest = Join-Path $RepoRoot "Cargo.toml"
if (-not (Test-Path $Manifest)) {
    throw "Cargo manifest not found at '$Manifest'"
}

# 1. Stage Linux OpenSSL 3.0.2 headers & static libs from WSL Ubuntu-22.04
$OpensslRoot = Join-Path $env:TEMP "ash-linux-openssl"
$OpensslLibDir = Join-Path $OpensslRoot "lib"
$OpensslIncDir = Join-Path $OpensslRoot "include"
$LibSsl = Join-Path $OpensslLibDir "libssl.a"
$LibCrypto = Join-Path $OpensslLibDir "libcrypto.a"
$ConfHeader = Join-Path $OpensslIncDir "openssl\configuration.h"

if (-not ((Test-Path $LibSsl) -and (Test-Path $LibCrypto) -and (Test-Path $ConfHeader))) {
    Write-Host "[build-linux] Staging OpenSSL 3.0.2 static libs & headers from WSL ($WslDistro)..."
    New-Item -ItemType Directory -Force -Path $OpensslLibDir, $OpensslIncDir | Out-Null
    $TarPath = Join-Path $env:TEMP "ash-linux-openssl.tar"
    $TarPathSlash = $TarPath -replace '\\', '/'
    $WslTarPath = (& wsl -d $WslDistro -- wslpath -u "$TarPathSlash").Trim()
    & wsl -d $WslDistro -- bash -lc "mkdir -p /tmp/ash-ossl-stage/include/openssl /tmp/ash-ossl-stage/lib && cp -r /usr/include/openssl/* /tmp/ash-ossl-stage/include/openssl/ && cp /usr/include/x86_64-linux-gnu/openssl/* /tmp/ash-ossl-stage/include/openssl/ && cp /usr/lib/x86_64-linux-gnu/libssl.a /usr/lib/x86_64-linux-gnu/libcrypto.a /tmp/ash-ossl-stage/lib/ && tar -cf '$WslTarPath' -C /tmp/ash-ossl-stage ."
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to stage OpenSSL from WSL $WslDistro"
    }
    & tar -xf $TarPath -C $OpensslRoot
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to extract $TarPath into $OpensslRoot"
    }
    Remove-Item -Force -ErrorAction SilentlyContinue $TarPath
}

# 2. Build tiny zig cc / c++ shims (filters cc-rs `--target=x86_64-unknown-linux-gnu` which Zig rejects)
$WrapperDir = Join-Path $env:TEMP "ash-zig-wrappers"
New-Item -ItemType Directory -Force -Path $WrapperDir | Out-Null
$ZigCc = Join-Path $WrapperDir "zig-cc.exe"
$ZigCxx = Join-Path $WrapperDir "zig-cxx.exe"
$ZigAr = Join-Path $WrapperDir "zig-ar.cmd"
$ShimSrc = Join-Path $WrapperDir "zig-shim.rs"

$ShimCode = @"
use std::process::{Command, exit};
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = if std::env::args().next().unwrap_or_default().contains("cxx") { "c++" } else { "cc" };
    let mut cmd = Command::new(r"$ZigExe");
    cmd.arg(mode).arg("-target").arg("x86_64-linux-gnu.2.35");
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-target" || a == "--target" {
            i += 2;
            continue;
        }
        if a.starts_with("--target=") || a.starts_with("-target=") {
            i += 1;
            continue;
        }
        cmd.arg(a);
        i += 1;
    }
    let status = cmd.status().expect("failed to invoke zig");
    exit(status.code().unwrap_or(1));
}
"@
Set-Content -Encoding Ascii -Path $ShimSrc -Value $ShimCode
& rustc -O $ShimSrc -o $ZigCc
if ($LASTEXITCODE -ne 0) { throw "Failed to compile zig-cc shim" }
Copy-Item -Force $ZigCc $ZigCxx
Set-Content -Encoding Ascii -Path $ZigAr -Value "@`"$ZigExe`" ar %*"

# 3. Configure Cargo cross-compilation environment
$env:RUSTC_WRAPPER = ""
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
$env:CARGO_PROFILE_RELEASE_DEBUG = "0"
$env:CARGO_TARGET_DIR = $TargetDir

$env:CC_x86_64_unknown_linux_gnu = $ZigCc
$env:CXX_x86_64_unknown_linux_gnu = $ZigCxx
$env:AR_x86_64_unknown_linux_gnu = $ZigAr
$env:CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = $ZigCc

$env:OPENSSL_STATIC = "1"
$env:OPENSSL_DIR = $OpensslRoot
$env:OPENSSL_LIB_DIR = $OpensslLibDir
$env:OPENSSL_INCLUDE_DIR = $OpensslIncDir

$CargoArgs = @(
    "build",
    "--manifest-path", $Manifest,
    "-p", "ash",
    "--bin", "ash",
    "--target", "x86_64-unknown-linux-gnu"
)
if ($Profile -eq "release") {
    $CargoArgs += "--release"
}

Write-Host "[build-linux] Running: cargo $($CargoArgs -join ' ')"
& cargo @CargoArgs
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

$BinPath = Join-Path $TargetDir "x86_64-unknown-linux-gnu\$Profile\ash"
if (-not (Test-Path $BinPath)) {
    throw "Expected Linux binary not found at '$BinPath'"
}
$SizeMb = [Math]::Round((Get-Item $BinPath).Length / 1MB, 2)
Write-Host "[build-linux] Built $BinPath ($SizeMb MB)"

if ($Deploy) {
    $RemoteDir = ($RemotePath -replace '/[^/]+$', '')
    $SshOpts = @("-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3")
    Write-Host "[build-linux] Deploying to ${RemoteHost}:${RemotePath}..."
    & ssh -n @SshOpts $RemoteHost "pkill -9 -x ash 2>/dev/null || true; rm -f $RemotePath && mkdir -p $RemoteDir ~/.auto/libs/stdlib"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & scp @SshOpts $BinPath "${RemoteHost}:${RemotePath}"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & ssh -n @SshOpts $RemoteHost "chmod +x $RemotePath"
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $StdlibSrc = Join-Path (Split-Path -Parent $RepoRoot) "auto-lang\stdlib\auto"
    if (-not (Test-Path $StdlibSrc)) {
        $StdlibSrc = "d:\autostack\auto-lang\stdlib\auto"
    }
    if (Test-Path $StdlibSrc) {
        Write-Host "[build-linux] Syncing stdlib/auto to ${RemoteHost}:~/.auto/libs/stdlib/auto..."
        & scp -r @SshOpts $StdlibSrc "${RemoteHost}:~/.auto/libs/stdlib/"
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    Write-Host "[build-linux] Deployed successfully."
}
