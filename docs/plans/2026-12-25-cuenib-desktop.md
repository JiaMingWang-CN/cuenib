# Cuenib Windows 桌面记忆管理器实施计划

- **状态**：待批准（2026-12-25）

> **致执行工程师**　批准后本计划只读。用宿主任务列表或会话记录进度。每项同时遵守规格、Execution Mode、Global Constraints 和 Interfaces。结果与 Expected 不符先排障。交付前复验，分列实测、失败和未测原因。

**Goal**　Windows 用户通过一个 AGY 入口在完整路径分组下增删改查 Markdown 记忆，两端并发操作不会越权、覆盖或误删。

**Architecture**　单一依赖链分两个可运行里程碑。Task 1–4 交付可独立验收的 v2 插件，Task 5–9 在同一存储协议上交付独立桌面包。React 通过受限的 Tauri 命令访问桌面 Rust 进程，后者通过本地路径依赖复用 cuenib 库，独立验证用户操作。以真实 Hook/MCP 子进程、隔离磁盘、命令契约、React 组件和打包后的 WebView2 窗口交叉验证。

**Tech Stack**　Windows x64 MSVC，Rust Stable（本机 1.100.1，Cargo 声明最低 1.89，edition 2024），cuenib 0.1.0，锁定 rmcp 3.17.0、serde-saphyr 3.1.0、windows-sys 0.101.0。桌面采用 Tauri v2、React 19、TypeScript 严格模式、Vite、Tailwind CSS v4、shadcn/ui、Lucide React 和 React Hooks。CodeMirror 6 编辑源码，react-markdown + remark-gfm 只读预览。使用 pnpm，运行时依赖 WebView2，无需 Node.js。规划时尚无前端清单，本机 Node 26.13.0、pnpm 12.18.0 仅记录环境。首次引入时用 Context7、官方文档及实际构建确认兼容版本、最低环境和许可证，固定 Node、packageManager 和两份桌面锁文件。

**Spec**　[已批准的桌面规格](../specs/2026-12-24-cuenib-desktop-design.md)，执行与终审同时参照。

## Execution Mode

待批准时由用户选定

## Global Constraints

- 在仓库根目录运行 PowerShell。只做 Windows AGY，保留 cuenib.exe hook、mcp 与既有清单。无常驻服务、数据库、遥测、网络预览、搜索或迁移。不得读取个人记忆做测试。使用 tests/common/mod.rs 的 Fixture::new(label: &str) -> Self、hook(&self, payload: Value) -> Value、call(&mut self, tool: &str, args: Value) -> Value。每个需要修改主目录的桌面测试单独启动隔离子进程，禁止并行用例改同一进程环境。
- v1 及未知非空根一律保留。一次性重置不属于测试、包或升级逻辑。仅本机实际切换且确有旧库时，按规格 §3 停用进程、逐级核验 v1 根和非重解析点、列出范围与数量，未知项停手。仅可清理已确认属于该开发库的旧内容，操作不可撤销。无需切换时跳过，禁止在 CI 或验收中触碰真实库。
- 路径、正文与草稿不得进入日志或其他项目会话。保留 16 KiB 目录、读取前置、敏感信息检查、权限与原子发布。每次可见行为同步 README.md、README.en.md、CHANGELOG.md（下称三文档），两版保留 Agent 优先维护建议。每项 Step 5 的文件列表是许可上限，逐项只暂存本任务实际有差异的文件。所有提交步骤仅在获得提交授权时执行，逐项核对差异与暂存区，不夹带 .gitignore 或其他既有改动，不推送、打标签或发布。
- 以下每项按同一五步执行。① 每轮只加入列出的一条公共行为测试。② 跑本项 Run，确认因该行为缺失而红，编译环境错误不能代替。③ 在 Files 边界内按 Interfaces 实现最小增量。④ 原命令复跑，Expected 为该断言通过、进程退出 0，循环至全部通过，再跑全检。⑤ 完整审查后按该项命令精确暂存提交。重构先绿再改再绿。
- 全检逐条执行并要求退出 0。cargo fmt --all -- --check、cargo check --locked --all-targets、cargo clippy --locked --all-targets -- -D warnings、cargo test --locked、cargo build --release --locked、pwsh -File scripts/check-package.ps1。Task 5 起追加以下桌面全检。Task 9 加入独立验包。真实 AGY 未安装时单列未测。
- 在 desktop/ 执行 pnpm install --frozen-lockfile、pnpm run typecheck、pnpm run lint、pnpm run test、pnpm run build。脚本依次对应 tsc --noEmit、eslint src --max-warnings 0、vitest run、vite build。再于 desktop/src-tauri/ 执行 cargo fmt --all -- --check、cargo check --locked --all-targets、cargo clippy --locked --all-targets -- -D warnings、cargo test --locked。回到 desktop/ 执行 pnpm exec tauri build --no-bundle，核对锁文件无隐式漂移。首次新增依赖先生成、审查锁文件，再跑冻结验证。各命令显式设工作目录。
- 桌面作为独立 Cargo 包 cuenib-desktop，src-tauri/Cargo.toml 以相对路径 ../.. 引用 cuenib，根包无 Tauri 或前端依赖。desktop/.gitignore 仅忽略本地依赖、生成的 schema、构建和缓存目录，不改用户根忽略规则。开发用 Vite 仅监听回环地址，发行包内嵌本地静态资源，不启动 HTTP 服务。
- 文件分工见各项 Files。src/lib.rs 仅登记模块。src/contracts.rs 共享协议，scope 与 workspace 负责身份，catalog 与 store 负责读写，windows 与 transaction 负责句柄和中断保护。src/desktop/ 为不依赖 GUI 的本机操作模型，desktop/src-tauri/ 管理窗口、命令及进程内句柄，desktop/src/ 负责展示、交互与类型化调用。路径均相对于仓库，新增模块由消费项创建。签名中的 Result<T> 为 cuenib::contracts::Result<T>，Path、PathBuf 来自 std::path，文件内同名类型沿用声明模块。

