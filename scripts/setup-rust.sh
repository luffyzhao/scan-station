#!/bin/bash
# Ubuntu/Debian Rust 构建环境准备（对应 Windows 的 setup-rust.ps1）。
# 只装系统级依赖；rustup / cargo 通过官方脚本安装到当前用户，不需要 sudo 跑 cargo。
set -euo pipefail

info() { printf '[setup-rust] %s\n' "$*"; }
fail() { printf '[setup-rust] ERROR: %s\n' "$*" >&2; exit 1; }

run_sudo() {
  if [ "$(id -u)" -eq 0 ]; then
    "$@"
  elif command -v sudo >/dev/null 2>&1; then
    sudo "$@"
  else
    fail "需要 sudo 安装系统依赖，但当前环境没有 sudo。请以 root 运行或安装 sudo。"
  fi
}

# 1. rustup / cargo
if command -v cargo >/dev/null 2>&1; then
  info "cargo 已存在：$(cargo --version)"
else
  info "安装 rustup（stable）..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable --profile minimal
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

if ! command -v cargo >/dev/null 2>&1; then
  # 非交互 shell 里 PATH 可能还没刷新，显式补一次。
  [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
fi
command -v cargo >/dev/null 2>&1 || fail "cargo 安装后仍不可用，请重开终端重试。"

rustup default stable

# 2. Tauri 2 + 项目原生依赖
#   build-essential/pkg-config  : ffmpeg-sys bindgen 与原生链接
#   webkit2gtk-4.1 / appindicator: Tauri 桌面壳
#   libasound2-dev              : rodio（sherpa-onnx 播报的音频输出）
#   libclang-dev                : bindgen 找 libclang.so
info "安装系统依赖（需要 sudo）..."
run_sudo apt-get update -y
run_sudo apt-get install -y --no-install-recommends \
  build-essential \
  curl \
  pkg-config \
  libclang-dev \
  clang \
  libwebkit2gtk-4.1-dev \
  librsvg2-dev \
  libayatana-appindicator3-dev \
  libasound2-dev \
  pkg-config \
  libssl-dev

# 3. V4L2 摄像头：把当前用户加进 video 组，普通用户才能打开 /dev/video*。
if getent group video >/dev/null 2>&1; then
  if id -nG "$USER" 2>/dev/null | grep -qw video; then
    info "用户 $USER 已在 video 组"
  else
    info "把 $USER 加入 video 组（重新登录后生效）..."
    run_sudo usermod -aG video "$USER"
  fi
fi

info "cargo: $(cargo --version)"
info "rustc: $(rustc --version)"
info "Rust 构建环境就绪。重新登录一次让 video 组权限生效。"
