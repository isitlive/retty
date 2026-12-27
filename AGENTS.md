# AGENTS.md

本项目采用精简的架构边界与契约测试原则（配合 [架构与状态约束](docs/architecture.md) 与 [产品设计](docs/design.md)）。本文件只列地图与红线，不抄写业务实现。

## 一、Workspace 地图

- `core/`（`retty-core`）：纯同步、零 I/O、零墙钟、零 UI 依赖的控制面状态机（`HostLifecycleCore` / `PasteUploadCore` / `NotifyCore` / `RecoveryCore`）。
- `src/`（`retty`）：Rune 桌面 UI 与 Desktop Shell 适配器（执行 `retty-core` 返回的 `Effect`，持有 `retty-vt` 与 GPU 渲染数据面）。
- `daemon/`（`retty-daemon`）：协议 19 单机守护进程、`pty-holder`、无状态 Canvas 文档（`notes`）/ `outbox` / `cache`、Mesh Relay、`net_driver` 与 CLI。
- `vt/`（`retty-vt`）：零 UI 依赖 VT100/ANSI/OSC 解析器与软折行重排（算子层）。
- `net/`（`retty-net`）：`#![forbid(unsafe_code)]` 端口转发、反向混合代理共享、Fake-IP DNS / 透明桥接与 Mesh Relay（算子层）。
- `net-helper/`（`retty-net-helper`）：可选、独立隔离的 Linux cgroup v2 eBPF 透明网络辅助进程（仅由用户显式 `sudo retty-net-helper install` 安装，`SO_PEERCRED` 鉴权，不修改全局 `iptables` / `/etc/resolv.conf`）。
- `fuzz/`：`cargo-fuzz` 持续模糊测试目标（VT 解析、代理/Relay、协议帧解码与内联图形解析）。
- `scripts/`：跨平台构建/打包、隔离回环 SSH / Xvfb / Win32 接缝测试，以及大文件行数棘轮脚本。

## 二、三条架构红线（其余代码保持自由表达）

1. **先切开不变量与可变量，守住 `retty-core` 纯核边界**
   - 复杂并发/异步/持久化状态流转放进 `core/src/`，严禁磁盘、网络、线程、系统墙钟（`Instant::now` / `SystemTime::now`）或 `rune` / `retty-daemon` 依赖；外部时间与事件显式传入，核心只返回纯 `Effect`。
   - 派生状态一律现场计算，不存第二份可变副本。
2. **高危核心显式状态、版本栅栏、单写者与损坏免疫**
   - 异步/定时回调必带不可变版本栅栏（`PasteGuard` / `HostGeneration` / `probe_id`），过期回调静默丢弃。
   - 持久文件（DeskDB：`config.json` / `state.json` / `sent.json` / `receipt.json`；DaemonDB：`note.json` / `transfer.json` / `relay.json`）只允许唯一写者通过「唯一临时文件 → `fsync` → 原子改名 → 父目录 `fsync`」写入；读到损坏文件必须拒绝静默覆写原字节。
   - 零厂商硬编码：严禁在 `daemon/src/` 硬编码第三方 Agent 私有环境变量、路径或 transcript 启发式规则，严禁修改第三方 Agent 私有配置。
3. **机械门禁与人审红线**
   - 架构纯度、单写者、零厂商硬编码、大文件行数棘轮与 Skill 版本一致全部由测试与 CI 机械守护。
   - AI 可自由重构业务实现，但以下改动必须明确告知人类并获批准（禁止静默修改凑绿灯）：
     1. 下调 `.ci/file-lines-baseline.json` 基线（如扩大允许上限）；
     2. 删除或弱化契约/不变量断言（`core/src/contracts.rs`、`src/tests/contracts.rs`、`daemon/tests/contracts.rs`）。

## 三、风险分层与接缝层

- **普通层（UI 样式/弹簧动画/排版/薄胶水）**：守住 `src/ui/` 不直接写盘或发 RPC。
- **算子层（`vt/`、`net/`、协议编解码、图形/Markdown 提取）**：用差分/兼容测试、`cargo-fuzz` 与真实接缝测试覆盖。
- **高危核心层（`core/src/`、`daemon/src/{notes,transfer,relay_host}.rs`）**：边界/状态机契约测试 + 虚拟时钟未到点与到点边界 + 兄弟零串扰 + 损坏免疫。
- **接缝层（Seam：OpenSSH / X11 / IME / Win32 ConPTY / 弱网限速）**：由 `scripts/test-*.{sh,py,ps1}` 单独兜底。

## 四、验证命令

```sh
# 0. 本地与日常 CI 统一入口（格式化 / 脚本单测 / 行数棘轮 / Skill 版本一致 / Clippy / musl / 全工作区测试）
./scripts/check.sh

# 1. 格式与 Lint
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings

# 2. 纯核状态机与边界契约回归（亚秒级）
cargo test --locked -p retty-core

# 3. 全工作区测试（并行）
cargo test --workspace --locked

# 4. 静态 musl daemon 与 net-helper 交叉检查
cargo check -p retty-daemon -p retty-net-helper --locked --target x86_64-unknown-linux-musl

# 5. 棘轮脚本自测、大文件行数棘轮与 Skill/版本一致性门禁
python3 -I -m unittest discover -s scripts -p 'test_*.py' -v
python3 -I scripts/file-lines-ratchet.py --baseline .ci/file-lines-baseline.json --root .
python3 -I scripts/check_skill_version.py --cargo-check-cli
```
