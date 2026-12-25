# Inkant（墨咒）Windows 真机 5 分钟验收清单

> 本文档清晰区分 **Linux 沙盒已 100% 自动化实测通过项** 与 **你拉回 Windows 10/11 真机后顺手复核的 5 分钟硬件交互项**。

---

## 一、已在 Linux 沙盒 100% 实测通过（无需重复排雷）

| 类别 | 已验证项 | 验收结果 |
| --- | --- | --- |
| **Rust 代码与静态检查** | `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings` | **0 diff / 0 warnings** |
| **Rust 全仓单元与集成测试** | `cargo test --workspace`（覆盖 9 个成员、全部核心引擎、安全红蓝回归、剪贴板状态机、Win32 进程分类与防并发锁） | **51/51 PASS** |
| **Spike A（247 万字压测）** | `cargo test -p inkant-search --release --test spike_a_bench`（冷建索引 `1.11s < 1.5s`、拼音 P95 `1.01ms < 2ms`、FTS5 P95 `4.36ms < 10ms`、Blake3 0 循环、UTF-16 100%） | **PASS** |
| **Spike B（真 `rmcp` + WAL）** | `cargo test -p inkant-mcp --release --test spike_b_mcp_wal`（stdio E2E、HTTP 401/403/413/200 防 DNS Rebinding、400 事务并发 `0 SQLITE_BUSY`） | **3/3 PASS** |
| **Spike C（模板/安全/剪贴板）** | MiniJinja `unicode`+`fuel`+2 MiB 熔断、`@include` 环检测、`{{file:...}}` 防穿越/隐藏目录/SSTI、`{{url.readable}}` IPv4/IPv6 SSRF 拦截、多行 PEM 完整脱敏、5MB/80ms/changeCount 熔断 | **PASS** |
| **前端与 Playwright 视觉 E2E** | `pnpm typecheck && pnpm build`、`python3 scripts/e2e_visual_audit.py`（8 张暗色/浅色/宽屏/紧凑屏/弹窗截图逐张视觉核验 + 0 控制台报错 + 0 横向溢出） | **PASS** |
| **全套性能横评基准** | `./scripts/bench/run_all.sh`（`desktop_xz = 5.24 MB`、MCP `search_prompts P50 = 0.334 ms`、`prompts/get = 0.268 ms`、`render_fast = 103k ops/s`） | **PASS** |
| **Win32 API 签名核验** | 红队已按 `windows-sys 0.101.0` 逐项核验 `SetWindowLongPtrW`、`SetWindowPos`、`GetForegroundWindow`、`SetForegroundWindow`、`SendInput`、`GetAsyncKeyState`、`RegisterClipboardFormatW`、`DwmSetWindowAttribute` 签名与特性开关 | **PASS（待 MSVC 真机编译跑一次终验）** |

---

## 二、Windows 10/11 真机 5 分钟验收清单

### 第 1 分钟：环境一键体检与 MSVC 全量测试

在 PowerShell 中进入仓库根目录执行：

```powershell
# 1. 检查 rustc (x86_64-pc-windows-msvc) / cargo / node / pnpm
.\scripts\dev-windows.ps1 -CheckOnly

# 2. 在原生 MSVC 下跑完 Rust 全部 51 组单测 + Clippy + 前端编译
.\scripts\dev-windows.ps1 -TestAll

# 3. 启动 Tauri v2 桌面端热重载开发版
.\scripts\dev-windows.ps1
```

- [ ] **验收标准**：MSVC 编译 0 警告，51 项测试全绿，窗口正常弹出。

### 第 2 分钟：Win32 悬浮窗、任务栏隐身与 Windows 11 Mica 毛玻璃

- [ ] 确认 Spotlight 悬浮窗启动后**不占据 Windows 任务栏图标**（`WS_EX_TOOLWINDOW` 生效且清除了 `WS_EX_APPWINDOW`）。
- [ ] 在任意其他应用（如微信、浏览器、记事本）处于焦点时，按下 **`Alt + Space`**：
  - [ ] Inkant 悬浮窗瞬时浮现在最前，且搜索框自动全选聚焦。
  - [ ] 再次按 `Alt + Space` 或 `Esc` 可丝滑隐藏悬浮窗。
- [ ] 在 Windows 11 上确认窗口暗色/浅色主题与 Mica 材质协调，无刺眼白色原生滚动条，正文中文使用 `Microsoft YaHei UI` 清晰锐利（非锯齿宋体）。

### 第 3 分钟：中文输入法 IME 防误触 + 无损粘贴 + `Win + V` 零污染

1. 先复制一段正常文本（例如 `"我的原始剪贴板内容 123"`），打开记事本或微信输入框。
2. 按 `Alt + Space` 唤起 Inkant：
   - [ ] 切换微软拼音/搜狗输入法输入中文拼音，**在候选框未上屏时按 `Enter` 或 `Esc`**，确认不会误触上屏提示词或误关悬浮窗。
   - [ ] 输入 `dmsc` 或短别名 `cr`，快速敲 `Enter`（哪怕在 80ms 内极速按键）：
     - [ ] 悬浮窗立即隐藏，焦点自动还给记事本/微信，完整渲染后的「深度代码审查」提示词精准贴入（不含原始 `{{ language }}` 占位符）。
     - [ ] 等待 ~0.5 秒后按 `Ctrl + V`，确认**原剪贴板内容 `"我的原始剪贴板内容 123"` 已无痕还原**。
     - [ ] 按 **`Win + V`** 打开 Windows 剪贴板历史，确认**未污染留存临时提示词**（`ExcludeClipboardContentFromMonitorProcessing` 生效）。

### 第 4 分钟：Windows Terminal vs 经典控制台智能粘贴分流 + 双窗内存隔离

- [ ] 在 **Windows Terminal (`WindowsTerminal.exe`)** 打开一个命令行标签页，按 `Alt + Space` 选卡片按 `Enter`：确认自动发送 **`Ctrl + Shift + V`** 成功粘贴且不中断终端进程。
- [ ] 在 **传统 `cmd.exe` / `powershell.exe`** 窗口复测：确认自动识别 `ClassicConsole` 发送 **`Ctrl + V`** 成功粘贴。
- [ ] 点击悬浮窗右上角「工作台」：确认弹出独立的 **Studio 大窗口**（1280×820，不挤压在 760×540 悬浮窗内）；编辑保存卡片后，关闭工作台返回悬浮窗，确认卡片变更实时同步，且任务管理器中工作台 WebView 进程内存随之回收。

### 第 5 分钟：Windows 凭据管理器 BYOK + 本地 MCP + 打包体积复核

- [ ] 打开工作台 → 「AI 实验室」 → 「钥匙串 BYOK」，填入 DeepSeek/OpenAI/Gemini Key（或确认 Ollama 无需填 Key 即显示就绪）；打开 Windows「凭据管理器 → Windows 凭据」确认密钥已安全存入 `inkant` 条目（磁盘上无明文 Key）。
- [ ] 打开「连接 AI 助手 & 市场」，一键复制 Cursor / Claude Code / Antigravity 的 `mcp.json` 配置；或终端执行：
  ```powershell
  cargo run --release -p inkant-cli -- doctor
  cargo run --release -p inkant-cli -- list --vault .\vault-samples
  ```
- [ ] （可选）执行正式安装包构建，确认 NSIS / MSI 体积 `< 10 MB`：
  ```powershell
  cd apps\desktop
  pnpm tauri build
  ```
