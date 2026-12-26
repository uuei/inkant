# Inkant（墨咒）Windows 真机 5 分钟验收清单

> 本文档清晰区分 **Linux 沙盒已 100% 自动化实测通过项** 与 **你拉回 Windows 10/11 真机后顺手复核的 5 分钟硬件交互项**。

---

## 一、已在 Linux 沙盒 100% 实测通过（无需重复排雷）

| 类别 | 已验证项 | 验收结果 |
| --- | --- | --- |
| **Rust 代码与静态检查** | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo tree -p inkant-desktop`（零 `tiktoken-rs`） | **0 diff / 0 warnings** |
| **Rust 全仓单元与集成测试** | `cargo test --workspace`（覆盖 9 成员、核心检索/模板/流式取消/统计/JSON 备份/安全红蓝回归/Win32 进程分类/CLI `validate`·`stats`·`backup`） | **85/85 PASS** |
| **Spike A（247 万字压测）** | 冷建索引 **`0.998s < 1.5s`**、拼音 P95 **`0.843ms < 2ms`**（P99 `0.903ms`）、FTS5 P95 **`3.829ms < 10ms`**、全角中文标点与混合拼音检索、Blake3 0 循环、UTF-16 100% | **PASS** |
| **Spike B（真 `rmcp` + WAL）** | stdio E2E（含 RRF 融合排序与隐式变量暴露）、HTTP 401/403/413/200 防 DNS Rebinding、400 事务 `BEGIN IMMEDIATE` 并发 `0 SQLITE_BUSY` | **3/3 PASS** |
| **Spike C（模板/安全/流式/剪贴板）** | MiniJinja `unicode`+`fuel`+2 MiB 熔断、`@include` 环检测与 `{% raw %}` 保护、`{{file:...}}` 防穿越/SSTI、`{{url.readable}}` 5 跳防 SSRF（含 IPv6 `2000::/3`）、Gemini `thought: true` 跳过与 `[DONE]` 防挂死、多行 PEM 完整脱敏、5MB/80ms/changeCount 熔断 | **PASS** |
| **前端与 Playwright 视觉 E2E** | `pnpm typecheck && pnpm build`（0 告警，入口 `25 KB` gzip / CM6 `96.6 KB` gzip）、`python3 scripts/e2e_visual_audit.py`（**10 张暗/浅/宽屏/紧凑屏/变量设计器/统计备份实拍图逐张核验** + 0 报错 + 0 横向溢出） | **10/10 PASS** |
| **红蓝蜂群终审与 Win32 核验** | 两轮红队终审 100% `VERDICT: PASS`（已根治 Windows WebView2 `wry#583` 同步建窗死锁，并按 `windows-sys 0.101.0` + `tauri 2.13.1` 逐项核验 34 个 Win32 符号与托盘生命周期） | **PASS（待 MSVC 真机编译跑一次终验）** |

---

## 二、Windows 10/11 真机 5 分钟验收清单

### 第 1 分钟：环境一键体检与 MSVC 全量测试

在 PowerShell 中进入仓库根目录执行：

```powershell
# 1. 检查 rustc (x86_64-pc-windows-msvc) / cargo / node / pnpm
.\scripts\dev-windows.ps1 -CheckOnly

# 2. 在原生 MSVC 下跑完 Rust 全部 85 组单测 + Clippy + 前端编译
.\scripts\dev-windows.ps1 -TestAll

# 3. 启动 Tauri v2 桌面端热重载开发版
.\scripts\dev-windows.ps1
```

- [ ] **验收标准**：MSVC 编译 0 警告，85 项测试全绿，Spotlight 与系统托盘正常启动。

### 第 2 分钟：系统托盘、Win32 隐身悬浮窗、`async` 建窗零死锁与极客双主题

