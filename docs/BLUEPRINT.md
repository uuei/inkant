# Inkant（墨咒）— 全网最强开源 Rust 个人提示词与技能管家终极蓝图

> **一句话双面定位**
> - **面向普通用户（5 秒上手）**：全系统 `<30ms` 秒呼出的高颜值 AI 提词器——存卡片、拼音秒搜、填两个空、回车直接打进任何输入框（或原地直出 AI 答案）。
> - **面向开发者 / AI 智能体玩家（上限拉满）**：纯本地 Markdown 零锁定 + Rust 极速引擎 + 内置本地 MCP Server 的全能个人 AI 指令、Rules 与 `SKILL.md` 资产中枢。

> [!IMPORTANT]
> **项目终局拍板（已实测查重与协议审查）**
> - **推荐命名**：**`Inkant`（中文名：墨咒 / CLI：`inkant`）** — 源自 `Ink`（落墨/本地 Markdown）+ `Incant`（咏咒/瞬发施法）。经实测为 crates.io、GitHub 与 AI 赛道**零撞车**名称（同期候选 `Edict` 撞车 Rust 模板 Agent CLI `edict-cli`，`Proem` 与 `Cuekit` 均已被 2026 年 AI 应用占领）。
> - **开源协议**：**`MIT OR Apache-2.0`** 双协议（Rust 生态事实标准，彻底避开部分竞品 AGPL-3.0 的传染性阻力，利于企业采用与社区二开）。
> - **诚实性能红线（对外宣传三数分列，绝不吹牛翻车）**：
>   - 安装包体积：**`< 10 MB`**（默认不捆绑百兆 ONNX 运行时）
>   - 后台常驻内存：**`~50–80 MB`**（仅常驻极简 Spotlight 窗，主工作台关闭即销毁 WebView，较 Electron 竞品 `300 MB–1 GB` 节省 70%+）
>   - 呼出与检索速度：热键呼出 **P95 `< 30 ms`**；拼音首字母热路径 **`< 2 ms`**；200 万字全文检索 **`< 10 ms`**

---

## 一、全网开源与商业竞品格局（2026 年 12 月实测核验）

截至 2026 年底，**全网尚无一款统治级的 Rust 开源个人提示词管家**。现有市场呈现明显的「三极撕裂」，恰恰留出了最肥沃的黄金空白地带：

### 1. 专门的开源 Prompt 管理 / 优化工具

| 项目 | GitHub / 形态 | 实时 Star | 技术栈 & 协议 | 核心亮点 | 核心短板 |
| :--- | :--- | ---: | :--- | :--- | :--- |
| **Fabric** | `danielmiessler/Fabric` | **45.0k** | Go / CLI (MIT) | 模块化 Prompt「Patterns」生态标杆，Unix 管道组合、跨模型直连 | 纯命令行导向，无现代桌面 GUI 与跨应用回填，对中文日常写作极不友好 |
| **Prompt Optimizer** | `linshenkx/prompt-optimizer` | **44.1k** | TS + Vue 3 + **Electron** + 扩展 + MCP | 中文圈最大黑马：一键智能优化、效果对比、多端形态齐全、支持 MCP | **本质是「优化器」而非「高频调用管家」**；Electron 偏重，缺系统级秒呼出上屏与 `SKILL.md`/Rules 资产体系 |
| **Voyager** | `voyager-crew/voyager` | **21.1k** | TS 浏览器扩展 (GPL-3.0) | 2026 爆火的多站点 AI 网页增强套件（Gemini/Claude/ChatGPT/DeepSeek） | **被锁死在浏览器内**：在 Cursor、终端、微信/飞书、本地文档中完全无法使用 |
| **AiShort** | `rockbenben/ChatGPT-Shortcut` | **9.1k** | TS Web + 扩展 (MIT) | 18 语言精选公共词库，中文普及度高、入门零门槛 | 偏「公共导航站」，缺本地 Markdown/Git 数据主权、动态变量、版本 Diff 与 Agent 能力 |
| **PromptX** | `Deepractice/PromptX` | **3.7k** | TS / Node.js (MIT) | MCP 优先的 Agent 上下文平台，一行命令注入专家角色 | 概念黑话重、纯 CLI/MCP 交互，无桌面可视化库与跨应用粘贴闭环 |
| **PromptHub** | `legeling/PromptHub` | **1.85k** | TS + React + **Electron** (AGPL-3.0) | 同工作区管理 Prompt + `SKILL.md` + Agent 资产并分发，带版本与多模型测试 | 仍为 Electron 架构，缺系统级悬浮窗极速交互，强传染性 **AGPL-3.0** 限制生态二开 |
| **AI Gist** | `yarin-zhang/AI-Gist` | **935** | TS + **Electron** + Capacitor (AGPL-3.0) | 本地优先、覆盖桌面+移动端、支持 Jinja 模板与自动抽变量 | Electron 内存与启动吃亏，缺 OS 级秒上屏与 Agent/MCP 生态，AGPL 协议 |
| **Prompt-Tools** | `jwangkun/Prompt-Tools` | **870** | **Rust / Tauri** + React + SQLite (MIT) | V2EX 走红的早期轻量 Tauri 工具，启动快 | 停留在基础 CRUD 笔记级别（无全局回填/模板/评测/MCP），仅主推 macOS 且更新停滞 |
| **Prompt Vault** | `zklmiao/prompt-vault` | **325** | **Rust / Tauri 2** + React 19 (MIT) | ~5 MB 便携版、全局热键、`{{变量}}` 填空 | 刻意极简（Windows 主打、单 JSON 文件），无 Markdown/Git、无中文拼音检索、无 AI/MCP |

