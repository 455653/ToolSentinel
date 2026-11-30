# 上游开源项目复用与对照清单（Phase 0 · T01）

复核日期：2026-11-25  
约束原则：ToolSentinel 对宿主配置全程只读，独立维护仓库、数据库、UI 状态与发布流程。所有上游引用均锁定到完整 40 位提交哈希。

---

## 1. 固定提交与许可证总表

| 仓库 | 固定提交完整哈希 | 根许可证 | 原版权署名 | 在 ToolSentinel 中的角色 |
| --- | --- | --- | --- | --- |
| `xingkongliang/skills-manager` | `8bce085df8c209923a1dd79dc5777d5ca8a1cf5d` | MIT | Copyright (c) 2026 Tianliang Zhang | **抽取核心只读发现算法**（Experiment 1） |
| `xiangking/agent-pet` | `de49036a61090ffeaf7c1b3a1720653ad67f61ef` | MIT | Copyright (c) 2025 Agent Pet Contributors | **独立移植精灵显示组件**（Experiment 2，不含素材与监听） |
| `farion1231/cc-switch` | `721ca8e08c5233f41e9a79cc367d581ac1ec4bcd` | MIT | Copyright (c) 2025 Jason Young | **只读源码对照**（未复制代码） |
| `warunacds/agentdesk` | `a262f765c4e2e6d257fd26790a8ef695a877c135` | MIT | Copyright (c) 2026 Waruna de Silva | **只读源码对照**（未复制代码） |

---

## 2. 实验一：`xingkongliang/skills-manager@8bce085` 只读 Skill 发现抽取

### 2.1 读取的上游源文件
- `src-tauri/src/core/scanner.rs`
- `src-tauri/src/core/project_scanner.rs`
- `LICENSE`

### 2.2 发现的具体耦合点
1. **中心仓库与同步耦合**：`scanner.rs` 中的 `is_symlink_to_central` 调用 `super::central_repo::skills_dir()`；`project_scanner.rs` 中的 `ProjectSkillInfo` 带有 `in_center`、`sync_status`、`center_skill_id` 并主动探测 `{relative_skills_dir}-disabled`。
2. **宿主自动探测与未授权项目扫描**：`scan_local_skills_with_adapters` 依赖 `super::tool_adapters` 自动探测用户主目录；`scan_projects_in_dir` 递归扫描父目录下的未知项目（违反 ToolSentinel「只读授权根」约束）。
3. **跨工具路径去重冲突**：`scanner.rs` 的 `push_discovered` 使用 `discovered.iter().any(|d| d.found_path == path_str)` 丢弃第二个工具对共享目录（如 `~/.agents/skills`）的记录。这与 ToolSentinel 第 10/12 章「同一物理文件在 Codex 与 DSH 各自保留独立记录与调用动作」的要求冲突。
4. **内部模块与重依赖耦合**：依赖 `super::skill_metadata`、`super::content_hash`、`super::skill_store::DiscoveredSkillRecord`、`uuid`、`chrono`、`anyhow`。

### 2.3 最小替换实现与保留行为
落地路径：`src-tauri/src/experiments/skill_scanner.rs`

| 维度 | 保留的上游行为 | 最小替换实现 |
| --- | --- | --- |
| 遍历与防环 | 递归/平铺遍历、`canonicalize` + `HashSet` 防符号链接环、跳过 `.git`/`node_modules`/`.hub`/隐藏目录及嵌套 `skills/` 容器目录、命中 `SKILL.md` 后叶节点停止下钻 | 保持一致，新增 `authorized_root` 规范路径前缀边界校验，越界路径计入 `skipped_out_of_bounds` 并跳过 |
| 元数据与摘要 | 识别 `SKILL.md`、读取 frontmatter `name`/`description`、计算目录/文件指纹 | 替换为无外部 YAML 解析器依赖的最小只读 frontmatter 解析器（兼容 UTF-8 BOM 与 CRLF）+ `sha2` 单文件 SHA-256 |
| 多宿主隔离 | — | 去掉跨工具路径去重；每次扫描显式接收 `(authorized_root, relative_skills_dir, tool, scope)`，同一物理文件被不同宿主扫描时各自产出独立记录 |
| 新增依赖 | — | 仅引入 `sha2 = "0.10"`（RustCrypto，MIT OR Apache-2.0），未引入 `uuid`/`chrono`/`anyhow` |

### 2.4 输入输出验证
- 集成测试：`src-tauri/tests/phase0_experiments.rs`（`experiment1_discovers_single_skill_and_preserves_file_hash_and_mtime` 与 `experiment1_decoupling_keeps_per_tool_records_and_skips_nested_and_internal_dirs`）。
- 相同输入（含 `SKILL.md`、叶下嵌套 `nested-subskill/SKILL.md`、`.git/bogus/SKILL.md`、`node_modules/pkg/SKILL.md`）下，均只发现 1 条合法记录，且原文件 SHA-256 与 mtime 在扫描前后完全一致。