### 双端接口与测试约定

- Task 5–8 的命令名对应 Rust 注册名。下文用 TypeScript 标注异步返回值，统一经 desktop/src/lib/api.ts 发送，Rust 端命令失败映射为 {code: string, message: string}，仅含脱敏提示。groupId、rowId 和编辑凭据均为当前窗口内不可猜的临时句柄，Rust 映射到已验证对象，不把路径、版本或前端自报的状态当授权。刷新不替换已打开草稿和已勾选行的凭据，关闭窗口清理。过期句柄要求刷新，跨窗口或伪造输入拒绝。
- 核心用根目录 cargo test --locked --test 测真实隔离文件。命令测试在 desktop/src-tauri/ 用 cargo test --locked --test 验证真实序列化与授权。组件测试在 desktop/ 用 pnpm exec vitest run 配合 Testing Library、jsdom 和 user-event，仅替换 IPC 与系统选择结果。端到端窗口验收不以模拟器代替。下列 Run 按这三种工作目录分别执行。

## Review Focus

1. 两个同名工作区、活动根不属于挂载集或路径映射被调包时，不回退到其他项目，错误和旧索引失效消息不带原路径（1、5）。
2. 旧会话读完或桌面勾选后原件经历删除再同字节重建，版本摘要相同仍必须拒绝旧操作（2、7）。
3. 仅改大小写、目标竞争、改名发布中断可能吞掉唯一有效副本，须保留可恢复内容且不重复召回（4）。
4. 长中文名称、多批次同名恢复、跨组部分失败可能误删或恢复错版本，必须核对状态与批次（3、7、8）。
5. 失焦刷新、重复点击、越权 IPC 和预览外部资源可能覆盖草稿、重复提交或泄露内容，保持草稿并阻止外部访问（5、6、8、9）。

---

### Task 1 · v2 工作区分组与宿主隔离

**Depends On**　None