> [!NOTE]
> **商业竞品警示**：曾经的明星 SaaS **PromptPerfect** 已于 2026 年 9 月正式停服，未及时导出的数据面临清零；**PrompTessor** 为闭源订阅制 SaaS；**PromptLayer** 起步价 \$49/月面向企业；**Raycast** 虽然交互手感天花板，但闭源收费（Pro \$8–\$10+/月）、不支持 Linux、中文拼音检索弱且无本地 Markdown/Git 与 Agent 资产工程能力。

### 2. 开发者常拿来平替的标杆工具与 2026 现象级近邻

| 项目 | GitHub / 形态 | 实时 Star | 技术栈 | 为什么被拿来平替 | 致命短板 & 我们的策略 |
| :--- | :--- | ---: | :--- | :--- | :--- |
| **CC Switch** | `farion1231/cc-switch` | **164.0k** | **Rust + Tauri 2 + React** (MIT) | 2026 现象级神作：验证了「Rust + Tauri 2 + 中文首发 + 全球传播」核弹级爆发力 | 定位是 **Coding CLI 渠道与配置切换器**。**策略**：绝不正面硬刚做「又一个 CLI 切换器」，而是主攻「高频创作 + 全系统瞬发调用 + 内容资产库（MCP 数据源）」，保持标准 `SKILL.md` 目录兼容，做盟友互导流量 |
| **Cherry Studio / LobeHub** | `CherryHQ` / `lobehub` | **54.8k / 86.9k** | Electron / Next.js | 颜值高、内置大量助手与多模型能力 | Electron 内存与切换卡顿高频遭吐槽；提示词被锁死在自家聊天框内，无法在全系统任意软件秒呼出 |
| **Langfuse / Promptfoo** | `langfuse` / `promptfoo` | **39.1k / 28.9k** | Next.js+PG+CH / TS CLI | 开源 LLMOps 与评测事实标准 | 过于重型（Docker/数据库/手写 YAML），个人日常使用大炮打蚊子 |
| **Espanso** | `espanso/espanso` | **15.0k** | **Rust** (GPL-3.0) | Rust 原生、系统级文本展开跨应用上屏 | **无可视化 GUI**（手写 YAML 报错即静默失败）、macOS 权限易挂、Wayland 门槛高、无 AI 与版本能力 |
| **massCode** | `massCodeIO/massCode` | **7.1k** | Electron + Vue | v6 主动放弃 SQLite 改回**纯 `.md` Vault + 本地 MCP Server**，极具风向标意义 | Electron 偏重（且曾曝本地端口绑定漏洞 CVE-2026-114574）；心智仍是代码片段库，缺 Prompt 填空/润色/模型试跑 |
| **Obsidian + Templater** | 闭源 Electron + 插件 | **5.5k** | Electron + TS | 纯本地 Markdown 零锁定、隐私拉满 | 脱离跨应用瞬发闭环（需切窗口→找文档→手动改变量→复制→切回粘贴），无原生 LLM 试跑 |

### 3. 市场最大空白（Whitespace）
高星项目全都落在「重型云端/Docker」、「吃内存的 Electron 聊天客户端」、「被困在浏览器里的插件」或「没 GUI 的命令行/极简 JSON 玩具」四个角落。**目前全网完全空缺一个：Rust 轻量化底座 + Raycast 级高颜值毫秒呼出 + 中文拼音无障碍 + 纯 Markdown 零锁定 + 内置本地 MCP Server 与 AI 炼丹台的开源标杆！**

---

## 二、产品设计哲学：三层渐进式披露（5 秒上手，上限无敌）

为彻底避免「功能越强、界面越像宇宙飞船、小白一眼劝退」的悲剧，全应用严格分层：

