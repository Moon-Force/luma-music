#!/usr/bin/env bash
# 远程 Ubuntu 机一次性配置 Rust -> Windows (x86_64-pc-windows-msvc) 交叉编译环境
# 用法：
#   bash setup-remote-rust.sh
#   bash setup-remote-rust.sh --proxy http://127.0.0.1:17897   # 若需要通过 SSH 反向隧道借用本地代理

set -euo pipefail

PROXY_URL=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --proxy)
      PROXY_URL="${2:-}"
      shift 2
      ;;
    *)
      echo "未知参数: $1" >&2
      exit 1
      ;;
  esac
done

if [[ -n "$PROXY_URL" ]]; then
  export http_proxy="$PROXY_URL"
  export https_proxy="$PROXY_URL"
  echo "==> 已启用代理: $PROXY_URL"
fi

echo "==> [1/5] 检查基础编译工具 (clang, lld, llvm, rsync, pkg-config)..."
if [[ -d "$HOME/rust-llvm/bin" ]]; then
  export PATH="$HOME/rust-llvm/bin:$PATH"
fi

MISSING_PKGS=()
command -v clang >/dev/null 2>&1 || MISSING_PKGS+=(clang)
command -v lld-link >/dev/null 2>&1 || MISSING_PKGS+=(lld)
command -v llvm-lib >/dev/null 2>&1 || MISSING_PKGS+=(llvm)
command -v rsync >/dev/null 2>&1 || MISSING_PKGS+=(rsync)
command -v pkg-config >/dev/null 2>&1 || MISSING_PKGS+=(pkg-config)

if [[ ${#MISSING_PKGS[@]} -gt 0 ]]; then
  if sudo -n true 2>/dev/null || [[ -t 0 ]]; then
    echo "    通过 apt 安装: ${MISSING_PKGS[*]}（可能需要输入 sudo 密码）"
    sudo apt-get update
    sudo apt-get install -y "${MISSING_PKGS[@]}"
  elif [[ -x "$HOME/miniconda3/bin/conda" ]]; then
    echo "    无交互式 sudo，改用独立 conda-forge 环境 ~/rust-llvm 安装 clang/lld/llvm-tools..."
    "$HOME/miniconda3/bin/conda" create -y -p "$HOME/rust-llvm" --override-channels -c conda-forge clang lld llvm-tools
    export PATH="$HOME/rust-llvm/bin:$PATH"
  else
    echo "缺少工具: ${MISSING_PKGS[*]}，请在交互终端执行 sudo apt install -y ${MISSING_PKGS[*]}" >&2
    exit 1
  fi
else
  echo "    基础工具已齐全，跳过安装。"
fi

echo "==> [2/5] 检查/安装 Rust 工具链（rsproxy.cn 国内镜像）..."
export RUSTUP_DIST_SERVER="https://rsproxy.cn"
export RUSTUP_UPDATE_ROOT="https://rsproxy.cn/rustup"

if ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://rsproxy.cn/rustup-init.sh | sh -s -- -y
fi

# shellcheck disable=SC1091
source "$HOME/.cargo/env"

# 确保镜像变量写入 ~/.bashrc，方便后续 rustup update
if ! grep -q "RUSTUP_DIST_SERVER" "$HOME/.bashrc" 2>/dev/null; then
  {
    echo ""
    echo "# Rust 国内镜像 (rsproxy.cn)"
    echo 'export RUSTUP_DIST_SERVER="https://rsproxy.cn"'
    echo 'export RUSTUP_UPDATE_ROOT="https://rsproxy.cn/rustup"'
  } >> "$HOME/.bashrc"
fi

echo "==> [3/5] 配置 Cargo 国内 sparse 源 (~/.cargo/config.toml)..."
mkdir -p "$HOME/.cargo"
CARGO_CFG="$HOME/.cargo/config.toml"
if [[ -f "$CARGO_CFG" ]] && ! grep -q "rsproxy-sparse" "$CARGO_CFG"; then
  cp "$CARGO_CFG" "${CARGO_CFG}.bak.$(date +%Y%m%d%H%M%S)"
fi

if ! grep -q "rsproxy-sparse" "$CARGO_CFG" 2>/dev/null; then
  cat >> "$CARGO_CFG" <<'EOF'

[source.crates-io]
replace-with = "rsproxy-sparse"

[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
EOF
fi

echo "==> [4/5] 安装 Windows MSVC 目标与 cargo-xwin..."
rustup target add x86_64-pc-windows-msvc
rustup component add clippy rustfmt

if ! command -v cargo-xwin >/dev/null 2>&1; then
  cargo install --locked cargo-xwin -j 6
else
  echo "    cargo-xwin 已安装，跳过。"
fi

echo "==> [5/5] 准备项目目录与环境自检..."
mkdir -p "$HOME/projects/luma"

echo "----------------------------------------"
echo "rustc     : $(rustc -V)"
echo "cargo     : $(cargo -V)"
echo "cargo-xwin: $(cargo xwin --version)"
echo "clang     : $(clang --version | head -n 1)"
echo "lld-link  : $(lld-link --version | head -n 1)"
echo "rsync     : $(rsync --version | head -n 1)"
echo "targets   : $(rustup target list --installed | tr '\n' ' ')"
echo "----------------------------------------"
echo "全部就绪！可在本地 Windows 执行 .\scripts\remote-build.ps1 进行远程交叉编译。"