**Files**
- Create　src/workspace.rs tests/workspace.rs
- Modify　src/lib.rs src/scope.rs src/hook.rs src/contracts.rs src/host.rs src/catalog.rs src/session.rs src/store.rs tests/common/mod.rs tests/read.rs tests/host.rs tests/roundtrip.rs tests/write.rs tests/index.rs tests/trash.rs scripts/measure-hook.ps1 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　scope::resolve_project(roots: &[PathBuf], active_root: Option<&Path>) -> Result<Option<String>>，hook::resolve_payload_project，host::ensure_root_initialized() -> Result<PathBuf>，catalog::scope_dir(root: &Path, ctx_project: Option<&str>, scope: Scope) -> Result<PathBuf>。
- Produces　保留上述签名。workspace::Workspace { key: String, path: PathBuf, folder: String }，workspace::resolve(path: &Path) -> Result<Workspace>、workspace::lookup(root: &Path, key: &str) -> Result<Option<Workspace>>、workspace::ensure(root: &Path, workspace: &Workspace) -> Result<()>。Context.project 传内部键，首次写入需要的已核验路径通过本机绑定记录传递（扩展 host::issue_binding 的 project 参数为 Option<&Workspace>，Context 增加 workspace: Option<Workspace>，project 保留内部键），不来自工具参数。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test workspace --test read --test host --test roundtrip`。Expected 除退出 0 外还须满足以下断言。

- v1_never_initialized 以 v1、未知版本和未知非空根分别调用，assert_eq!(err.code, "ROOT_CONFLICT") 且原目录字节清单不变。新根 assert_eq!(marker.version, 2)。修改 ROOT_VERSION、measure-hook 两处名称及版本，空项目读不建目录。
- folder_round_trip 在纯编码接缝断言 assert_eq!(encoded, r"C：＼Programs＼agy-memory")。先转义 %、：、＼ 为 %25、%EF%BC%9A、%EF%BC%BC，解码只一次。保留原生全角、中文和百分号。使用宽路径操作，单段预算取卷上限与 255 之小者，另受 32767 UTF-16 单元减实际扩展根前缀、分隔符、终止符及 512 单元后缀预留限制。使用内部纯函数 workspace::encode_folder(path: &str, budget: usize) -> Result<String> 验证长度边界。预算 B 与 B+1 分别断言原编码及安全前缀加 ~ 和 64 位小写十六进制摘要，重启还原原路径。预算不足拒绝。确保所有临时名落入预留。先锁定规范键，检查现有映射，避免不同进程创建两组。域内 .workspace.json 记录版本和规范路径，复算目录与键。并发首次写入只产生一个组，损坏、碰撞、联接均拒绝，不能重定向。
- roots_are_folders 用真实临时仓库改写旧共享断言，父子、工作树和同名异盘互不可见，大小写别名同组。移除 find_git_common_dir 链，更新 project_id_for_root 及夹具。workspacePaths 非空时仅接受挂载内可验证活动根，多根歧义仅全局，只有缺失挂载信息时沿用宿主可信 cwd 回退，绝不使用进程 cwd。两种 Hook 一致，测试 assert!(!output.contains(old_path))，保留重放拒绝。

**Step 5**　授权后执行

```powershell
git add -- src/workspace.rs tests/workspace.rs src/lib.rs src/scope.rs src/hook.rs src/contracts.rs src/host.rs src/catalog.rs src/session.rs src/store.rs tests/common/mod.rs tests/read.rs tests/host.rs tests/roundtrip.rs tests/write.rs tests/index.rs tests/trash.rs scripts/measure-hook.ps1 README.md README.en.md CHANGELOG.md
git commit -m "feat(scope): isolate v2 workspace folders"
```

### Task 2 · 读取凭据区分同内容重建

**Depends On**　Task 1

**Files**
- Create　src/identity.rs tests/identity.rs
- Modify　src/lib.rs src/windows.rs src/catalog.rs src/store.rs src/host.rs src/session.rs src/contracts.rs tests/write.rs tests/trash.rs 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　catalog::read_inner(ctx: &Context, item: &MemoryRef, trash: bool) -> Result<Record>，windows::GuardedHandle::read_all(&self) -> Result<Vec<u8>>，store::write(ctx: &Context, input: Write) -> Result<WriteResult>。
- Produces　identity::Stamp { revision: String, file_id: String, generation: String }，identity::capture(dir: &Path, handle: &GuardedHandle, id: &str) -> Result<Stamp>，catalog::read_stamped(ctx: &Context, item: &MemoryRef, trash: bool) -> Result<(Record, Stamp)>。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test identity --test write --test trash`。Expected 除退出 0 外还须满足以下断言。

- same_bytes_new_object 先读 A，另一进程删除并同字节新建。assert_eq!(before.revision, after.revision)，旧 base 的更新与遗忘均 assert_eq!(err.code, "CONFLICT")，重读后成功。外部换文件也要被句柄身份识别。未读及仅列目录 assert_eq!(err.code, "PRECONDITION_REQUIRED")。
- unrelated_change_keeps_read 修改 B 后 A 仍能更新。ScopeLock 内从同一安全句柄取卷和文件身份、原始指纹，按域、活动或回收状态及 ID 持久化独立随机代次。生命周期改变前持久化失效，缓存缺失或损坏不恢复旧授权。读取凭据只落对应会话，不改变公开 revision 或索引字节预算。验证状态写失败关闭写权限，旧版本竞争仅一方成功。

**Step 5**　授权后执行

```powershell
git add -- src/identity.rs tests/identity.rs src/lib.rs src/windows.rs src/catalog.rs src/store.rs src/host.rs src/session.rs src/contracts.rs tests/write.rs tests/trash.rs README.md README.en.md CHANGELOG.md
git commit -m "fix(store): bind reads to record lifetimes"
```

### Task 3 · 长名称和同名历史的回收恢复

**Depends On**　Task 2

