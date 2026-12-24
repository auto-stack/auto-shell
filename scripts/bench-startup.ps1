# scripts/bench-startup.ps1 — Cold-start latency benchmark for ash (PLAN-105).
param(
    [string]$AshBin = "ash/target/release/ash.exe",
    [int]$Iterations = 20,
    [int]$Warmup = 2
)

$ErrorActionPreference = "Stop"

function Measure-Cmd([string]$Label, [string]$Exe, [string[]]$CmdArgs) {
    for ($i = 0; $i -lt $Warmup; $i++) {
        & $Exe @CmdArgs *> $null
    }
    $samples = New-Object System.Collections.Generic.List[double]
    for ($i = 0; $i -lt $Iterations; $i++) {
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        & $Exe @CmdArgs *> $null
        $sw.Stop()
        $samples.Add($sw.Elapsed.TotalMilliseconds)
    }
    $sorted = $samples | Sort-Object
    $min = [Math]::Round($sorted[0], 2)
    $p50 = [Math]::Round($sorted[[int]([Math]::Floor(($sorted.Count - 1) * 0.50))], 2)
    $p95 = [Math]::Round($sorted[[int]([Math]::Floor(($sorted.Count - 1) * 0.95))], 2)
    $max = [Math]::Round($sorted[$sorted.Count - 1], 2)
    Write-Output ("{0,-28} min={1,7}ms  p50={2,7}ms  p95={3,7}ms  max={4,7}ms  (n={5})" -f $Label, $min, $p50, $p95, $max, $Iterations)
}

if (-not (Test-Path $AshBin)) {
    Write-Error "bench-startup: binary not found at $AshBin"
    exit 1
}

$resolvedAsh = (Resolve-Path $AshBin).Path
Write-Output "Cold-start benchmark ($Iterations iterations, $Warmup warmup)"
Write-Output "ash binary: $resolvedAsh"
Measure-Cmd "ash --version" $resolvedAsh @("--version")
Measure-Cmd "ash -c true" $resolvedAsh @("-c", "true")

if (Get-Command pwsh -ErrorAction SilentlyContinue) {
    Measure-Cmd "pwsh -NoProfile -Command ''" "pwsh" @("-NoProfile", "-Command", "")
}
if (Get-Command powershell -ErrorAction SilentlyContinue) {
    Measure-Cmd "powershell 5.1 -NoProfile" "powershell" @("-NoProfile", "-Command", "")
}
if (Get-Command fish -ErrorAction SilentlyContinue) {
    Measure-Cmd "fish -c true" "fish" @("-c", "true")
}
if (Get-Command bash -ErrorAction SilentlyContinue) {
    Measure-Cmd "bash -c true" "bash" @("-c", "true")
}
