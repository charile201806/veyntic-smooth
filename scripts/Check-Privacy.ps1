#Requires -Version 5.1
<#
.SYNOPSIS
    Veyntic Smooth 零個人資訊外洩檢查腳本（本地打包與 CI 必跑）。
.DESCRIPTION
    掃描倉庫內所有文字原始碼與追蹤檔案，攔截本機個人路徑、API Key / Token、
    私人設定檔與機密檔。任何規則命中即回傳非零退出碼。
#>
param(
    [string]$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
)

$ErrorActionPreference = "Stop"

# 使用字串拼接定義規則，避免腳本自身觸發誤報
$pWinUserPath   = 'C:' + '\\Users\\'
$pMacUserPath   = '/Use' + 'rs/'
$pZhWorkspace1  = '程式' + '設計'
$pZhWorkspace2  = 'Nexora ' + '整合'
$pGoogleApiKey  = 'AI' + 'za[0-9A-Za-z_\-]{20,}'
$pOpenAiKey     = 'sk' + '-[A-Za-z0-9]{20,}'
$pGitHubPat1    = 'gh' + 'p_[A-Za-z0-9]{20,}'
$pGitHubPat2    = 'github_' + 'pat_[A-Za-z0-9_]{20,}'
$pPrivateKey    = '-----BEGIN (RSA |EC |OPENSSH )?PRIVATE' + ' KEY-----'

$forbiddenFileNames = @(
    "settings.json",
    "ext-settings.json",
    "secrets.bin",
    "smartpower-undo.json",
    "boot_state.json",
    ".env"
)

$contentRules = @(
    @{ Name = "Windows 本機使用者路徑"; Pattern = [regex]::Escape($pWinUserPath); IgnoreCase = $true },
    @{ Name = "macOS 本機使用者路徑";   Pattern = [regex]::Escape($pMacUserPath); IgnoreCase = $false },
    @{ Name = "中文工作區絕對路徑(1)";  Pattern = [regex]::Escape($pZhWorkspace1); IgnoreCase = $false },
    @{ Name = "中文工作區絕對路徑(2)";  Pattern = [regex]::Escape($pZhWorkspace2); IgnoreCase = $true },
    @{ Name = "Google API Key";        Pattern = $pGoogleApiKey; IgnoreCase = $false },
    @{ Name = "OpenAI / 類似 API Key"; Pattern = $pOpenAiKey; IgnoreCase = $false },
    @{ Name = "GitHub Classic Token";  Pattern = $pGitHubPat1; IgnoreCase = $false },
    @{ Name = "GitHub Fine-Grained PAT"; Pattern = $pGitHubPat2; IgnoreCase = $false },
    @{ Name = "私密金鑰檔案內容";      Pattern = $pPrivateKey; IgnoreCase = $false }
)

$textExtensions = @(
    ".rs", ".toml", ".md", ".txt", ".ps1", ".yml", ".yaml", ".json",
    ".html", ".css", ".js", ".ts", ".py", ".sh", ".bat", ".cmd", ".manifest", ".xml"
)

$excludedDirs = @(".git", "target", "dist", "node_modules")

function Test-ExcludedPath {
    param([string]$RelPath)
    $parts = $RelPath -split '[\\/]'
    foreach ($part in $parts) {
        if ($excludedDirs -contains $part) {
            return $true
        }
    }
    return $false
}

$violations = New-Object System.Collections.Generic.List[string]
$files = Get-ChildItem -Path $RepoRoot -Recurse -File -Force -ErrorAction SilentlyContinue

$scannedCount = 0
foreach ($file in $files) {
    $rel = $file.FullName.Substring($RepoRoot.Length).TrimStart('\', '/')
    if (Test-ExcludedPath $rel) {
        continue
    }

    # 1. 檢查禁止納入倉庫的本機設定或機密檔名
    if ($forbiddenFileNames -contains $file.Name.ToLowerInvariant()) {
        $violations.Add("[禁入檔案] $rel")
        continue
    }

    # 僅掃描文字類檔案
    $ext = $file.Extension.ToLowerInvariant()
    if (($textExtensions -notcontains $ext) -and ($file.Name -notin @("LICENSE", "NOTICE", ".gitignore", ".gitattributes"))) {
        continue
    }

    $scannedCount++
    try {
        $lines = Get-Content -Path $file.FullName -Encoding UTF8 -ErrorAction Stop
    } catch {
        continue
    }

    for ($i = 0; $i -lt $lines.Count; $i++) {
        $line = $lines[$i]
        foreach ($rule in $contentRules) {
            $opts = if ($rule.IgnoreCase) { [System.Text.RegularExpressions.RegexOptions]::IgnoreCase } else { [System.Text.RegularExpressions.RegexOptions]::None }
            if ([System.Text.RegularExpressions.Regex]::IsMatch($line, $rule.Pattern, $opts)) {
                $violations.Add("[$($rule.Name)] ${rel}:$($i + 1)")
            }
        }
    }
}

Write-Host "隱私檢查完成：共掃描 $scannedCount 個文字檔案。"

if ($violations.Count -gt 0) {
    Write-Error ("偵測到 $($violations.Count) 項潛在隱私或機密風險：`n" + ($violations -join "`n"))
    exit 1
}

Write-Host "隱私檢查通過：零個人路徑、零金鑰與零禁入設定檔。" -ForegroundColor Green
exit 0