**Files**
- Create　src/trash.rs tests/trash_versions.rs
- Modify　src/lib.rs src/store.rs src/catalog.rs src/windows.rs src/mcp.rs tests/trash.rs tests/roundtrip.rs 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　identity::capture(dir: &Path, handle: &GuardedHandle, id: &str) -> Result<Stamp>，catalog::read_stamped(ctx: &Context, item: &MemoryRef, trash: bool) -> Result<(Record, Stamp)>。
- Produces　保持 store::forget(ctx: &Context, input: Forget) -> Result<Removal>、store::restore(ctx: &Context, input: Restore) -> Result<Entry>。trash::Batch { trash_id: String, original_id: String, deleted_at: u64 }，trash::inspect(dir: &Path, trash_id: &str) -> Result<Batch>。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test trash --test trash_versions --test roundtrip`。Expected 除退出 0 外还须满足以下断言。

- longest_id_restores 用 40 个“中”生成 120 字节 ID，移入两次，assert_ne!(first.trash_id, second.trash_id)，两份按各自批次读回独立正文。采用 .trash/<32位随机十六进制批次>/ 下 original.md 与 batch.json，保存原 ID、时间、版本及原件摘要。先核验后移走原件，未完成批次隔离，替换 parse_original_id_from_trash_id 和可失缓存依赖。
- restore_never_overwrites 原名已占用 assert_eq!(err.code, "EXISTS")，两边字节不变。损坏批次、换入联接、过期凭据、删除后同名重建都不得猜测恢复。逐个中断复制、验证、移除与恢复阶段，重启后核对唯一有效副本可读或明确可恢复。保留 MCP 原有显式永久删除及权限测试。

**Step 5**　授权后执行

```powershell
git add -- src/trash.rs tests/trash_versions.rs src/lib.rs src/store.rs src/catalog.rs src/windows.rs src/mcp.rs tests/trash.rs tests/roundtrip.rs README.md README.en.md CHANGELOG.md
git commit -m "feat(trash): preserve verified deletion batches"
```

### Task 4 · 名称与 ID 同步及安全改名

**Depends On**　Task 3

**Files**
- Create　src/transaction.rs tests/rename.rs
- Modify　src/lib.rs src/store.rs src/catalog.rs src/windows.rs src/mcp.rs src/index.rs src/session.rs plugin/rules/AGENTS.md tests/common/mod.rs tests/read.rs tests/index.rs tests/write.rs tests/trash.rs tests/roundtrip.rs tests/host.rs tests/identity.rs tests/workspace.rs tests/trash_versions.rs scripts/measure-hook.ps1 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　store::write(ctx: &Context, input: Write) -> Result<WriteResult>，windows::exclusive_create_via_move(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()>，identity::capture(dir: &Path, handle: &GuardedHandle, id: &str) -> Result<Stamp>。
- Produces　沿用 store::write 签名。transaction::recover(dir: &Path) -> Result<()>，在持有域锁时调用。MCP memory_write 的 id 是创建名称或更新前 ID，WriteResult.id 返回落盘名称。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test rename --test write --test index --test roundtrip`。Expected 除退出 0 外还须满足以下断言。

- reject_split_name 以 pkg-mgr 和包管理器创建断言 INVALID_INPUT。名称 120 字节通过，121 字节拒绝。拒绝空白字段、首尾空白、CON、.tx-、危险标记和路径字符。手改名称错位不入索引，诊断保留原件。旧样本改成对齐的 ID 和名称，重算有界分页输入，保持 16384、13107 与 13108 阈值，不能删掉原冲突、同内容复用及权限覆盖。
- rename_is_one_change 从 pnpm偏好 改包管理器偏好并修改正文，assert_eq!(reply.id, "包管理器偏好")，新文件 YAML 同名，旧文件缺失，Hook 下一轮撤旧并展示新名。旧凭据失效。Foo 到 foo 必须核对实际磁盘拼写。其他条目占用目标返回 EXISTS，原件及目标不变。
- rename_interrupted 在锁内验证原件及目标，持久化意图和已核验的新内容，仅大小写变化经独占中间名。目标排他发布再移除旧件。逐阶段注入退出与外部抢写，复用 guarded_update_with_journal 既有恢复边界，未完成标记隔离相关两名，保留证据。核验不符 VERIFY_FAILED，不支持安全操作 UNSAFE_REPLACE。复跑全检及 pwsh -File scripts/measure-hook.ps1 -Iterations 30，核实基准确实注入样本。

**Step 5**　授权后执行

```powershell
git add -- src/transaction.rs tests/rename.rs src/lib.rs src/store.rs src/catalog.rs src/windows.rs src/mcp.rs src/index.rs src/session.rs plugin/rules/AGENTS.md tests/common/mod.rs tests/read.rs tests/index.rs tests/write.rs tests/trash.rs tests/roundtrip.rs tests/host.rs tests/identity.rs tests/workspace.rs tests/trash_versions.rs scripts/measure-hook.ps1 README.md README.en.md CHANGELOG.md
git commit -m "feat(memory): synchronize names and filenames"
```

### Task 5 · Tauri 窗口、权限边界与 React 分组浏览

**Depends On**　Task 4

