<#
.SYNOPSIS
    Inkant (墨咒) Windows 开发环境一键自检与启动脚本
.DESCRIPTION
    检查 Rust (MSVC)、Node.js、pnpm 与 WebView2，安装前端依赖并启动 Tauri v2 桌面热重载开发。
#>
param(
    [switch]$CheckOnly,
    [switch]$TestAll
)

$ErrorActionPreference = "Stop"

Write-Host "=== Inkant (墨咒) Windows Dev Bootstrap ===" -ForegroundColor Cyan

function Assert-Command {
    param([string]$Name, [string]$Hint)
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        Write-Host "[MISSING] $Name 未找到。$Hint" -ForegroundColor Red
        exit 1
    }
    $ver = & $Name --version 2>&1 | Select-Object -First 1
    Write-Host "[OK] $Name -> $ver" -ForegroundColor Green
}

Assert-Command "rustc" "请先安装 rustup (MSVC): https://rustup.rs/"
Assert-Command "cargo" "请先安装 rustup (MSVC): https://rustup.rs/"
Assert-Command "node"  "请安装 Node.js 22+: https://nodejs.org/"
Assert-Command "pnpm"  "请运行: corepack enable && corepack prepare pnpm@latest --activate"

# 检查 MSVC 默认目标
$hostTriple = (rustc -vV | Select-String "host:").ToString().Trim()
Write-Host "[INFO] Rust $hostTriple" -ForegroundColor DarkGray
if ($hostTriple -notmatch "msvc") {
    Write-Host "[WARN] 建议在 Windows 上使用 x86_64-pc-windows-msvc 工具链以兼容 Tauri / Win32 API。" -ForegroundColor Yellow
}

if ($CheckOnly) {
    Write-Host "环境检查通过！" -ForegroundColor Green
    exit 0
}

if ($TestAll) {
    Write-Host "`n>>> 运行 Rust 全工作区测试与 Clippy..." -ForegroundColor Cyan
    cargo test --workspace
    cargo clippy --workspace --all-targets -- -D warnings
    Push-Location "apps/desktop"
    try {
        pnpm install
        pnpm typecheck
        pnpm build
    } finally {
        Pop-Location
    }
    Write-Host "`n全部校验通过！" -ForegroundColor Green
    exit 0
}

Write-Host "`n>>> 安装前端依赖并启动 Tauri v2 桌面端..." -ForegroundColor Cyan
Push-Location "apps/desktop"
try {
    if (-not (Test-Path "node_modules")) {
        pnpm install
    }
    pnpm tauri dev
} finally {
    Pop-Location
}