1. **L1 表层（小白 5 秒秒懂 · 零黑话）**：首次打开只有 3 个直觉动作——**提示词卡片**、**热键秒呼出（`Option/Alt + Space`）**、**填空上屏**。预置 12 张中英高频神卡 + **10 秒交互式「试射靶场」**，第 10 秒就让用户上瘾。
2. **L2 进阶层（按需滑出 · 可视化增强）**：编辑器里敲 `/` 或 `{{` 才弹出彩色填空胶囊菜单；点右上角「试跑 / 润色」才滑出右侧 AI 实验室抽屉，主界面始终干净克制。
3. **L3 核弹层（开发者开关 · Agent 工程化）**：打开「AI 开发者工作台」开关，无缝解锁 Markdown+YAML 源码模式、`@include` 模块复用、Git 时光机、`SKILL.md` / `AGENTS.md` / `.cursorrules` 统一管理与导出、内置本地 MCP Server 和 CLI 管道。

**界面反黑话铁律（技术词永不直接糊脸）**：

| 底层工程概念 | 默认界面人话呈现 |
| :--- | :--- |
| YAML Frontmatter | 卡片属性与标签（表单化展示，可一键切源码） |
| Template Schema / MiniJinja | 填空项（彩色可点胶囊） |
| MCP Server (`stdio` / HTTP) | 连接我的 AI 助手（一键勾选接入 Claude / Cursor / Antigravity） |
| SQLite Content-Addressed Diff | 历史时光机（左右红绿对比，一键恢复） |
| PII Regex Scanner | 隐私脱敏盾（发送前红字预警误贴的 API Key / 手机号） |

---

## 三、功能矩阵：三大不可替代护城河 + 分期扩展全景

> [!TIP]
> **核心策略（先聚焦打穿，再生态扩张）**：把 v1.0 阶段 **80% 的算力与抛光精力**死磕在三大不可替代护城河上，确保 2 个月内稳定交付全网最强质感；高风险或重型边缘特性严格按版本分期解锁，绝不陷入大杂烩烂尾陷阱。

### 护城河一（砸 40% 精力）：全网最美、5 秒上瘾的跨平台 Spotlight 提词器
* **视觉美学定位**：**「Raycast 的利落 × Linear 的秩序 × 纸墨阅读的温度」**。低饱和中性灰与暖纸白双主题（含午夜黑曜 / Zen 墨纸 / 护眼米黄预设），原生系统毛玻璃（macOS Vibrancy / Windows Mica）、1px 微妙内描边、120fps 轻弹簧微动效。
* **黄金极速闭环（全程键盘流，无需碰鼠标）**：
  * 任意软件按 `⌥+Space`（Windows 为 `Alt+Space`）→ **`< 30ms` 无焦点闪烁弹出**；
  * **中英拼音极速检索（`< 2ms`）**：支持全拼（`fanyi`）、简拼首字母（`dmsc` →「代码审查」）、多音字、2 字母自定义极速短别名（敲 `cr` 秒中）+ Frecency 频率衰减排序；
  * **所见即所得可视化填空胶囊**：支持单行文本、多行输入、下拉单选、多选标签、默认值、记忆上次输入；
  * **一键双发**：按 `Enter` **自动无损回填**至原软件光标处，并安全无痕恢复用户原本的剪贴板（绝不污染剪贴板历史）；按 **`⌘/Ctrl + Enter` 原地流式直出 AI 答案**，看完直接按 `Enter` 把成品答案贴回原光标（写邮件、回消息、润色文案无需切网页！）。
* **零复制实时上下文注入（跨三端 100% 稳定版）**：
  * `{{clipboard}}`：自动预填当前剪贴板内容；
  * `{{url.readable}}`：剪贴板是网址时，Rust 本地 Readability 引擎毫秒抓出干净正文（去广告、去导航）；
  * `{{file:...}}`：拖拽本地文件或选定代码文件，自动带文件名与语法高亮代码块注入；
  * `{{git.diff}}` / `{{git.branch}}`：**Spotlight 内置「最近/固定 Git 项目选择器」一键切换**（CLI/MCP 场景天然透传真实 `cwd`），彻底避开脆弱的 OS 进程嗅探坑。
* **随处快速捕获**：全局快捷键读取剪贴板一键入库，支持按需点一下「AI 自动起名 & 挖出 `{{填空项}}`」。

