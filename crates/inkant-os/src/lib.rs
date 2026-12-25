//! Platform-isolated OS integration layer (Windows-first, macOS & Linux ready):
//! - Default global hotkeys (never `Ctrl+Space` to avoid Chinese IME conflicts)
//! - Windows Win32 implementation (`WS_EX_TOOLWINDOW`, `GetForegroundWindow` /
//!   `SetForegroundWindow`, `SendInput`, terminal `Ctrl+Shift+V` detection,
//!   `ExcludeClipboardContentFromMonitorProcessing`, `GetClipboardSequenceNumber`)
//! - Lossless clipboard paste & restore transaction state machine with:
//!   * >5 MB payload circuit breaker
//!   * 80 ms delayed-rendering read timeout guard
//!   * Adaptive 300-500 ms restore wait (Electron/Web hosts vs native apps)
//!   * `changeCount` verification so newer clipboard writes are never overwritten.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum clipboard snapshot size to preserve (5 MiB) to avoid freezing on 4K images/tables.
pub const MAX_SNAPSHOT_BYTES: usize = 5 * 1024 * 1024;
/// Maximum allowed time to snapshot clipboard formats before tripping circuit breaker.
pub const SNAPSHOT_READ_TIMEOUT: Duration = Duration::from_millis(80);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum OsError {
    #[error("Clipboard write failed: {0}")]
    ClipboardWrite(String),
    #[error("Paste key injection failed: {0}")]
    PasteInjection(String),
    #[error("Platform operation unsupported: {0}")]
    Unsupported(String),
}

/// Platform host category used to tune paste shortcuts and restore delays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetAppKind {
    NativeApp,
    ElectronOrBrowser,
    Terminal,
}

/// Recommended keyboard chord for pasting into `target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PasteChord {
    CtrlV,
    CtrlShiftV,
    CmdV,
    ClipboardOnlyFallback,
}

/// Captured foreground window identity before showing the Spotlight popup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForegroundWindowInfo {
    pub native_handle: isize,
    pub process_name: String,
    pub app_kind: TargetAppKind,
}

/// OS environment health report returned to `inkant doctor` and Desktop Settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsDiagnostics {
    pub os: String,
    pub default_hotkey: String,
    pub session_type: String,
    pub supports_auto_paste: bool,
    pub notes: Vec<String>,
}

/// Returns the recommended default Spotlight hotkey for the current OS
/// (intentionally avoiding `Ctrl+Space` because it collides with Chinese IME toggles).
pub fn default_spotlight_hotkey() -> &'static str {
    "Alt+Space"
}

/// Returns runtime OS capabilities & guidance for Windows / macOS / Linux.
pub fn diagnose_os() -> OsDiagnostics {
    let os = std::env::consts::OS.to_string();
    #[cfg(target_os = "windows")]
    {
        OsDiagnostics {
            os,
            default_hotkey: default_spotlight_hotkey().to_string(),
            session_type: "win32".to_string(),
            supports_auto_paste: true,
            notes: vec![
                "Win32 WS_EX_TOOLWINDOW, SendInput (Ctrl+V / Terminal Ctrl+Shift+V), and Win+V history exclusion ready.".to_string(),
                "Zero global low-level keyboard hook (WH_KEYBOARD_LL) — clean against Defender/AV false positives.".to_string(),
            ],
        }
    }
    #[cfg(target_os = "macos")]
    {
        OsDiagnostics {
            os,
            default_hotkey: default_spotlight_hotkey().to_string(),
            session_type: "cocoa".to_string(),
            supports_auto_paste: true,
            notes: vec![
                "Requires Accessibility permission for CGEvent Cmd+V paste injection.".to_string(),
                "Uses NSPanel non-activating overlay with idempotent focus restore.".to_string(),
            ],
        }
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let is_wayland = std::env::var("WAYLAND_DISPLAY").is_ok()
            || std::env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false);
        let session = if is_wayland { "wayland" } else { "x11" };
        let notes = if is_wayland {
            vec![
                "Wayland blocks synthetic keystrokes by default; Inkant gracefully falls back to clipboard copy + toast unless wtype/ydotool is configured.".to_string(),
            ]
        } else {
            vec!["X11 session detected; clipboard + XTest paste path available.".to_string()]
        };
        OsDiagnostics {
            os,
            default_hotkey: default_spotlight_hotkey().to_string(),
            session_type: session.to_string(),
            supports_auto_paste: !is_wayland,
            notes,
        }
    }
}

