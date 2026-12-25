# Inkant（墨咒）性能实测与全网开源项目 15 维度深度横评报告

> **实事求是原则**：本报告中 **Inkant** 的全部性能、内存、延迟与产物体积数据均来自本机真实编译的 `--release` 产物与自动化压测日志（[`scripts/bench/latest_results.json`](./scripts/bench/latest_results.json) 与基线 [`scripts/bench/baseline_results.json`](./scripts/bench/baseline_results.json)），严禁估算或编造；竞品数据基于各项目公开源码架构、官方文档与 Release 构建产物规格标注，并明确区分**本机实测项**与**公开架构对比项**。

---

## 一、实测环境与一键复现命令

- **测试机器**：`Linux 6.18.65 x86_64 (glibc 2.39)`，4 vCPU，`rustc 1.100.0`，`Node.js v22.23.5`，`pnpm 12.21.0`
- **编译配置**：`[profile.release]` 启用 `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`
- **一键复现全套基准**：

```bash
# 1. 运行全量编译、500/2000/5000 篇检索与模板压测、CLI/MCP 真实进程冷启动与 RSS、400 并发 WAL 压测
./scripts/bench/run_all.sh

# 2. 单独复现 Spike A（2,000 篇 / 247 万字中英混合检索 + Blake3 防循环 + UTF-16 高亮）
cargo test -p inkant-search --release --test spike_a_bench -- --nocapture

# 3. 单独复现 Spike B（官方 rmcp stdio/HTTP 端到端 + 400 事务 SQLite WAL 并发零 BUSY）
cargo test -p inkant-mcp --release --test spike_b_mcp_wal -- --nocapture
```

---

## 二、Inkant 硬核实测数据（含红蓝蜂群三轮优化前后对比）

### 2.1 编译产物与安装包等价体积实测

| 产物指标 | 优化前基线 (`baseline`) | 三轮红蓝优化后 (`latest`) | 降幅 / 验收结论 |
| --- | ---: | ---: | --- |
| `inkant-desktop` 未压缩 Release 二进制 (含前端 `dist/`) | `21.05 MB` | **`12.43 MB`** | **-41.0%**（剥离 `inkant-mcp`/`scraper`/`chrono` + `panic="abort"` + fat LTO） |
| `inkant-desktop` **gzip -9** 压缩体积 | — | **`6.39 MB`** | 远低于 `<10 MB` 红线 |
| `inkant-desktop` **xz (LZMA / NSIS 等价安装包体积)** | — | **`5.24 MB`** | **较 `<10 MB` 目标富余 47.6%**（Electron 系同类普遍 85–180 MB） |
| `inkant` CLI 单二进制（未压缩 / gzip / xz） | `15.30 MB` / — / — | **`12.73 MB` / `6.80 MB` / `5.54 MB`** | **-16.8%**（内置完整 `jieba-rs` + `tiktoken-rs` + `rmcp` Server） |
| 前端 `apps/desktop/dist/` 总计 | `841.11 KB` | **`907.09 KB`** | Spotlight 首屏入口 JS 仅 **`91.52 KB` gzip**（Studio + CodeMirror 6 懒加载分包） |

> 注：未捆绑 ONNX Runtime（节省 80–150 MB 体积与数百 MB 内存），Windows 端通过 Tauri v2 复用系统自带 WebView2 Runtime。

---

### 2.2 真实进程冷启动、MCP 协议调用延迟与常驻内存 RSS

由 [`scripts/bench/bench_mcp_stdio.py`](./scripts/bench/bench_mcp_stdio.py) 通过真实 OS `stdin/stdout` 管道与 `/proc/<pid>/status` (`VmHWM`) 实测：

| 指标 | 优化前基线 | 三轮优化后实测 | 提升倍数 / 状态 |
| --- | ---: | ---: | --- |
| CLI `inkant doctor` 冷启动 P50 / P95（20 次） | `4.814 ms` / `5.425 ms` | **`4.668 ms` / `6.274 ms`** | 毫秒级瞬启 |
| CLI 进程峰值内存 Peak RSS | `10.38 MB` | **`10.38 MB`** | 极低内存 |
| MCP `inkant mcp --stdio` 冷启动至 `initialize` 就绪 | `5.011 ms` | **`6.145 ms`** | 含后台 SQLite WAL 启动增量同步 |
| MCP `prompts/list` 往返耗时 | `0.875 ms` | **`0.436 ms`** | **2.0×** |
| MCP `prompts/get` 模板渲染往返耗时 | `33.933 ms` | **`0.268 ms`** | **126.6×**（异步写通道消除同步 WAL 阻塞） |
| MCP `tools/call (search_prompts)` P50 / P95（示例库） | `78.442 ms` / `79.863 ms` | **`0.334 ms` / `1.001 ms`** | **234.9× / 79.8×**（常驻 `McpState` + 全局 `PINYIN_DATA`） |
| **1,000 篇合成库 MCP `search_prompts("dmsc", limit=10)`** | `21.81 ms`（第 2 轮暴力扫描） | **`0.37 ms` (max `0.88 ms`)** | **59×**（红队实机压测复验 `#32`） |
| **1,000 篇合成库 MCP 多词正文 FTS5 搜索** | `20.87 ms` / 0 召回 | **`1.64–3.09 ms` / 100% 召回** | **10× + 100% BM25 命中**（`#32`） |
| MCP 常驻进程峰值内存 Peak RSS (`VmHWM`) | `9.01 MB` | **`10.12 MB`** | 含常驻只读 WAL + `jieba-rs` + `mmap` |
| Spike B 4 线程 × 100 次 SQLite WAL 并发读写 | `0 SQLITE_BUSY` | **`0 SQLITE_BUSY`（0.60s 全过）** | **100% 零锁冲突** |

