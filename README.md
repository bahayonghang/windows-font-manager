# Windows Font Manager

> 一个原生的 Windows 字体管理器：Rust + [GPUI Kit](https://gpui-kit.com)，Windows 11 Mica 毛玻璃外观，原生支持桌面交互与 AI Agent 调用管理。

> [!IMPORTANT]
> 项目处于初始化阶段：工程骨架、设计系统和窗口外壳已就位，字体扫描、激活与 AI Agent 接口尚未实现。下面的「功能规划」是目标，不是现状。

## 为什么做

Windows 自带的字体设置只能安装和删除。设计、排版工作需要的是：一眼看清本机和自己收藏的所有字体，用自己的文字实时预览，并且随时启用、停用一批字体，而不必反复复制文件、清理 `C:\Windows\Fonts`。

本项目参考了开源应用 FontManager（Tauri + React，GPL-3.0）的功能与交互，用 Rust + GPUI 原生重写，不用 WebView。代码为独立实现（clean-room），不复制参考项目的代码和素材，见 [ADR-0002](docs/adr/0002-clean-room-from-gpl-reference.md)。

## 功能规划

| 阶段 | 内容 |
| --- | --- |
| P0 首个可用版 | 扫描系统 / 当前用户 / 字体库目录（含 TTC、本地化名称）；按家族归组；原地激活与停用（批量，系统字体只读，重启后恢复）；所有核心业务保持无 UI，为后续 Agent 接口复用同一内核；导入文件夹、文件或 ZIP 到字体库；卡片 / 列表视图、预览文字与字号；搜索、筛选、排序；详情面板（多字号样张、元数据、字形表）；回收站；收藏；浅色 / 深色 |
| P1 | **AI Agent 调用与管理**（原生 CLI `--json`、内置 stdio MCP Server、可选本机 `127.0.0.1` Token 鉴权 API，按只读 / 可回滚变更 / 危险操作分级授权，配合快照回滚与操作审计）；分组（切换 / 合并）、标签、备注、评分；快照；仅本次会话激活；样张视图；2–4 款对比；按字符 / 文种 / OpenType 特性筛选；命令面板与快捷键；目录监视；多字体库；托盘与开机启动；简易授权判定；中英文界面 |
| P2 | 在线字体目录（Fontsource / Google Fonts）；QuickBar 停靠窗与全局热键；可变字体轴滑杆；自动标签；与系统字体去重；字体库打包与文件关联；更新检查 |

术语的准确含义见 [GLOSSARY.md](GLOSSARY.md)；功能来源与优先级的依据见 [.trellis/research/reference-fontmanager.md](.trellis/research/reference-fontmanager.md)。

## 技术方案

- **界面**：`gpui-kit 0.13`（`gpui-pre 0.3.16` + `gpui-component`），见 [ADR-0001](docs/adr/0001-gpui-kit-on-gpui-pre.md)。
- **外观**：设计规范在 [DESIGN.md](DESIGN.md)（design-atlas `style:native-glass`，强调色 `fluent-blue`）。Windows 11（build ≥ 22621）上使用系统 Mica 背景；高对比度、关闭透明效果或 Windows 10 时退回不透明配色。浅色、深色和 OLED 纯黑三套配色都通过 WCAG 2.2 AA 对比度测试。
- **字体激活**（计划）：`AddFontResourceW` + `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts` 注册表项 + `WM_FONTCHANGE` 广播。字体文件留在字体库原地，不复制进系统目录，也不需要管理员权限。
- **AI Agent 调用与管理**（计划，[ADR-0004](docs/adr/0004-agent-first-control-surface.md)）：原生 Rust CLI（`--json` 结构化输出）与内置 MCP Server（零 Node/Python 运行时依赖），直接复用无 UI 的 `font-core` / `win-fonts` 内核。支持按名称/字符覆盖/授权检索字体、批量激活与快照回滚、分组标签管理，并对破坏性操作设置分级授权门禁，系统字体始终受保护。

```text
crates/
├── font-core/   字体领域模型：Face、Family、来源、扫描与持久化（无 UI、无 Win32）
├── win-fonts/   Windows 字体底层：激活 / 停用、注册表、广播（唯一允许调用这些 API 的 crate）
└── app/         GPUI 桌面应用：窗口、Mica 材质、设计令牌、界面
```

## 开发

需要 Windows 10/11、[rustup](https://rustup.rs)，以及 MSVC 构建工具（Visual Studio Build Tools 的「使用 C++ 的桌面开发」）。工具链版本由 `rust-toolchain.toml` 固定为 1.100.1，rustup 会自动安装。

```powershell
cargo run -p app                 # 启动应用
cargo test --workspace           # 领域测试、材质判定、对比度门禁、样式守卫
cargo clippy --workspace --all-targets
cargo fmt --check
```

调试版可以用环境变量检查不透明回退：`$env:WFM_FORCE_OPAQUE="1"` 强制不透明，`$env:WFM_OS_BUILD="19045"` 模拟 Windows 10。

## 参与

- 需求与任务记录在 [GitHub Issues](https://github.com/bahayonghang/windows-font-manager/issues)，分诊标签见 [docs/agents/triage-labels.md](docs/agents/triage-labels.md)。
- 重要决定记录在 [docs/adr/](docs/adr/)。AI 编码代理的约定见 [AGENTS.md](AGENTS.md)。

## 许可

[MIT](LICENSE)
