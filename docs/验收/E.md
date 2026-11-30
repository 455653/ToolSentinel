# E 关 · 环境验收报告

- **关卡与修订号**：E · 修订 r1
- **状态**：已人工放行
- **前置关卡**：无（第一关，无前置开发关卡）
- **检查日期**：2026-11-25
- **工作目录**：`D:\RunTime\ToolSentinel`（当前不是 Git 仓库）

## 结论摘要

本机环境已具备 Rust x64 MSVC 工具链、Microsoft C++ Build Tools、Windows SDK 与 WebView2 运行时。临时 Cargo 探针（无第三方依赖）离线编译、链接并运行成功，两次 Cargo 命令退出码均为 0，程序实际标准输出为 `Hello, world!`，链接产物为 `PE32+ ... x86-64`。

与手册盘点（2026-11-25 早先记录）的差异：**手册盘点时未找到 Rust/Cargo/rustup，本次实测已找到**。按约定，本次新查值优先于手册盘点。当前无需补装任何组件。

本关只做环境验收，未创建任何产品代码。**探针成功仅证明编译器与链接器协同工作，不代表 Tauri 应用已运行**（WebView2 真实窗口渲染留待 0 关验证）。

---

## 1. 环境版本表（本次实测值）

| 项目 | 实测值 | 证据 / 命令 |
| --- | --- | --- |
| Windows 架构 | x86_64 | `uname -m` → `x86_64` |
| Windows 版本/build | build `26200.8524`，DisplayVersion `25H2` | 注册表 `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion`：CurrentBuild=`26200`、UBR=`8524`、DisplayVersion=`25H2`、EditionID=`CoreCountrySpecific` |
| Windows 显示名 | `Windows 10 Home China`（注册表显示名） | 同上；`cargo -vV` 报 `os: Windows 10.0.26200 (Windows 11 CoreCountrySpecific) [64-bit]`。build 26200 按微软口径归入 Windows 11 25H2，与手册一致 |
| Git | `2.50.1.windows.1` | `git --version` |
| Node.js | `v24.12.0` | `node --version` |
| npm | `11.6.2` | `npm --version` |
| npm.cmd | `11.6.2` | `cmd /c "npm.cmd --version"` |
| Visual Studio | VS 2022 Community，版本 `17.8.1`（完整 build `17.8.34316.72`） | `vswhere -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath` → `C:\Program Files\Microsoft Visual Studio\2022\Community`；`catalog_productDisplayVersion` → `17.8.1` |
| MSVC 工具集 | `14.38.33130` | `VC\Tools\MSVC\14.38.33130` 存在 |
| Windows SDK | `10.0.22621.0` | 注册表 `ProductVersion=10.0.22621`；`Windows Kits\10\Include\10.0.22621.0` 与 `Lib\10.0.22621.0` 存在 |
| WebView2 Runtime | `158.0.4370.33`（非空、非 0.0.0.0） | 注册表 `HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}` 的 `pv`，name=`Microsoft Edge WebView2 Runtime` |
| rustup | `1.29.3 (edbc831ce 2026-11-02)` | `rustup --version` |
| rustc | `1.100.0 (0ef1bc386 2026-11-09)`，host `x86_64-pc-windows-msvc` | `rustc -vV` |
| Cargo | `1.100.0 (3acc79c0c 2026-11-05)`，host `x86_64-pc-windows-msvc` | `cargo -vV` |
| rustup 工具链 | `stable-x86_64-pc-windows-msvc (active, default)` | `rustup toolchain list` |
| 已安装目标 | `x86_64-pc-windows-msvc` | `rustup target list --installed --toolchain stable-x86_64-pc-windows-msvc` |

**host 结论**：`rustc -vV` 与 `cargo -vV` 的 `host` 均为 `x86_64-pc-windows-msvc`，且该目标已在 rustup 中安装，满足手册第二节要求。

## 2. 关键组件文件存在性核实

| 文件 | 路径 | 存在 |
| --- | --- | --- |
| `cl.exe` | `C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC\14.38.33130\bin\Hostx64\x64\cl.exe` | 是 |
| `link.exe` | `C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC\14.38.33130\bin\Hostx64\x64\link.exe` | 是 |
| `kernel32.lib` | `C:\Program Files (x86)\Windows Kits\10\Lib\10.0.22621.0\um\x64\kernel32.lib` | 是 |
| `rc.exe` | `C:\Program Files (x86)\Windows Kits\10\bin\10.0.22621.0\x64\rc.exe` | 是 |

---

## 3. 临时 Cargo 探针（无第三方依赖，离线编译/链接/运行）

### 3.1 探针创建命令（实际执行）

手册第二节原始为 PowerShell；本机开发 AI 终端为 bash，命令等价改写如下（探针目录名唯一化后由 `cargo new` 自行创建）。

```bash
PROBE_DIR="$(mktemp -d -t toolsentinel-probe-XXXXXX 2>/dev/null)"; rmdir "$PROBE_DIR"
cargo +stable-x86_64-pc-windows-msvc new --bin --name toolsentinel_probe --vcs none "$PROBE_DIR"
```