---

### 2.3 中英混合文档检索、模板渲染与 Token 估算吞吐量（500 / 2,000 / 5,000 篇）

由 `target/release/inkant bench --docs <N> --json` 实测（每篇均含中英混合标题、拼音匹配词、标签与约 1,234 字正文）：

| 文档规模（总字数） | 冷建 WAL+FTS5 索引 | 热路径拼音/模糊 P50 / P95 / P99 | FTS5 全文 P50 / P95 / P99 | 模板热渲染 `render_fast` | 完整渲染（含 Token） | `tiktoken-rs` 估算吞吐 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **500 篇**（616,938 字） | `422.85 ms` | `0.156` / **`0.262`** / `0.378 ms` | `0.816` / **`1.099`** / `1.823 ms` | **`103,007 ops/s`** | **`35,118 ops/s`** | `2,718 ops/s` |
| **2,000 篇（246.8 万字）** | **`1,107.43 ms`** ✅ (`<1.5s`) | `0.515` / **`1.014`** / `1.841 ms` ✅ (`<2ms`) | `3.055` / **`4.359`** / `7.371 ms` ✅ (`<10ms`) | **`103,471 ops/s`** | **`33,853 ops/s`**（较基线 `2,177` **15.5×**） | `2,590 ops/s` |
| **5,000 篇（616.9 万字）** | `2,410.70 ms` | `1.206` / **`2.159`** / `2.276 ms` | `7.419` / `10.667` / `16.656 ms` | **`99,691 ops/s`** | **`30,801 ops/s`** | `2,408 ops/s` |

> **关键性能跃迁亮点**（对比基线 [`baseline_results.json`](./scripts/bench/baseline_results.json)）：
> - 2,000 篇热路径 P95：`1.802 ms` → **`1.014 ms`**（快 **1.78×**）；5,000 篇热路径 P95：`4.381 ms` → **`2.159 ms`**（快 **2.03×**）。
> - 2,000 篇 FTS5 P95：`5.850 ms` → **`4.359 ms`**（同时修复了 `bm25()` 4 列权重错位并新增 `prefix='2 3'` 前缀索引）。
> - 模板渲染吞吐：`2,177 ops/s` → **`33,853 ops/s`**（完整渲染 **15.5×**）/ **`103,471 ops/s`**（`render_fast` 热路径 **47.5×**）。
> - **零轮询空闲唤醒**：桌面端与 MCP 后端 `VaultWatcher` 均采用 `recv_events_blocking()` + Blake3 自写过滤器（0 循环触发，空闲 0 CPU 轮询）。

---

## 三、全网主流开源提示词项目 15 维度深度横评

> **说明**：Star 数来自 2026-12-25 公开 GitHub API 实查；Electron/Web/CLI 竞品的体积与内存为各项目公开 Release 构建特征范围，Inkant 列为本机实测或源码已验证落地特性。

