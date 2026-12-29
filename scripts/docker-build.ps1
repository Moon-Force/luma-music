<#
.SYNOPSIS
    使用本地 Docker 容器进行零污染测试、Clippy 检查与 Windows MSVC 单文件交叉编译。
    不在本机 Windows 安装任何 Rust / Visual Studio / LLVM 工具链，也不在项目目录生成 target/ 垃圾。
.EXAMPLE
    .\scripts\docker-build.ps1 -Test
    .\scripts\docker-build.ps1 -Check
    .\scripts\docker-build.ps1 -Release
    .\scripts\docker-build.ps1 -Clean   # 彻底删除构建镜像与缓存卷，恢复零占用
#>
param(
    [switch]$Test,
    [switch]$Check,
    [switch]$Release,
    [switch]$RebuildImage,
    [switch]$Clean,
    [int]$Jobs = 8
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$ImageName = "luma-win-builder:latest"
$VolRegistry = "luma-cargo-registry"
$VolTarget = "luma-cargo-target"
$VolXwin = "luma-xwin-cache"

if ($Clean) {
    Write-Host "==> 清理 Luma Docker 编译镜像与全部缓存卷..." -ForegroundColor Yellow
    docker rmi -f $ImageName 2>$null | Out-Null
    docker volume rm -f $VolRegistry $VolTarget $VolXwin 2>$null | Out-Null
    Write-Host "==> 清理完毕，本机恢复零残留。" -ForegroundColor Green
    exit 0
}

if (-not $Test -and -not $Check -and -not $Release) {
    $Release = $true
}

# 1. 确保构建镜像存在（仅首次构建需要 ~1-2 分钟，之后永久秒开复用）
$hasImg = docker images -q $ImageName
if (-not $hasImg -or $RebuildImage) {
    Write-Host "==> [0/2] 首次构建零污染容器编译环境 ($ImageName)..." -ForegroundColor Cyan
    docker build -f (Join-Path $RepoRoot "docker\Dockerfile.builder") -t $ImageName $RepoRoot
    if ($LASTEXITCODE -ne 0) { throw "Docker 镜像构建失败（exit=$LASTEXITCODE）" }
}

# 2. 组装容器内执行命令（源码目录挂 /work，所有 Cargo/target/xwin 缓存隔离在 Docker 命名卷中）
$t0 = Get-Date
$commonArgs = @(
    "run", "--rm",
    "-v", "${RepoRoot}:/work",
    "-v", "${VolRegistry}:/usr/local/cargo/registry",
    "-v", "${VolTarget}:/cargo-target",
    "-v", "${VolXwin}:/xwin-cache",
    "-w", "/work",
    $ImageName
)

if ($Test) {
    Write-Host "==> [Docker] 运行纯核心单元测试 (cargo test -p luma-core -p luma-llm -j $Jobs)..." -ForegroundColor Cyan
    docker @commonArgs bash -c "RUSTFLAGS='' cargo test -p luma-core -p luma-llm -j $Jobs"
    if ($LASTEXITCODE -ne 0) { throw "单元测试失败（exit=$LASTEXITCODE）" }
}

if ($Check) {
    Write-Host "==> [Docker] 运行 Windows MSVC 交叉 Clippy 检查 (cargo xwin clippy)..." -ForegroundColor Cyan
    docker @commonArgs bash -c "cargo xwin clippy --target x86_64-pc-windows-msvc -j $Jobs"
    if ($LASTEXITCODE -ne 0) { throw "Clippy 检查失败（exit=$LASTEXITCODE）" }
}

if ($Release) {
    Write-Host "==> [Docker] 交叉编译 Windows Release 单文件 (x86_64-pc-windows-msvc -j $Jobs)..." -ForegroundColor Cyan
    $distDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    docker @commonArgs bash -c "cargo xwin build --release --target x86_64-pc-windows-msvc -j $Jobs && cp /cargo-target/x86_64-pc-windows-msvc/release/luma.exe /work/dist/luma.exe"
    if ($LASTEXITCODE -ne 0) { throw "Release 构建失败（exit=$LASTEXITCODE）" }
    $exe = Get-Item (Join-Path $distDir "luma.exe")
    $mb = [math]::Round($exe.Length / 1MB, 2)
    $elapsed = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    Write-Host "==> 构建成功: $($exe.FullName) ($mb MB) | 总耗时: ${elapsed}s" -ForegroundColor Green
} else {
    $elapsed = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)
    Write-Host "==> 完成，总耗时: ${elapsed}s" -ForegroundColor Green
}
