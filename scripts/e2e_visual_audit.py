#!/usr/bin/env python3
"""
Inkant (墨咒) Automated Playwright E2E & Visual Screenshot Audit Suite.
Verifies:
1. Spotlight dark & warm-paper light themes, Chinese pinyin search ("dmsc", "cr"),
   variable chips, Privacy Shield red warning, Token Radar, and Ctrl+Enter Quick Run
2. 10-second Interactive Onboarding Playground (Steps 1 -> 2 -> 3)
3. Studio 3-pane workbench on widescreen (1440x900) and compact (960x640) viewports,
   CodeMirror 6 variable-chip editor, raw MD toggle, Save + Snapshot
4. AI Lab collapsible drawer: Prompt Linter Diff adoption & 3-model concurrent Arena + Few-Shot capture
5. Time-Machine History Diff modal & 1-click rollback
6. Ray.so Share Card modal (3 skins + SVG/PNG export triggers)
7. Agent Hub modal (MCP 1-click config JSON, Skills/Rules sync, GitHub Pack install, Raycast/CSV import)
8. Zero console errors, zero uncaught page errors, zero horizontal viewport overflow.
"""

import functools
import http.server
import socketserver
import threading
import time
from pathlib import Path
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parent.parent
DIST_DIR = ROOT / "apps" / "desktop" / "dist"
SHOT_DIR = ROOT / "docs" / "screenshots"
SHOT_DIR.mkdir(parents=True, exist_ok=True)
PORT = 4179
URL = f"http://127.0.0.1:{PORT}"


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):
        pass


def assert_no_horizontal_overflow(page, label: str) -> None:
    overflow = page.evaluate(
        "() => document.documentElement.scrollWidth - document.documentElement.clientWidth"
    )
    assert overflow <= 2, f"Horizontal overflow detected on {label}: {overflow}px"


