# Windows Font Manager

> 一个原生的 Windows 字体管理器：Rust + [GPUI Kit](https://gpui-kit.com)，Windows 11 Mica 毛玻璃外观，原生支持桌面交互与 AI Agent 调用管理。

> [!NOTE]
> v1.0 核心功能（P0 + P1）已落地：包含 Rust + GPUI 原生桌面端（`windows-font-manager`）与无头多 Agent 控制面二进制（`wfm`：CLI `--json`、内置 stdio MCP、可选 `127.0.0.1` HTTP API / Streamable HTTP MCP）。P2 项仍为后续路线图。

## 为什么做

Windows 自带的字体设置只能安装和删除。设计、排版工作需要的是：一眼看清本机和自己收藏的所有字体，用自己的文字实时预览，并且随时启用、停用一批字体，而不必反复复制文件、清理 `C:\Windows\Fonts`。

本项目参考了开源应用 FontManager（Tauri + React，GPL-3.0）的功能与交互，用 Rust + GPUI 原生重写，不用 WebView。代码为独立实现（clean-room），不复制参考项目的代码和素材，见 [ADR-0002](docs/adr/0002-clean-room-from-gpl-reference.md)。

## 功能状态与规划

| 阶段 | 状态 | 内容 |
| --- | --- | --- |
| P0 核心桌面端 | 已完成 | 多核并行增量扫描系统 / 当前用户 / 字体库目录（含 TTC、WOFF1、GBK/UTF-16 本地化名称、热缓存零写盘对账、SQLite WAL 一写多读连接池与双语 `tnum` 实时扫描进度）；首帧零阻塞异步启动；按家族归组；原地激活与停用（批量单次广播、系统字体只读保护、启动对账与 HKCU 修复）；无 UI 服务内核；导入文件夹/文件/ZIP 与拖拽导入；单飞 128 MiB 原始字体字节缓存（零句柄锁）+ 64 MiB 纯 Rust 后台光栅化预览、虚拟化卡片/列表视图与实时字号/样张工具栏；120 ms 防抖搜索、按需惰性字符集投影、多维筛选与排序；居中字族详情弹窗（异步加载、多字号样张瀑布、元数据、字形表、字族导出）；回收站；收藏；浅色 / 深色 / OLED |
| P1 整理与多 Agent 服务 | 已完成 | **原生多 Agent 控制面**（18 个统一工具：CLI `--json`、零依赖内置 stdio MCP `wfm mcp`、可选本机 `127.0.0.1` Bearer 鉴权 HTTP API 与 Streamable HTTP MCP `wfm serve`，L0/L1/L2 三级权限门禁、不可变审计日志与 Named Pipe 单写热刷新）；分组（切换/合并）、标签、备注、评分；精确 `FaceId` 快照与自动 Safety snapshot（含部分快照与 JSON 导入/导出）；仅本次会话激活；样张墙视图；2–4 款并排对比；按字符 / 文种 / OpenType 特性筛选与简易授权判定；`Ctrl+K` 命令面板、`?` 快捷键与右键菜单即打即搜；目录监视；多字体库（最多 3 个）；双栏可搜索设置页；单实例互斥、系统托盘与开机自启；中英文双语界面 |
| P2 后续路线图 | 规划中 | 在线字体目录（Fontsource / Google Fonts）；QuickBar 停靠窗与全局热键；可变字体轴滑杆；自动标签；与系统字体去重；字体库打包与文件关联；更新检查 |

- **字族详情**：单击卡片、列表行或样张墙中的字族，即可选中该字族并在主窗口中央打开弹窗，背景变暗但不重排。浏览和对比视图的「详情」按钮、右键菜单的「查看详情」都打开同一弹窗。用 `Ctrl`、`Shift` 或 `Ctrl+Shift` 多选、拖拽字族或点击收藏等独立按钮都不会打开弹窗。
- **样张预览**：弹窗沿用当前预览文本，查看多字号样张或切换字面不会激活字体。按 `Esc`、点击 `×` 或点击遮罩即可关闭，保留当前视图、选中的字族、搜索条件、筛选、排序和滚动位置。
- 从对比视图关闭预览后，**强调色边框**标出当前选中的字族。`Space`、`Delete` 和保存部分快照都作用于该列，即使它不在当前搜索结果中。
- 如果选中字族的名称与另一个字族的本地化名称冲突，桌面端会提示名称冲突并取消本次激活、停用、移入回收站或保存部分快照的操作。
- **主窗口标题**：启动或切换界面语言时，原生窗口标题与自绘标题栏同步显示「字体管理器」或「Font Manager」。任务栏标签由 Windows 控制。开启标签、按钮不合并且空间充足时，图标旁可显示名称；隐藏标签时只显示图标。

Windows 11 实窗验证：中英文启动、在同一窗口来回切换语言及保存英文后重启时，原生标题均与自绘标题一致。单实例模式下，最小化或关闭到托盘后再次启动可唤醒原窗口，标题不变。浅色、深色和 OLED 主题下均实测了详情弹窗。在 640 × 520 最小窗口和 125% 界面缩放下，深色（前台 Mica）和 OLED（强制不透明）的弹窗都能滚动和关闭。窄窗浏览区原有的卡片拥挤、重叠和列表控件截断问题仍在。尚未目视核对任务栏显示和隐藏标签两种模式、缩略图、`Alt+Tab` 和悬停贴靠布局，也未测试点击托盘图标恢复窗口。

术语的准确含义见 [GLOSSARY.md](GLOSSARY.md)；功能来源与优先级的依据见 [.trellis/research/reference-fontmanager.md](.trellis/research/reference-fontmanager.md)。

## 技术方案

- **界面**：`gpui-kit 0.13`（`gpui-pre 0.3.16` + `gpui-component`），见 [ADR-0001](docs/adr/0001-gpui-kit-on-gpui-pre.md)。
- **外观**：设计规范在 [DESIGN.md](DESIGN.md)（design-atlas `style:native-glass`，强调色 `fluent-blue`）。Windows 11（build ≥ 22621）上使用系统 Mica 背景；高对比度、关闭透明效果或 Windows 10 时退回不透明配色。浅色、深色和 OLED 纯黑三套配色都通过 WCAG 2.2 AA 对比度测试。桌面端内嵌原创原生玻璃品牌图标（Win32 资源 ID `1`，覆盖资源管理器、任务栏、系统托盘与自定义标题栏；无头 `wfm` 不强绑 GUI 图标）；设置页「外观」提供界面字体 / 等宽字体可搜索选择（缺失时安全回退并保留原配置）、四档 `rem` 界面缩放（90%–125%）以及与主工具栏分离持久化的默认预览文本与字号设置。
- **字体激活**：`AddFontResourceW` + `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts` 注册表项 + 批量单次 `WM_FONTCHANGE` 广播；字体文件留在字体库原地，不复制进系统目录，系统字体（`%SystemRoot%\Fonts`）始终只读保护，且支持退出自动卸载的会话激活与带备份的 HKCU 修复。
- **存储、扫描与光栅化性能**（[ADR-0006](docs/adr/0006-off-thread-raster-preview.md)、[ADR-0007](docs/adr/0007-sqlite-state-and-data-root.md)）：SQLite WAL 单写连接 + 并发只读连接池（`SQLITE_OPEN_READ_ONLY` + `query_only = ON`，跨进程 CLI / MCP 只读查询与后台扫描写事务互不阻塞）；写锁外多核受控工作池分批增量扫描、零变更热启动零写盘与受影响字族增量授权评估；`status` / `scope_counts` 标量 SQL 直算与 `cmap` 大字段按需惰性列投影；单飞去重的 128 MiB 原始字体字节 LRU 缓存（`fs::read` 读完即释放系统文件句柄，禁用 `mmap`，移入/恢复回收站按路径主动驱逐）配合 64 MiB 离屏位图缓存。
- **AI Agent 调用与管理**（[ADR-0004](docs/adr/0004-agent-first-control-surface.md)、[ADR-0005](docs/adr/0005-four-crate-dual-binary-service.md)）：原生 Rust 控制台二进制 `wfm` 统一提供 18 个工具，覆盖 CLI `--json`、零依赖内置 stdio MCP（`wfm mcp`）与可选本机 `127.0.0.1` Bearer Token 鉴权 HTTP API / Streamable HTTP MCP（`wfm serve`）；运行桌面端时通过当前用户独占 DACL 的 Named Pipe 实现单写协调与界面即时热刷新，所有变更经过 L0/L1/L2 分级门禁、自动安全快照与 SQLite 只追加审计日志。

```text
crates/
├── font-core/   字体领域模型、SQLite WAL 一写多读连接池、多核增量解析/扫描、纯 Rust 光栅化与有界字节缓存（无 UI、无 Win32）
├── win-fonts/   Windows 字体底层：原地激活/停用、HKCU 注册表对账修复、WM_FONTCHANGE 广播（唯一字体 Win32 crate）
├── wfm/         统一服务层与无头控制面二进制（wfm）：CLI --json、stdio MCP、127.0.0.1 HTTP/MCP、Named Pipe、权限门禁
└── app/         GPUI 桌面应用（windows-font-manager）：Native Glass Mica 外壳、四态主题、双栏设置、托盘与中英双语
```

## 开发

需要 Windows 10/11、[rustup](https://rustup.rs)，以及 MSVC 构建工具（Visual Studio Build Tools 的「使用 C++ 的桌面开发」）。工具链版本由 `rust-toolchain.toml` 固定为 1.100.1，rustup 会自动安装。

```powershell
cargo run -p app                 # 启动桌面应用（windows-font-manager）
cargo run -p wfm -- status --json # 运行无头 CLI（状态 / 扫描 / 启停 / 快照 / 样张导出等）
cargo run -p wfm -- mcp          # 启动零依赖内置 stdio MCP Server
cargo run -p wfm -- serve --json # 启动 127.0.0.1 HTTP API 与 Streamable HTTP MCP
cargo test --workspace           # 领域测试、服务/协议集成测试、材质判定、对比度门禁、样式守卫
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

也可以用 [just](https://github.com/casey/just)（可选）运行常用命令，命令定义在 [justfile](justfile)：

```powershell
just             # 等同 just help，列出全部命令及说明
just dev         # 启动桌面应用，额外参数会传给应用
just check       # 依次执行 fmt-check、clippy、test
just build       # 其余命令：build / test / clippy / fmt / fmt-check
```

调试版可以用环境变量检查不透明回退：`$env:WFM_FORCE_OPAQUE="1"` 强制不透明，`$env:WFM_OS_BUILD="19045"` 模拟 Windows 10。

## 参与

- 需求与任务记录在 [GitHub Issues](https://github.com/bahayonghang/windows-font-manager/issues)，分诊标签见 [docs/agents/triage-labels.md](docs/agents/triage-labels.md)。
- 重要决定记录在 [docs/adr/](docs/adr/)。AI 编码代理的约定见 [AGENTS.md](AGENTS.md)。

## 许可

[MIT](LICENSE)