### 3.2 命令一：`cargo new` 结果

- **退出码**：`0`
- **标准输出/错误**：
  ```
      Creating binary (application) `toolsentinel_probe` package
  note: see more `Cargo.toml` keys and their definitions at https://doc.rust-lang.org/cargo/reference/manifest.html
  ```
- **生成的 `Cargo.toml`**（证明无第三方依赖）：
  ```toml
  [package]
  name = "toolsentinel_probe"
  version = "0.1.0"
  edition = "2024"

  [dependencies]
  ```
  `[dependencies]` 为空，无第三方依赖。
- **生成的 `src/main.rs`**：
  ```rust
  fn main() {
      println!("Hello, world!");
  }
  ```

### 3.3 命令二：`cargo run --offline` 结果

```bash
cargo +stable-x86_64-pc-windows-msvc run --offline --manifest-path "$PROBE_DIR/Cargo.toml" --target x86_64-pc-windows-msvc
```

- **退出码**：`0`
- **实际标准输出（程序 stdout）**：
  ```
  Hello, world!
  ```
- **标准错误（构建日志，节选）**：
  ```
     Compiling toolsentinel_probe v0.1.0 (C:\Users\莫国烽\AppData\Local\Temp\toolsentinel-probe-41r20b)
      Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.79s
       Running `C:\Users\莫国烽\AppData\Local\Temp\toolsentinel-probe-41r20b\target\x86_64-pc-windows-msvc\debug\toolsentinel_probe.exe`
  ```

### 3.4 链接产物

- 路径：`C:\Users\莫国烽\AppData\Local\Temp\toolsentinel-probe-41r20b\target\x86_64-pc-windows-msvc\debug\toolsentinel_probe.exe`
- `file` 结果：`PE32+ executable for MS Windows 6.00 (console), x86-64, 5 sections`

### 3.5 探针结论

`cargo new` 与 `cargo run --offline` 两次命令退出码均为 0，程序实际标准输出为 `Hello, world!`，产出 x86-64 PE 可执行文件。证明本机 Rust MSVC 编译器与链接器（`cl.exe`/`link.exe`/`kernel32.lib`）在离线、无第三方依赖条件下协同工作。

> 注意：这仅证明编译与链接链路可用，**不等于 Tauri 应用已运行**。WebView2 真实窗口渲染、Tauri 工程建立与两个复用实验均属 0 关范围，尚未验证。

---

## 4. 与手册盘点的差异

- 手册「本机盘点」（2026-11-25）记录：Rust / Cargo / rustup **未找到**，标为「当前应补的主要工具链」。
- 本次实测：rustup `1.29.3`、rustc/cargo `1.100.0` 均已就位，host `x86_64-pc-windows-msvc`，目标已安装，探针通过。
- 结论：手册盘点时的缺项已补齐。按约定本次新查值优先，当前**无需补装任何组件**。

## 5. 仍需人工处理的缺项

- **无缺项。** 所有必查组件均已找到并核实，探针两次退出码 0、输出 `Hello, world!`。
- 无需用户在本关补装 MSVC / SDK / WebView2 / Rust。

## 6. 尚未验证的项目（本关不验证，如实记录）

| 项目 | 状态 | 验证时机 |
| --- | --- | --- |
| Tauri 应用实际运行 / WebView2 真实窗口渲染 | 未验证 | 0 关 |
| 上游模块复用实验（scanner / 桌宠） | 未验证 | 0 关 |
| 三宿主（Codex / Claude Code / DeepSeek Harness）五类型适配 | 未验证 | 1B–1D |
| 产品代码、数据库、桌面窗口、安装包 | 未开始 | 0 关起 |
| 项目 Git 仓库初始化 | 未做（当前目录非 Git 仓库） | 0 关 |

---

## 7. 需要你亲自操作的步骤（手测）

1. 打开本机 PowerShell，逐行运行手册第二节第 1 步的复核命令，确认 `Test-Path` 为 `True`、`git/node/npm.cmd` 有版本输出，`Get-Command rustup,rustc,cargo` 能看到路径。
2. 若你想独立复核，在 PowerShell 重跑手册第二节第 3 步的探针（两段），确认两次退出码均为 0 且看到 `Hello, world!`。你也可以直接采信本报告第 3 节 AI 已跑通的结果——报告已标注结果由谁取得。
3. 打开本报告核对：MSVC host 为 `x86_64-pc-windows-msvc`、x64 SDK `10.0.22621.0`、WebView2 `pv` 非零且非 `0.0.0.0`。
4. 确认项目根目录当前只有两份 Markdown 与 `docs/` 下的本验收记录，无任何产品代码；后续关卡仍未放行。

---

## 8. 我的放行原话

- **放行时间**：2026-11-25
- **适用报告修订号**：E-r1
- **放行原话**：`我已按清单亲自检查。E 本阶段验收通过，对应报告 E-r1、构建或样本标识 rustc 1.100.0 / x86_64-pc-windows-msvc / Win11 build 26200.8524。请记录这次放行。现在只授权进入 0，按该关提示词执行。`
