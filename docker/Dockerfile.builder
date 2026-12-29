# Luma Music 零污染本地交叉编译镜像（Linux 容器 -> Windows x86_64-pc-windows-msvc 单文件 .exe）
# 本机 Windows 无需安装 Rust / Visual Studio / LLVM，所有工具链与缓存完全隔离在容器和命名卷中。

FROM rust:1-slim-bookworm

# 使用国内镜像加速 apt，安装 clang / lld / llvm 供 cargo-xwin 交叉链接 Windows MSVC 目标
RUN sed -i 's|deb.debian.org|mirrors.tuna.tsinghua.edu.cn|g; s|security.debian.org|mirrors.tuna.tsinghua.edu.cn|g' /etc/apt/sources.list.d/debian.sources \
    && apt-get update \
    && apt-get install -y --no-install-recommends \
        clang lld llvm ca-certificates curl pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*

# 安装 Windows MSVC 交叉编译目标与 clippy
RUN rustup target add x86_64-pc-windows-msvc \
    && rustup component add clippy rustfmt

# 配置 rsproxy 稀疏索引加速 Rust crate 拉取，并安装 cargo-xwin
RUN mkdir -p /usr/local/cargo && printf '%s\n' \
    '[source.crates-io]' \
    'replace-with = "rsproxy-sparse"' \
    '[source.rsproxy-sparse]' \
    'registry = "sparse+https://rsproxy.cn/index/"' \
    '[net]' \
    'git-fetch-with-cli = true' \
    > /usr/local/cargo/config.toml \
    && cargo install --locked cargo-xwin

ENV CARGO_TARGET_DIR=/cargo-target \
    XWIN_CACHE_DIR=/xwin-cache \
    CARGO_INCREMENTAL=0 \
    RUSTFLAGS="-C target-feature=+crt-static"

WORKDIR /work
