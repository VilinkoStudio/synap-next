# 代替旧仓 xtask：codegen 只有 flutter_rust_bridge 一条。
# 用法：just test / just fmt / just gen / just bridge-check
# Rust 工具链钉在 crates/synap-bridge/rust-toolchain.toml（native-assets 构建要求），
# 这里再 export 一份，保证 just 跑的 cargo 和 hook 编的是同一个工具链。

export RUSTUP_TOOLCHAIN := "nightly-2026-02-28"

test:
    cargo test --workspace --all-targets

fmt:
    cargo fmt --all

lint:
    cargo clippy --workspace --all-targets -- -D warnings

# FRB codegen：读 client/flutter_rust_bridge.yaml（rust_root 指向 workspace 的 bridge），
# Dart 只落到 client/lib/bridge_generated/，Rust 侧只扫 crates/synap-bridge/src/api.rs。
gen-client:
    cd client && flutter_rust_bridge_codegen generate

# Web 薄客户端：纯 Dart，不编 Rust；节点托管 build/web（008 §二）。
client-web *args:
    cd client && flutter build web --release {{args}}

# 桌面/手机：hook 随构建编 synap-bridge（含后端），默认 FfiBackend。
client-linux *args:
    cd client && flutter build linux --release {{args}}

 #bridge-check:
 #    cargo check --manifest-path crates/synap-bridge/Cargo.toml
bridge-check:
    cargo check --manifest-path crates/synap-bridge/Cargo.toml

# 引擎不兼容时切本机记忆库：用正在跑的二进制导出，装上工作区，导入空库。
# 会停 synap-memory。失败时换库之前就停住，并拉起原来的库。
memory-cutover:
    ./scripts/memory-cutover.sh

# 把 synap-node 装到 ~/.cargo/bin。需要本机 C++ 编译器（Luau 随源码编）。
install-node:
    cargo install --path crates/synap-node --locked --force

# `synap-node check` 用的静态分析器。需要 CMake 3.24+；首次会下载锁定版本的 Luau 源码。
luau-check:
    cmake -S tools/luau-check -B target/luau-check -DCMAKE_BUILD_TYPE=Release
    cmake --build target/luau-check --target synap-luau-check --parallel

# 装到 synap-node 旁边，它会先在那里找。
install-luau-check: luau-check
    install -m 755 target/luau-check/synap-luau-check ~/.cargo/bin/

# 用 musl 静态编译 synap-node，生成较小的 scratch 镜像。
# 没有 docker-buildx 时退回旧版 builder。
docker-node:
    #!/usr/bin/env bash
    set -euo pipefail
    if docker buildx version >/dev/null 2>&1; then
        docker build -t synap-node:dev .
    else
        DOCKER_BUILDKIT=0 docker build -t synap-node:dev .
    fi

docker-node-run *args:
    docker run --rm -p 8790:8790 -v "$PWD/data:/data" {{args}} synap-node:dev

# 用 compose 构建并前台启动，数据在 ./data。serve 会在空目录里建库。
docker-node-up *args:
    docker compose up --build {{args}}