**Files**
- Create　src/desktop/mod.rs src/desktop/library.rs tests/desktop_library.rs desktop/.gitignore desktop/.node-version desktop/package.json desktop/pnpm-lock.yaml desktop/tsconfig.json desktop/vite.config.ts desktop/eslint.config.js desktop/components.json desktop/index.html desktop/public/agy.png desktop/THIRD_PARTY_NOTICES.md desktop/src/main.tsx desktop/src/App.tsx desktop/src/index.css desktop/src/lib/api.ts desktop/src/lib/utils.ts desktop/src/components/HostSidebar.tsx desktop/src/components/MemoryGroup.tsx desktop/src/components/MemoryDetail.tsx desktop/src/components/ui/button.tsx desktop/src/components/ui/collapsible.tsx desktop/src/components/ui/dialog.tsx desktop/src/library.test.tsx desktop/src-tauri/Cargo.toml desktop/src-tauri/Cargo.lock desktop/src-tauri/build.rs desktop/src-tauri/tauri.conf.json desktop/src-tauri/capabilities/main.json desktop/src-tauri/permissions/memory.toml desktop/src-tauri/icons/icon.ico desktop/src-tauri/src/main.rs desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs desktop/src-tauri/tests/library.rs desktop/src/vite-env.d.ts
- Modify　src/lib.rs src/catalog.rs src/workspace.rs src/host.rs 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　workspace::lookup(root: &Path, key: &str) -> Result<Option<Workspace>>，catalog::scan_with_diagnostics(ctx: &Context, trash: bool) -> Result<ScanResult>，catalog::read_stamped(ctx: &Context, item: &MemoryRef, trash: bool) -> Result<(Record, Stamp)>。
- Produces　cuenib::desktop 重导出 Library::open() -> Result<Library>、Library::groups(&self) -> Result<Vec<Group>>、Library::rows(&self, group: &Group, trash: bool) -> Result<Vec<Row>>、Library::detail(&self, row: &Row) -> Result<Record>。Group 含私有键和 label: String，Row 含私有组、状态、ID、Stamp 及 name: String。
- IPC　list_groups() → GroupDto[]，list_rows(groupId: string) → RowDto[]，read_memory(rowId: string) → {editToken: string, note: NoteDto}。GroupDto 为 {groupId: string, label: string, diagnostic: string | null}，RowDto 为 {rowId: string, name: string}，NoteDto 为 {name: string, description: string, body: string}。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test desktop_library`、`cargo test --locked --test library`、`pnpm exec vitest run src/library.test.tsx`。Expected 除退出 0 外还须满足以下断言。

- browse_verified_groups 用本机独立用户会话验证分组，禁止跨组重复全局或给 Agent 写入已读证明。列表不传正文，详情才返回 NoteDto。删除源工作区后仍可查看原组。单组异常显示诊断。桌面读后 Agent 未读更新仍报 PRECONDITION_REQUIRED。
- reject_forged_handle 用 Tauri v2 应用命令权限清单仅放行本地主窗口所需命令，在 build.rs 注册应用命令清单，校验调用窗口和来源，拒绝未列命令、原始路径和伪造句柄。断言越权调用返回 SCOPE_DENIED 且磁盘不变。禁止前端任意文件、Shell、网络和外部导航权限。生产 CSP 只允许打包资源、必要样式和 Tauri 本地通信，按实际 WebView2 验证。
- window_group_order 设置 frontendDist 为 ../dist，beforeBuildCommand 为 pnpm run build。采用 Vite React 与 Tailwind v4 插件，shadcn/ui 组件按需纳入源码，Lucide 图标配文本。按官方素材页核对 AGY 图标署名和再分发条件，本地嵌入，应用图标用仓库 Cuenib 品牌。中文界面用松绿 #00766C、墨青 #112A30 和雾白 #EFF4F2。左栏唯一 AGY，右侧全局置顶，断言 expect(labels).toEqual(['全局','C:\\A\\shop','D:\\A\\shop'])。默认折叠、可多开、长路径提示、按名排序、详情弹窗、空库和错误态。延迟返回旧列表不得覆盖新结果。窗口获焦和手动刷新保留展开状态。

**Step 5**　授权后执行

```powershell
git add -- src/desktop/mod.rs src/desktop/library.rs tests/desktop_library.rs desktop/.gitignore desktop/.node-version desktop/package.json desktop/pnpm-lock.yaml desktop/tsconfig.json desktop/vite.config.ts desktop/eslint.config.js desktop/components.json desktop/index.html desktop/public/agy.png desktop/THIRD_PARTY_NOTICES.md desktop/src/main.tsx desktop/src/App.tsx desktop/src/index.css desktop/src/lib/api.ts desktop/src/lib/utils.ts desktop/src/components/HostSidebar.tsx desktop/src/components/MemoryGroup.tsx desktop/src/components/MemoryDetail.tsx desktop/src/components/ui/button.tsx desktop/src/components/ui/collapsible.tsx desktop/src/components/ui/dialog.tsx desktop/src/library.test.tsx desktop/src-tauri/Cargo.toml desktop/src-tauri/Cargo.lock desktop/src-tauri/build.rs desktop/src-tauri/tauri.conf.json desktop/src-tauri/capabilities/main.json desktop/src-tauri/permissions/memory.toml desktop/src-tauri/icons/icon.ico desktop/src-tauri/src/main.rs desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs desktop/src-tauri/tests/library.rs desktop/src/vite-env.d.ts src/lib.rs src/catalog.rs src/workspace.rs src/host.rs README.md README.en.md CHANGELOG.md
git commit -m "feat(desktop): browse verified workspace groups"
```

### Task 6 · 新增、编辑与安全预览

**Depends On**　Task 5

**Files**
- Create　src/desktop/editor.rs tests/desktop_editor.rs desktop/src/components/MemoryEditor.tsx desktop/src/components/MarkdownPreview.tsx desktop/src/components/ui/input.tsx desktop/src/components/ui/label.tsx desktop/src/components/ui/textarea.tsx desktop/src/components/ui/select.tsx desktop/src/components/ui/alert-dialog.tsx desktop/src/editor.test.tsx desktop/src-tauri/tests/editor.rs
- Modify　desktop/src/lib/api.ts desktop/src/App.tsx desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs src/desktop/mod.rs src/desktop/library.rs src/store.rs desktop/package.json desktop/pnpm-lock.yaml desktop/src/components/MemoryDetail.tsx desktop/src-tauri/Cargo.toml desktop/src-tauri/Cargo.lock desktop/src-tauri/permissions/memory.toml 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　Library::detail(&self, row: &Row) -> Result<Record>，workspace::resolve(path: &Path) -> Result<Workspace>，store::write(ctx: &Context, input: Write) -> Result<WriteResult>。
- Produces　cuenib::desktop::Destination::{Existing(Group), Folder(PathBuf)}、Library::create(&self, target: Destination, note: Note) -> Result<Row>、Library::update(&self, row: &Row, note: Note) -> Result<Row>。
- IPC　choose_folder() → GroupDto | null，create_memory(groupId: string, note: NoteDto) → RowDto，update_memory(editToken: string, note: NoteDto) → RowDto。选择新目录返回临时目标句柄，不能用作任意读写入口。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test desktop_editor`、`cargo test --locked --test editor`、`pnpm exec vitest run src/editor.test.tsx`。Expected 除退出 0 外还须满足以下断言。

