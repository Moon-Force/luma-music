#!/usr/bin/env pwsh
<#
.SYNOPSIS
    本地留源码、远程 Linux 机交叉编译 Windows 原生 .exe（基于 cargo-xwin）。

.DESCRIPTION
    1. 从本地未追踪配置文件 scripts\remote-build.local.psd1（或环境变量/参数）读取远程主机信息；
    2. 将本地源码打包（排除 target/.git/dist/docs/敏感本地配置/大音频文件）并传至远程临时目录；
    3. 远程用 rsync --checksum --delete 同步至项目目录（未改文件保留 mtime，完美复用 Cargo 增量缓存）；
    4. 远程执行 cargo xwin build/clippy 或原生 Linux cargo test；
    5. 拉回编译好的 .exe 到本地 dist\ 目录，可选立即运行。

.EXAMPLE
    .\scripts\remote-build.ps1                  # Debug 交叉编译并拉回 dist\luma.exe
    .\scripts\remote-build.ps1 -Run             # Debug 编译、拉回并直接运行
    .\scripts\remote-build.ps1 -Release         # Release 瘦身编译（-j 6 控制内存）
    .\scripts\remote-build.ps1 -Check           # 仅远程 clippy/check 类型检查
    .\scripts\remote-build.ps1 -Test            # 在远程 Linux 原生跑纯逻辑单元测试
    .\scripts\remote-build.ps1 -UseProxy        # 借用本地代理 (127.0.0.1:7897) 加速远程拉依赖/SDK
#>
[CmdletBinding()]
param(
    [string]$RemoteHost = "",
    [string]$RemoteDir = "",
    [string]$BinName = "luma",
    [string]$Target = "x86_64-pc-windows-msvc",
    [int]$Jobs = 6,
    [switch]$Release,
    [switch]$Check,
    [switch]$Test,
    [switch]$Run,
    [switch]$SyncOnly,
    [switch]$UseProxy,
    [int]$LocalProxyPort = 7897,
    [int]$RemoteProxyPort = 17897,
    [string]$CargoArgs = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$ProjectRoot = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $ProjectRoot "dist"
$TempTar = Join-Path $env:TEMP ("luma-src-{0}.tar.gz" -f $PID)
$LocalCfgPath = Join-Path $PSScriptRoot "remote-build.local.psd1"
$Sw = [System.Diagnostics.Stopwatch]::StartNew()

# 读取本地私有配置（已被 .gitignore 忽略，不提交到开源仓库）
$LocalCfg = @{}
if (Test-Path $LocalCfgPath) {
    $LocalCfg = Import-PowerShellDataFile -Path $LocalCfgPath
}

if (-not $RemoteHost) {
    if ($LocalCfg.ContainsKey("RemoteHost")) { $RemoteHost = $LocalCfg["RemoteHost"] }
    elseif ($env:LUMA_REMOTE_HOST) { $RemoteHost = $env:LUMA_REMOTE_HOST }
}
if (-not $RemoteDir) {
    if ($LocalCfg.ContainsKey("RemoteDir")) { $RemoteDir = $LocalCfg["RemoteDir"] }
    elseif ($env:LUMA_REMOTE_DIR) { $RemoteDir = $env:LUMA_REMOTE_DIR }
    else { $RemoteDir = "~/projects/luma" }
}
if (-not $PSBoundParameters.ContainsKey("Jobs") -and $LocalCfg.ContainsKey("Jobs")) {
    $Jobs = [int]$LocalCfg["Jobs"]
}
if (-not $PSBoundParameters.ContainsKey("LocalProxyPort") -and $LocalCfg.ContainsKey("LocalProxyPort")) {
    $LocalProxyPort = [int]$LocalCfg["LocalProxyPort"]
}

if (-not $RemoteHost) {
    throw "未指定远程主机。请复制 scripts\remote-build.local.example.psd1 为 scripts\remote-build.local.psd1 并填写 RemoteHost，或通过 -RemoteHost / `$env:LUMA_REMOTE_HOST 传入。"
}

function Require-Tool([string]$Name) {
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        throw "缺少必需命令：$Name（Windows 10/11 通常自带在 C:\Windows\System32\OpenSSH 或 System32 下）"
    }
}

Require-Tool "ssh"
Require-Tool "scp"
Require-Tool "tar"

if (-not $SyncOnly -and -not (Test-Path (Join-Path $ProjectRoot "Cargo.toml"))) {
    Write-Host "[提示] 当前目录尚未初始化 Rust 工程（未找到 Cargo.toml）。" -ForegroundColor Yellow
    Write-Host "       请先创建 Cargo.toml，或使用 -SyncOnly 仅测试源码同步。" -ForegroundColor Yellow
    exit 1
}

# 1. 本地打包源码（用临时 tar.gz + scp，兼容 PowerShell 5.1/7 且兼容中文工作目录名）
Write-Host "==> [1/3] 打包本地源码..." -ForegroundColor Cyan
$Excludes = @(
    "--exclude=.git",
    "--exclude=target",
    "--exclude=dist",
    "--exclude=docs",
    "--exclude=.workbuddy",
    "--exclude=scripts/*.local.*",
    "--exclude=*.exe",
    "--exclude=*.pdb",
    "--exclude=*.mp3",
    "--exclude=*.flac",
    "--exclude=*.wav",
    "--exclude=*.ape",
    "--exclude=*.m4a",
    "--exclude=*.ogg",
    "--exclude=*.gguf",
    "--exclude=*备份.md"
)

