# run_vm.ps1 — ash-gui ACE/AV 桌面启动脚本
#
# 架构:`auto run -r av` 单命令 —— pac.at 的 back: { project: "../ash-server" }
# 让宿主①把 back.* 模块链接解析到外部后端项目(零复制),②装载其 cdylib
# (ash-server Cargo crate-type 含 cdylib),③注册 api.at 契约端点直连
# ash-core。启动形式自由:HTTP(独立 ash-server bin)与 merged 只是部署参数。
#
# 依赖:安装 AutoMan SDK 或准备 auto.exe，再构建后端 cdylib:
#   cd ash-gui/ash-server && cargo build    → target/debug/ash_server.dll
#
# 旧入口 ash-runner(Plan 060 M3 手写宿主)已删除;merged 一律走本脚本。
# MCP UI 服务默认 :9247,可用 AUTOUI_MCP_PORT 避让。
param(
    [string]$AutoBin = "",
    [string[]]$RunnerArgs = @(),
    # Plan 064: 开机脚本 —— .\run_vm.ps1 -Script xxx.ash [-ScriptArgs "a b"]
    # 设 ASH_BOOT_SCRIPT/ASH_BOOT_ARGS 后启动,GUI 开窗即在块流里跑脚本
    # (script <路径> [args…] 命令,$1/$@ 可见)。
    [string]$Script = "",
    [string]$ScriptArgs = ""
)

$ErrorActionPreference = "Stop"
# PSScriptRoot = ash-gui-auto;后端项目在 ../ash-server。
$BackendDir = Join-Path (Split-Path -Parent $PSScriptRoot) "ash-server"
$BackendDll = Join-Path $BackendDir "target\debug\ash_server.dll"

if (-not (Test-Path -LiteralPath $BackendDll -PathType Leaf)) {
    Write-Error "ash-server cdylib is missing: $BackendDll. Run cargo build --locked in $BackendDir."
    exit 1
}

if ($AutoBin -eq "") {
    $cmd = Get-Command auto -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($cmd) {
        $AutoBin = $cmd.Source
    } else {
        Write-Error "auto.exe is missing. Install AutoMan or pass -AutoBin."
        exit 1
    }
}
if (-not (Test-Path -LiteralPath $AutoBin -PathType Leaf)) {
    Write-Host "auto.exe 未找到($AutoBin)——请先安装候选或构建 auto-man(cargo build -p auto)。"
    exit 1
}

# Plan 064: 开机脚本 env(见 param 注释)。
if ($Script -ne "") {
    $env:ASH_BOOT_SCRIPT = [IO.Path]::GetFullPath($Script, $PWD.ProviderPath).Replace("\", "/")
    $env:ASH_BOOT_ARGS = $ScriptArgs
    Write-Host "开机脚本: $Script $ScriptArgs"
}

$AutoBin = (Resolve-Path -LiteralPath $AutoBin).ProviderPath
Write-Host "启动 ash-gui（ACE/AV，ash-server cdylib）..."
Push-Location -LiteralPath $PSScriptRoot
try {
    & $AutoBin run -r av @RunnerArgs
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