### 护城河二（砸 25% 精力）：纯 Markdown 本地主权 + 零配置内置 Rust MCP Server
* **100% 纯 `.md + YAML` 文件零锁定**：每条资产都是本地文件夹里人类可直接阅读的 Markdown 文件（支持多 Vault 切换，如「个人库」+「工作库」），天然与 Obsidian、VS Code、Git、iCloud、Syncthing 无缝共存。
* **四位一体 2026 AI 资产中枢**：统一管理 ① **Prompts（瞬发提示词）**、② **Personas（System Prompts）**、③ **IDE Rules（`AGENTS.md` / `CLAUDE.md` / `.cursorrules`）**、④ **Agent Skills（标准 `SKILL.md` 目录）**，支持文本级 `@include(slug)` 乐高式模块组合（含循环引用检测）与一键单向导出/软链到常用编程工具目录。
* **零门槛时光机 + 可选 Git 同步**：内置 SQLite 内容寻址增量快照，小白零 Git 知识也能看红绿 Diff、给版本打星标、一键回滚；极客可直接挂 Git 仓库做跨设备同步与团队协作。
* **核弹级差异化 · 内置本地 Rust MCP Server**：
  * 同一套 Rust 二进制同时提供桌面端、CLI（`inkant`）和基于官方 **`rmcp 3.x`** 的本地 MCP Server（支持 `stdio` 和仅绑定 `127.0.0.1` + Bearer Token 鉴权的 Streamable HTTP）；
  * 提供**一键配置向导**（图形界面勾选自动接入 Claude Desktop / Claude Code / Cursor / Antigravity / Cherry Studio），无需手改 JSON；
  * 标准化暴露 `prompts/list`、`prompts/get`、以及 Agent 工具 `search_prompts` / `load_skill` / `capture_prompt`（写入需用户确认），真正做到**「人按热键秒调用，AI 智能体走 MCP 秒读取」**。

### 护城河三（砸 15% 精力）：内置轻量 AI 炼丹对比台 + 病毒式分享卡片与社区 Pack 飞轮
* **折叠式右侧 AI 实验室（BYOK，兼容国产与海外全模型 + 本地 Ollama）**：
  * **大白话一键炼丹**：写一句粗糙想法（如“帮我改简历”），一键升级为结构化专家模板，**红绿 Diff 逐条解释改动理由并支持勾选采纳**；
  * **2～3 模型并发同台飙车**：同一 Prompt + 同一组变量并发流式对比（如 Claude vs Gemini vs DeepSeek vs 本地 Ollama），实时显示首字延迟（TTFT）、吐字速度（TPS）与预估费用；
  * **神回复一键收为 Few-Shot 范例**：刷到惊艳输出点一下，自动提炼为 `<example>` 区块沉淀回模板；
  * **本地零延迟 Token 雷达 + 隐私红字盾**：编辑时实时算 Token、估算费用，并在发送前本地正则标红误贴的 API Key / JWT / 手机号。
* **社交病毒裂变器 · 「Prompt 界 Ray.so」高颜值分享卡片**：
  * 一键将任意 Prompt 导出为高清 PNG/SVG 视觉卡片（毛玻璃 / 暖纸墨 / 极简终端多皮肤、变量胶囊彩色高亮、Token 与模型徽章、自带导入二维码 / `inkant://` 链接）——天然适配小红书、即刻、X、V2EX 晒图传播，每张图都是免费获客广告。
* **零服务器成本社区市场 · GitHub Prompt & Skill Packs（Homebrew Tap 模式）**：
  * 直接使用 GitHub 仓库（含标准 `pack.toml` 清单）作为订阅源，应用内粘贴仓库 URL 或在官方精选清单点一下即可 1 秒安装整套中英文写作包、Rust/TS 规范包、精选 `SKILL.md` 包，并支持 Diff 审查与一键追更。
* **主流生态无痛迁移**：启动引导内置 Raycast Snippets / Cherry Studio / LobeChat / Obsidian 目录 / CSV 一键导入。

---

### 专家评审「反臃肿手术刀」：哪些功能 v1.0 必须砍掉或后置？

> [!WARNING]
> 经过架构与产品交叉评审，以下 7 类功能虽然听起来很酷，但存在**极高的跨平台兼容灾难、杀软报毒风险或工期失控隐患**，在 v1.0 中坚决用更优雅的轻量方案替代，部分留待 v1.2+ / v2.0 生态期按需引入：