- [ ] 确认 Spotlight 启动后**不占据任务栏图标**（`WS_EX_TOOLWINDOW` 生效），且任务栏右下角出现 **Inkant 系统托盘图标**（右键可唤起 Spotlight / 打开 Studio / 退出）；点 Spotlight 右上角 `×` 时仅隐藏而不退出进程。
- [ ] 在其他应用（微信/VS Code/浏览器）处于焦点时按 **`Alt + Space`**：
  - [ ] 悬浮窗瞬时浮现并自动全选聚焦搜索框；若外部点击失焦后再按一次 `Alt + Space` 立刻重新聚焦（无需按两次）。
  - [ ] 点击右上角「工作台」或托盘「打开 Studio 工作台」：确认独立大窗瞬时打开**零 WebView2 死锁**。
- [ ] 在 Windows 11 上切换午夜石墨黑曜 / 暖宣纸浅色主题：确认 6px 极细滚动条、暗色原生下拉选项无白底、正文中文使用 `Microsoft YaHei UI` 清晰锐利。

### 第 3 分钟：中文 IME 护栏 + 无损粘贴 + `Win + V` 零污染 + 极速流式直出

1. 复制一段正常文本（例如 `"我的原始剪贴板内容 123"`），打开记事本或微信输入框。
2. 按 `Alt + Space` 唤起 Inkant：
   - [ ] 用微软拼音/搜狗输入法输入中文拼音，**在候选框未上屏时按 `Enter` 或 `Esc`**，确认不会误触上屏或误关悬浮窗/命令面板。
   - [ ] 敲 `dmsc` 或 `cr` 按 `Enter`（或直接按 `Alt+1`）：
     - [ ] 悬浮窗自动隐藏还焦，完整渲染提示词精准贴入（不含原始 `{{ language }}`）。
     - [ ] 等 ~0.5 秒按 `Ctrl + V`：原剪贴板 `"我的原始剪贴板内容 123"` 已无痕还原。
     - [ ] 按 **`Win + V`** 检查历史：临时提示词**未污染剪贴板历史**。
   - [ ] 按 `Ctrl + Enter` 体验实时逐字流式直出，并在生成中途按 **`Esc`** 或隐藏窗口：确认立即停止且保留已生成文本、后台不再继续消耗额度。

### 第 4 分钟：Windows Terminal 分流 + IDE 极客工作台体验

- [ ] 在 **Windows Terminal (`WindowsTerminal.exe`)** 验证自动发送 **`Ctrl + Shift + V`**，在经典 **`cmd.exe` / `powershell.exe`** 验证自动发送 **`Ctrl + V`**。
- [ ] 在 Studio 中体验：
  - [ ] **`Ctrl + K`** 命令面板、**`Ctrl + /`** 快捷键图鉴、**`Ctrl + P`** 实时试填预览/成本雷达/0–100 体检一键修补；
  - [ ] 展开「变量」可视化设计器修改变量名/选项，确认输入不失焦；按 **`Ctrl + Shift + S`** 创建命名里程碑，在时光机中确认自动带星标；
  - [ ] 打开「工艺分享卡片」切换 5 款皮肤并点击导出 PNG/SVG，确认直接保存到系统下载目录（不污染金库）。

### 第 5 分钟：Windows 凭据管理器 BYOK + 本地 MCP + CLI + 打包体积复核

- [ ] 在「AI 实验室 → 钥匙串 BYOK」保存密钥，确认写入 Windows 凭据管理器（磁盘零明文）；打开「本地统计 & 备份」导出并恢复一份 JSON 备份。
- [ ] 在 PowerShell 运行 CLI 扩展命令：
  ```powershell
  cargo run --release -p inkant-cli -- validate --vault .\vault-samples --strict --check-privacy
  cargo run --release -p inkant-cli -- stats --vault .\vault-samples
  ```
- [ ] （可选）执行正式安装包构建，确认 NSIS / MSI 体积 `< 10 MB`：
  ```powershell
  cd apps\desktop
  pnpm tauri build
  ```