/// Classifies a foreground process name (case-insensitive) for Windows/Linux/macOS tuning.
pub fn classify_process_name(process_name: &str) -> TargetAppKind {
    let lower = process_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "windowsterminal" | "wt" | "cmd" | "powershell" | "pwsh" | "alacritty" | "wezterm-gui"
        | "wezterm" | "kitty" | "ghostty" | "mintty" | "conhost" | "gnome-terminal" | "konsole"
        | "tabby" | "hyper" => TargetAppKind::Terminal,
        "code" | "cursor" | "windsurf" | "chrome" | "msedge" | "firefox" | "brave" | "arc"
        | "wechat" | "weixin" | "lark" | "feishu" | "slack" | "discord" | "obsidian"
        | "cherry-studio" | "notion" | "dingtalk" => TargetAppKind::ElectronOrBrowser,
        _ => TargetAppKind::NativeApp,
    }
}

/// Computes the safest paste chord for a given OS + foreground process type.
pub fn paste_chord_for(os: &str, app_kind: TargetAppKind, is_wayland: bool) -> PasteChord {
    if os == "macos" {
        return PasteChord::CmdV;
    }
    if os == "linux" && is_wayland {
        return PasteChord::ClipboardOnlyFallback;
    }
    match app_kind {
        TargetAppKind::Terminal => PasteChord::CtrlShiftV,
        TargetAppKind::NativeApp | TargetAppKind::ElectronOrBrowser => PasteChord::CtrlV,
    }
}

/// Computes adaptive restore delay so async clipboard consumers finish reading.
pub fn restore_delay_for(app_kind: TargetAppKind) -> Duration {
    match app_kind {
        TargetAppKind::NativeApp => Duration::from_millis(300),
        TargetAppKind::Terminal => Duration::from_millis(350),
        TargetAppKind::ElectronOrBrowser => Duration::from_millis(480),
    }
}

/// Captured pre-paste clipboard snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardSnapshot {
    pub payload: Vec<u8>,
    pub read_elapsed: Duration,
}

/// Outcome of executing a lossless paste transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RestoreOutcome {
    Restored,
    SkippedTooLarge,
    SkippedReadTimeout,
    SkippedChangedByOtherApp,
    SkippedNoPreviousContent,
}

/// Trait abstracting OS clipboard + paste injection for deterministic testing and
/// clean `#[cfg(target_os)]` platform implementations.
pub trait PasteBackend {
    fn snapshot_clipboard(&self) -> Option<ClipboardSnapshot>;
    /// Writes `text` with OS transient/concealed flags and returns the new sequence number.
    fn write_transient_text(&mut self, text: &str) -> Result<u64, OsError>;
    fn current_change_count(&self) -> u64;
    fn send_paste(&mut self, chord: PasteChord) -> Result<(), OsError>;
    fn restore_snapshot(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), OsError>;
}

/// Executes the lossless paste transaction state machine:
/// 1. Snapshot clipboard (with >5MB & 80ms circuit breakers)
/// 2. Write transient text & capture resulting `changeCount`
/// 3. Send OS paste chord (unless Wayland fallback)
/// 4. Restore previous clipboard ONLY if `changeCount` is still unchanged.
pub fn execute_paste_transaction<B: PasteBackend>(
    backend: &mut B,
    text: &str,
    chord: PasteChord,
) -> Result<RestoreOutcome, OsError> {
    let snapshot = backend.snapshot_clipboard();
    let skip_reason = match &snapshot {
        Some(s) if s.read_elapsed > SNAPSHOT_READ_TIMEOUT => {
            Some(RestoreOutcome::SkippedReadTimeout)
        }
        Some(s) if s.payload.len() > MAX_SNAPSHOT_BYTES => Some(RestoreOutcome::SkippedTooLarge),
        None => Some(RestoreOutcome::SkippedNoPreviousContent),
        _ => None,
    };

    let expected_change_count = backend.write_transient_text(text)?;
    if chord != PasteChord::ClipboardOnlyFallback {
        backend.send_paste(chord)?;
    }

    if let Some(reason) = skip_reason {
        return Ok(reason);
    }

    if backend.current_change_count() != expected_change_count {
        return Ok(RestoreOutcome::SkippedChangedByOtherApp);
    }

    if let Some(snap) = snapshot {
        backend.restore_snapshot(&snap)?;
    }
    Ok(RestoreOutcome::Restored)
}