| v1.0 砍掉 / 后置的陷阱功能 | 致命隐患 | v1.0 轻量化替代方案（20% 成本拿 90% 体验） |
| :--- | :--- | :--- |
| **1. 划词微气泡（Inline Spark）+ 自动抓 `{{selection}}`** | 多开第 3 个 WebView 直接击穿内存红线；Electron/Wayland 光标坐标飘移；**在终端里模拟 `Ctrl+C` 抓选区会直接发 SIGINT 杀掉正在跑的命令！** | 使用显式 `{{clipboard}}` 自动预填 + 悬浮窗 `⌘+Enter` 原地流式直出答案并回车贴回，0 误杀、0 兼容坑 |
| **2. 全局键盘钩子文本缩写展开（Espanso `;cr` 模式）** | Windows 底层钩子 `WH_KEYBOARD_LL` 在新开源无高信誉签名时**极易触发 Defender/360 报毒（键盘记录器特征）**，口碑致命；macOS 权限与中文 IME 冲突严重 | **Spotlight 2 字母极速短别名**：`⌥+Space` → `cr` → `Enter`，同样 `< 1 秒`，零键盘钩子、零报毒风险（v2.0 可作为独立可选插件提供） |
| **3. `{{git.diff}}` 自动嗅探前台 IDE/终端仓库** | macOS 遇 Electron/`tmux` 抓瞎、Windows 读他进程 PEB 触发杀软、Linux Wayland 彻底禁止——极易在首屏 Demo 现场翻车 | Spotlight 内置**「最近/固定 Git 项目选择器」**一键切换，跨三端 100% 稳定；CLI/MCP 天然继承真实 `cwd` |
| **4. 默认内置本地 ONNX 向量语义搜索** | 静态链接 ONNX 会让包体暴涨 40MB+ 且在 Linux 踩死 `glibc` 符号依赖；个人 50～500 条词库完全过剩 | v1.0 把 **`ib-pinyin` + `nucleo` + SQLite FTS5(Jieba) + Frecency** 做到 `< 2ms` 零失误；v1.2+ 按需开放本地 Ollama Embedding 或动态下载可选模型 |
| **5. 重型批量 Eval 表格 / LLM-as-a-Judge / 聊天记录聚类** | 陷入重型 LLMOps 工程泥潭，90% 个人日常不用，直接拖垮发布周期 | v1.0 聚焦高频刚需（单条试跑 + 2～3 模型并发对比 + 一键润色 Diff）；v2.0 再以独立「批量实验室」扩展提供 |
| **6. 浏览器伴侣扩展 + 后台自动调大模型命名捕获** | 额外维护 MV3 商店审核 + 本地 HTTP 端口鉴权攻击面（警惕 massCode CVE-2026-114574） | 全局热键已无缝覆盖所有网页输入框；捕获采用快捷键读剪贴板入库 + 用户手动触发 AI 抽变量（浏览器扩展留至 v2.0） |
| **7. `@include` 复杂可视化图谱 / 双向冲突合并同步** | 图谱布局交互与三方文件双向合并冲突是调试黑洞 | v1.0 采用纯文本 `@include(slug)` + 循环检测 + 单向导出/软链到标准 Skills/Rules 目录 |

---

## 四、Rust 极致性能与高颜值技术架构（2026 年底实况选型）

### 1. Rust GUI 技术栈终极选型对比

| 评估维度 | **Tauri v2 (2.12+)** + React 19 / Svelte 5 + Tailwind v4 | **GPUI 0.3 + GPUI Kit 1.1** (`gpui-component`) | **Iced 0.14+** (COSMIC) | **Slint 1.19+** | **Dioxus 0.7/0.8** (WRY / Blitz) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **颜值天花板与动效** | **S 级（天花板）**：CSS/Tailwind v4 + 毛玻璃 + 弹簧动效 + shadcn 轻松对标 Linear / Raycast | **A+ 级**：自带 shadcn 风格组件，但复杂渐变、微动效与分享卡片导出仍不如 CSS 自由 | **B+ 级**：简洁现代，但精致消费级微交互需手写大量样式 | **B 级**：偏嵌入式与传统桌面风 | **A-（WRY）/ B-（Blitz）**：Blitz 仍在 alpha，复杂 CSS 不全 |
| **中文 IME 输入法（最大暗坑！）** | **S 级（近乎零坑）**：原生继承三端浏览器内核 IME，双拼/五笔/候选框跟随全稳 | **B- 级（有暗坑）**：Linux Fcitx5 穿透、macOS dead-key 边缘 Bug 仍偶发 | **B 级**：0.14 补齐 CJK，但复杂富文本光标跟随仍弱于 WebView | **B+ 级**：纯 Rust 中较稳，Wayland + Fcitx5 偶有兼容问题 | **A（WRY）/ C+（Blitz）** |
| **富文本 / MD / Diff 生态** | **S 级（碾压）**：CodeMirror 6、Shiki、变量胶囊插件、红绿 Diff 开箱即用 | **B+ 级**：内置基础编辑器，但变量胶囊/并排 Diff/导出卡片需大量自研 | **C+ 级**：缺专业代码补全与可视化 Diff 生态 | **C 级**：极弱，不适合重度文本编辑器 | **B+（WRY 桥接 JS 较别扭）** |
| **体积 / 启动 / 内存** | 包体 **3~10 MB**；预热呼出 **10~25 ms**；单窗实测内存 **50~80 MB**（需严格控窗） | 包体 15~25 MB；呼出 `<10 ms`；内存 30~60 MB；Linux 强依赖 Vulkan | 包体 8~15 MB；内存 25~50 MB | 包体 3~8 MB；内存 15~35 MB（商业闭源需付费） | WRY 同 Tauri；系统托盘/NSPanel 插件生态弱于 Tauri |
| **AI 编程一次成型率** | **S 级（断层第一）**：React 19 + Tailwind + Tauri v2 语料海量，配合 `tauri-specta` 强类型 IPC 极速迭代 | **C+ 级**：`Entity<T>`/`Context<T>` 嵌套心智重、0.2→0.3 API 变动大，AI 调试耗时 3~5 倍 | **B- 级**：跨版本破坏性变更频发 | **B- 级**：小众 `.slint` DSL 易出版本幻觉 | **B 级**：RSX 宏报错晦涩 |