---

## 3. 实验二：`xiangking/agent-pet@de49036` 桌宠显示组件独立移植

### 3.1 读取的上游源文件
- `src/PetWindow.jsx`
- `src-tauri/src/main.rs`
- `ASSETS.md`
- `LICENSE`

### 3.2 发现的具体耦合点与合规风险
1. **监听端口与宿主监控耦合**：上游 `src-tauri/src/main.rs` 直接装配 `WebSocketServer`（监听本地端口）、`CodexMonitor`（监控宿主实时会话活动）和 `focus`（窗口焦点联动），并暴露 `toggle_websocket`/`toggle_codex_monitor` 命令。
2. **硬编码图集常量与非类型化 Props**：`src/PetWindow.jsx` 依赖 `./constants`（硬编码 Codex 宠物协议 `1536×1872`、`8×9` 网格、`192×208` 帧尺寸）及 `bubble.source`、`t('noLoaded')` 等上游上下文。
3. **内置素材再分发限制**：上游 `ASSETS.md` 明确声明 `pets/claude/` 为开发演示素材，发布前必须核对品牌与再分发许可。

### 3.3 最小替换实现与保留行为
落地路径：`src/windows/Pet.tsx`、`src/assets/sentinel-pet-spritesheet.svg`、`src-tauri/src/lib.rs`

| 维度 | 保留的上游行为 | 最小替换实现 |
| --- | --- | --- |
| 精灵图渲染 | CSS `backgroundImage` + `backgroundPosition` + `backgroundSize` 按帧切换、状态气泡、缺图回退文案 | 迁移为严格 TypeScript 组件 `PetSpriteView` + 纯函数 `getBackgroundPosition`，使用本项目原创 SVG 精灵表（`512×256`，`4×2` 网格，`128×128` 帧，零第三方美术版权风险） |
| 拖动与点击分离 | 原生窗口拖动 + 点击响应 | 引入 5px 拖动阈值 `isDragGesture`，拖动调用 `getCurrentWindow().startDragging()`，轻点调用受限命令 `open_panel`；配合系统托盘菜单「找回桌宠」复位至 `(80, 80)` |
| 状态源与网络 | — | **完全移除** WebSocket 服务、宿主监控和焦点劫持；动画仅消费本地 UI 状态，并尊重 `prefers-reduced-motion` |

---

## 4. 只读源码对照：`cc-switch@721ca8e` 与 `agentdesk@a262f76`

### 4.1 `farion1231/cc-switch@721ca8e08c5233f41e9a79cc367d581ac1ec4bcd`
- **核对文件**：`src-tauri/src/mcp/codex.rs`、`src-tauri/src/mcp/claude.rs`
- **有价值的输入格式线索**：
  - Codex `[mcp_servers.*]` 没有强制 `type` 字段，显式 `type` 缺失时按 `url` 存在与否区分 `http` 与 `stdio`；同时存在 `http_headers`（现行）与 `headers`（旧格式）。
  - Claude `~/.claude.json` 顶层存在 `mcpServers` 字典。
- **不直接复用的原因**：
  - 上游模块同时包含写回与删除逻辑（`sync_single_server_to_claude`、`remove_server_from_claude`）以及 `MultiAppConfig` 全局导入服务。
  - 上游会完整提取 `command`/`args`/`env`/`http_headers` 写入应用数据库，而 ToolSentinel 严格禁止将凭据、环境变量值与启动参数落库或作为可复制动作。
- **ToolSentinel 取舍**：仅作为 1B/1C 阶段只读字段投影的格式参考，不引入任何代码。

### 4.2 `warunacds/agentdesk@a262f765c4e2e6d257fd26790a8ef695a877c135`
- **核对文件**：`internal/skills/types.go`、`internal/skills/scanner.go`
- **有价值的多类型抽象线索**：
  - 采用显式已知子目录列表（`.claude/skills`、`.claude/agents`、`.claude/commands`、`.codex/agents` 等）和显式配置文件列表，避免全盘盲扫。
  - 在 `types.go` 中以 `ToolType` + `Category` + `Frontmatter` 组织多工具多类型数据模型，跳过 `README.md` 与 `.git`/`node_modules` 等目录。
- **不直接复用的原因**：
  - 语言为 Go，且 `deduplicateByRealPath` 会把跨工具软链接/共享文件合并为单一记录，不符合 ToolSentinel「按工具独立保留调用规则与作用域」的模型。
  - 缺少 Windows 授权根边界校验与 DSH profile/bundle 分层模型。
- **ToolSentinel 取舍**：参考其显式白名单目录枚举思路，由 Rust 在 1A–1D 独立实现。