| 评估维度 | **Inkant（墨咒）**<br>*(Rust + Tauri v2)* | **Fabric**<br>*(Go CLI, ~45k⭐)* | **Prompt-Optimizer**<br>*(Vue/Electron, ~44k⭐)* | **PromptHub**<br>*(Electron/Web, ~1.8k⭐)* | **PromptX**<br>*(Node/MCP, ~3.7k⭐)* | **massCode**<br>*(Electron, ~7.1k⭐)* | **Espanso**<br>*(Rust 文本扩展, ~15k⭐)* | **Prompt-Vault**<br>*(Web/插件, ~325⭐)* | **Prompt-Tools**<br>*(Python CLI, ~870⭐)* | **Obsidian + Templater**<br>*(Electron+JS, ~5.5k⭐)* |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **1. 安装包体积** | ✅ **`5.24 MB` (xz) / `6.39 MB` (gzip)** | 🟡 ~15–25 MB (仅 CLI) | ❌ ~100–160 MB (Electron) | ❌ ~90–140 MB (Electron) | 🟡 Node+npm 依赖 | ❌ ~95–150 MB (Electron) | ✅ ~8–15 MB | ✅ 浏览器扩展/Web | 🟡 Python 环境依赖 | ❌ ~120–180 MB |
| **2. 常驻内存 RSS** | ✅ **MCP `10.1 MB` / CLI `10.4 MB` + 双窗隔离释放** | ✅ 极低（非常驻） | ❌ 250–500 MB+ | ❌ 200–400 MB+ | 🟡 60–150 MB (Node) | ❌ 200–450 MB+ | ✅ 15–40 MB | 🟡 随浏览器标签页 | ✅ 极低（非常驻） | ❌ 300–800 MB+ |
| **3. 全局呼出与检索速度** | ✅ **`Alt+Space` + `1.01ms` P95 (247 万字)** | ❌ 无桌面悬浮窗 | ❌ 需切浏览器/主窗 | ❌ 需切窗口 | ❌ 无桌面呼出 | 🟡 Electron 窗口较慢 | ✅ 极快（但依赖键钩） | ❌ 仅浏览器内 | ❌ 仅终端 | 🟡 需切主窗 / 插件卡顿 |
| **4. 中文拼音/双语混合检索** | ✅ **原生 `ib-pinyin` 首字母 + `jieba-rs` FTS5 + UTF-16 高亮** | ❌ 仅目录/英文名 | ❌ 普通子串 | ❌ 普通子串 | ❌ 无拼音 | ❌ 无拼音 | ❌ 无拼音 | ❌ 无拼音 | ❌ 无 | 🟡 需折腾第三方插件 |
| **5. 跨应用无损回填 & Win+V 防污染** | ✅ **Win32 前台还焦 + 终端 `Ctrl+Shift+V` 分流 + Win+V 排除 + 零键钩防报毒** | ❌ 仅 stdout/管道 | ❌ 仅复制 | ❌ 仅复制 | ❌ 无 | ❌ 仅复制 | 🟡 全局键盘钩子（易被安全软件误报/冲突） | ❌ 仅网页 DOM 注入 | ❌ 无 | ❌ 仅复制 |
| **6. 可视化变量表单胶囊** | ✅ **单行/多行/下拉/多选/默认值/记上次 + `{{var}}` 彩色胶囊** | ❌ 仅 stdin 文本 | 🟡 简易表单 | 🟡 基础变量 | ❌ 无表单 | ❌ 无提示词变量表单 | 🟡 简易表单弹窗 | 🟡 基础占位符 | ❌ 代码参数 | 🟡 需手写 JS 弹窗 |
| **7. 动态上下文注入** | ✅ **`{{clipboard}}` / `{{file:...}}`(防穿越+防 SSTI) / `{{url.readable}}`(防 SSRF) / `{{git.diff}}` / `@include`** | 🟡 管道拼接（CLI 强，无 GUI） | ❌ 无本地上下文 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 shell 扩展（无 Git/URL 正文） | ❌ 无 | ❌ 无 | 🟡 需手写 JS 脚本 |
| **8. AI 炼丹 Diff & 多模型并发飙车** | ✅ **大白话红绿 Diff 逐条采纳 + 2~4 模型并发 TTFT/TPS/费用对比 + 一键收 Few-Shot** | ❌ 无多模型对比 | ✅ 强项（但缺桌面提词与 MCP） | 🟡 单模型测试 | ❌ 无 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 评测脚本（面向工程师） | ❌ 需装多款插件 |
| **9. 纯 Markdown 零锁定** | ✅ **100% 本地纯 `.md` + YAML Frontmatter + SQLite WAL 影子缓存** | ✅ 纯 Markdown Pattern | ❌ 浏览器/本地 DB | ❌ 数据库存储 | 🟡 JS/目录 | ❌ JSON 库 | 🟡 YAML 配置 | ❌ 数据库/云端 | ✅ 代码文件 | ✅ 纯 Markdown |
| **10. 零门槛时光机 Diff** | ✅ **内置 SQLite 增量快照（保留 100 份 + 星标永久）+ 红绿 Diff 一键回滚** | ❌ 依赖 Git | 🟡 简单版本记录 | 🟡 简单历史 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 简单版本 | ❌ 依赖 Git | 🟡 需配置插件/Git |
| **11. Agent `SKILL.md` & IDE Rules** | ✅ **Prompt / Persona / `SKILL.md` / `AGENTS.md`/`CLAUDE.md`/`.cursorrules` 统一管理与单向导出** | 🟡 Pattern 体系（非标准 `SKILL.md`） | ❌ 不支持 | ❌ 不支持 | 🟡 角色包（自研格式） | ❌ 仅代码片段 | ❌ 不支持 | ❌ 不支持 | ❌ 不支持 | ❌ 手工维护 |
| **12. 内置官方本地 MCP Server** | ✅ **官方 Rust `rmcp`（默认零端口 `stdio` + 环回 HTTP+Bearer+防 DNS Rebinding）+ 5 客户端图形向导** | 🟡 需额外配置/外部封装 | ❌ 无 | ❌ 无 | ✅ Node MCP（偏重角色协议） | ❌ 无 | ❌ 无 | ❌ 无 | ❌ 无 | 🟡 需装第三方社区插件 |
| **13. 5 秒零黑话上手度** | ✅ **三层渐进式披露 + 12 张中英高频神卡 + 10 秒互动试射靶场 + 隐私红字一键脱敏** | ❌ 纯命令行门槛高 | ✅ 上手快 | ✅ 上手较快 | ❌ 概念术语较重 | ✅ 直观 | 🟡 需手写 YAML 配置 | ✅ 上手快 | ❌ 仅 Python 开发者 | ❌ 配置门槛极高 |
| **14. 界面颜值 & 分享传播力** | ✅ **午夜黑曜 + 暖宣纸双主题 + CodeMirror 6 胶囊高亮 + Ray.so 级 PNG/SVG 分享卡（一键复制 PNG）** | ❌ 无 GUI | 🟡 工具型网页界面 | 🟡 常规 Web 界面 | ❌ 无 GUI | ✅ 界面较整洁 | ❌ 无工作台 UI | 🟡 常规列表 | ❌ 无 GUI | 🟡 依赖主题折腾 |
| **15. 开源协议商业友好度** | ✅ **`MIT OR Apache-2.0` 双协议** | ✅ MIT | ✅ MIT | 🟡 视版本 | ✅ MIT | ✅ GPL-3.0（传染性） | ❌ GPL-3.0（传染性） | ✅ MIT | ✅ MIT | ❌ 闭源商业软件（核心非开源） |