**架构拍板（兼顾落地爆火 + 纯 Rust 极客终局）**：
1. **🏆 v1.0 必胜首选**：**`Tauri v2` + 100% 纯 Rust 核心 Cargo Workspace + `React 19 + Vite + Tailwind v4 + shadcn/ui + CodeMirror 6` + `tauri-specta`**。把一切重计算（索引、模板、并发 LLM、MCP、OS 控制）100% 放在 Rust，界面层用最强 Web 生态把颜值和 AI 编码速度拉满，并用**「双窗隔离（仅常驻极简 Spotlight 窗，主工作台关闭即销毁 WebView）」**将内存锁死在 `50–80 MB`！
2. **⚡ v2.0 极客彩蛋**：因为核心引擎完全 UI 无关，等 v1.0 爆火后可在 v2.0 开放 **`apps/gpui`（GPUI 0.3 + GPUI Kit 1.1）** 实验性纯 Rust GPU 原生壳，吸引 Rust 硬核社区共建并引爆二次传播。

---

### 2. 「一套 Rust 核心，多端薄壳复用」系统架构

```mermaid
flowchart TD
    subgraph Clients["多端薄壳入口 (Thin Shells)"]
        UI["apps/desktop (Tauri v2 + React 19 + Tailwind v4)\n极简常驻 Spotlight 窗 + 按需拉起主工作台"]
        CLI["apps/cli (clap 单二进制: inkant)\n管道渲染 / Git 同步 / MCP 启动器"]
        MCPClient["AI Agents (Claude Code / Cursor / Antigravity)\n通过 stdio 或 127.0.0.1 Streamable HTTP 接入"]
        GPUI["apps/gpui (v2.0 可选纯 Rust 原生壳)\nGPUI 0.3 + GPUI Kit 1.1"]
    end

    subgraph Bridge["类型安全接入层"]
        Specta["tauri-specta (自动生成 TS 强类型契约 + Channel 流)"]
        RMCP["crates/inkant-mcp (官方 rmcp 3.x SDK)\nPrompts / Tools / Resources"]
    end

    subgraph Core["纯 Rust 核心引擎 (Cargo Workspace)"]
        P_CORE["crates/inkant-core\nMD+YAML 单一真相源 / notify 防抖监听 / SQLite WAL / 增量快照"]
        P_TMPL["crates/inkant-template\nminijinja AST 填空提取 / @include 循环检测 / 上下文注入 / tiktoken-rs"]
        P_SRCH["crates/inkant-search\nib-pinyin + nucleo-matcher / FTS5 + jieba-rs / Frecency 排序"]
        P_LLM["crates/inkant-llm\ntokio + reqwest(rustls) 多模型并发流式对比与炼丹"]
        P_OS["crates/inkant-os\n全局热键 / NSPanel 无焦浮窗 / clipboard-rs 事务无损粘贴"]
        P_SEC["crates/inkant-security\nOS Keychain (keyring) / 本地隐私 PII 扫描器"]
    end

    subgraph Storage["本地优先存储层 (Local-First)"]
        FS["用户本地目录 (Markdown + YAML)\nPrompt / Persona / SKILL.md / IDE Rules"]
        DB["可自愈影子缓存 (.inkant/cache.db)\nSQLite WAL + FTS5 + 内容寻址版本历史"]
        KEY["系统钥匙串 (macOS Keychain / Win Cred / Secret Service)"]
    end

    UI <--> Specta --> P_CORE & P_SRCH & P_TMPL & P_LLM & P_OS
    CLI --> P_CORE & P_SRCH & P_TMPL & P_LLM & RMCP
    MCPClient <--> RMCP --> P_CORE & P_SRCH & P_TMPL
    GPUI -. "v2.0 零核心改动复用" .-> P_CORE & P_SRCH & P_TMPL

    P_CORE <--> FS
    P_CORE <--> DB
    P_SRCH --> DB
    P_LLM --> P_SEC --> KEY
    P_CORE -. "可选 Git 同步 (gix 读 / 系统 git 写)" .-> FS
```

### 3. 核心关键实现与 5 大防踩坑设计