- cancel_leaves_no_group 选择目录再取消，assert!(!group_dir.exists())，保存失败也不能露出空项目。系统目录选择器只接收本地目录，归属必须显式选择。新增 pnpm偏好 后验证 .md、YAML 和正文，窗口展开目标组，MCP 读到原文。编辑归属只读，改名提示旧引用失效，确认后通过共享事务保存。未保存关闭默认留在编辑，失败保留草稿与字段提示，外部修改后保存返回 CONFLICT，重读前确认放弃。
- edit_token_is_bound 在 Rust 内调用系统目录选择器。取消返回 null，无新目录。两个弹窗分别读取同一条目，先保存的成功，后保存的旧编辑凭据返回 CONFLICT，保留原草稿。React Hooks 管理表单、焦点、预览切换及提交中状态，首次成功保存后刷新并展开目标组。名称、摘要、正文空白不可提交。
- preview_is_inert CodeMirror 6 使用 Markdown 模式，切换预览不销毁编辑状态。react-markdown 配 remark-gfm，禁原始 HTML、远程图片和可点击链接，图片仅显示替代文字，禁止直接注入 HTML。用含脚本、表格、任务列表、file 和 https 图片的输入断言 expect(editorText).toBe(original)，无 script、img 或可导航链接。实机验证无外部请求、中文输入法、Esc 放弃确认、Tab 焦点、失焦刷新和双击保存只写一次。

**Step 5**　授权后执行

```powershell
git add -- src/desktop/editor.rs tests/desktop_editor.rs desktop/src/components/MemoryEditor.tsx desktop/src/components/MarkdownPreview.tsx desktop/src/components/ui/input.tsx desktop/src/components/ui/label.tsx desktop/src/components/ui/textarea.tsx desktop/src/components/ui/select.tsx desktop/src/components/ui/alert-dialog.tsx desktop/src/editor.test.tsx desktop/src-tauri/tests/editor.rs desktop/src/lib/api.ts desktop/src/App.tsx desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs src/desktop/mod.rs src/desktop/library.rs src/store.rs desktop/package.json desktop/pnpm-lock.yaml desktop/src/components/MemoryDetail.tsx desktop/src-tauri/Cargo.toml desktop/src-tauri/Cargo.lock desktop/src-tauri/permissions/memory.toml README.md README.en.md CHANGELOG.md
git commit -m "feat(desktop): edit and preview local Markdown"
```

### Task 7 · 跨组勾选与软删除

**Depends On**　Task 6

