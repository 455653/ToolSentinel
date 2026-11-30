# ToolSentinel 开发文档

**设计基线 v0.1 · 2026 年 11 月 24 日 · Windows 10/11 优先**

用户在 Codex 或 Claude Code 里做到一半，想起自己装过一个数字取证 Skill，却记不起名字。点一下桌宠，输入「取证」，就能看到匹配的本机扩展、适用工具和来源。选中结果即可查看基础用法，核对后复制到相应工具的输入框。没有可靠调用写法时，面板仍能给出文档和下一步提示。这是首版要完成的完整操作。

本文按已确认的 30 章顺序编写。**已核验**表示能在所引上游文档或固定提交中找到依据。**待验证**表示目标版本、Windows 实机或真实样本尚缺证据。耗时、命中率和任务工期均为工程目标或估算。读者可从[三工具适配矩阵](#ch10)、[MVP 边界](#ch23)、[任务依赖](#ch25)和[发布验收](#ch26)直接开始。

**目录**

| 产品与架构 | 扫描与使用体验 | 工程交付 |
| --- | --- | --- |
| [01 项目背景与核心定位](#ch01) | [11 本地扩展扫描机制](#ch11) | [21 AI 智能推荐系统设计](#ch21) |
| [02 项目建设目标](#ch02) | [12 统一扩展数据模型](#ch12) | [22 安全与隐私设计](#ch22) |
| [03 开源项目调研及复用策略](#ch03) | [13 自动分类与标签系统](#ch13) | [23 MVP 功能边界](#ch23) |
| [04 功能需求分析](#ch04) | [14 搜索引擎设计](#ch14) | [24 分阶段开发路线图](#ch24) |
| [05 非功能性需求](#ch05) | [15 使用指南解析与生成机制](#ch15) | [25 详细开发任务拆分](#ch25) |
| [06 总体技术架构](#ch06) | [16 桌宠及悬浮窗口交互设计](#ch16) | [26 测试方案与验收标准](#ch26) |
| [07 技术栈选型及选型依据](#ch07) | [17 命令识别与快捷复制机制](#ch17) | [27 打包与发布方案](#ch27) |
| [08 系统功能模块划分](#ch08) | [18 SQLite 数据库设计](#ch18) | [28 开源协议与第三方依赖](#ch28) |
| [09 项目工程目录骨架](#ch09) | [19 前后端 IPC 接口设计](#ch19) | [29 潜在风险及解决方案](#ch29) |
| [10 多 AI 工具适配器设计](#ch10) | [20 本地缓存与文件监听机制](#ch20) | [30 AI 编程 Agent 开发约束](#ch30) |

<a id="ch01"></a>

## 01. 项目背景与核心定位

ToolSentinel 是本地 AI 开发扩展目录。打开目录就能查到自己装过什么、哪些扩展适合当前任务，以及应该在哪里调用。使用者可以从桌宠进入，也可以从托盘打开库。目录保留每一条结果所属的宿主、项目、版本线索和来源，可在无网状态下使用。

独立开发者可在切换工具时保留查询，第一次用扩展的人可查中文说明，维护多个仓库的人可分辨全局和项目配置。首个示范场景使用 CTF 数字取证题材料整理。其余验收覆盖前端测试、文档处理和数据库文档等普通任务。

<a id="ch02"></a>

## 02. 项目建设目标

| 已确认的决定              | 对首版交付的具体影响                                                                                         |
| ------------------- | -------------------------------------------------------------------------------------------------- |
| 1. Windows 10/11 优先 | 先交付 Windows 桌面安装包。两个系统分别验证托盘、缩放、剪贴板和离线运行。macOS/Linux 排在 Phase 5。                                   |
| 2. 新建独立项目           | ToolSentinel 自有仓库、数据库和发布流程。抽取 Skills Manager 的发现逻辑与 Agent Pet 的显示逻辑，CC Switch 和 Agent Desk 用于源码对照。 |
| 3. 三款宿主             | Codex、Claude Code、DeepSeek Harness 各有独立适配器，清单记录面向的宿主版本和使用界面。                                       |
| 4. 五种类型             | Skills、MCP、Plugins、Agents、Commands 全部进入模型、筛选器和验收矩阵。每个组合写明静态可见范围。                                   |
| 5. 两种扫描范围           | 读取当前用户的全局扩展入口及用户选择的项目。可单独刷新、撤销任一项目。                                                                |
| 6. 本地规则为主，AI API 可选 | MVP 离线生成分类与基础中文指南。Phase 3 提供自愿开启的 AI 分类和中文说明增强。                                                    |
| 7. 桌宠和悬浮球可切换        | 两种形态共用同一快捷面板、查询状态和位置设置。                                                                            |
| 8. 两级指南             | 快捷面板回答「做什么、在哪用、如何开始」。独立窗口展示详细步骤、来源和适用条件。                                                           |

成功条件是用户能从已知任务词找到实际记录，在正确宿主内粘贴所需文本，并能追溯到本地来源。开发者交付的每个版本还须标明哪些安装形态已经验证。

<a id="ch03"></a>

## 03. 开源项目调研及复用策略

2026-11-24 已核对以下公开仓库的代码入口和根许可证。短提交号对应链接中的固定快照。此处的「复用」是工程决策。在 ToolSentinel 中能否直接编译、能否通过只读及 Windows 测试，仍待 Phase 0 验证。

| 仓库与固定提交 | 已核对的实现 | ToolSentinel 的取舍 |
| --- | --- | --- |
| **Skills Manager** · `xingkongliang/skills-manager` · `8bce085` | Rust 的 `collect_skill_dirs`、`group_discovered` 以及项目 Skill 读取入口，覆盖目录发现和多来源归集。 | 抽取纯发现/解析部分。适配器只接收授权根，并保留每个工具与作用域的记录。跳过上游自动找项目、集中库同步、链接创建和管理写入路径。[扫描实现][r-sm] · [项目扫描][r-smp] |
| **Agent Pet** · `xiangking/agent-pet` · `de49036` | `PetWindow.jsx` 将精灵图和气泡绘制在悬浮窗口。Rust 程序还接入活动源和 WebSocket。 | 移植精灵显示和拖动交互，改为消费 ToolSentinel 的 UI 状态。自行绑定托盘和窗口权限。首版不启动监听端口、不读取宿主会话。宠物素材独立授权。[显示组件][r-pet] · [Rust 入口][r-pet-main] · [素材声明][r-assets] |
| **CC Switch** · `farion1231/cc-switch` · `721ca8e` | Codex 的 TOML 和 Claude 的 MCP 模块均可定位，模块中同时存在导入和写回逻辑。 | 用于对照输入结构、命名和样例。ToolSentinel 自写字段投影，保持导入服务、同步和供应商切换在依赖图以外。[Codex MCP][r-cc] · [Claude MCP][r-ccc] |
| **Agent Desk** · `warunacds/agentdesk` · `a262f76` | Go 类型定义、扫描器、真实路径去重与分类实现。 | 参考类型映射、范围显示和目录样例。Rust 侧单独实现，保留同一文件在多个宿主的可见性。[类型][r-desk] · [扫描器][r-desk-scan] |

**复用验收。** 对两个核心模块分别记录来源文件、提交、版权、所需依赖、抽取后的接口和行为差异。在空白 Tauri 应用里用合成目录显示一条 Skill，再让宠物在无网络、无宿主进程时切换状态。若某段与写入或监听无法拆开，保留相同输入输出样例，局部替换该段，并在复用清单里说明原因。四个根许可证与素材处理见[第 28 章](#ch28)。

<a id="ch04"></a>

## 04. 功能需求分析

| 编号  | 用户操作                      | 应看到的结果                             |
| --- | ------------------------- | ---------------------------------- |
| F1  | 首次打开，查看全局入口，选择一个项目并扫描     | 每个宿主分别报告发现条数、范围、失败或跳过原因。可以取消，再次扫描。 |
| F2  | 从桌宠搜索「取证」，勾选 Codex、Skills | 命中名称、别名或场景词的结果，卡片标明匹配缘由和来源范围。      |
| F3  | 点开任一条目，再点「详细指南」           | 面板显示一句中文用途、适用界面和首步。独立窗口显示说明、证据和参数。 |
| F4  | 在面板或详情中点击「复制调用文本」或「复制提示词」 | 复制预览中的纯文本，原界面显示成功或失败，由用户选择粘贴位置。    |
| F5  | 将桌宠切成悬浮球、移动到另一块屏幕、再打开面板   | 状态连续。桌宠、悬浮球和托盘入口均可找回同一结果。          |
| F6  | 发现同名扩展、损坏配置或仅在运行时出现的能力    | 保留来源区别。有问题的来源出现局部诊断，其他已知条目仍可查询。    |

例如「取证」的结果可以是 Codex 与 Claude Code 各自的一条 Skill。用户选择其一后才显示该宿主的调用写法。MCP 条目展示的是服务器声明、配置范围和交互说明。它的启动参数不进入复制候选。

<a id="ch05"></a>

## 05. 非功能性需求

以下是首版建议验收线。统一用 Windows x64、4 核、8 GB 内存、本地 SSD、已安装 WebView2 的基准机。记录实际 CPU、系统 build、WebView2 和数据集摘要，便于下版复测。

| 指标 | 目标及计量方式 |
| --- | --- |
| 首次构建索引 | 1,000 条扩展、10 个授权根、总输入不超过 50 MiB，冷扫描 ≤ 8 秒。从接受扫描到索引可查，5 次均须达标。 |
| 搜索与唤起 | 10,000 条索引、100 组中英文查询，热查询含渲染 p95 ≤ 150 ms。常驻时点击至可输入 p95 ≤ 300 ms，至少 30 次。 |
| 桌面负担 | 托盘驻留且面板隐藏 60 秒，应用和所属 WebView2 子进程合计平均 CPU ≤ 1 个逻辑核的 2%。记录私有工作集。扫描在后台可取消。 |
| 持续可用 | 断网后扫描、搜索、两级指南、模式切换和复制均可用。配置损坏、文件并发保存、剪贴板占用时有可恢复反馈。 |
| 可访问性 | 仅键盘可完成检索至复制，输入法组字时 Enter 不抢先提交，减少动态效果时使用静态帧。125%、150%、200% 缩放下均能看全主要操作。 |
| 写入边界 | 扩展文件内容、修改时间、目录结构和链接目标在扫描前后一致。应用索引、诊断码和偏好写入自己的用户目录。 |

<a id="ch06"></a>

## 06. 总体技术架构

```text
用户 → 桌宠/悬浮球或托盘 → 快捷面板 → 独立详情窗口
                              │ 查询、刷新、选中的动作 ID
                         Tauri 窗口权限与 IPC
                              │
             Rust 应用服务 ────┬──── 搜索 / 指南 / 剪贴板写入
                              └──── 扫描调度 / 诊断
                                      │
授权根 → 只读文件句柄 → 三个适配器 → 标准记录 → 分类和指南 → SQLite
```

Rust 持有授权根和唯一数据库写入队列。React 只收到当前页面所需的已清理字段。详情读取按条目和来源标识定位。扫描完成后发事件通知各窗口重新查询。桌宠动画独立于扫描线程。应用启动先打开上次索引，首次使用或手动刷新时才扫描。本地路径定位、扫描结果发布和剪贴板写入都能在离线环境单独测试。

<a id="ch07"></a>

## 07. 技术栈选型及选型依据

| 层 | 选择 | 选择依据与落地约束 |
| --- | --- | --- |
| 桌面 | Tauri 2、Windows WebView2 | 提供原生托盘、多窗口和前后端通信。Tauri 的命令授权需显式收紧，参见第 19 章。[系统前置条件][t-pre] · [窗口能力][t-cap] |
| 界面 | React、TypeScript、Vite | 面板、详情和设置共用条目卡与状态类型。桌宠的上游 JSX 移植后由 TypeScript 约束入参。 |
| 本地服务 | Rust，Serde 配合 JSON、TOML、安全 YAML 解析 | 区分宿主字段与应用字段。文件句柄、路径校验、任务取消和事务均留在 Rust。固定解析库版本，用异常样本覆盖。 |
| 存储与搜索 | SQLite、`rusqlite`、FTS5 | 无常驻服务。捆绑 SQLite 并在构建测试中实际创建 FTS5 表。中英文短词检索见第 14 章。[SQLite FTS5][t-fts] |
| 文档与系统交互 | `react-markdown` 安全子集，Tauri Clipboard Manager 的 Rust 写入端 | Markdown 只作展示。复制按动作 ID 在 Rust 复核。前端不获得通用剪贴板接口。[剪贴板接口][t-clip] |
| 后续增强 | Phase 2 引入文件监听和全局快捷键。Phase 3 单独封装 AI 提供方 | MVP 发布包的调用链仅依赖本地功能。新依赖随实际交付的阶段加入。 |

Phase 0 生成并提交 `Cargo.lock` 和前端包管理器锁文件，记录编译器及 Windows 工具链。版本选择以同一组合能在干净系统构建和安装为准。

<a id="ch08"></a>

## 08. 系统功能模块划分

| 模块 | 输入 → 输出 | 接口责任 |
| --- | --- | --- |
| 范围与文件读取 | 系统已知入口、用户所选目录 → 根 ID、受限读取器 | 管理授权和撤销，处理跨盘、重解析点和路径显示。 |
| 宿主适配器 | 配置、清单和文档 → 记录、来源、局部诊断 | 每种宿主独立识别五类型和调用限制，仅提取必要字段。 |
| 扫描与索引 | 待扫描根 → 扫描批次、来源快照、索引修订号 | 管理并发、取消、增量与旧索引回退。 |
| 分类、搜索与指南 | 已清理的扩展记录 → 类别、排序、指南和复制候选 | 规则可解释、结果可复现。使用方法带宿主、界面和证据。 |
| 桌面交互 | 用户输入、数据库快照 → 面板、详情、动画、纯文本剪贴板 | 状态在窗口间同步。复制失败保留选择，不抢占终端。 |
| 诊断与设置 | 运行事件、显示偏好 → 安全诊断码、应用设置 | 不记录配置正文。错误可以定位到来源和阶段。 |

<a id="ch09"></a>

## 09. 项目工程目录骨架

以下是新项目的建议目录。`fixtures/` 里的文件全部为合成样本。上游源码链接和本项目路径分别维护。

```text
ToolSentinel/
├─ package.json                 前端脚本、Tauri CLI、锁文件与其并列
├─ index.html
├─ vite.config.ts
├─ tsconfig.json
├─ src/
│  ├─ main.tsx                  按 Tauri 窗口标签加载视图
│  ├─ windows/                  Pet.tsx、Panel.tsx、Detail.tsx、Settings.tsx
│  ├─ components/               条目卡、范围选择、指南、复制预览
│  ├─ ipc/                      类型、请求、事件订阅
│  ├─ state/                    查询条件、当前选择、窗口状态
│  └─ assets/                   自有或已获许可的精灵图及署名
├─ src-tauri/
│  ├─ Cargo.toml                Cargo.lock 与其并列
│  ├─ build.rs                  注册受权限控制的自定义命令
│  ├─ tauri.conf.json
│  ├─ capabilities/             pet、panel、detail、settings 分窗授权
│  ├─ permissions/              自定义 IPC 权限定义
│  ├─ migrations/               0001_catalog.sql 等有序迁移
│  ├─ resources/                分类词典、版本化调用规则
│  ├─ src/
│  │  ├─ main.rs                启动入口
│  │  ├─ lib.rs                 应用装配与托盘
│  │  ├─ adapters/              codex.rs、claude_code.rs、deepseek_harness.rs
│  │  ├─ roots.rs               授权根、受限文件读取
│  │  ├─ scan.rs                调度、取消、快照提交
│  │  ├─ model.rs               类型、作用域、证据和诊断
│  │  ├─ catalog/               数据库、迁移、查询
│  │  ├─ classify.rs            场景规则与命中说明
│  │  ├─ guides.rs              安全文档解析和动作解析
│  │  ├─ ipc.rs                 命令及返回类型
│  │  └─ desktop.rs             窗口、模式、剪贴板
│  └─ tests/                    适配器、路径、事务与权限集成测试
├─ fixtures/                    三宿主样本、错误样本、期望结果
├─ tests/                       前端交互与端到端用例
├─ docs/                        兼容矩阵、复用记录、发布验收
├─ THIRD_PARTY_NOTICES.md
└─ LICENSE                      项目自有代码许可证，发布前确认
```

<a id="ch10"></a>

## 10. 多 AI 工具适配器设计

**读表方式。** `~` 表示当前 Windows 用户的主目录，`P` 为用户选择的项目或其中的工作目录，斜杠仅用于展示。`C` 为 Codex 配置根（`CODEX_HOME`，默认 `~/.codex`），`A` 为 Claude 用户配置目录（默认 `~/.claude`），`D` 为 Harness 根（`DSH_HOME`，默认 `~/.dsh`）。用系统路径 API 解析。单独覆盖配置根只适用于该宿主声明支持的入口。共享的 `~/.agents/skills` 单独处理。父目录探测在授权的项目边界停止。桌面进程未继承终端环境时，用户可在设置中手选根并查看生效路径。[Codex 配置][o-config] · [Codex 环境变量][o-env] · [Claude 目录][c-dir] · [Harness 配置目录][d-config]

例如，若 Windows 用户主目录是 `C:\Users\Li`，手选项目是 `D:\work\demo`，全局 Skill 可能位于 `C:\Users\Li\.agents\skills\ctf-forensics\SKILL.md`，Claude 项目共享 MCP 入口则是 `D:\work\demo\.mcp.json`。这些是按下表规则展开的示例，实际位置以当前用户的设置为准。

**Codex，本地 CLI 为调用示例的基准界面。**

| 类型 | 可静态读取的入口或证据 | 如何展示和降级 |
| --- | --- | --- |
| Skills | 全局 `~/.agents/skills`、从工作目录到仓库根的 `.agents/skills`，读取 `<条目>/SKILL.md`。安装器亦可能写入 `C/skills`。 | 记录名称、描述和实际来源。后者标为兼容入口，当前宿主是否采纳待验证。确认 CLI 调用规则及名称后显示 `$技能名`。[Skills][o-skills] · [上游安装器说明][o-install] |
| MCP | `C/config.toml` 和授权项目层 `.codex/config.toml` 的 `[mcp_servers.<id>]`。插件自带的服务器另关联插件清单。 | 识别 stdio/HTTP 等受支持传输，只保留 ID、传输类别、明确的开关。项目受信任情况影响宿主加载。未知层显示「已声明 · 生效待验证」。[MCP][o-mcp] · [配置层][o-config] |
| Plugins | 用户或仓库的 `.agents/plugins/marketplace.json`、配置中按插件标识的启用项、安装副本及其清单。文档列出默认缓存 `~/.codex/plugins/cache/<市场>/<插件>/<版本>/`。识别含有效 schema 的根 `plugin.json` 及兼容的 `.codex-plugin/plugin.json`。 | 市场条目标「可发现」，启用项和安装副本分别记证据。老缓存不推定为当前版本。便携清单与旧清单按上游优先级选择，关联其静态 Skills/MCP。不同客户端的可用面待验证。[打包与安装布局][o-plugins] |
| Agents | `~/.codex/agents/*.toml`、项目 `.codex/agents/*.toml` 的自定义子 Agent 定义。 | 取 `name`、`description`，校验定义所需字段。`AGENTS.md` 是项目说明，不计为 Agent。自定义家目录、旧式配置引用按版本补样本。只提供有依据的委派说明。[子 Agent][o-agents] |
| Commands | 官方旧版自定义提示词为 `~/.codex/prompts/` 顶层 Markdown，旧语法 `/prompts:<文件名>`。 | 作为「旧版自定义命令」单列。已有弃用标记，目标版本是否仍支持待验证。未经版本核对只展示内容和出处。项目目录不自行推定对应入口。内置斜杠命令不计为用户安装项。[旧版提示词][o-prompts] |

**Claude Code，本地交互会话。**

| 类型 | 可静态读取的入口或证据 | 如何展示和降级 |
| --- | --- | --- |
| Skills | `A/skills/<目录>/SKILL.md`、项目 `.claude/skills/<目录>/SKILL.md`，以及已识别插件的 Skills。 | 按官方命名、插件命名空间、`user-invocable` 及可识别的覆盖设置解析。`user-invocable: false` 时隐藏用户直接调用动作。重名待消歧。[Skills 与命名][c-skills] |
| MCP | 默认 `~/.claude.json` 中用户级 `mcpServers` 和 `projects[项目键].mcpServers`，项目共享配置 `P/.mcp.json`。插件也可提供 MCP。 | 只投影所选项目键，JSON 中其他项目的数据不出解析层。项目私有与项目共享分开显示。更改 `CLAUDE_CONFIG_DIR` 时依官方目录规则定位或手选，禁止搜索整个用户盘。[MCP 作用域][c-mcp] · [目录规则][c-dir] |
| Plugins | `A/plugins/installed_plugins.json` 给出安装范围、版本及 `installPath`。用户、项目、项目私有 settings 中的 `enabledPlugins` 描述启用意图。包内 `.claude-plugin/plugin.json` 可选。 | 核对安装记录和授权内实物。只见 `enabledPlugins` 显示「声明启用，安装待确认」。没有 manifest 时，仅对有可信安装记录且符合标准布局的目录解析子组件。支持就地加载线索，越界只显示外部引用。[安装记录][c-loading] · [启用范围][c-install] · [清单][c-plugin] |
| Agents | `A/agents/`、`P/.claude/agents/` 下的 Markdown 和已知插件内的代理定义。 | 读取 frontmatter 的 `name`、`description`，保留来源与插件关系。临时会话参数和内置 Agent 不作为本地扩展计数。[子 Agent][c-agents] |
| Commands | `A/commands/`、`P/.claude/commands/` 中的旧式 Markdown 命令，以及已确认的插件命令入口。 | 命令文件归 Commands，Skill 目录归 Skills。保留宿主已合并两种调用机制的说明。同名 Skill/Command 标明覆盖关系，避免同一个文件重复计数。子目录及插件按官方命名空间处理。[命令与 Skills][c-skills] |

**DeepSeek Harness（DSH），以可读取的 profile 组成和作用域为单位。** 上游仍处于开发预览。此处采用 `4b399c3` 源码快照。应用发布前再建立对应 Windows 发行版的样本清单。npm CLI 和 Desktop 可能使用不同 profile。只在用户选中的配置环境内给出生效判断。[官方仓库][d-repo] · [profile 架构][d-arch]

| 类型 | 可静态读取的入口或证据 | 如何展示和降级 |
| --- | --- | --- |
| Skills | `D/skills`、`<agentsHome>/skills`、仓库根 `.dsh/skills` 和 `.agents/skills`。文件系统 provider 接受一级 `<名>/SKILL.md` 或平铺 `<名>.md`。 | 尊重 provider 的发现层级。自定义目录须落在授权范围内。提取用户/模型调用限制。界面或快捷写法无法对应版本时显示引导提示词。[Skills 源码文档][d-skills] |
| MCP | profile 或 bundle 的静态 `@deepseek-ai/dsh-mcp-client` 行、`dsh-mcp-manager` 行的 `config.servers`。当前版本的用户设置会持久化到所选 profile 的 Cordis patch。 | 识别服务器声明或管理器字典键，记录 profile、传输和开关。运行时由其他插件注册的服务器只能标注可见性限制。旧 `settings.yaml` 仅作为旧布局线索，严禁触发其迁移。[MCP 客户端][d-mcp-client] · [管理器][d-manager] · [设置存储][d-settings] |
| Plugins | `D/profiles/<名称>/package.json` 的 `dsh.profile.bundles`，各已解析包的 `dsh.bundle.patch`，profile 的 `cordis.patch.yml` 和全局 `D/cordis.patch.yml`。 | 按版本化规则读取有序层，区分声明、包实物、启停与 profile。普通 npm 依赖不自动归为已启用插件。对动态表达式、外部包路径或缺失层记录「部分可解析」。[包与 patch][d-publish] |
| Agents | Cordis 配置中的 `@deepseek-ai/dsh-agent-preset` 声明，其 `config.id` 是预设标识，外层行 ID 用于定位。 | 映射为 `Agent / preset`，显示 profile 和声明来源。会话实例、项目说明文件、仅运行时创建的代理不进入安装清单。无依据时不猜 `agents/` 路径。[预设定义][d-preset] |
| Commands | 上游有插件注册的 human-command registry。首版将**静态声明与固定版本的命令定义**关联。例如，已知 profile 组合中包含 `@deepseek-ai/dsh-command-compact`，其源码明确注册 `/compact`。 | 记录声明与命令定义两份证据，标注「随插件提供」。版本或组合未核对时只显示来源。纯运行时第三方命令标「静态不可枚举」。禁止凭包名去前缀拼命令。[命令机制][d-commands] · [已核实的注册示例][d-compact] |

**Harness 的项目范围。** `agentsHome` 可单独配置，默认取 `DSH_AGENTS_HOME` 或 `~/.agents`。Skills 按项目根规则发现。对其他四类，先从选定 profile、已声明 bundle 或项目内有 `dsh.bundle` 的包清单取得关系。项目里的独立 bundle 可显示「本项目有定义，接入待确认」。启动时临时传入的 `--patch` 次序或内容未知时保留这个限制，不把任意同名 YAML 视为已加载。[配置根][d-config] · [组合顺序][d-publish]

**配置覆盖按宿主分别计算。** Codex 已受信任的项目层从仓库根排到当前工作目录，越近的覆盖越远的。Claude 插件的项目私有启用项可覆盖项目共享及用户级项，这条优先级不可套用于所有 Claude 扩展类型。DSH 先按 profile 顺序应用各 bundle patch，再应用 profile patch、home patch、启动时指定的 patch。同一行的 `config` 按上游规则整体替换。缺少参与覆盖的层时保留各声明证据，并显示「生效待验证」。[Codex 配置层][o-config] · [Claude 插件启用范围][c-install] · [Harness 组合][d-arch]

**适配器契约。** 输入为 `{ tool, rootId, scope, profile, adapterVersion }` 与受限只读接口。输出为 `{ records, coverage, diagnostics }`。`coverage` 对每个工具 × 类型 × 范围报告「已扫描 / 部分可见 / 无对应静态入口 / 待验证 / 失败」。成功读取且无条目方可报 0。未知显示原因。宿主版本无法从静态安装清单取得时标「版本未知」，不启动宿主取版本。真实客户端、版本和 Windows build 写入发布矩阵，不能从文档日期推算。

<a id="ch11"></a>

## 11. 本地扩展扫描机制

1. **建立扫描清单。** 展示已知全局入口。全局读取权只覆盖宿主清单和扩展子目录。项目通过原生目录选择器加入。用户选的是子项目时，扫描止于已授权祖先。一个项目的选择不会授权其同级目录。插件指向外部目录时，显示引用，允许用户把该目录另行加入授权。
2. **枚举声明。** 先打开宿主已知的清单，再读明示的组件与同目录指南。默认跳过 `.git`、构建产物和依赖树。DSH 只允许沿已声明 bundle 精确进入包清单及其命名 patch。递归深度按各适配器规则设上限。共享目录从磁盘读取一次，分别投影到各宿主。
3. **规范路径并读取。** 打开只读句柄后检查最终目标，按卷和文件身份去环。同盘也可能经 junction 指向未授权目录。拒绝设备路径及越界目标。首版只接入本机文件系统。UNC/WSL 独立映射列待验证。限制正文 1 MiB、结构化配置 4 MiB、每根 10,000 个候选、解析深度 64。超限写局部诊断。
4. **解析和比对。** 兼容 UTF-8 BOM、CRLF、Unicode 路径。读前后核对文件身份、大小和修改信息，不一致重试一次后标记文件变动。校验候选的宿主结构，再产出脱敏字段、证据位置、分类和指南。诊断中仅含本地显示别名、原因码及可恢复操作。
5. **发布快照。** 最小提交单位为「授权根 + 工具 + profile + 逻辑来源分区」。先暂存该单位完整的新结果，再在一个 SQLite 事务中更新条目、关系、指南和搜索。只有成功完整枚举的分区可移除已消失记录。解析错误、根断开、输入超限保留上次成功结果并标为过期。
6. **处理重叠请求、取消和撤销。** 相同请求复用运行中的 job。全量与单根刷新若覆盖同一来源，入队时为该来源登记最新请求号。提交事务前须同时核对请求号、取消状态及所有授权根的代次。旧任务后完成时丢弃其结果。取消只丢弃尚未提交的分区，报告列出已完成范围。撤销授权先使根令牌失效，再在事务内清除条目、FTS 和偏好引用。

空目录由已验证可读的父目录证明。仅收到「文件不存在」且根不可读时报告根不可用。配置文件被原子替换时按一次保存处理。仅一项解析失败时记录有问题的分区，其他宿主可继续发布。

<a id="ch12"></a>

## 12. 统一扩展数据模型

一个 **条目** 表示在某工具、范围和来源内发现的一项扩展。一个 **来源** 是可以独立确认扫描完整性的分区。一个 **动作** 表示用户可以复制的一段文本，每个动作绑定一种宿主界面。插件和子组件通过关系相连。相同内容可复用解析结果，同名或同文件不能消除不同工具的调用差异。

| 字段组 | 主要字段 | 约束与示例 |
| --- | --- | --- |
| 身份 | `id, sourceId, kind, nativeKey, locator, version` | `kind` 为小写 `skill/mcp/plugin/agent/command`。`locator` 使用根相对路径加字段指针，`nativeKey` 含宿主命名空间。作用域从来源继承。 |
| 文档 | `name, summary, guide, evidence` | 证据标出本地文件及行/键，或固定上游文档与规则版本。中文模板同样标明来源。 |
| 观察结果 | `presence, enabled, coverage, freshness` | `presence` 区分声明、发现实物、有安装记录。`enabled` 为明确启用、明确停用、未知。完整性与新鲜度来自来源扫描，运行状态默认未知。 |
| 分类与关系 | `tags, reason, contains` | 一个扩展可属于多个任务类别。父插件包含哪些 Skills/MCP 可点开查看。汇总按「插件包」及「可用组件」分别计数。 |
| 用法 | `actionId, kind, surface, text, basis, copyable` | 记录宿主输入框、提示词或注明 shell 的摘录。复制资格由后端按最新证据和状态判断。 |

**样例来自合成测试目录。** 下例同一份 Skill 若也被 DSH 扫到，会产生另一条 `tool` 不同的记录。不能继承示例中的 Codex 调用动作。

```json
{
  "id": 42,
  "tool": "codex",
  "scope": "project",
  "kind": "skill",
  "nativeKey": "ctf-forensics",
  "locator": ".agents/skills/ctf-forensics/SKILL.md",
  "name": "ctf-forensics",
  "summary": "整理题目提供的文件和时间线。",
  "presence": "files",
  "enabled": "unknown",
  "tags": ["CTF", "数字取证"],
  "actions": [
    {
      "kind": "host_input",
      "surface": "codex_cli",
      "text": "$ctf-forensics",
      "basis": "本地 Skill 名称和已匹配的 Codex CLI 调用规则"
    }
  ]
}
```

同一来源内用 `(kind, locator, nativeKey)` 做幂等更新，数据库条目 ID 跨刷新保持稳定。同一 MCP 文件的不同服务器键各占一条。移动文件后记录新位置，按物理身份或内容摘要可提示疑似同源，用户收藏在后续阶段需确认歧义后再迁移。

<a id="ch13"></a>

## 13. 自动分类与标签系统

先确定宿主和扩展类型，再依据任务打场景标签。初始中英词典覆盖 CTF/数字取证、前端、后端、数据库、网页采集、测试、文档处理及通用工具。词典是随版本发布的本地资源，支持一条记录多个标签。缺少证据时进入「未分类」，仍可按名称和类型查到。

首版建议按命中位置计分。规范化名称或显式标签命中加 5 分，描述中的精确同义词加 3 分，指南标题命中加 2 分。同一词在同一字段只计一次，达到 3 才贴标签。对 `go`、`web` 等歧义词设置短词边界或需共现的规则，不把任意出现的 `web` 归为 CTF。记录规则 ID、版本和命中字段，卡片可显示「名称含 forensics → 数字取证」。

Phase 2 的用户标签单独存储，重扫时保留。Phase 3 的 AI 建议需要用户选择采纳，低置信度只作建议。验收以人工标注的中英文样本计算命中率，标准见[第 26 章](#ch26)。

<a id="ch14"></a>

## 14. 搜索引擎设计

输入支持名称、中文任务词、英文别名及按工具、类型、分类、项目、范围筛选。默认查询「所有已授权范围」，选定项目后可选择是否包含全局层。排序先按完全同名、名称前缀、标签/别名、描述命中分组，组内按文本相关度、稳定名称、条目 ID 排序。过期结果加标识。搜索结果直接解释命中字段。

持久化已清理的名称、描述、标签与别名。三字符及以上的子串用 SQLite FTS5 trigram。「取证」「前端」及单字先查名称和词典索引，必要时对已按范围筛选的字段做参数化子串检索。用户文本按字面处理，限制长度和结果页，FTS 表达式中的引号按字面转义。短词分支用参数化 `instr` 避开通配符歧义。每次查询附索引修订号，翻页途中索引变化则重查首页。三元索引对不足三字符的全文查询有限制。[SQLite FTS5 trigram][t-fts]

验收查询包括「CTF」「取证」「前端」、`ctf-`、混合大小写、单字、引号、空串和无结果。无结果页保留现有筛选并允许逐项取消。

<a id="ch15"></a>

## 15. 使用指南解析与生成机制

按条目类型定位 `SKILL.md`、Agent 或 Command 文件、插件 manifest、同目录 `README.md` 和配置说明。先读结构化标题、用途与参数，再选取安全的说明段落。每个段落带「原文摘录 / 本地规则 / 可选 AI」以及可追溯的位置。冲突时把宿主官方调用规则与上游自写示例分别展示，待验证的示例不转成可复制的命令。

| 场合 | 展示内容 |
| --- | --- |
| 快捷面板 | 一句中文用途、工具与作用域、动作的目标输入框、一条可复制文本或「需在宿主内确认用法」。 |
| 详情窗口 | 适用场景、前置条件、调用步骤、参数占位符、已知限制、配置位置、同名项/父插件，以及清理后的原文和行号或键名。 |
| 无文档或仅有英文 | 保留英文原句的安全片段。用类型和词典提供中文模板，如「这是项目里声明的 MCP 服务器，连接状态需在 Claude Code 中查看」。缺失用途或参数明确标未知。 |
| 只有自动触发或无独立命令 | 说明何时由宿主选择，用「复制提示词」提供普通自然语言。提示词由本应用生成时标注「示例」，不承诺触发结果。 |

以已选的 Codex CLI 数字取证 Skill 为例，面板可显示「整理题目提供的文件和时间线」「粘贴到 Codex CLI 对话输入框」「`$ctf-forensics`」。详情同时列出本地 Skill 名称的来源、适用的调用规则，以及普通提示词「请按这份材料的时间顺序整理已有线索」。通常可在断网状态完成这条路径。[Codex Skills 调用规则][o-skills]

<a id="ch16"></a>

## 16. 桌宠及悬浮窗口交互设计

**入口。** `pet` 是一个透明置顶小窗口，可切换动画桌宠和极简悬浮球。轻点打开 `panel`，超过拖动阈值后只移动窗口，松手不误开面板。托盘提供「打开面板」「切换形态」「找回桌宠」「设置」「退出」。`detail` 为可调整大小的独立窗口。设置和撤销目录均经 `settings`。

**焦点与状态。** 被动动画不抢焦点。显式打开面板后聚焦搜索框，方向键选结果，Enter 打开详情，Tab 可到达复制，Esc 关闭当前面板。复制成功短暂显示「已复制到剪贴板」，保留选择。详情与面板使用相同条目 ID。多次打开同一详情复用窗口。模式切换保留查询、筛选、选择和面板开合状态。

**Windows 适配。** 位置以逻辑坐标和显示器标识保存。恢复时根据当前工作区、任务栏和 DPI 重新裁定，屏幕拔出则回主屏安全位置。点击透明区域不应遮挡大块桌面。首版动画只反映本应用的待机、扫描、完成和异常。托盘隐藏或启用减少动态效果时暂停动画。双屏负坐标、缩放切换、屏幕边缘和剪贴板占用均列为实机测试。

<a id="ch17"></a>

## 17. 命令识别与快捷复制机制

复制前展示**目标界面、完整文本、参数占位符、证据**。区分宿主调用、自然语言提示词和来源文档中的终端示例。只有与宿主、界面、适用版本及条目证据对得上的单行调用才提供快捷复制。文档中的终端示例还须有明确 shell、无敏感字段、无控制字符且通过独立动作白名单。安装、卸载、配置写入和服务启动示例只作清理后的文档阅读。

| 情况 | 处理 |
| --- | --- |
| 标识及调用规则明确 | 可复制安全的单行文本。合成样例 `$ctf-forensics` 标「Codex CLI 输入框」。Claude Code 中可由用户直接调用的独立 Skill 才显示如 `/ctf-forensics`。 |
| 有命名空间、冲突、禁用或未知宿主版本 | 能确定命名空间时展示全名。若标识冲突未解、明确停用或版本条件未满足，隐藏该直接调用按钮，保留说明。 |
| MCP、插件包、Agent 或模型自动选用的 Skill | 从证据中显示实际使用入口。没有独立语法时提供示例提示词。MCP 的 `command/args/env` 不作为用户调用命令。 |
| 输出含换行、控制字符、双向文本控制、密钥或过期记录 | 阻止直接复制，说明原因。动作在扫描后有变更时要求重新查看最新预览。剪贴板失败不显示成功。 |

前端传 `actionId + expectedRevision`。Rust 重新取得已存储的安全文本，并在验证后只写系统剪贴板。应用不读取剪贴板、不模拟粘贴/回车、不将文本发给终端或任一宿主。带占位符的示例保留占位符并提示用户手动替换。[Codex 调用][o-skills] · [Claude 命名与调用限制][c-skills] · [Tauri 剪贴板][t-clip]

<a id="ch18"></a>

## 18. SQLite 数据库设计

数据库位于 Tauri 解析出的应用专属本地数据目录，文件名建议 `catalog.sqlite3`。首次启动创建，设置页显示实际完整路径。连接启用外键。单写入队列使用事务，WAL 只放在应用目录。根路径是用户选择范围所必需的本地设置。可检索内容仅保存经过清理的字段。`locator` 和证据使用根相对定位，支持 JSON 键、TOML 表名、Markdown 行号。

下列 SQL 是首版建库草案，可在启用 FTS5 trigram 的空 SQLite 数据库执行。状态字典由 Rust 枚举和迁移共同维护。整数主键用于数据库内部，IPC 将 ID 和修订号序列化为十进制字符串，以避免 JavaScript 整数精度损失。

```sql
PRAGMA foreign_keys = ON;
BEGIN;

CREATE TABLE catalog_state (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision INTEGER NOT NULL
);
INSERT INTO catalog_state VALUES (1, 0);

CREATE TABLE roots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    role TEXT NOT NULL CHECK (role IN ('global','project','additional')),
    canonical_key TEXT NOT NULL UNIQUE,
    display_path TEXT NOT NULL,
    grant_epoch INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE scan_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at TEXT NOT NULL,
    finished_at TEXT,
    status TEXT NOT NULL
);

CREATE TABLE sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    tool TEXT NOT NULL CHECK (tool IN ('codex','claude_code','deepseek_harness')),
    scope TEXT NOT NULL,
    profile TEXT NOT NULL DEFAULT '',
    partition_key TEXT NOT NULL,
    latest_request_run INTEGER REFERENCES scan_runs(id) ON DELETE SET NULL,
    last_good_run INTEGER REFERENCES scan_runs(id) ON DELETE SET NULL,
    last_good_at TEXT,
    freshness TEXT NOT NULL DEFAULT 'unknown',
    fingerprint TEXT,
    UNIQUE (root_id, tool, scope, profile, partition_key)
);
CREATE TABLE source_grants (
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    PRIMARY KEY (source_id, root_id)
);
CREATE TABLE scan_results (
    run_id INTEGER NOT NULL REFERENCES scan_runs(id) ON DELETE CASCADE,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    coverage TEXT NOT NULL,
    found_count INTEGER,
    diagnostic_code TEXT,
    PRIMARY KEY (run_id, source_id, kind)
);

CREATE TABLE entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('skill','mcp','plugin','agent','command')),
    native_key TEXT NOT NULL,
    locator TEXT NOT NULL,
    name TEXT NOT NULL,
    name_norm TEXT NOT NULL,
    summary TEXT NOT NULL DEFAULT '',
    version TEXT,
    presence TEXT NOT NULL CHECK (presence IN ('declared','files','installed')),
    enabled TEXT NOT NULL CHECK (enabled IN ('yes','no','unknown')),
    UNIQUE (source_id, kind, locator, native_key)
);
CREATE INDEX entries_by_name ON entries(name_norm);
CREATE INDEX entries_by_kind ON entries(kind, source_id);

CREATE TABLE relations (
    parent_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    child_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    relation TEXT NOT NULL CHECK (relation = 'contains'),
    PRIMARY KEY (parent_id, child_id, relation),
    CHECK (parent_id <> child_id)
);
CREATE TABLE evidence (
    id INTEGER PRIMARY KEY,
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    ref TEXT NOT NULL,
    UNIQUE (entry_id, id)
);
CREATE TABLE entry_tags (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    rule_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    PRIMARY KEY (entry_id, tag, rule_id)
);
CREATE INDEX entry_tags_by_tag ON entry_tags(tag, entry_id);

CREATE TABLE guide_sections (
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    evidence_id INTEGER NOT NULL,
    PRIMARY KEY (entry_id, position),
    FOREIGN KEY (entry_id, evidence_id) REFERENCES evidence(entry_id, id)
        ON DELETE CASCADE
);
CREATE TABLE actions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entry_id INTEGER NOT NULL REFERENCES entries(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('host_input','prompt','shell_example')),
    surface TEXT NOT NULL,
    text TEXT NOT NULL,
    evidence_id INTEGER NOT NULL,
    rule_ref TEXT NOT NULL,
    copyable INTEGER NOT NULL CHECK (copyable IN (0,1)),
    FOREIGN KEY (entry_id, evidence_id) REFERENCES evidence(entry_id, id)
        ON DELETE CASCADE
);
CREATE VIRTUAL TABLE entry_fts USING fts5(
    name_norm, alias_tags, summary_norm, tokenize='trigram'
);
CREATE TRIGGER entries_delete_fts AFTER DELETE ON entries BEGIN
    DELETE FROM entry_fts WHERE rowid = old.id;
END;
CREATE TABLE preferences (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL
);
PRAGMA user_version = 1;
COMMIT;
```

**一致性约定。** `entry_fts.rowid = entries.id`。同一事务内更新条目、证据、标签、指南和 FTS 行，递增全库 `revision`。标签变化也重建该行。`source_grants` 记录一次解析实际用到的额外授权根。撤销前先取出受影响来源并删除其快照，然后删除根。即使外部包由另一个项目引用，也不能从搜索和详情中看到已撤销的文档。`scan_results.found_count` 对于不可判断的分区用 SQL `NULL`。时间用 UTC，界面换成本地时间。

`presence` 表示一条记录最强的已知证据。文件实物、安装记录、启停配置等原始依据分别保存为 `evidence` 行，检查时可逐一追溯。

用户级文件里按项目键保存的声明（如 Claude 私有 MCP）归属于对应项目的逻辑来源。`sources.root_id` 绑定项目，`source_grants` 额外绑定实际读取的全局配置入口。任一授权消失都会使这份投影失效。

**迁移与恢复。** 版本升级前对应用自己的数据库做一致性备份（SQLite backup API），迁移在事务中递增 `user_version`。失败后回滚并保留上一版本备份。旧程序遇到更新的 schema 显示版本不兼容，不覆盖数据库。移除目录时一并丢弃包含该根的迁移备份。索引可重建。手动恢复只带回与当前授权相符的条目，若授权清单已丢失，需重新选择项目。

<a id="ch19"></a>

## 19. 前后端 IPC 接口设计

下表为 ToolSentinel 拟实现的 v1 接口。`pet` 也承载球形态，托盘操作由 Rust 直接处理。每个命令在 `AppManifest::commands` 登记，按窗口 capability 授权。Rust 根据实际调用窗口再次校验。Tauri 对已注册的自定义命令默认较宽，仅配置前端菜单不足以限制访问。[Tauri 命令权限][t-cap] · [前端调用 Rust][t-ipc]

| 命令 | 来源窗口 | 请求 → 返回 |
| --- | --- | --- |
| `list_roots`、`pick_root`、`remove_root` | settings | 列举已授权根。选择类型/工具后由 Rust 弹原生选择器并返回 `rootId`。撤销只收 `rootId`，返回新修订号。 |
| `start_scan`、`cancel_scan` | panel、settings | `{rootIds,tools} → {jobId,reused}`。`{jobId} → {status}`。仅接收已授权 ID。空集合明确表示无选择。 |
| `get_scan_report` | panel、settings | `{jobId?} → {status,counts,coverage,diagnostics,revision}`。省略 ID 取最近一次，刚安装时返回空态。 |
| `search_entries` | panel | `{query,tools,kinds,scopeIds,tags,cursor?,pageSize} → {items,nextCursor,revision}`。上限 100 条/页、256 字符/查询。 |
| `get_entry`、`get_guide` | panel、detail | `{entryId} → EntryView / GuideView`。仅返回已清理片段、来源别名及有资格展示的动作。 |
| `copy_action` | panel、detail | `{actionId,expectedRevision} → {copied:true}`。不存在、过期、权限撤销或系统剪贴板被占用均返回类型化错误。 |
| `open_panel`、`open_detail` | pet 可开面板。panel 可开详情 | 无参数 → 面板可见。`{entryId} → 详情已定位`。不得传任意 URL 或窗口标签。 |
| `get_ui_settings`、`set_display_mode` | pet、settings | 读取必要的显示偏好。`{mode:"pet" 或 "ball"} → 实际模式`。位置在原生拖动结束后由 Rust 持久化。 |

事件 `scan_progress` 带 `jobId, processed, total?`，结束事件 `scan_finished` 带 `jobId, status, revision`。按窗口定向推送并节流。重开面板主动取报告。目录撤销或索引更新发 `catalog_changed`，详情重取数据，条目消失即清空。通用错误包含 `code, message, retryable`，可选 `sourceId`，例如 `ACCESS_DENIED`、`FORMAT_UNKNOWN`、`STALE_REVISION`、`CLIPBOARD_BUSY`。UI 可据此区分「重新扫描」「刷新预览」「再试复制」。

以下合成样例展示面板搜索「取证」时使用的请求和响应。

```json
{
  "command": "search_entries",
  "request": {"query":"取证","tools":["codex"],"kinds":["skill"],"scopeIds":[],"tags":[],"pageSize":20},
  "response": {
    "items":[{"entryId":"42","name":"ctf-forensics","kind":"skill","scope":"project","match":"数字取证"}],
    "nextCursor":null,
    "revision":"7"
  }
}
```

查询中的空筛选集合表示所有已授权值。`start_scan` 的空根集合返回 `EMPTY_SELECTION`。`scopeIds` 指授权作用域对应的根 ID。客户端封装 Tauri `invoke` 的参数名与后端请求结构，契约测试使用同一套 JSON 样例。后端不提供通用读文件、执行 SQL、执行命令或打开任意链接的 IPC。

<a id="ch20"></a>

## 20. 本地缓存与文件监听机制

**Phase 1。** 缓存键包含来源分区、内容指纹、适配器版本、分类词典及指南规则版本。首次启动读上次成功的目录。每次手动刷新重新枚举已知入口，用元数据缩小候选。完整刷新重核内容摘要，以发现同大小、同时间戳的替换。规则变动即重算对应派生结果。过期卡片显示上次成功时间和失败原因，直接调用动作暂停至证据刷新。

**Phase 2。** 用户可为已授权根启用监听。合并短时间保存、重命名和删除事件（建议去抖 500 ms），重新枚举相关分区，沿用 Phase 1 发布流程。监听器溢出或断线时提示并补扫该根。撤销根时先停监听和在途任务，再清理其数据。网络盘、WSL 文件事件可靠性待验证。

**数据保留。** 原始读取缓冲用完即释放。应用仅缓存已清理的指南和元数据，默认保留最近 20 次已结束的扫描报告。在途报告保留到任务结束，来源的上次成功时间独立保存。界面提供「重建索引」和「移除目录数据」，说明二者对应用数据的影响。重建期间仍可读取上一份完整快照。写入失败显示可恢复诊断。

<a id="ch21"></a>

## 21. AI 智能推荐系统设计

首版由本地词典和模板提供中文说明。Phase 3 允许用户主动开启兼容 API，按条增强分类、翻译和示例。用户在设置选择提供方，在条目中预览将发出的字段。未开启时没有请求。仅发送经用户选中的公开名称、清理过的短描述、现有标签和任务短句。密钥通过系统凭据服务保存，项目路径、配置全文、命令参数、会话和凭据排除在请求之外。

推荐先在本地按宿主、作用域、类型缩小到实际有记录的候选，再按任务词、标签或可选的语义相似度排序。模型仅可返回已有 `entryId`、建议标签、中文说明和推荐理由。校验结构、ID 和长度，缺数据可返回空。候选组合按步骤说明每个已安装组件的作用。示例提示词与有证据的命令继续区分。AI 无权新建可复制的宿主命令。

例如用户输入「整理接口设计与数据库表结构」，先找该项目可见的文档与数据库扩展，再列出每项匹配依据。没有数据库条目就说明缺口。失败、超时、限额或撤回授权时继续提供本地结果。Phase 4 仅在用户开启后，使用前台宿主标识、其手选项目及语言等最少上下文。可关闭主动推荐。

<a id="ch22"></a>

## 22. 安全与隐私设计

| 风险与入口 | 首版控制 | 可观察的检验结果 |
| --- | --- | --- |
| 源配置含 token、HTTP 头、环境变量或 URL 凭据 | 按字段允许清单投影。读取复合配置时跳过无关子树。不解析环境变量值。MCP 仅存标识、传输与明确开关。 | 合成密钥不出现在数据库（含 WAL）、FTS、日志、IPC、剪贴板及错误报告。 |
| 目录逃逸、符号链接/junction、访问与使用之间发生替换 | 有界且按文件句柄检查最终路径。仅在授权集合内解析，链接环按身份去重。应用数据库与源目录互斥。 | 越界目标无读取。可安全读取授权内链接，同一物理文件在不同宿主仍可区分。 |
| 插件清单、YAML 标签、Markdown 注入或动态命令 | 配置仅作数据解析，限制深度、别名和体积。不求值 Cordis 表达式、`!` 动态上下文或脚本。Markdown 禁止原始 HTML、脚本、远端图片和自定义协议。 | 文档中的脚本、命令和远程资源无副作用。不支持的节点返回局部诊断。 |
| 文档、参数或名称混入敏感文本 | 展示与入库使用同一清理器，过滤敏感键、疑似令牌和控制字符。优先生成短结构化文本。无法安全提取的正文默认隐藏。 | 详情、全文索引、复制预览与实际剪贴板一致，待核验内容不会经动作通道泄露。 |
| 前端越权或来源撤销后读到旧条目 | 窗口 capability、Rust 来源和范围校验、修订号检查。WebView 仅加载本地应用资源，CSP 仅放行所需本地 IPC。关闭通用 shell、文件系统及 HTTP 权限。 | `pet` 调用扫描/复制被拒。详情窗通过旧 ID 读取已撤销来源被拒。 |
| 误触产生外部动作 | 仅显式写剪贴板，不粘贴、不敲回车、不启动 MCP，不装卸/启停扩展。`.env`、`auth.json`、`.credentials.yaml`、会话及密钥库不在输入清单。 | 可在没有宿主进程、没有网络的环境走通流程，受监控的源目录无写入。 |

诊断仅保存阶段、耗时、条数、原因码和范围别名。用户主动打开来源位置时，由详情页展示本地位置文本和键/行号。Markdown 渲染不自动访问其链接。应用清理仅作用于自有数据。关于日后 AI 请求的可预览字段和退出机制见[第 21 章](#ch21)。[Tauri 能力模型][t-cap]

<a id="ch23"></a>

## 23. MVP 功能边界

| Phase 1 交付 | 交付界限 |
| --- | --- |
| 本机只读目录 | 三工具 × 五类型均有显式适配处理、正/反例和覆盖报告。扫描当前用户全局入口和指定项目。每个可静态识别的组合至少交付一种可复现正例。 |
| 离线查询 | 手动扫描、局部诊断、来源与范围识别、规则分类、中英文关键词与过滤、两级指南，支持新旧索引切换。 |
| 桌面入口 | 动态桌宠、极简悬浮球、托盘、快捷面板、独立详情、位置与形态记忆、键盘导航。 |
| 复制 | 用户显式复制有依据的调用文本或清楚标注的提示词。无依据时返回可理解的原因。 |
| 本应用写入 | 自有索引、设置、最小诊断和系统剪贴板。源配置、安装状态和宿主进程由用户及宿主管理。 |

**不进入 MVP 的操作。** 自动装卸/启停扩展、写回宿主配置、创建同步链接、连接或启动 MCP、自动执行或向终端发送命令、扫描未选择项目、读取会话或凭据、上传原始配置。收藏、历史、目录监听、全局热键、皮肤、AI、上下文推荐和跨平台发布按下章交付。

**发布口径。** 「三工具五类型」是索引和识别范围。宣称某组合可读要有可重复正例，宣称某宿主版本可用还要有 Windows 版本样本。纯运行时项目用有出处的限制说明，兼容性未决项写入矩阵。把整个宿主标为「待验证」不能代替三款适配器的交付。

<a id="ch24"></a>

## 24. 分阶段开发路线图

| 阶段 | 进入条件 | 交付物与退出条件 |
| --- | --- | --- |
| **Phase 0 · 工程与证据** | 八项设计已确认 | 独立仓库、技术栈、固定提交的复用清单、素材授权、15 格初始矩阵和合成样本。在 Windows 上跑通只读发现 + 最小桌宠各一个实验。输出可移植部分与替换部分。 |
| **Phase 1 · MVP** | 模型/授权根/适配器契约冻结 | 三宿主五类型、扫描、分类搜索、中文模板与两级指南、双形态、复制、安装包。通过第 26 章阻断项，公开静态覆盖范围及目标版本。 |
| **Phase 2 · 桌面效率** | MVP 验收及索引迁移回归通过 | 收藏、自定义标签、最近查看/复制、频率统计、全局快捷键、文件变化监听和可授权皮肤。热键冲突有降级，撤销根后收藏和历史同步清理。统计仅表示本应用内查看/复制次数。 |
| **Phase 3 · AI 增强** | 字段清理和离线回退可测 | 可选 API 中文说明、分类增强、语义搜索、自然语言查询、任务/扩展组合推荐与示例生成。可预览出站字段，可关闭。在人工标注集上对照本地基线。 |
| **Phase 4 · 上下文感知** | 推荐质量和授权机制可评估 | 按用户选择识别当前 AI 工具、工作区、语言和任务场景，提供可关闭的主动推荐和桌宠状态联动。误判可纠正，未授权时可手选工具。 |
| **Phase 5 · 生态与安全** | 核心适配器格式稳定 | 声明式自定义适配器、扩展静态风险提示、版本检测、知识库可脱敏导入导出、macOS/Linux 适配。可选装卸或写配置能力须另立版本设计、权限和回滚方案。 |

Phase 0 与 Phase 1 共用一套样本和验收记录。Phase 2 的桌面增强不依赖模型服务。Phase 3 可在已有库上独立开发，Phase 4 依赖推荐质量和上下文授权。跨平台部分可在其目标系统准备好后沿用适配器契约单独验收。

<a id="ch25"></a>

## 25. 详细开发任务拆分

这是排期用的初始估算，单位为单人有效开发日，含实现与对应测试。宿主版本补样、Windows 环境准备及代码签名办理时间另记。以产出和通过条件决定是否进入下一步。

| 任务 | 阶段 / 负责方向 | 依赖 | 产出与完成条件 | 估算 |
| --- | --- | --- | --- | ---: |
| T01 固定来源与复用实验 | 0 / Rust、前端 | 无 | 四项目提交/许可证清单、两个独立移植实验、合规素材或自有占位帧。记录 Windows 结果。 | 2–3 |
| T02 工程和能力配置 | 0 / 桌面 | T01 | 独立 Tauri 应用、四窗权限、构建锁文件和托盘骨架。未授权命令测试被拒。 | 1–2 |
| T03 样本和契约 | 0 / 适配、测试 | T01 | 15 格基线、作用域和证据约定、每格合成样本及期望 JSON。另记需采集的 Windows 版本样本。 | 2–3 |
| T04 数据库与发布事务 | 1 / Rust | T02、T03 | v1 迁移、FTS5、来源关系、删除和恢复测试，并行读取使用最后一次完整提交。 | 2–3 |
| T05 授权根及受限读取 | 1 / Rust、Windows | T02、T03 | 根选择、撤销、路径和句柄校验、限额、取消、错误码。穿越和越权用例通过。 | 2–3 |
| T06 Codex 适配 | 1 / 适配 | T03、T05 | 五类型示例、配置层/缓存证据/旧命令门槛及 CLI 用法。 | 2–3 |
| T07 Claude Code 适配 | 1 / 适配 | T03、T05 | 五类型示例、私有/共享项目 MCP、插件安装/启用区分、命名空间与直接调用开关。 | 2–3 |
| T08 Harness 适配 | 1 / 适配 | T03、T05 | 五类型示例、profile/bundle 层、旧布局、预设、静态命令映射及动态注册降级。 | 3–5 |
| T09 扫描调度与刷新 | 1 / Rust | T04–T08 | 同步到 SQLite、批次报告、失败保留、原子提交、取消和撤销竞争回归。 | 2–3 |
| T10 分类、搜索与基础指南 | 1 / 检索 | T03、T04 | 中文词典、FTS/短词查询、模板、来源与指南缓存。合成库可端到端检索。 | 2–4 |
| T11 用法和复制 | 1 / Rust、交互 | T06–T08、T10 | 动作解析、双证据、过期检查、两类输入区、剪贴板错误回显。拒绝未知调用。 | 2–3 |
| T12 桌宠、面板及详情 | 1 / 前端、桌面 | T02、T10 | 双形态、托盘、键盘交互、四窗联动。接已冻结的 IPC 样例可联调。 | 3–5 |
| T13 集成与 Windows 回归 | 1 / 测试 | T09、T11、T12 | 用目标宿主的合法测试配置逐格核验。完成第 26 章验收、性能和阻断项记录。 | 3–5 |
| T14 打包与首发 | 1 / 发布 | T13 | 安装/升级/卸载冒烟、校验和、来源清单和已知限制。发布门槛见第 27 章。 | 1–2 |

T06/T07/T08 可按宿主独立推进。T10 与界面样例联调可早于完整扫描器。针对单项未识别的布局，提交最小脱敏样本、上游版本、期望记录与当前诊断。不以放宽扫描根或加入命令执行作为修复手段。

**后续任务包。**

| 任务 | 依赖 | 完成定义 |
| --- | --- | --- |
| T15 个人目录和桌面快捷操作 | T14 | 收藏、标签、可清除历史、热键冲突处理、许可皮肤和监听回退有交互测试。 |
| T16 可选 AI 与语义检索 | T10、T14 | 有脱敏请求预览、模拟提供方测试、超时回退、召回与推荐质量对比。 |
| T17 场景识别与主动推荐 | T16 | 自愿开启后能识别预定测试场景，支持手选纠正、关闭推荐和撤销数据。 |
| T18 适配器、审计与跨平台 | T14、版本化模型 | 新适配器通过同一只读合约。导出前预览和新平台专属安装测试通过。 |

<a id="ch26"></a>

## 26. 测试方案与验收标准

**样本与记录。** 建立 `fixtures/<tool>/<case>/`。每案含输入树、脱敏来源说明、宿主版本/发行形态、期望条目/动作/诊断。合成样本证明解析逻辑，Windows 实机样本证明指定版本的布局。分两栏记录。任何涉及线上账户、报告或私有配置的案例都以本地构造等价样本代替。人工对照可在测试机使用宿主自带界面确认配置可见，不通过 ToolSentinel 启动或调用扩展。

| 验收项 | 方法 | 发布通过条件 |
| --- | --- | --- |
| A01 三工具五类型 | 每个工具 × 类型至少一组可静态识别的正例、一组缺失/不支持/损坏的反例。全局和指定项目各覆盖，只有全局格式的单元用项目负例。 | 15/15 单元输出符合预期。每款工具至少一套标明具体版本的 Windows 只读样本。文档样例、旧版识别和运行时限制单列。不可判定不能报 0。 |
| A02 只读、离线和最小数据 | 扫描前后比对源树清单、哈希、mtime、链接目标。测试账号对源根仅有读权。监视源写入、进程和网络，植入合成密钥。 | 源写入 0、宿主/扩展/终端子进程启动 0、应用请求外部服务 0、敏感值泄露 0。WebView2 自身的渲染进程单独记录。 |
| A03 重扫和故障恢复 | 同配置连扫 3 次，让旧的全量扫描晚于新的单根刷新完成。删除一项并损坏另一个来源，模拟取消、进程中断、磁盘已满和撤销。 | 新结果不会被旧任务覆盖。完整来源正确增删且无重复，失败来源保留旧快照和过期标记。撤销后在途任务与已开窗口均取不到被撤销内容。 |
| A04 搜索与分类 | 50 条人工标注条目、30 个中英任务查询。含「取证」、单字、部分名称、带引号文本与多源同名。检查过滤交集。 | 人工标注主类命中 ≥ 85%。有相关项的 30 个基准查询中 ≥ 27 个在前 3 项含相关条目。无结果案例另测，范围泄漏 0。耗时达第 05 章目标。 |
| A05 指南与复制 | 分别验证 Codex CLI Skill、Claude 插件 Skill、仅模型可调用 Skill、未启用插件、MCP、未知语法和被修改的预览。 | 所有可直接复制动作均有宿主、界面和证据，粘贴到测试文本框逐字相等。错误/过期动作不写剪贴板，不向任何工具输入。 |
| A06 Windows 桌面 | Windows 10 和 11 x64 各至少一台物理机或 VM，记录 build。测试混合 DPI 双屏（至少一组真实双屏）、负坐标、任务栏边缘、托盘找回、减少动画、键盘和中文输入法。 | 桌宠及球都能到达详情并复制，切换与重启不丢模式。拔屏后窗口可见。输入法选字不误开详情，后台动画不抢焦点。 |
| A07 格式、路径和权限 | BOM/CRLF、中文/空格路径、非法 JSON/TOML/YAML、超大文件、链接环、junction 越界、恶意文档以及无权限 IPC。 | 不崩溃、不逃逸、不加载远程资源。诊断可定位并可重试。已扫描正常来源仍可查询。 |
| A08 安装、存储与迁移 | 新用户、已有索引升级、离线 WebView2 方案、卸载后重装，核对迁移中断恢复及 FTS 同步。 | 原扩展和三个宿主可继续独立使用。源目录无改动，无密钥写入应用文件。旧版本数据可恢复，残留备份受撤销策略约束。 |

**贯穿案例。** 在同一测试项目中放入带中英描述的 `ctf-forensics`，令 Codex 与 DSH 共读，再放一项同名 Claude 用户 Skill 并设 `user-invocable: false`。从悬浮球搜索「取证」，选择 Codex CLI 卡片，打开详情、复制并粘贴到空文本框，应得到 `$ctf-forensics`。切换 Claude 条目后无直接斜杠命令。撤销项目后项目卡片与搜索索引消失，独立的 Claude 用户条目保留。该案例同时检验宿主隔离、范围撤销、两级指南和复制。

单元层覆盖解析、分类、路径和动作规则。集成层用临时根、真实 SQLite 和可替换剪贴板。端到端层使用打包后的桌面应用验证窗口和操作系统行为。发布报告记录版本组合、数据集摘要、通过/失败/待验证、复现输入和负责人。A01–A08 中的首版通过条件及第 05 章量化门槛存在失败时，修复后重跑受影响项。

**文档交付校验。** 已对照原对话检查 30 个章节的标题和顺序，检查目录锚点并解析两个 JSON 示例。第 18 章的建表脚本已在 SQLite 3.37.2 内存库执行，验证了 FTS5 trigram 检索、两字中文回退、删除来源时的级联清理及事务回滚。上表中的宿主实机兼容性和性能指标仍待开发阶段验证。

<a id="ch27"></a>

## 27. 打包与发布方案

首发建议 Windows x64、Tauri 2 的 NSIS 安装包，优先当前用户安装。开发机需要 Rust MSVC 工具链、Microsoft C++ Build Tools、WebView2 和前端构建工具。安装机只需应用和兼容的 WebView2 运行时。离线安装场景选带 WebView2 离线安装资源的包，或在验收镜像预装运行时。在文件名和发布说明中写清区别。[Tauri Windows 前置条件][t-pre] · [Windows 安装包][t-win]

1. 锁定应用版本、依赖、上游复用提交与素材清单，在干净 Windows 构建机运行静态检查、前后端构建、数据库迁移及测试。
2. 生成安装包、SHA-256 校验和、第三方声明和兼容矩阵。公开分发时使用维护者的代码签名流程，内部未签名验收包明确标注状态。凭据由发布环境管理。
3. 在 Windows 10/11 新用户环境验证安装、无扩展首次启动、离线检索、升级、模式恢复、撤销根和卸载。默认采用手动下载安装新版，MVP 无后台更新网络请求。
4. 若迁移失败，保留原应用数据和上一版本恢复路径。卸载时明确说明是否保留 ToolSentinel 个人设置。任何清理只针对应用自有路径。发布说明逐项记录已测宿主版本与已知限制。

<a id="ch28"></a>

## 28. 开源协议与第三方依赖

四个参考仓库的以下固定版本根许可证均为 MIT。分发含上游代码或其实质部分的副本时保留原版权及许可文本。新项目许可证由维护者发布前确定。引用代码和分发素材分别留档。

| 固定来源 | 根许可证中的版权署名 | 本项目标注 |
| --- | --- | --- |
| Skills Manager `8bce085` | Tianliang Zhang，2026 | 被移植的 Rust 文件及修改说明纳入 `THIRD_PARTY_NOTICES.md`。[许可证][l-sm] |
| Agent Pet `de49036` | Agent Pet Contributors，2025 | 显示组件与自有美术分别登记。上游将内置精灵和图标列为开发演示素材，要求发布前核对再分发资格。首版随包提供自有或明确可分发的宠物。[许可证][l-pet] · [素材说明][r-assets] |
| CC Switch `721ca8e` | Jason Young，2025 | 用于源码对照。在任务演变为代码移植前登记文件、版本、署名与测试。[许可证][l-cc] |
| Agent Desk `a262f76` | Waruna de Silva，2026 | 参考数据抽象。若复制实质片段，随包保留相应声明。[许可证][l-desk] |

维护 `docs/upstream.md` 记录仓库、完整提交号、文件、复用方式和复核日期。Rust 和前端依赖从锁文件生成第三方依赖清单，人工复查原生组件、图标、字体和精灵素材的再分发条件。来源不清的素材换成自有资源，样本不得带真实用户内容或秘密。

<a id="ch29"></a>

## 29. 潜在风险及解决方案

| 风险 / 当前证据缺口 | 负责人和验证动作 | 验证前的产品行为 |
| --- | --- | --- |
| 上游代码能否直接移植。MIT 代码中的非代码素材可否分发 | T01 在独立工程编译候选模块，检查依赖、权限和素材来源。 | 只移植经过验证的逻辑，界面用自有精灵。 |
| Codex CLI、桌面及 IDE 的触发语法、旧 prompts 和非默认家目录存在版本差异 | T06/T13 按界面和版本采样，分别查命名、信任层、启用记录、插件缓存和遗留入口。 | 标出「CLI」「旧版」「待验证」。无依据的直接动作不可复制。 |
| Claude 安装记录、就地插件和项目私有范围不一致 | T07/T13 对照 `installPath`、配置范围和物理存在性，用本地目录市场与缓存副本各做一例。 | 显示已声明、已安装和停用证据。外部路径按授权处理。 |
| DSH 预览版布局迭代，动态注册不可静态枚举 | T08 保存 profile、bundle 和目标包版本。做一份旧设置样本。对命令映射核查插件注册源码。 | 按 profile 标出「部分可见」。静态证据不足时不宣称完整或在线。 |
| 路径重定向、同名插件、两版缓存、WSL/远程根 | T05/T13 复测系统选择器、中文路径、junction、混合 DPI。WSL/远程另建样本。 | 仅索引已授权且可解析的本机范围，保留各来源和版本线索。 |
| 索引失真、过期动作或 SQL 迁移损坏 | T04/T09/T13 注入崩溃、写满和撤销竞争，核对条目/FTS/指南及数据库恢复。 | 读上一份成功快照，过期动作停用，可手动刷新。 |
| 桌宠长期驻留占用资源或遮挡输入 | T12/T13 测试缩放与后台 CPU、面板焦点、托盘找回。 | 支持球形态、减少动画和托盘隐藏。 |
| AI 错配、错误调用或泄露项目内容 | T16 用脱敏样本检查字段、ID、空推荐和离线回退。 | 默认本地，可关闭 AI。命令必须经独立的本地证据链。 |

每个「待验证」项需登记工具/版本、Windows build、复现所需最小输入、上游出处、预期/实际结果、最后复核日。状态只在拿到对应证据后改成「已验证」或「该版本无此静态入口」。文档核验日期不能替代实测日期。

<a id="ch30"></a>

## 30. AI 编程 Agent 开发约束

交给 Codex 或 Claude Code 的实现任务以第 25 章的任务编号和依赖为单位。开工前读当前阶段、相关数据模型和验收项。遇到可从公开文档验证的格式，先核验版本并加脱敏样本。需要改变已确认范围、外发数据或改变写入边界时，先由维护者决定。

实现者在提交说明中回答下列问题。

1. 涉及哪个宿主、哪种扩展、哪种作用域和哪个用户入口？引入的源代码或格式依据能否追溯到具体提交或官方页面？
2. 无宿主进程、无网络、来源只读时能否运行？这次改动会读取哪些文件，写入哪些应用数据，是否产生子进程或外部请求？
3. 同名、重复扫描、损坏配置、取消、目录撤销或版本未知时，索引与界面如何表现？不能静态确认时是否给出准确状态？
4. 调用文本的证据、目标界面和测试在哪里？不要从扩展名推导通用命令，不把文档正文当作待执行指令，不让模型生成可直接执行的动作。
5. 输出变更摘要、样本/测试结果及未验证组合。声明完成某阶段前，对照第 26 章逐项核验。不得把测试目标写成已有成绩。

**首个可分配任务是 T01。** 在隔离的测试工程中验证上游扫描器读取一个 Skill、上游桌宠组件在独立窗口展示。随后按 T03 固定样本和契约，用同一条记录贯穿分类、搜索、来源、指南和复制，再扩展到全部矩阵。

[r-sm]: https://github.com/xingkongliang/skills-manager/blob/8bce085df8c209923a1dd79dc5777d5ca8a1cf5d/src-tauri/src/core/scanner.rs
[r-smp]: https://github.com/xingkongliang/skills-manager/blob/8bce085df8c209923a1dd79dc5777d5ca8a1cf5d/src-tauri/src/core/project_scanner.rs
[r-pet]: https://github.com/xiangking/agent-pet/blob/de49036a61090ffeaf7c1b3a1720653ad67f61ef/src/PetWindow.jsx
[r-pet-main]: https://github.com/xiangking/agent-pet/blob/de49036a61090ffeaf7c1b3a1720653ad67f61ef/src-tauri/src/main.rs
[r-assets]: https://github.com/xiangking/agent-pet/blob/de49036a61090ffeaf7c1b3a1720653ad67f61ef/ASSETS.md
[r-cc]: https://github.com/farion1231/cc-switch/blob/721ca8e08c5233f41e9a79cc367d581ac1ec4bcd/src-tauri/src/mcp/codex.rs
[r-ccc]: https://github.com/farion1231/cc-switch/blob/721ca8e08c5233f41e9a79cc367d581ac1ec4bcd/src-tauri/src/mcp/claude.rs
[r-desk]: https://github.com/warunacds/agentdesk/blob/a262f765c4e2e6d257fd26790a8ef695a877c135/internal/skills/types.go
[r-desk-scan]: https://github.com/warunacds/agentdesk/blob/a262f765c4e2e6d257fd26790a8ef695a877c135/internal/skills/scanner.go
[l-sm]: https://github.com/xingkongliang/skills-manager/blob/8bce085df8c209923a1dd79dc5777d5ca8a1cf5d/LICENSE
[l-pet]: https://github.com/xiangking/agent-pet/blob/de49036a61090ffeaf7c1b3a1720653ad67f61ef/LICENSE
[l-cc]: https://github.com/farion1231/cc-switch/blob/721ca8e08c5233f41e9a79cc367d581ac1ec4bcd/LICENSE
[l-desk]: https://github.com/warunacds/agentdesk/blob/a262f765c4e2e6d257fd26790a8ef695a877c135/LICENSE
[o-skills]: https://learn.chatgpt.com/docs/build-skills
[o-install]: https://github.com/openai/codex/blob/main/codex-rs/skills/src/assets/samples/skill-installer/SKILL.md
[o-agents]: https://learn.chatgpt.com/docs/agent-configuration/subagents
[o-config]: https://learn.chatgpt.com/docs/config-file/config-basic
[o-env]: https://learn.chatgpt.com/docs/config-file/environment-variables
[o-mcp]: https://learn.chatgpt.com/docs/extend/mcp?surface=cli
[o-plugins]: https://developers.openai.com/plugins/build/plugins
[o-prompts]: https://learn.chatgpt.com/docs/custom-prompts
[c-dir]: https://code.claude.com/docs/en/claude-directory
[c-skills]: https://code.claude.com/docs/en/skills
[c-mcp]: https://code.claude.com/docs/en/mcp
[c-agents]: https://code.claude.com/docs/en/sub-agents
[c-plugin]: https://code.claude.com/docs/en/plugins/manifest-reference
[c-loading]: https://code.claude.com/docs/en/plugins/loading
[c-install]: https://code.claude.com/docs/en/plugins/install
[d-repo]: https://github.com/deepseek-ai/deepseek-harness
[d-arch]: https://deepseek-harness.github.io/deepseek-harness/en/reference/
[d-config]: https://deepseek-harness.github.io/deepseek-harness/en/reference/config-catalog
[d-publish]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/docs/user/develop/basic/publish.md
[d-skills]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/docs/subsystems/skills.md
[d-preset]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/packages/preset/agent-preset/README.md
[d-commands]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/docs/subsystems/commands.md
[d-compact]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/packages/compaction/command-compact/src/index.ts
[d-mcp-client]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/packages/mcp/mcp-client/README.md
[d-manager]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/packages/mcp/mcp-manager/README.md
[d-settings]: https://github.com/deepseek-ai/deepseek-harness/blob/4b399c39a6d1479cd84ca591b4d7c88e24d38a96/packages/settings/settings/README.md
[t-pre]: https://v2.tauri.app/start/prerequisites/
[t-cap]: https://v2.tauri.app/security/capabilities/
[t-ipc]: https://v2.tauri.app/develop/calling-rust/
[t-fts]: https://www.sqlite.org/fts5.html#the_trigram_tokenizer
[t-clip]: https://v2.tauri.app/plugin/clipboard/
[t-win]: https://v2.tauri.app/distribute/windows-installer/