Push-Location $ProjectRoot
try {
    & tar @Excludes -czf $TempTar .
    if ($LASTEXITCODE -ne 0) { throw "tar 打包失败（exit=$LASTEXITCODE）" }
} finally {
    Pop-Location
}

$ArchiveKB = [math]::Round((Get-Item $TempTar).Length / 1KB, 1)
Write-Host "    源码包大小: ${ArchiveKB} KB" -ForegroundColor DarkGray

try {
    # 上传源码包
    $RemoteStageTar = "/tmp/luma-src-upload.tar.gz"
    & scp -q $TempTar "${RemoteHost}:${RemoteStageTar}"
    if ($LASTEXITCODE -ne 0) { throw "scp 上传源码包失败（如提示 Tailscale SSH 验证，请先在浏览器完成验证后重试）" }

    # 2. 组装远程同步 + 构建命令
    $ProxyPrefix = ""
    $SshTunnelArgs = @()
    if ($UseProxy) {
        $SshTunnelArgs = @("-R", "${RemoteProxyPort}:127.0.0.1:${LocalProxyPort}")
        $ProxyPrefix = "export http_proxy=http://127.0.0.1:${RemoteProxyPort} https_proxy=http://127.0.0.1:${RemoteProxyPort} && "
        Write-Host "    已启用 SSH 反向代理隧道: 远程 127.0.0.1:${RemoteProxyPort} -> 本地 127.0.0.1:${LocalProxyPort}" -ForegroundColor DarkGray
    }

    $ProfileDir = if ($Release) { "release" } else { "debug" }
    $ReleaseFlag = if ($Release) { "--release" } else { "" }

    $PathInit = 'source ~/.cargo/env && if [ -d "$HOME/rust-llvm/bin" ]; then export PATH="$HOME/rust-llvm/bin:$PATH"; fi'

    if ($SyncOnly) {
        $BuildCmd = "echo '==> 源码已同步至 $RemoteDir'"
        Write-Host "==> [2/3] 仅同步源码到 ${RemoteHost}:$RemoteDir ..." -ForegroundColor Cyan
    } elseif ($Test) {
        $BuildCmd = "$PathInit && cd $RemoteDir && ${ProxyPrefix}cargo test -p luma-core -p luma-llm -j $Jobs $CargoArgs"
        Write-Host "==> [2/3] 远程运行原生 Linux 纯核心单元测试 (cargo test -p luma-core -p luma-llm -j $Jobs)..." -ForegroundColor Cyan
    } elseif ($Check) {
        $BuildCmd = "$PathInit && cd $RemoteDir && ${ProxyPrefix}cargo xwin clippy --target $Target -j $Jobs $CargoArgs"
        Write-Host "==> [2/3] 远程运行 Windows 目标检查 (cargo xwin clippy)..." -ForegroundColor Cyan
    } else {
        $BuildCmd = "$PathInit && cd $RemoteDir && ${ProxyPrefix}cargo xwin build --target $Target $ReleaseFlag -j $Jobs $CargoArgs"
        Write-Host "==> [2/3] 远程交叉编译 ($Target / $ProfileDir / -j $Jobs)..." -ForegroundColor Cyan
    }

    $RemoteScriptLines = @(
        "set -euo pipefail",
        "rm -rf /tmp/luma-sync && mkdir -p /tmp/luma-sync $RemoteDir",
        "tar --warning=no-unknown-keyword -xzf '$RemoteStageTar' -C /tmp/luma-sync",
        "rm -f '$RemoteStageTar'",
        "rsync -r --checksum --delete --exclude=target --exclude=.git /tmp/luma-sync/ $RemoteDir/",
        "rm -rf /tmp/luma-sync",
        $BuildCmd
    )
    $RemoteScript = ($RemoteScriptLines -join "`n") + "`n"
    $B64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($RemoteScript))
    & ssh @SshTunnelArgs $RemoteHost "echo $B64 | base64 -d | bash"
    if ($LASTEXITCODE -ne 0) { throw "远程命令执行失败（exit=$LASTEXITCODE）" }

    if ($SyncOnly -or $Check -or $Test) {
        Write-Host ("==> 完成，总耗时: {0:N1}s" -f $Sw.Elapsed.TotalSeconds) -ForegroundColor Green
        exit 0
    }

    # 3. 拉回 Windows 产物
    Write-Host "==> [3/3] 拉回编译产物到 dist\ ..." -ForegroundColor Cyan
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
    $RemoteExe = "$RemoteDir/target/$Target/$ProfileDir/$BinName.exe"
    $LocalExe = Join-Path $DistDir "$BinName.exe"

    & scp -C "${RemoteHost}:${RemoteExe}" $LocalExe
    if ($LASTEXITCODE -ne 0) { throw "拉回 $RemoteExe 失败，请检查 Cargo.toml 中 [[bin]] / package.name 是否为 '$BinName'" }

    $ExeMB = [math]::Round((Get-Item $LocalExe).Length / 1MB, 2)
    Write-Host ("==> 构建成功: {0} ({1} MB) | 总耗时: {2:N1}s" -f $LocalExe, $ExeMB, $Sw.Elapsed.TotalSeconds) -ForegroundColor Green

    if ($Run) {
        Write-Host "==> 启动 $LocalExe ..." -ForegroundColor Cyan
        & $LocalExe
    }
} finally {
    if (Test-Path $TempTar) { Remove-Item -Force $TempTar -ErrorAction SilentlyContinue }
}