**Files**
- Create　src/desktop/selection.rs tests/desktop_delete.rs desktop/src/components/ManagementBar.tsx desktop/src/components/ui/checkbox.tsx desktop/src/hooks/useSelection.ts desktop/src/delete.test.tsx desktop/src-tauri/tests/delete.rs
- Modify　desktop/src/lib/api.ts desktop/src/App.tsx desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs src/desktop/mod.rs src/desktop/library.rs src/store.rs desktop/src/components/MemoryGroup.tsx desktop/src/components/MemoryDetail.tsx desktop/src/components/MemoryEditor.tsx desktop/package.json desktop/pnpm-lock.yaml desktop/src-tauri/permissions/memory.toml 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　Library::rows(&self, group: &Group, trash: bool) -> Result<Vec<Row>>，store::forget(ctx: &Context, input: Forget) -> Result<Removal>。
- Produces　cuenib::desktop::Selection::toggle(&mut self, row: Row) -> Result<()>、Selection::counts(&self) -> Vec<(String, usize)>、Library::remove(&self, selection: &Selection) -> Vec<Outcome>，Outcome { row: Row, result: Result<()> }。
- IPC　remove_memories(rowIds: string[]) → OutcomeDto[]，OutcomeDto 为 {rowId: string, code: string | null, message: string | null}。仅接受活动项，成功 code 为空。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test desktop_delete`、`cargo test --locked --test delete`、`pnpm exec vitest run src/delete.test.tsx`。Expected 除退出 0 外还须满足以下断言。

- selected_stamp_is_frozen 左侧勾选框仅在管理模式出现，点击行切换、折叠后保留。跨组同名分别计数，assert_eq!(counts, [("A".into(),2),("B".into(),1)])。零选不可提交，取消无磁盘变化，详情单删走同一确认。刷新不能把选择凭据替换成新版本。
- partial_delete_updates_only_successes 确认前 Agent 重建其中一条同字节记忆，另外两条分别进入原组回收站。assert_eq!((success,conflicts),(2,1)) 且新件未删。把选中 Stamp 传至共享锁内核验，禁止先读新件刷新旧授权。按组报告原因，保留可见失败行供复核，重新勾选才可使用新凭据。提交中禁用重复触发，失败不自动重试。
- selection_survives_refresh 用 React Hook 在折叠、刷新间保留原始 rowId，按组显示确认清单。确认时锁定选择，重复 ID 只操作一次。向命令注入回收条目和陌生句柄时断言被拒且对应文件不变。

**Step 5**　授权后执行

```powershell
git add -- src/desktop/selection.rs tests/desktop_delete.rs desktop/src/components/ManagementBar.tsx desktop/src/components/ui/checkbox.tsx desktop/src/hooks/useSelection.ts desktop/src/delete.test.tsx desktop/src-tauri/tests/delete.rs desktop/src/lib/api.ts desktop/src/App.tsx desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs src/desktop/mod.rs src/desktop/library.rs src/store.rs desktop/src/components/MemoryGroup.tsx desktop/src/components/MemoryDetail.tsx desktop/src/components/MemoryEditor.tsx desktop/package.json desktop/pnpm-lock.yaml desktop/src-tauri/permissions/memory.toml README.md README.en.md CHANGELOG.md
git commit -m "feat(desktop): confirm grouped soft deletion"
```

### Task 8 · 回收站与单条永久删除

**Depends On**　Task 7

**Files**
- Create　src/desktop/recycle.rs tests/desktop_recycle.rs desktop/src/components/RecycleBin.tsx desktop/src/recycle.test.tsx desktop/src-tauri/tests/recycle.rs
- Modify　desktop/src/lib/api.ts desktop/src/App.tsx desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs src/desktop/mod.rs src/desktop/library.rs src/store.rs desktop/src/components/ManagementBar.tsx desktop/src/hooks/useSelection.ts desktop/src-tauri/permissions/memory.toml 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　trash::inspect(dir: &Path, trash_id: &str) -> Result<Batch>，store::restore(ctx: &Context, input: Restore) -> Result<Entry>，Selection::counts(&self) -> Vec<(String, usize)>。
- Produces　cuenib::desktop::Library::restore(&self, selection: &Selection) -> Vec<Outcome>、Library::purge(&self, row: &Row) -> Result<()>。purge 只接受已核实回收状态的单条 Row。
- IPC　list_recycled(groupId: string) → (RowDto & {trashId: string, deletedAt: number})[]，deletedAt 为 Unix 秒。restore_memories(rowIds: string[]) → OutcomeDto[]，purge_memory(rowId: string) → void。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test desktop_recycle`、`cargo test --locked --test recycle`、`pnpm exec vitest run src/recycle.test.tsx`。Expected 除退出 0 外还须满足以下断言。

