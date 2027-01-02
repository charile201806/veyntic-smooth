#Requires -Version 5.1
<#
.SYNOPSIS
    Veyntic Smooth v3 Release 打包腳本。
.DESCRIPTION
    1. 執行 Check-Privacy.ps1 強制把關零個資外洩。
    2. 以 Release 模式編譯 smooth.exe 與 veyntic-guard.exe。
    3. 將 smooth.exe 命名複製為 Veyntic.exe，連同 veyntic-guard.exe、LICENSE 與 NOTICE
       打包為 dist/Veyntic-win-v<Version>-rust-x64.zip。
    4. 計算 SHA-256 並輸出相容 Nexora v2 AutoUpdater.cs 的 channels.v3_rust JSON 片段。
#>
param(
    [string]$Version = "",
    [string]$ReleaseBaseUrl = "https://github.com/charile201806/veyntic-smooth/releases/download",
    [string]$Changelog = "Veyntic v3.9.0：一次落地 38 項高可行性桌面效率與系統擴充功能（自然語言定時提醒、重複待辦與子任務、剪貼簿 AI 摘要／翻譯、離線 QR 浮窗、OCR 表格偵測轉 MD/CSV、簡報聚光燈與螢幕畫筆、純 Rust 白噪音、迷你封面／麥克風紅點／倒數角標、寬螢幕三分五分、Boss Key、跨螢幕游標跳躍、快傳依副檔名分類、Web Drop 深淺色 PWA、圖片壓縮 KB 與九宮格切圖、台灣農曆倒數、設定 Undo 與一鍵備份），並補完 3 處核心接線、修復 5 項深度 BUG 與清零全部編譯警告。"
)

$ErrorActionPreference = "Stop"

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

# 1. 強制隱私檢查
& (Join-Path $PSScriptRoot "Check-Privacy.ps1") -RepoRoot $repoRoot
if ($LASTEXITCODE -ne 0) {
    throw "隱私檢查未通過，已中止打包。"
}

# 2. 自動自 Cargo.toml 解析版本號
if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content -Path (Join-Path $repoRoot "Cargo.toml") -Raw -Encoding UTF8
    if ($cargoToml -match '(?m)^\s*version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        $Version = "3.7.4"
    }
}

# 3. 執行 Release 編譯
& (Join-Path $PSScriptRoot "Build-SmoothV3.ps1") -Release
if ($LASTEXITCODE -ne 0) {
    throw "Release 編譯失敗，已中止打包。"
}

$candidateRoots = @()
if ($env:CARGO_TARGET_DIR) { $candidateRoots += $env:CARGO_TARGET_DIR }
$candidateRoots += (Join-Path $env:LOCALAPPDATA "veyntic-smooth-target")
$candidateRoots += (Join-Path $env:TEMP "veyntic-smooth-target")

$targetRelease = $null
foreach ($root in $candidateRoots) {
    foreach ($sub in @("x86_64-pc-windows-gnullvm\release", "release")) {
        $dir = Join-Path $root $sub
        if ((Test-Path (Join-Path $dir "smooth.exe")) -and (Test-Path (Join-Path $dir "veyntic-guard.exe"))) {
            $targetRelease = $dir
            break
        }
    }
    if ($targetRelease) { break }
}
if (-not $targetRelease) {
    throw "找不到編譯產物 smooth.exe / veyntic-guard.exe（已搜尋：$($candidateRoots -join ', ')）"
}
$smoothExe = Join-Path $targetRelease "smooth.exe"
$guardExe  = Join-Path $targetRelease "veyntic-guard.exe"

$distDir = Join-Path $repoRoot "dist"
$stagingDir = Join-Path $distDir "staging-v$Version"
if (Test-Path $stagingDir) {
    Remove-Item -Path $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null

# 複製主程式為 Veyntic.exe（100% 相容 v2 AutoUpdater.cs 原地替換）
Copy-Item -Path $smoothExe -Destination (Join-Path $stagingDir "Veyntic.exe") -Force
Copy-Item -Path $guardExe  -Destination (Join-Path $stagingDir "veyntic-guard.exe") -Force
Copy-Item -Path (Join-Path $repoRoot "LICENSE") -Destination (Join-Path $stagingDir "LICENSE") -Force
Copy-Item -Path (Join-Path $repoRoot "NOTICE")  -Destination (Join-Path $stagingDir "NOTICE") -Force

$zipName = "Veyntic-win-v$Version-rust-x64.zip"
$zipPath = Join-Path $distDir $zipName
if (Test-Path $zipPath) {
    Remove-Item -Path $zipPath -Force
}

Compress-Archive -Path (Join-Path $stagingDir "*") -DestinationPath $zipPath -CompressionLevel Optimal
Remove-Item -Path $stagingDir -Recurse -Force

$hash = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sizeBytes = (Get-Item -Path $zipPath).Length
$downloadUrl = "$ReleaseBaseUrl/v$Version/$zipName"

$snippet = [ordered]@{
    v3_rust = [ordered]@{
        arch           = "rust-native-x64"
        version        = $Version
        download_url   = $downloadUrl
        sha256         = $hash
        size_bytes     = $sizeBytes
        changelog      = $Changelog
        is_recommended = $true
    }
}

$snippetJson = $snippet | ConvertTo-Json -Depth 4
$snippetPath = Join-Path $distDir "update-v3-snippet.json"
[System.IO.File]::WriteAllText($snippetPath, $snippetJson, (New-Object System.Text.UTF8Encoding($false)))

Write-Host "打包完成：$zipPath" -ForegroundColor Green
Write-Host "檔案大小：$sizeBytes bytes"
Write-Host "SHA-256 ：$hash"
Write-Host "update.json 通道片段已寫入：$snippetPath"
Write-Host $snippetJson
