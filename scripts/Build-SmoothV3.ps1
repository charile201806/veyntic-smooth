#Requires -Version 5.1
<#
.SYNOPSIS
    Veyntic Smooth (v3.6.0+) 建置腳本。
.DESCRIPTION
    自動將 %USERPROFILE%\.cargo\bin 加入 PATH，並將 CARGO_TARGET_DIR 導向純英文路徑
    (%LOCALAPPDATA%\veyntic-smooth-target) 以避免連結器因中文路徑發生錯誤。
#>
param(
    [switch]$Release,
    [switch]$Test,
    [switch]$CheckOnly
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path $cargoBin) {
    $env:PATH = "$cargoBin;$env:PATH"
}
# 若使用 stable-x86_64-pc-windows-gnu 且系統未安裝完整 MinGW，將 rustup self-contained 工具附加於 PATH 尾端作為備援
$gnuToolchainLib = Join-Path $env:USERPROFILE ".rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib"
$gnuSelfContained = Join-Path $gnuToolchainLib "x86_64-pc-windows-gnu\bin\self-contained"
$gnuGccLd = Join-Path $gnuToolchainLib "x86_64-pc-windows-gnu\bin\gcc-ld"
if (Test-Path $gnuSelfContained) {
    $env:PATH = "$env:PATH;$gnuSelfContained"
}

# 自動偵測是否需要切換至自包含 LLVM MinGW (x86_64-pc-windows-gnullvm) target
# 當系統缺少 GNU as.exe 與 MSVC link.exe，但已安裝 x86_64-pc-windows-gnullvm 元件時自動啟用
$cargoTargetArgs = @()
$hasAs = [bool](Get-Command as.exe -ErrorAction SilentlyContinue)
$hasLink = [bool](Get-Command link.exe -ErrorAction SilentlyContinue)
$gnullvmLib = Join-Path $gnuToolchainLib "x86_64-pc-windows-gnullvm\lib"
if (-not $hasAs -and -not $hasLink -and (Test-Path $gnullvmLib) -and (Test-Path (Join-Path $gnuGccLd "ld.lld.exe"))) {
    $env:PATH = "$gnuGccLd;$env:PATH"
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = "ld.lld.exe"
    $extraFlags = "-C linker-flavor=ld -C link-self-contained=yes"
    if ($env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS) {
        if ($env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS -notmatch "link-self-contained") {
            $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS = "$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS $extraFlags"
        }
    } else {
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_RUSTFLAGS = $extraFlags
    }
    $cargoTargetArgs = @("--target", "x86_64-pc-windows-gnullvm")
    Write-Host "已自動啟用自包含連結器目標：x86_64-pc-windows-gnullvm (ld.lld)"
}

$targetDir = Join-Path $env:LOCALAPPDATA "veyntic-smooth-target"
try {
    if (-not (Test-Path $targetDir)) {
        New-Item -ItemType Directory -Path $targetDir -Force | Out-Null
    }
    $probeFile = Join-Path $targetDir ".write-probe"
    [System.IO.File]::WriteAllText($probeFile, "ok")
    Remove-Item -Path $probeFile -Force -ErrorAction SilentlyContinue
} catch {
    $targetDir = Join-Path $env:TEMP "veyntic-smooth-target"
    if (-not (Test-Path $targetDir)) {
        New-Item -ItemType Directory -Path $targetDir -Force | Out-Null
    }
}
$env:CARGO_TARGET_DIR = $targetDir

Write-Host "工作區根目錄：$repoRoot"
Write-Host "CARGO_TARGET_DIR：$env:CARGO_TARGET_DIR"

Push-Location $repoRoot
try {
    if ($CheckOnly) {
        & cargo check --workspace @cargoTargetArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        return
    }

    if ($Test) {
        & cargo test --workspace @cargoTargetArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    if ($Release) {
        & cargo build --release --bin smooth --bin veyntic-guard @cargoTargetArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } else {
        & cargo build --workspace @cargoTargetArgs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
} finally {
    Pop-Location
}

Write-Host "建置完成。" -ForegroundColor Green
