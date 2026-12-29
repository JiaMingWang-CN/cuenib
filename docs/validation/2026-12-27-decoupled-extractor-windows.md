# Cuenib 后台记忆提取器验证记录（Windows x64）

## 2026-12-28 修复后复验

本次复验使用隔离主目录、合成对话和本地 HTTP 服务。下方 12 月 27 日数据保留作修复前基线。

- 格式、全目标检查、Clippy（警告视为错误）、Debug 和 Release 构建通过。Rust 89 项、Node 25 项全部通过，包含 Lazy 五工具往返及 Eager 参数兼容测试。
- 先复现再修复了 DSH 取消与拒绝后补发、AGY 取消后重复 Stop、超长轮次阻塞、禁用后复用旧轮次、提前触发失败未重试、残缺 PEM 正文外发和两阶段提示词约束缺失。AGY 用真实文件锁验证遇忙后补提，DSH 用模拟启动失败验证进度确认前重试。
- 另用 DSH 测试宿主启动真实 Debug 子进程。第一轮取消，第二轮带合成残缺 PEM 和 270,000 字符助手回复。模拟服务只收到一次请求，包含有效输入，不含取消轮次标记、私钥载荷或配置密钥。隔离库创建记忆成功。
- Release 二进制 7,933,440 字节。双包隔离验收、AGY 严格校验和 PE 检查通过。每组 30 次，Stop 禁用、启用未触发、1 MiB 历史的 P50 / P95 分别为 7.04 / 8.45、9.03 / 10.69、9.36 / 10.76 ms。
- 验收包在本地 `dist/review-2026-12-28/`，原有归档未覆盖。AGY SHA-256 为 `949389b082c4a9250e581d87614a1235ef0fa1c9686a9d6ffd88b8a39be673c4`，DSH 为 `4a84ef2bfaa6fa12c65b74f111d3e4f4d6e5fdfd2b3bf6372d5578b59cd37638`。
- 未调用真实模型或运行实机宿主会话。提示词测试检查两个请求的内容，不能证明模型必然遵守约束。宿主只能处理其观察到的禁用和取消事件，已发出的请求无法撤回。

## 2026-12-27 初次验证

- **日期**：2026-12-27
- **依据**：[设计规格](../specs/2026-12-27-cuenib-decoupled-extractor-design.md) · [实施计划](../plans/2026-12-27-cuenib-decoupled-extractor.md)
- **环境**：Windows NT `10.0.26300.0`，`13th Gen Intel(R) Core(TM) i7-13700H`，`rustc 1.100.1 (2026-11-25)`，Node.js `v26.13.0`，PowerShell `7.6.11`
- **构建产物**：`target/release/cuenib.exe`（`7,947,264` bytes）
  - AGY 归档：`dist/cuenib-windows-x64.zip`（SHA-256：`5d5e94b87ca1a0b30afe35d65d438bf469322dcb2c615150bc0164016b650b15`）
  - DSH 归档：`dist/cuenib-dsh-windows-x64.zip`（SHA-256：`3b1b9f21760751b6862517024583f636519f324583bc700047f037ef4d294463`）
- **PE 导入表**：`bcryptprimitives.dll, kernel32.dll, api-ms-win-core-synch-l1-2-0.dll, ntdll.dll, ws2_32.dll, bcrypt.dll, ADVAPI32.dll, KERNEL32.dll, VCRUNTIME140.dll, api-ms-win-crt-*`（**无 `libssl` / `libcrypto` / `openssl`**）

## 门禁结果（全部通过）

| 门禁命令 | 退出码 | 结果摘要 |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | 0 | 通过 |
| `cargo check --locked --all-targets` | 0 | 通过 |
| `cargo clippy --locked --all-targets -- -D warnings` | 0 | 零警告通过 |
| `cargo test --locked` | 0 | lib 6/6、dsh 13/13、extractor_agy 2/2、extractor_client 6/6、extractor_e2e 9/9、host 10/10、index 13/13、read/roundtrip/storage/trash/write 全部通过 |
| `cargo build --locked` | 0 | Debug 构建通过 |
| `cargo build --release --locked` | 0 | Release 构建通过 |
| `node --test tests/dsh/*.test.mjs` | 0 | **21/21** 通过 |
| `pwsh -File scripts/check-package.ps1` | 0 | 隔离双入口烟测、空根 `extractor check`（`disabled`）、`agy plugin validate --strict`、PE 导入表零 OpenSSL 检查均通过 |
| `pwsh -File scripts/check-dsh-package.ps1` | 0 | 解压包烟测（含 `config.json` 读拦截、普通 `.md` 放行、`buildCleanEnv` 隔离）通过 |
| `pwsh -File scripts/measure-hook.ps1 -Iterations 30` | 0 | 30 次基准完成（见下表） |

## Hook 时延基准（Release，`n=30`）

| 类别 | P50 (ms) | P95 (ms) | 平均输出 (UTF-8 B) |
| --- | ---: | ---: | ---: |
| `cold-start (inv=0)` | 29.50 | 35.03 | 1665.0 |
| `unchanged (inv=0)` | 23.80 | 29.55 | 2.0 |
| `unchanged (inv=1)` | 24.83 | 33.64 | 2.0 |
| `incremental (inv=0)` | 33.17 | 40.56 | 1679.7 |
| `stop-disabled` | 10.27 | 11.71 | 2.0 |
| `stop-enabled-noop` | 14.51 | 20.23 | 2.0 |
| `stop-long-history-1mb` | 15.39 | 21.64 | 2.0 |

说明：`stop-long-history-1mb`（约 1 MiB 历史 transcript，单轮新增）与短历史 `stop-enabled-noop` 耗时基本持平（15.39 ms vs 14.51 ms），证明有界尾部定位未发生全量历史扫描；`tests/extractor_agy.rs` 额外验证了 1.2s 慢服务端下 `Stop` Hook 不等待网络且 stdout 立即 EOF（Windows 下 `SetHandleInformation(..., HANDLE_FLAG_INHERIT, 0)`）。

## 未验证范围（如实记录）

- **AGY Desktop / AGY CLI 实机端到端会话**：未在本轮执行（仅通过 `agy plugin validate --strict` 与隔离合成 Hook/MCP 集成测试）。
- **DSH `0.4.0-alpha.1` / `0.4.0-alpha.2` / `0.4.0-alpha.3` / `0.4.0-rc.1` 实机宿主**：未在本轮逐一重跑（仅完成 Node ESM 契约夹具与压缩包解压烟测；各版本历史验证见既有记录）。
- **真实外部模型（DeepSeek / OpenAI Chat / OpenAI Responses）**：未经另行授权，本轮未向外部服务发起任何请求；协议兼容与错误处理仅以本地 loopback 模拟服务验证，**不代表线上召回率达标**。