---

## 四、红蓝蜂群三轮攻防收敛实录

在完成全部业务功能与基线横评后，通过 **3 轮红蓝对抗蜂群（3 名独立只读红队审计员：`red-security-os` / `red-perf-engine` / `red-ui-ux` vs 3 名隔离蓝队修复工程师：`blue-frontend` / `blue-rust-engines` / `blue-rust-apps`）** 持续攻防直至收敛：

- **第 1 轮红队深挖（`#13` / `#14` / `#16`）**：揪出 **18 项 P0**（含 Keyring 键名大小写错配、导入卡片编辑同 ID 撞主键锁死、MiniJinja 缺 `unicode` 致起步卡崩溃、SSTI/SSRF/YAML 炸弹/目录穿越、MCP 每次 RPC 重扫库致 78ms/34ms 卡顿、Desktop 错引 `inkant-mcp` 体积膨胀 41% 等）、**23 项 P1** 与 **15 项 P2** → 蓝队全部修复（commit `894650b`），并修复视觉自检发现的 Tailwind v4 `@custom-variant dark` 暗色对比度回归。
- **第 2 轮红队实机压测与绕过复验（`#23` / `#24` / `#25`）**：确认 **0 残留 P0**，进一步抓出 **14 项 P1**（含千篇库 MCP FTS5 缺失导致 21.8ms 暴力扫描、启动 `assets=0` 致 Frecency 丢失、PEM 一键脱敏漏私钥 Base64 正文、`{{file:.inkant/cache.db}}` 泄露、Jinja 循环 640 MiB OOM 放大、IPv6 字面量方括号 SSRF 解析失配、301/302 重定向落盘、UNC 路径泄 NTLM、Win32 还焦倒置与修饰键未释放、Spotlight 中文 IME 护栏 `useEffect` 重置、极速 `cr→Enter` 跳过 80ms 防抖渲染、常驻窗口二次唤起状态残留）→ 蓝队全部闭环并补齐 51 组全仓自动化回归单测/集成测试（commit `b16e0e7`）。
- **第 3 轮最终收敛终审（`#32` / `#33` / `#34`）**：
  - `red-perf-engine`：**`VERDICT: PASS`**（实测千篇库 MCP 搜索从 21.81ms 降至 **`0.37ms`**，多词正文 100% BM25 召回）。
  - `red-ui-ux`：**`VERDICT: PASS`**（全部 29 个 Tauri IPC 命令与 3 类双向事件 100% 闭环，0 P0/P1）。
  - `red-security-os`：确认全部安全、并发锁序与 `windows-sys 0.101` FFI 零缺陷，仅发现 1 处 macOS 系统根符号链接 `/var`/`/tmp`/`/etc` CI 边界并已落地修复，全仓 **`cargo fmt --check` / `cargo clippy -D warnings` / `cargo test --workspace`（51/51）** 100% 通过。