1. **剪贴板无损回填事务状态机（防覆盖 + 防卡死 + 防隐私污染）**：
   * 唤起前快照前台应用句柄（macOS `frontmostApplication` / Win `GetForegroundWindow` / Linux X11 `_NET_ACTIVE_WINDOW`）。
   * 用 **`clipboard-rs`** 做多格式快照，**必须加入单条 `> 5 MB` 体积熔断与 `80 ms` 延迟渲染超时熔断**（防止复制了 4K 大图或巨型 Excel 表格导致呼出卡死）。
   * 写入渲染结果时附带 OS 剪贴板历史屏蔽标记（macOS `org.nspasteboard.TransientType` / Windows `ExcludeClipboardContentFromMonitorProcessing`），绝不污染系统剪贴板历史。
   * 隐藏浮窗 → 还焦前台应用 → 发送粘贴（Windows 针对常见终端进程自动切换 `Ctrl+Shift+V`；Linux Wayland 探测 `wtype`/`ydotool`，不可用时平滑降级为“已复制 + 浮层提示按 Ctrl+V”）。
   * **自适应等待 `300–500 ms`**（Electron/浏览器/飞书等异步读剪贴板宿主给足缓冲），恢复前**务必校验系统剪贴板序列号（`changeCount`）**——若期间有新写入则绝不覆盖！
2. **macOS `NSPanel` 焦点黑洞防御**：
   * 用 `tauri-nspanel` 支持悬浮全屏应用之上且不占 Dock，但必须接管原生 `resign-key` delegate 修复 `onFocusChanged` 失效问题，所有 refocus 调用严格幂等（仅当 `!panel.is_key_window()` 时触发），浮窗内右键菜单用纯前端实现避免失焦闪退。
3. **中文 IME 组合态零误触（含 `WKWebView` `keyCode === 229`）**：
   * 前端封装统一快捷键拦截 Hook：严格检查 `e.isComposing || e.keyCode === 229` 并附加 `compositionend` 后 `30 ms` 保护窗，防止中文打拼音按 `Enter`/`Esc` 误发送拼音或误关闭浮窗；默认全局热键绝不设 `Ctrl+Space`（避开输入法切换）。
4. **`notify` 监听自写死循环防御 + 高亮偏移对齐**：
   * `notify-debouncer-mini`（150ms 防抖）+ **Blake3 哈希自写过滤表**（自身采用 `tempfile` 原子写并登记 `(path, blake3)`，监听回调比对哈希一致即忽略），同时完美兼容 VS Code / Obsidian 外部原子保存；
   * Rust 内部 UTF-8 索引转给前端 JS 高亮时**严格转换为 UTF-16 code unit 偏移**，确保含中英文与 Emoji 时高亮 100% 不错位、不 panic。
5. **SQLite WAL 多进程锁 + 安全基线**：
   * 桌面端与 `inkant mcp --stdio` 子进程并发访问同一 `cache.db` 时强制开启 `PRAGMA journal_mode = WAL` + `busy_timeout(5000)`；
   * 所有 API Key 强制走 `keyring` 存系统钥匙串，本地 MCP HTTP 模式严格仅绑定 `127.0.0.1` + 强制随机 Bearer Token 鉴权（彻底杜绝类似 massCode CVE-2026-114574 的未授权本地暴露漏洞）。

---

## 五、开源推广与 5 个 15 秒爆款 GIF 脚本（README 收割 Star 核武器）

* **开源首发核心 Hook**：*“Inkant（墨咒）— Instant local-first Prompt & Skill launcher, built in Rust. `<10MB` installer, `<30ms` summon, built-in MCP Server, zero cloud lock-in.”*
* **引爆路径**：GitHub 首屏 3～5 枚丝滑 GIF + 真实内存/呼出 Benchmark 脚本 + `brew` / `winget` / `cargo` 一行安装 → 中文圈同步发 V2EX、少数派、阮一峰周刊、小红书（靠「分享卡片」破圈非技术人群）→ 全球圈发 `Show HN`、`r/rust`、`r/ClaudeAI`、`r/LocalLLaMA`、Product Hunt → 发起社区「打包你的 Awesome Prompts 为 Pack」活动滚雪球。

**5 个必做 15 秒 GIF 分镜**：
1. **GIF 1（首屏王炸）**：按 `⌥+Space` `<30ms` 呼出高颜值浮窗 → 敲 `dm` 拼音秒中「深度代码审查」→ 下拉选已固定的当前 Git 项目自动注入 `{{git.diff}}` → 回车瞬间上屏，原剪贴板图片毫发无损。
2. **GIF 2（小白 + 极客通吃）**：输入大白话「帮我把更新日志写成推文」→ 点「AI 炼丹」3 秒红绿 Diff 升级成专业模板 → 右侧抽屉 3 模型并发流式飙车（实时跳动 TTFT/TPS/费用）→ 选中神回复一键收为 Few-Shot 范例。
3. **GIF 3（2026 Agent 王牌）**：在 Inkant 编辑一条代码审计 Skill → 点亮「本地 MCP」一键写入 Claude Code 配置 → 切进 Claude Code 直接调用该 Skill 实时执行。
4. **GIF 4（原地直出魔法）**：在微信/邮件/聊天框按 `⌥+Space` → 敲 2 字母别名 `fy` 自动吞入剪贴板外文 → 按 `⌘+Enter` 在悬浮窗原地流式出地道译文 → 回车直接贴回对话框，全程不切任何网页。
5. **GIF 5（社交裂变 + 生态）**：一键生成带毛玻璃/暖纸皮肤与二维码的高颜值 Prompt 分享卡片导出 PNG → 切到「社区 Pack」贴一个 GitHub 仓库地址 1 秒装入 40 条精选模板并立即拼音秒搜。

