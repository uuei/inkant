//! Platform-isolated OS integration layer (Windows-first, macOS & Linux ready):
//! - Default global hotkeys (never `Ctrl+Space` to avoid Chinese IME conflicts)
//! - Windows Win32 implementation (`WS_EX_TOOLWINDOW` + clear `WS_EX_APPWINDOW` + `SWP_FRAMECHANGED`,
//!   `IsWindow`/`IsIconic`/`SW_RESTORE` focus restoration, `SendInput` with `MapVirtualKeyW` scan codes,
//!   modern terminal `Ctrl+Shift+V` vs classic console `Ctrl+V` classification, all 3 Win+V history/cloud
//!   exclusion format IDs, and `GetClipboardSequenceNumber`)
//! - Lossless clipboard paste & restore transaction state machine with:
//!   * Wayland / `ClipboardOnlyFallback` -> `RestoreOutcome::KeptForManualPaste` (never erases prompt)
//!   * Configurable `restore_delay` + global monotonic transaction generation (`AtomicU64`) against races
//!   * >5 MB payload circuit breaker & 80 ms delayed-rendering read timeout guard
//!   * `changeCount` verification so newer clipboard writes are never overwritten.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum clipboard snapshot size to preserve (5 MiB) to avoid freezing on 4K images/tables.
pub const MAX_SNAPSHOT_BYTES: usize = 5 * 1024 * 1024;
/// Maximum allowed time to snapshot clipboard formats before tripping circuit breaker.
pub const SNAPSHOT_READ_TIMEOUT: Duration = Duration::from_millis(80);

/// Global monotonic paste transaction generation used to prevent concurrent transactions
/// from clobbering each other's clipboard state.
static PASTE_TX_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Process-wide mutex serializing the `[snapshot_clipboard -> write_transient_text -> send_paste]`
/// critical section (and final restore check) while staying unlocked during `restore_delay`.
static PASTE_CRITICAL_LOCK: Mutex<()> = Mutex::new(());

/// Returns the current global paste transaction generation.
pub fn current_paste_generation() -> u64 {
    PASTE_TX_GENERATION.load(Ordering::Acquire)
}

/// Advances the global paste transaction generation (superseding any in-flight delayed restore).
pub fn bump_paste_generation() -> u64 {
    PASTE_TX_GENERATION.fetch_add(1, Ordering::AcqRel) + 1
}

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
    /// Modern terminals expecting `Ctrl+Shift+V` on Windows/Linux (Windows Terminal, Alacritty, WezTerm, etc.).
    Terminal,
    /// Classic Windows console hosts (`cmd`, `conhost`, `powershell`, `pwsh`) expecting `Ctrl+V`.
    ClassicConsole,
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
                "Win32 WS_EX_TOOLWINDOW, SendInput (Ctrl+V / Terminal Ctrl+Shift+V), and Win+V 3-format history exclusion ready.".to_string(),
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
        let has_x11_display = std::env::var("DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        let session = if is_wayland {
            "wayland"
        } else if has_x11_display {
            "x11"
        } else {
            "headless"
        };
        let notes = if is_wayland {
            vec![
                "Wayland blocks synthetic keystrokes by default; Inkant keeps copied prompts on the clipboard (`KeptForManualPaste`) without erasing them.".to_string(),
            ]
        } else if has_x11_display {
            vec!["X11 session detected; clipboard + XTest paste path available.".to_string()]
        } else {
            vec!["No active X11/Wayland display detected; clipboard fallback only.".to_string()]
        };
        OsDiagnostics {
            os,
            default_hotkey: default_spotlight_hotkey().to_string(),
            session_type: session.to_string(),
            supports_auto_paste: !is_wayland && has_x11_display,
            notes,
        }
    }
}