- restore_batches_independently 底部回收站分组显示名称、路径、时间及批次，详情只读。切换正常与回收管理时清空选择。跨组恢复两条含一条原名占用，assert_eq!((restored,exists),(1,1))，失败原件和批次都在。对同一 ID 两个批次分别读回预期原文。
- purge_one_after_confirmation 单条回收详情点击永久删除后另弹归属、名称、时间、批次及不可撤销提示。默认取消及关闭不得发起写入，明确确认仅删除目标，assert!(other_batch.exists())。过期或活动行被拒，界面无批量永久删除按钮，测试提交过程中再点击及旧批次被替换。
- purge_is_scalar 仅向 Rust 传单个已读回收条目的句柄，拒绝数组、活动项或确认后已变化的批次。shadcn/ui AlertDialog 初始焦点落在取消，Esc 关闭时 expect(purgeCalls).toHaveLength(0)。

**Step 5**　授权后执行

```powershell
git add -- src/desktop/recycle.rs tests/desktop_recycle.rs desktop/src/components/RecycleBin.tsx desktop/src/recycle.test.tsx desktop/src-tauri/tests/recycle.rs desktop/src/lib/api.ts desktop/src/App.tsx desktop/src-tauri/src/lib.rs desktop/src-tauri/src/commands.rs desktop/src-tauri/src/state.rs src/desktop/mod.rs src/desktop/library.rs src/store.rs desktop/src/components/ManagementBar.tsx desktop/src/hooks/useSelection.ts desktop/src-tauri/permissions/memory.toml README.md README.en.md CHANGELOG.md
git commit -m "feat(desktop): restore batches and confirm single purge"
```

### Task 9 · 双包交付和实机验收

**Depends On**　Task 8

**Files**
- Create　scripts/check-desktop-package.ps1 tests/desktop_roundtrip.rs docs/desktop-acceptance.md
- Modify　scripts/check-package.ps1 scripts/measure-hook.ps1 .github/workflows/windows.yml docs/acceptance.md desktop/THIRD_PARTY_NOTICES.md desktop/src-tauri/tauri.conf.json 及三文档。修改入口见 Interfaces 和下列用例。

**Interfaces**
- Consumes　Library::open() -> Result<Library>、Library::update(&self, row: &Row, note: Note) -> Result<Row>、Fixture::call(&mut self, tool: &str, args: Value) -> Value。
- Produces　pwsh -File scripts/check-desktop-package.ps1，dist/cuenib-desktop-windows-x64.zip 与同名 .sha256。保留 dist/cuenib-windows-x64.zip 和插件校验文件。

**Step 1–4**　按全局五步逐例执行，Run 为 `cargo test --locked --test desktop_roundtrip`。Expected 除退出 0 外还须满足以下断言。

- roundtrip_both_hosts 在隔离账户或临时主目录运行，Agent 写入、桌面修改、下一轮 Hook 失效及 MCP 重读，反向并发重建后旧 base 被拒。断言同组一份新名，其他项目无内容或路径。保留空根、16 KiB、权限拒绝、关联失效和中文空格路径回归。
- packages_are_independent CI 在不安装前端依赖的作业构建默认插件并验包，独立 Windows 作业安装固定 Node 和 pnpm 后执行桌面全检并验包，防止后者污染插件产物。检查两个归档的清单、许可、校验和与依赖。桌面从 desktop/src-tauri/target/release/cuenib-desktop.exe 取包，包含内嵌前端的 exe、许可和归属说明，无用户数据。缺 EXE 或必需署名验包失败。解压到含中文空格的临时目录，隐藏启动隔离桌面进程，验证窗口就绪并正常关闭，超时只回收本次子进程。验证插件无桌面依赖。升级卸载前后 assert_eq!(before_bytes, after_bytes)。
- 执行全检、两个包脚本和 pwsh -File scripts/measure-hook.ps1 -Iterations 30，记录冷启动、无变化、增量 P50/P95、注入量和环境。实机在隔离库验证两种 AGY、真实授权与拒绝、离线、中文、键盘、100%/150% 缩放、无运行库环境和两端同时写入。记录依赖版本、许可与漏洞核查。区分历史 v1 与 v2 实测，双语说明路径隐私、同名改动、破坏性格式变更、删除和恢复限制。
- webview_runtime 在带 WebView2 的干净 Windows 环境中断网启动，验证无 Node.js、pnpm 或 Vite 时仍可浏览、编辑、预览和跨组删除。CI 检查实际窗口内容而非仅进程存在。缺少 WebView2 时验证明确的安装提示并记录前置条件，不静默联网。隔离进程同时隔离 WebView2 用户数据目录。核查包内无开发服务器、源码映射、个人路径样本和远程资源。

**Step 5**　授权后执行

```powershell
git add -- scripts/check-desktop-package.ps1 tests/desktop_roundtrip.rs docs/desktop-acceptance.md scripts/check-package.ps1 scripts/measure-hook.ps1 .github/workflows/windows.yml docs/acceptance.md desktop/THIRD_PARTY_NOTICES.md desktop/src-tauri/tauri.conf.json README.md README.en.md CHANGELOG.md
git commit -m "test(release): verify separate Windows packages"
```