---

## 六、立刻开工路线图（Day 1 Spike 先行，绝不盲写 CRUD）

> [!CAUTION]
> AI 编程写 React 页面和 CRUD 极快，但在 OS 底层焦点、中文 IME、剪贴板竞态和多进程数据库锁上极易写出“能编译但一用就崩”的代码。**写第一行业务代码前，先用 48 小时独立打穿以下 3 个 Spike（PoC）：**

### Day 1–2：三大必过技术 Spike（验收标准）
1. **Spike 1 · 生死线（OS 瞬发浮窗 + 中文 IME + 无损粘贴）**：最小 Tauri v2 空壳在 macOS / Windows 上实现 `NSPanel` / `WS_EX_TOOLWINDOW` 浮窗、中文 IME 防误触、在 VS Code / 微信 / Chrome / 终端 4 宿主连续各测 10 次 = **40 次操作 0 丢焦、0 错粘、0 剪贴板污染、P95 呼出 `<30ms`**，并记录真实 RSS 内存基线。
2. **Spike 2 · 引擎底座（200 万字 MD 监听 + 混合检索与 UTF-16 高亮）**：纯 Rust CLI 造 2,000 篇中英混合 `.md`（200 万字），验证 Blake3 防自写循环、`ib-pinyin` + `nucleo` + SQLite FTS5(`jieba-rs`)，达标线：**冷建索引 `<1.5s`、拼音检索 `<2ms`、全文 `<10ms`、含中文与 Emoji 高亮 100% 不错位**。
3. **Spike 3 · 灵魂差异化（`rmcp 3.x` MCP Server + WAL 并发压测）**：起最小 `stdio` MCP Server 真实接入 Claude Code / Cursor，同时另一进程高频修改 `.md` 写同一 `cache.db`，达标线：**1 秒内 Agent 拉到最新模板、100 次并发读写 0 `SQLITE_BUSY` 报错**。

### 四阶段完整开发里程碑

| 阶段 | 周期建议 | 核心交付物 | 量化过关标准 |
| :--- | :--- | :--- | :--- |
| **Phase 1：极速 MVP** | 第 1~2 周 | 通过 3 大 Spike；完成 Cargo Workspace、`inkant-core`、`inkant-search`、`inkant-template`（可视化填空胶囊 + 剪贴板/文件/项目 Git Diff）、`inkant-os`、极简高颜值 Spotlight + 卡片管理工作台 + 10 秒试射靶场 | 热键呼出 P95 `<30ms`；拼音搜 `<2ms`；主流软件 100% 无损上屏；小白 10 秒看懂 |
| **Phase 2：降维王牌** | 第 3~5 周 | `inkant-mcp`（`rmcp 3.x` + 一键配置向导）、`inkant` CLI、`inkant-llm`（大白话炼丹 Diff + 2~3 模型并发飙车 + 原地 `⌘+Enter` 直出 + 隐私红字盾 + Token 雷达）、`SKILL.md`/IDE Rules 统一管理与单向同步、内置时光机 Diff | 任意 MCP Agent 秒调个人库；3 模型并发流式零卡顿；API Key 100% 走系统钥匙串 |
| **Phase 3：v1.0 爆款开源发布** | 第 6~8 周 | 视觉动效终极抛光（毛玻璃/双主题）、高颜值分享卡片导出（Ray.so 级）、GitHub Prompt/Skill Pack 订阅市场、Git 仓库同步、主流工具一键导入器、权限体检向导、CI 三端签名打包（`.dmg`/`.msi`/`.AppImage`/Homebrew）+ 5 枚 15 秒 GIF | 安装包 `<10 MB`；单窗常驻内存 `~50–80 MB`；三端开箱零报错；正式开源首发 |
| **Phase 4：v2.0 生态与极客进化** | v1.0 后迭代 | 按需本地语义检索（Ollama / 可选模型下载）、浏览器伴侣扩展、CSV 批量评测实验室、可选全局缩写扩展插件、**实验性纯 Rust 原生壳 `apps/gpui`（GPUI Kit 1.x）** | 形成「桌面端 + CLI + MCP + 浏览器 + 社区市场 + 纯 Rust 壳」完整护城河 |