/// Classifies a foreground process name (case-insensitive) for Windows/Linux/macOS tuning:
/// - Modern terminals (`WindowsTerminal`, `wt`, `alacritty`, `wezterm`, etc.) -> `Terminal` (`Ctrl+Shift+V`)
/// - Classic consoles (`cmd`, `conhost`, `powershell`, `pwsh`) -> `ClassicConsole` (`Ctrl+V`)
/// - Electron / Web hosts -> `ElectronOrBrowser` (`Ctrl+V` + extended 480ms restore delay)
/// - Everything else -> `NativeApp` (`Ctrl+V` + 300ms restore delay).
pub fn classify_process_name(process_name: &str) -> TargetAppKind {
    let lower = process_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "windowsterminal" | "wt" | "alacritty" | "wezterm-gui" | "wezterm" | "kitty"
        | "ghostty" | "mintty" | "gnome-terminal" | "konsole" | "tabby" | "hyper" => {
            TargetAppKind::Terminal
        }
        "cmd" | "conhost" | "powershell" | "pwsh" => TargetAppKind::ClassicConsole,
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
        TargetAppKind::ClassicConsole
        | TargetAppKind::NativeApp
        | TargetAppKind::ElectronOrBrowser => PasteChord::CtrlV,
    }
}

/// Computes adaptive restore delay so async clipboard consumers finish reading.
pub fn restore_delay_for(app_kind: TargetAppKind) -> Duration {
    match app_kind {
        TargetAppKind::NativeApp => Duration::from_millis(300),
        TargetAppKind::Terminal | TargetAppKind::ClassicConsole => Duration::from_millis(350),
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
    /// Clipboard fallback mode (e.g. Wayland): kept the freshly written prompt on the clipboard
    /// for manual paste and intentionally skipped rollback.
    KeptForManualPaste,
    SkippedTooLarge,
    SkippedReadTimeout,
    SkippedChangedByOtherApp,
    SkippedNoPreviousContent,
    /// A newer paste transaction started before this transaction's restore window completed.
    SkippedSuperseded,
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

/// Executes the lossless paste transaction state machine with zero restore delay
/// (for fast unit tests or callers handling delay externally).
pub fn execute_paste_transaction<B: PasteBackend>(
    backend: &mut B,
    text: &str,
    chord: PasteChord,
) -> Result<RestoreOutcome, OsError> {
    execute_paste_transaction_with_delay(backend, text, chord, Duration::ZERO)
}

/// Executes the lossless paste transaction state machine:
/// 1. Bumps global monotonic transaction generation (`AtomicU64`)
/// 2. For `ClipboardOnlyFallback`, writes text and immediately returns `KeptForManualPaste`
///    without ever restoring/erasing the prompt!
/// 3. Snapshots clipboard (with >5 MiB & 80 ms circuit breakers)
/// 4. Writes transient text & captures resulting `changeCount`
/// 5. Sends OS paste chord & waits `restore_delay` so async hosts read the pasted text
/// 6. Restores previous clipboard ONLY if generation is still current AND `changeCount` is unchanged.
pub fn execute_paste_transaction_with_delay<B: PasteBackend>(
    backend: &mut B,
    text: &str,
    chord: PasteChord,
    restore_delay: Duration,
) -> Result<RestoreOutcome, OsError> {
    let (tx_gen, snapshot, skip_reason, expected_change_count) = {
        let _critical_guard = PASTE_CRITICAL_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tx_gen = bump_paste_generation();

        if chord == PasteChord::ClipboardOnlyFallback {
            backend.write_transient_text(text)?;
            return Ok(RestoreOutcome::KeptForManualPaste);
        }

        let snapshot = backend.snapshot_clipboard();
        let skip_reason = match &snapshot {
            Some(s) if s.read_elapsed > SNAPSHOT_READ_TIMEOUT => {
                Some(RestoreOutcome::SkippedReadTimeout)
            }
            Some(s) if s.payload.len() > MAX_SNAPSHOT_BYTES => {
                Some(RestoreOutcome::SkippedTooLarge)
            }
            None => Some(RestoreOutcome::SkippedNoPreviousContent),
            _ => None,
        };

        let expected_change_count = backend.write_transient_text(text)?;
        backend.send_paste(chord)?;
        (tx_gen, snapshot, skip_reason, expected_change_count)
    };

    if let Some(reason) = skip_reason {
        return Ok(reason);
    }

    if !restore_delay.is_zero() {
        std::thread::sleep(restore_delay);
    }

    let _restore_guard = PASTE_CRITICAL_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    if current_paste_generation() != tx_gen {
        return Ok(RestoreOutcome::SkippedSuperseded);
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
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput, VK_CONTROL, VK_LWIN, VK_MENU,
        VK_RWIN, VK_SHIFT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, IsIconic,
        IsWindow, SW_RESTORE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };

    /// All 3 standard Windows 10/11 Win+V clipboard history & cloud sync exclusion formats.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ClipboardExclusionFormats {
        pub exclude_from_monitor: u32,
        pub can_include_in_history: u32,
        pub can_upload_to_cloud: u32,
    }

    fn register_clipboard_format_name(name: &str) -> u32 {
        let mut wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Null-terminated UTF-16 string passed to `RegisterClipboardFormatW`.
        unsafe { RegisterClipboardFormatW(wide.as_mut_ptr()) }
    }

    /// Marks the Spotlight HWND with `WS_EX_TOOLWINDOW`, clears `WS_EX_APPWINDOW`,
    /// and invokes `SetWindowPos(..., SWP_FRAMECHANGED)` so Windows immediately hides
    /// it from both Alt+Tab and the taskbar.
    pub fn configure_tool_window(hwnd: isize) -> Result<(), OsError> {
        if hwnd == 0 {
            return Err(OsError::Unsupported("Null HWND".to_string()));
        }
        let handle = hwnd as HWND;
        // SAFETY: `hwnd` is checked with `IsWindow` before mutating its extended styles.
        unsafe {
            if IsWindow(handle) == 0 {
                return Err(OsError::Unsupported(
                    "Invalid or destroyed HWND".to_string(),
                ));
            }
            #[cfg(target_pointer_width = "64")]
            {
                let ex_style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
                let new_style =
                    (ex_style & !(WS_EX_APPWINDOW as isize)) | (WS_EX_TOOLWINDOW as isize);
                SetWindowLongPtrW(handle, GWL_EXSTYLE, new_style);
            }
            #[cfg(target_pointer_width = "32")]
            {
                let ex_style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
                let new_style = (ex_style & !(WS_EX_APPWINDOW as i32)) | (WS_EX_TOOLWINDOW as i32);
                SetWindowLongPtrW(handle, GWL_EXSTYLE, new_style);
            }
            SetWindowPos(
                handle,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        Ok(())
    }

    /// Snapshots the currently focused foreground window & classifies its process name.
    pub fn capture_foreground_window() -> Option<ForegroundWindowInfo> {
        // SAFETY: Win32 window/process query APIs with bounded buffers and handle cleanup.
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
                    let mut buf = [0u16; 2048];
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

    /// Restores focus back to the previously active Windows foreground window,
    /// validating `IsWindow` and restoring minimized windows (`IsIconic -> SW_RESTORE`).
    pub fn restore_foreground_window(hwnd: isize) -> bool {
        if hwnd == 0 {
            return false;
        }
        let handle = hwnd as HWND;
        // SAFETY: `IsWindow` validates `handle` before calling `IsIconic`/`ShowWindow`/`SetForegroundWindow`.
        unsafe {
            if IsWindow(handle) == 0 {
                return false;
            }
            if IsIconic(handle) != 0 {
                ShowWindow(handle, SW_RESTORE);
            }
            SetForegroundWindow(handle) != 0
        }
    }

    /// Reads the monotonic Win32 clipboard sequence number (`changeCount`).
    pub fn clipboard_sequence_number() -> u64 {
        // SAFETY: Pure Win32 query with no pointer arguments.
        unsafe { GetClipboardSequenceNumber() as u64 }
    }

    /// Registers the Win+V monitor exclusion format ID (`ExcludeClipboardContentFromMonitorProcessing`).
    pub fn exclude_clipboard_history_format_id() -> u32 {
        register_clipboard_format_name("ExcludeClipboardContentFromMonitorProcessing")
    }

    /// Registers all 3 Windows 10/11 Win+V clipboard history & cloud sync exclusion formats:
    /// - `ExcludeClipboardContentFromMonitorProcessing`
    /// - `CanIncludeInClipboardHistory`
    /// - `CanUploadClipboardDataToCloud`
    pub fn register_clipboard_exclusion_formats() -> ClipboardExclusionFormats {
        ClipboardExclusionFormats {
            exclude_from_monitor: register_clipboard_format_name(
                "ExcludeClipboardContentFromMonitorProcessing",
            ),
            can_include_in_history: register_clipboard_format_name("CanIncludeInClipboardHistory"),
            can_upload_to_cloud: register_clipboard_format_name("CanUploadClipboardDataToCloud"),
        }
    }

    /// Injects `Ctrl+V` or `Ctrl+Shift+V` via Win32 `SendInput`:
    /// - Checks `GetAsyncKeyState` and releases any currently held physical modifier keys
    ///   (`Alt`, `Shift`, `LWin`, `RWin`, `Ctrl`) first so fast `Alt+Space -> Enter` or
    ///   `Ctrl+Enter` transitions never synthesize unintended chords (like `Ctrl+Alt+V`).
    /// - Populates hardware scan codes via `MapVirtualKeyW` for Electron/RDP compatibility.
    pub fn send_paste_chord(chord: PasteChord) -> Result<(), OsError> {
        let vk_v: u16 = 0x56;
        let key_event = |vk: u16, up: bool| {
            // SAFETY: Pure Win32 virtual-key to scan-code lookup.
            let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) as u16 };
            let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
            if vk == VK_LWIN || vk == VK_RWIN {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        };

        if chord == PasteChord::ClipboardOnlyFallback {
            return Ok(());
        }
        if chord == PasteChord::CmdV {
            return Err(OsError::Unsupported("CmdV is macOS-only".to_string()));
        }

        let mut inputs = Vec::with_capacity(11);
        for mod_vk in [VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_CONTROL] {
            // SAFETY: Pure Win32 async key state query; MSB (0x8000) indicates key currently down.
            let state = unsafe { GetAsyncKeyState(mod_vk as i32) as u16 };
            if (state & 0x8000) != 0 {
                inputs.push(key_event(mod_vk, true));
            }
        }

        match chord {
            PasteChord::CtrlV => {
                inputs.push(key_event(VK_CONTROL, false));
                inputs.push(key_event(vk_v, false));
                inputs.push(key_event(vk_v, true));
                inputs.push(key_event(VK_CONTROL, true));
            }
            PasteChord::CtrlShiftV => {
                inputs.push(key_event(VK_CONTROL, false));
                inputs.push(key_event(VK_SHIFT, false));
                inputs.push(key_event(vk_v, false));
                inputs.push(key_event(vk_v, true));
                inputs.push(key_event(VK_SHIFT, true));
                inputs.push(key_event(VK_CONTROL, true));
            }
            PasteChord::ClipboardOnlyFallback | PasteChord::CmdV => unreachable!(),
        }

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
    use std::sync::Mutex;

    static PASTE_TEST_MUTEX: Mutex<()> = Mutex::new(());

    struct MockBackend {
        snapshot: Option<ClipboardSnapshot>,
        change_count: u64,
        external_change_during_paste: bool,
        supersede_during_paste: bool,
        restored: bool,
        last_chord: Option<PasteChord>,
        written_text: Option<String>,
    }

    impl MockBackend {
        fn new(snapshot: Option<ClipboardSnapshot>) -> Self {
            Self {
                snapshot,
                change_count: 10,
                external_change_during_paste: false,
                supersede_during_paste: false,
                restored: false,
                last_chord: None,
                written_text: None,
            }
        }
    }

    impl PasteBackend for MockBackend {
        fn snapshot_clipboard(&self) -> Option<ClipboardSnapshot> {
            self.snapshot.clone()
        }

        fn write_transient_text(&mut self, text: &str) -> Result<u64, OsError> {
            self.written_text = Some(text.to_string());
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
            if self.supersede_during_paste {
                bump_paste_generation();
            }
            Ok(())
        }

        fn restore_snapshot(&mut self, _snapshot: &ClipboardSnapshot) -> Result<(), OsError> {
            self.restored = true;
            Ok(())
        }
    }

    #[test]
    fn distinguishes_modern_terminals_from_classic_consoles_and_electron_hosts() {
        for modern in [
            "WindowsTerminal.exe",
            "wt.exe",
            "alacritty.exe",
            "wezterm-gui.exe",
            "wezterm.exe",
        ] {
            let kind = classify_process_name(modern);
            assert_eq!(kind, TargetAppKind::Terminal, "failed for {modern}");
            assert_eq!(
                paste_chord_for("windows", kind, false),
                PasteChord::CtrlShiftV
            );
        }

        for classic in ["cmd.exe", "conhost.exe", "powershell.exe", "pwsh.exe"] {
            let kind = classify_process_name(classic);
            assert_eq!(kind, TargetAppKind::ClassicConsole, "failed for {classic}");
            assert_eq!(paste_chord_for("windows", kind, false), PasteChord::CtrlV);
            assert_eq!(restore_delay_for(kind), Duration::from_millis(350));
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
    fn clipboard_only_fallback_keeps_prompt_and_never_restores_old_clipboard() {
        let _guard = PASTE_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut backend = MockBackend::new(Some(ClipboardSnapshot {
            payload: b"previous clipboard".to_vec(),
            read_elapsed: Duration::from_millis(1),
        }));
        let out = execute_paste_transaction(
            &mut backend,
            "fresh prompt",
            PasteChord::ClipboardOnlyFallback,
        )
        .unwrap();
        assert_eq!(out, RestoreOutcome::KeptForManualPaste);
        assert!(!backend.restored);
        assert_eq!(backend.written_text.as_deref(), Some("fresh prompt"));
        assert!(backend.last_chord.is_none());
    }

    #[test]
    fn skips_restore_when_payload_exceeds_5mb_or_read_times_out() {
        let _guard = PASTE_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut big = MockBackend::new(Some(ClipboardSnapshot {
            payload: vec![0u8; MAX_SNAPSHOT_BYTES + 1],
            read_elapsed: Duration::from_millis(5),
        }));
        assert_eq!(
            execute_paste_transaction(&mut big, "hello", PasteChord::CtrlV).unwrap(),
            RestoreOutcome::SkippedTooLarge
        );
        assert!(!big.restored);

        let mut slow = MockBackend::new(Some(ClipboardSnapshot {
            payload: b"excel delayed render".to_vec(),
            read_elapsed: Duration::from_millis(95),
        }));
        assert_eq!(
            execute_paste_transaction(&mut slow, "hello", PasteChord::CtrlV).unwrap(),
            RestoreOutcome::SkippedReadTimeout
        );
        assert!(!slow.restored);
    }

    #[test]
    fn skips_restore_when_another_app_or_newer_tx_supersedes() {
        let _guard = PASTE_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut backend = MockBackend::new(Some(ClipboardSnapshot {
            payload: b"old".to_vec(),
            read_elapsed: Duration::from_millis(2),
        }));
        backend.external_change_during_paste = true;
        let out = execute_paste_transaction(&mut backend, "hello", PasteChord::CtrlV).unwrap();
        assert_eq!(out, RestoreOutcome::SkippedChangedByOtherApp);
        assert!(!backend.restored);

        let mut superseded = MockBackend::new(Some(ClipboardSnapshot {
            payload: b"old".to_vec(),
            read_elapsed: Duration::from_millis(2),
        }));
        superseded.supersede_during_paste = true;
        let out2 = execute_paste_transaction(&mut superseded, "hello", PasteChord::CtrlV).unwrap();
        assert_eq!(out2, RestoreOutcome::SkippedSuperseded);
        assert!(!superseded.restored);
    }

    #[test]
    fn restores_snapshot_after_configured_delay_when_safe_and_unchanged() {
        let _guard = PASTE_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let mut backend = MockBackend::new(Some(ClipboardSnapshot {
            payload: b"previous image".to_vec(),
            read_elapsed: Duration::from_millis(4),
        }));
        let out = execute_paste_transaction_with_delay(
            &mut backend,
            "prompt text",
            PasteChord::CtrlShiftV,
            Duration::from_millis(5),
        )
        .unwrap();
        assert_eq!(out, RestoreOutcome::Restored);
        assert!(backend.restored);
        assert_eq!(backend.last_chord, Some(PasteChord::CtrlShiftV));
    }

    #[test]
    fn concurrent_paste_transactions_serialize_critical_section_and_supersede_cleanly() {
        use std::sync::Arc;

        let _guard = PASTE_TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());

        #[derive(Default)]
        struct SharedClip {
            content: Vec<u8>,
            change_count: u64,
            trace: Vec<&'static str>,
        }

        struct ConcurrentBackend {
            tag: &'static str,
            shared: Arc<Mutex<SharedClip>>,
            paste_hold: Duration,
        }

        impl PasteBackend for ConcurrentBackend {
            fn snapshot_clipboard(&self) -> Option<ClipboardSnapshot> {
                let mut s = self.shared.lock().unwrap();
                s.trace.push(match self.tag {
                    "t1" => "t1-snapshot",
                    _ => "t2-snapshot",
                });
                Some(ClipboardSnapshot {
                    payload: s.content.clone(),
                    read_elapsed: Duration::from_millis(1),
                })
            }

            fn write_transient_text(&mut self, text: &str) -> Result<u64, OsError> {
                let mut s = self.shared.lock().unwrap();
                s.trace.push(match self.tag {
                    "t1" => "t1-write",
                    _ => "t2-write",
                });
                s.content = text.as_bytes().to_vec();
                s.change_count += 1;
                Ok(s.change_count)
            }

            fn current_change_count(&self) -> u64 {
                self.shared.lock().unwrap().change_count
            }

            fn send_paste(&mut self, _chord: PasteChord) -> Result<(), OsError> {
                if !self.paste_hold.is_zero() {
                    std::thread::sleep(self.paste_hold);
                }
                let mut s = self.shared.lock().unwrap();
                s.trace.push(match self.tag {
                    "t1" => "t1-paste",
                    _ => "t2-paste",
                });
                Ok(())
            }

            fn restore_snapshot(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), OsError> {
                let mut s = self.shared.lock().unwrap();
                s.trace.push(match self.tag {
                    "t1" => "t1-restore",
                    _ => "t2-restore",
                });
                s.content = snapshot.payload.clone();
                s.change_count += 1;
                Ok(())
            }
        }

        let shared = Arc::new(Mutex::new(SharedClip {
            content: b"original".to_vec(),
            change_count: 1,
            trace: Vec::new(),
        }));

        let s1 = Arc::clone(&shared);
        let s2 = Arc::clone(&shared);
        let (r1, r2) = std::thread::scope(|scope| {
            let h1 = scope.spawn(move || {
                let mut b1 = ConcurrentBackend {
                    tag: "t1",
                    shared: s1,
                    paste_hold: Duration::from_millis(25),
                };
                execute_paste_transaction_with_delay(
                    &mut b1,
                    "prompt-1",
                    PasteChord::CtrlV,
                    Duration::from_millis(80),
                )
            });
            std::thread::sleep(Duration::from_millis(5));
            let h2 = scope.spawn(move || {
                let mut b2 = ConcurrentBackend {
                    tag: "t2",
                    shared: s2,
                    paste_hold: Duration::ZERO,
                };
                execute_paste_transaction_with_delay(
                    &mut b2,
                    "prompt-2",
                    PasteChord::CtrlV,
                    Duration::from_millis(15),
                )
            });
            (h1.join().unwrap().unwrap(), h2.join().unwrap().unwrap())
        });

        assert_eq!(r1, RestoreOutcome::SkippedSuperseded);
        assert_eq!(r2, RestoreOutcome::Restored);

        let trace = shared.lock().unwrap().trace.clone();
        // Critical sections must NOT interleave!
        assert_eq!(
            trace,
            vec![
                "t1-snapshot",
                "t1-write",
                "t1-paste",
                "t2-snapshot",
                "t2-write",
                "t2-paste",
                "t2-restore",
            ]
        );
    }
}