/// Native Windows Win32 integration (compiled on `windows-msvc` / `windows-gnu`).
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub mod windows_win32 {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::Path;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND};
    use windows_sys::Win32::System::DataExchange::{
        GetClipboardSequenceNumber, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL,
        VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId,
        SetForegroundWindow, SetWindowLongPtrW, WS_EX_TOOLWINDOW,
    };

    /// Marks the Spotlight HWND with `WS_EX_TOOLWINDOW` so it stays out of Alt+Tab and taskbar.
    pub fn configure_tool_window(hwnd: isize) -> Result<(), OsError> {
        let handle = hwnd as HWND;
        // SAFETY: `hwnd` is a valid top-level window handle provided by Tauri on Windows.
        unsafe {
            let ex_style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
            SetWindowLongPtrW(handle, GWL_EXSTYLE, ex_style | (WS_EX_TOOLWINDOW as isize));
        }
        Ok(())
    }

    /// Snapshots the currently focused foreground window & classifies its process name.
    pub fn capture_foreground_window() -> Option<ForegroundWindowInfo> {
        // SAFETY: Win32 window/process query APIs with bounded stack buffers and handle cleanup.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            let process_name = if pid != 0 {
                let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !proc_handle.is_null() {
                    let mut buf = [0u16; 512];
                    let mut len = buf.len() as u32;
                    let ok = QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &mut len);
                    CloseHandle(proc_handle);
                    if ok != 0 && len > 0 {
                        let full = OsString::from_wide(&buf[..len as usize]);
                        Path::new(&full)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                }
            } else {
                String::new()
            };

            let app_kind = classify_process_name(&process_name);
            Some(ForegroundWindowInfo {
                native_handle: hwnd as isize,
                process_name,
                app_kind,
            })
        }
    }

    /// Restores focus back to the previously active Windows foreground window.
    pub fn restore_foreground_window(hwnd: isize) -> bool {
        // SAFETY: `hwnd` was captured via `GetForegroundWindow` moments earlier.
        unsafe { SetForegroundWindow(hwnd as HWND) != 0 }
    }

    /// Reads the monotonic Win32 clipboard sequence number (`changeCount`).
    pub fn clipboard_sequence_number() -> u64 {
        // SAFETY: Pure Win32 query with no pointer arguments.
        unsafe { GetClipboardSequenceNumber() as u64 }
    }

    /// Registers the standard Win+V clipboard-history exclusion format ID.
    pub fn exclude_clipboard_history_format_id() -> u32 {
        let mut wide: Vec<u16> = "ExcludeClipboardContentFromMonitorProcessing"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Null-terminated UTF-16 string passed to `RegisterClipboardFormatW`.
        unsafe { RegisterClipboardFormatW(wide.as_mut_ptr()) }
    }

    /// Injects `Ctrl+V` or `Ctrl+Shift+V` via Win32 `SendInput`.
    pub fn send_paste_chord(chord: PasteChord) -> Result<(), OsError> {
        let vk_v: u16 = 0x56;
        let key_event = |vk: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };

        let mut inputs = match chord {
            PasteChord::CtrlV => vec![
                key_event(VK_CONTROL, false),
                key_event(vk_v, false),
                key_event(vk_v, true),
                key_event(VK_CONTROL, true),
            ],
            PasteChord::CtrlShiftV => vec![
                key_event(VK_CONTROL, false),
                key_event(VK_SHIFT, false),
                key_event(vk_v, false),
                key_event(vk_v, true),
                key_event(VK_SHIFT, true),
                key_event(VK_CONTROL, true),
            ],
            PasteChord::ClipboardOnlyFallback => return Ok(()),
            PasteChord::CmdV => {
                return Err(OsError::Unsupported("CmdV is macOS-only".to_string()));
            }
        };

        // SAFETY: `inputs` is a contiguous initialized array of `INPUT` structs.
        let sent = unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_mut_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent as usize != inputs.len() {
            return Err(OsError::PasteInjection(format!(
                "SendInput sent {sent}/{} events",
                inputs.len()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockBackend {
        snapshot: Option<ClipboardSnapshot>,
        change_count: u64,
        external_change_during_paste: bool,
        restored: bool,
        last_chord: Option<PasteChord>,
    }

    impl PasteBackend for MockBackend {
        fn snapshot_clipboard(&self) -> Option<ClipboardSnapshot> {
            self.snapshot.clone()
        }

        fn write_transient_text(&mut self, _text: &str) -> Result<u64, OsError> {
            self.change_count += 1;
            Ok(self.change_count)
        }

        fn current_change_count(&self) -> u64 {
            self.change_count
        }

        fn send_paste(&mut self, chord: PasteChord) -> Result<(), OsError> {
            self.last_chord = Some(chord);
            if self.external_change_during_paste {
                self.change_count += 1;
            }
            Ok(())
        }

        fn restore_snapshot(&mut self, _snapshot: &ClipboardSnapshot) -> Result<(), OsError> {
            self.restored = true;
            Ok(())
        }
    }

    #[test]
    fn windows_terminal_uses_ctrl_shift_v_and_wechat_gets_longer_delay() {
        for term in [
            "WindowsTerminal.exe",
            "pwsh.exe",
            "cmd.exe",
            "wezterm-gui.exe",
        ] {
            let kind = classify_process_name(term);
            assert_eq!(kind, TargetAppKind::Terminal, "failed for {term}");
            assert_eq!(
                paste_chord_for("windows", kind, false),
                PasteChord::CtrlShiftV
            );
        }

        for host in [
            "WeChat.exe",
            "Code.exe",
            "Cursor.exe",
            "msedge.exe",
            "Feishu.exe",
        ] {
            let kind = classify_process_name(host);
            assert_eq!(kind, TargetAppKind::ElectronOrBrowser, "failed for {host}");
            assert_eq!(paste_chord_for("windows", kind, false), PasteChord::CtrlV);
            assert!(restore_delay_for(kind) >= Duration::from_millis(450));
        }

        assert_eq!(
            paste_chord_for("linux", TargetAppKind::NativeApp, true),
            PasteChord::ClipboardOnlyFallback
        );
    }

    #[test]
    fn skips_restore_when_payload_exceeds_5mb_or_read_times_out() {
        let mut big = MockBackend {
            snapshot: Some(ClipboardSnapshot {
                payload: vec![0u8; MAX_SNAPSHOT_BYTES + 1],
                read_elapsed: Duration::from_millis(5),
            }),
            change_count: 10,
            external_change_during_paste: false,
            restored: false,
            last_chord: None,
        };
        assert_eq!(
            execute_paste_transaction(&mut big, "hello", PasteChord::CtrlV).unwrap(),
            RestoreOutcome::SkippedTooLarge
        );
        assert!(!big.restored);

        let mut slow = MockBackend {
            snapshot: Some(ClipboardSnapshot {
                payload: b"excel delayed render".to_vec(),
                read_elapsed: Duration::from_millis(95),
            }),
            change_count: 10,
            external_change_during_paste: false,
            restored: false,
            last_chord: None,
        };
        assert_eq!(
            execute_paste_transaction(&mut slow, "hello", PasteChord::CtrlV).unwrap(),
            RestoreOutcome::SkippedReadTimeout
        );
        assert!(!slow.restored);
    }

    #[test]
    fn skips_restore_when_another_app_writes_clipboard_mid_transaction() {
        let mut backend = MockBackend {
            snapshot: Some(ClipboardSnapshot {
                payload: b"old".to_vec(),
                read_elapsed: Duration::from_millis(2),
            }),
            change_count: 10,
            external_change_during_paste: true,
            restored: false,
            last_chord: None,
        };
        let out = execute_paste_transaction(&mut backend, "hello", PasteChord::CtrlV).unwrap();
        assert_eq!(out, RestoreOutcome::SkippedChangedByOtherApp);
        assert!(!backend.restored);
    }

    #[test]
    fn restores_snapshot_when_safe_and_unchanged() {
        let mut backend = MockBackend {
            snapshot: Some(ClipboardSnapshot {
                payload: b"previous image".to_vec(),
                read_elapsed: Duration::from_millis(4),
            }),
            change_count: 10,
            external_change_during_paste: false,
            restored: false,
            last_chord: None,
        };
        let out =
            execute_paste_transaction(&mut backend, "prompt text", PasteChord::CtrlShiftV).unwrap();
        assert_eq!(out, RestoreOutcome::Restored);
        assert!(backend.restored);
        assert_eq!(backend.last_chord, Some(PasteChord::CtrlShiftV));
    }
}