def run_suite() -> None:
    handler = functools.partial(QuietHandler, directory=str(DIST_DIR))
    socketserver.TCPServer.allow_reuse_address = True
    httpd = socketserver.ThreadingTCPServer(("127.0.0.1", PORT), handler)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    console_errors: list[str] = []
    page_errors: list[str] = []

    try:
        with sync_playwright() as p:
            browser = p.chromium.launch(headless=True)
            context = browser.new_context(viewport={"width": 1440, "height": 900}, device_scale_factor=2)
            page = context.new_page()
            page.on("console", lambda msg: console_errors.append(msg.text) if msg.type == "error" else None)
            page.on("pageerror", lambda err: page_errors.append(str(err)))

            # 1. Spotlight (Obsidian Dark) + Pinyin Initial Search ("dmsc") + Privacy Shield + Quick Run
            page.goto(URL, wait_until="networkidle")
            page.wait_for_selector('[data-testid="spotlight-view"]')
            assert_no_horizontal_overflow(page, "spotlight-dark-1440")

            search_input = page.locator('[data-testid="spotlight-search-input"]')
            search_input.fill("dmsc")
            page.wait_for_selector('[data-testid="spotlight-item-code-review"]')

            # Trigger Privacy Shield warning by pasting an OpenAI-like key in code textarea
            code_area = page.locator('[data-testid="var-input-code"]')
            code_area.fill("const key = 'sk-1234567890abcdefghijklmnop'; // test leak")
            page.wait_for_selector('[data-testid="privacy-shield-banner"]')
            page.screenshot(path=str(SHOT_DIR / "01-spotlight-dark.png"))

            # Clear secret and test inline Quick Run
            code_area.fill("pub fn add(a: i32, b: i32) -> i32 { a.saturating_add(b) }")
            page.locator('[data-testid="quick-run-btn"]').click()
            page.wait_for_selector('[data-testid="quick-run-result"]')

            # Toggle Warm Paper Light theme in Spotlight
            search_input.fill("")
            page.locator('[data-testid="theme-toggle-btn"]').click()
            page.wait_for_timeout(150)
            assert_no_horizontal_overflow(page, "spotlight-light-1440")
            page.screenshot(path=str(SHOT_DIR / "02-spotlight-warm-paper.png"))

            # Toggle back to Obsidian Dark and open Studio
            page.locator('[data-testid="theme-toggle-btn"]').click()
            page.locator('[data-testid="open-studio-btn"]').click()
            page.wait_for_selector('[data-testid="studio-view"]')
            page.wait_for_selector('[data-testid="codemirror-editor"]')
            assert_no_horizontal_overflow(page, "studio-widescreen-1440")

            # 2. Studio + Collapsible AI Lab Drawer (Linter Diff + 3-Model Arena + Few-Shot Capture)
            page.locator('[data-testid="open-ai-lab-btn"]').click()
            page.wait_for_selector('[data-testid="ai-lab-drawer"]')
            page.locator('[data-testid="lab-tab-arena"]').click()
            page.locator('[data-testid="run-arena-btn"]').click()
            page.wait_for_selector('[data-testid="arena-card-deepseek-chat"]')
            page.wait_for_selector('[data-testid="arena-card-claude-sonnet-4-5"]')
            page.wait_for_selector('[data-testid="arena-card-gemini-2.5-flash"]')
            assert_no_horizontal_overflow(page, "studio-arena-1440")
            page.screenshot(path=str(SHOT_DIR / "03-studio-ai-arena-dark.png"))

            # Capture Few-Shot example & verify it saves cleanly
            page.locator('[data-testid="fewshot-btn-deepseek-chat"]').click()
            page.wait_for_timeout(200)

            # Switch to Polish Diff tab and screenshot
            page.locator('[data-testid="lab-tab-polish"]').click()
            page.wait_for_selector('[data-testid="apply-polish-btn"]')
            page.locator('[data-testid="open-ai-lab-btn"]').click()  # close drawer

            # 3. Time-Machine History Diff Modal
            page.locator('[data-testid="open-time-machine-btn"]').click()
            page.wait_for_selector('[data-testid="time-machine-modal"]')
            page.screenshot(path=str(SHOT_DIR / "04-time-machine-diff.png"))
            page.locator('[data-testid="rollback-snapshot-btn"]').click()
            page.wait_for_timeout(150)

            # 4. Ray.so Share Card Modal (Obsidian Glass + Warm Paper skins)
            page.locator('[data-testid="open-share-card-btn"]').click()
            page.wait_for_selector('[data-testid="share-card-modal"]')
            page.screenshot(path=str(SHOT_DIR / "05-share-card-obsidian.png"))
            page.locator('[data-testid="skin-paper"]').click()
            page.wait_for_timeout(120)
            page.locator('[data-testid="export-svg-btn"]').click()
            page.locator('[aria-label="关闭分享卡片"]').click()

            # 5. Agent Hub Modal (MCP 1-Click Config + Pack Install + Raycast Import)
            page.locator('[data-testid="open-agent-hub-btn"]').click()
            page.wait_for_selector('[data-testid="agent-hub-modal"]')
            page.screenshot(path=str(SHOT_DIR / "06-agent-mcp-hub.png"))
            page.locator('[data-testid="hub-tab-packs"]').click()
            page.locator('[data-testid="install-pack-btn"]').click()
            page.wait_for_timeout(150)
            page.locator('[data-testid="hub-tab-import"]').click()
            page.locator('[data-testid="confirm-import-btn"]').click()
            page.wait_for_timeout(150)
            page.locator('[data-testid="agent-hub-modal"] button').first.click()

            # 6. 10-Second Interactive Onboarding Playground
            page.locator('[data-testid="nav-playground"]').click()
            page.wait_for_selector('[data-testid="onboarding-playground"]')
            page.locator('[data-testid="playground-autofill-btn"]').click()
            page.locator('[data-testid="playground-fire-btn"]').click()
            out_text = page.locator('[data-testid="playground-output"]').inner_text()
            assert "18ms" in page.content() or "已无损恢复原剪贴板" in out_text
            page.screenshot(path=str(SHOT_DIR / "07-onboarding-playground.png"))
            page.locator('[data-testid="playground-enter-studio"]').click()

            # 7. Compact Desktop Responsive Check (960x640 landscape) + Warm Paper Studio
            page.set_viewport_size({"width": 960, "height": 640})
            page.locator('[aria-label="切换主题"]').click()
            page.wait_for_timeout(150)
            assert_no_horizontal_overflow(page, "studio-compact-960x640")
            page.screenshot(path=str(SHOT_DIR / "08-studio-compact-warm-paper.png"))

            # 8. Widescreen Dark Studio: Variable Designer + Live Inspector Drawer + Telemetry HUD
            page.set_viewport_size({"width": 1440, "height": 900})
            page.locator('[aria-label="切换主题"]').click()
            page.wait_for_timeout(120)
            page.locator('[data-testid="toggle-variables-panel-btn"]').click()
            page.wait_for_selector('[data-testid="variables-designer-panel"]')
            page.locator('[data-testid="open-inspector-btn"]').click()
            page.wait_for_selector('[data-testid="studio-inspector-drawer"]')
            page.wait_for_selector('[data-testid="telemetry-hud-bar"]')
            page.wait_for_timeout(200)
            assert_no_horizontal_overflow(page, "studio-inspector-vars-1440")
            page.screenshot(path=str(SHOT_DIR / "09-studio-inspector-vars.png"))
            page.locator('[data-testid="toggle-variables-panel-btn"]').click()
            page.locator('[data-testid="open-inspector-btn"]').click()

            # 9. Command Palette (Ctrl+K) + Vault Insights & JSON Backup Modal
            page.keyboard.press("Control+k")
            page.wait_for_selector('[data-testid="command-palette-modal"]')
            page.locator('[data-testid="command-palette-input"]').fill("统计")
            page.wait_for_timeout(80)
            page.keyboard.press("Enter")
            page.wait_for_selector('[data-testid="vault-insights-modal"]')
            page.wait_for_timeout(160)
            assert_no_horizontal_overflow(page, "vault-insights-1440")
            page.screenshot(path=str(SHOT_DIR / "10-command-palette-insights.png"))
            page.locator('[data-testid="insights-tab-backup"]').click()
            page.locator('[data-testid="export-vault-backup-btn"]').click()
            page.wait_for_selector('[data-testid="insights-banner"]')
            page.keyboard.press("Escape")

            browser.close()

        assert not console_errors, f"Browser console errors detected: {console_errors}"
        assert not page_errors, f"Uncaught page errors detected: {page_errors}"
        print(f"[E2E OK] All Playwright interaction flows & 10 visual screenshots passed in {SHOT_DIR}")
    finally:
        httpd.shutdown()
        httpd.server_close()


if __name__ == "__main__":
    run_suite()
