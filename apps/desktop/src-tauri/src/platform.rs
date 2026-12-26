//! Platform-isolated desktop OS helpers for Inkant (Windows-first, macOS & Linux ready):
//! - Private directory creation with Unix `0700` permissions
//! - Spotlight Win32 tool-window styling (`WS_EX_TOOLWINDOW`, cleared `WS_EX_APPWINDOW`)
//! - Foreground window capture & pre-hide restoration with `GetForegroundWindow()` verification
//!   (degrades gracefully to `ClipboardOnlyFallback` if focus did not arrive within 100ms)
//! - Real system clipboard read (`read_system_clipboard_text`)
//! - Lossless paste & delayed clipboard restore transaction backed by `inkant_os::execute_paste_transaction_with_delay`,
//!   with proper Win32 `CloseClipboard()` before `clipboard_sequence_number()`, 60ms macOS focus buffer,
//!   and Linux X11 `xsel`-first non-blocking clipboard writes with clean child reaping.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use inkant_os::{
    ClipboardSnapshot, ForegroundWindowInfo, MAX_SNAPSHOT_BYTES, OsError, PasteBackend, PasteChord,
    RestoreOutcome, TargetAppKind, execute_paste_transaction_with_delay, paste_chord_for,
    restore_delay_for,
};

/// Creates `path` (and missing parent directories) and restricts permissions to `0700` on Unix.
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Applies OS-specific floating tool-window styling to the Spotlight window
/// (on Windows: `WS_EX_TOOLWINDOW`, clearing `WS_EX_APPWINDOW` + `SWP_FRAMECHANGED`).
pub fn apply_spotlight_window_style(window: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        if let Ok(hwnd) = window.hwnd()
            && let Err(err) = inkant_os::windows_win32::configure_tool_window(hwnd.0 as isize)
        {
            tracing::warn!("Failed to apply Win32 Spotlight tool-window style: {err}");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
    }
}

/// Captures the currently active foreground window before raising Spotlight.
pub fn capture_active_foreground_window() -> Option<ForegroundWindowInfo> {
    #[cfg(target_os = "windows")]
    {
        inkant_os::windows_win32::capture_foreground_window()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Initiates foreground focus restoration BEFORE hiding the Spotlight window so Windows
/// `SetForegroundWindow` executes while Inkant still owns foreground privilege (avoiding
/// `ForegroundLockTimeout` rejections).
pub fn prepare_focus_restore_before_hide(foreground: Option<&ForegroundWindowInfo>) {
    #[cfg(target_os = "windows")]
    {
        if let Some(fg) = foreground {
            let _ = inkant_os::windows_win32::restore_foreground_window(fg.native_handle);
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = foreground;
    }
}

/// Reads plain UTF-8 text from the OS clipboard, returning `None` cleanly on empty clipboard,
/// unsupported environments, or non-text payloads (never errors/panics).
pub fn read_system_clipboard_text() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        win32_clipboard::read_text()
    }
    #[cfg(target_os = "macos")]
    {
        unix_clipboard::read_macos_clipboard()
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        unix_clipboard::read_linux_clipboard()
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        None
    }
}

/// Verifies focus arrival and executes the lossless clipboard paste + adaptive delayed
/// restore state machine from `inkant-os`.
pub fn perform_os_paste(
    text: &str,
    foreground: Option<&ForegroundWindowInfo>,
) -> Result<RestoreOutcome, String> {
    let app_kind = foreground
        .map(|f| f.app_kind)
        .unwrap_or(TargetAppKind::NativeApp);

    #[cfg(target_os = "windows")]
    {
        let chord = if let Some(fg) = foreground {
            let focus_ready = win32_clipboard::wait_for_foreground_window(
                fg.native_handle,
                Duration::from_millis(100),
            );
            if focus_ready {
                paste_chord_for("windows", app_kind, false)
            } else {
                tracing::warn!(
                    "Target window did not regain foreground focus within 100ms; degrading to ClipboardOnlyFallback"
                );
                PasteChord::ClipboardOnlyFallback
            }
        } else {
            // No target foreground window was captured (e.g. first launch or returning from Studio):
            // wait 50ms for Spotlight hide to settle and degrade safely to ClipboardOnlyFallback so
            // we never inject blind Ctrl+V into an unknown window or erase the clipboard (#41 Med#7).
            std::thread::sleep(Duration::from_millis(50));
            tracing::debug!(
                "No prior foreground window captured on Windows; degrading to ClipboardOnlyFallback"
            );
            PasteChord::ClipboardOnlyFallback
        };
        let delay = restore_delay_for(app_kind);
        let mut backend = win32_clipboard::Win32PasteBackend;
        execute_paste_transaction_with_delay(&mut backend, text, chord, delay)
            .map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    {
        let _ = foreground;
        // Allow macOS WindowServer to complete focus handoff back to the previous app after hide().
        std::thread::sleep(Duration::from_millis(60));
        let chord = paste_chord_for("macos", app_kind, false);
        let delay = restore_delay_for(app_kind);
        let mut backend = unix_clipboard::UnixPasteBackend::new(false);
        execute_paste_transaction_with_delay(&mut backend, text, chord, delay)
            .map_err(|e| e.to_string())
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = foreground;
        let is_wayland = unix_clipboard::is_wayland_session();
        let has_x11 = std::env::var("DISPLAY").is_ok_and(|v| !v.is_empty());
        let chord = if is_wayland || !has_x11 || !unix_clipboard::command_exists("xdotool") {
            PasteChord::ClipboardOnlyFallback
        } else {
            // Allow X11 window manager to complete focus handoff back to the previous app after hide() (#41 Med#7).
            std::thread::sleep(Duration::from_millis(50));
            paste_chord_for("linux", app_kind, false)
        };
        let delay = restore_delay_for(app_kind);
        let mut backend = unix_clipboard::UnixPasteBackend::new(is_wayland);
        execute_paste_transaction_with_delay(&mut backend, text, chord, delay)
            .map_err(|e| e.to_string())
    }

    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let _ = (text, app_kind);
        Ok(RestoreOutcome::KeptForManualPaste)
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod win32_clipboard {
    use super::*;
    use std::ptr;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    const CF_UNICODETEXT: u32 = 13;

    /// Polls `GetForegroundWindow()` until `expected_hwnd` becomes foreground or `timeout` elapses.
    pub fn wait_for_foreground_window(expected_hwnd: isize, timeout: Duration) -> bool {
        if expected_hwnd == 0 {
            return false;
        }
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: Pure Win32 query taking no arguments.
            let current = unsafe { GetForegroundWindow() as isize };
            if current == expected_hwnd {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    struct ClipboardGuard;

    impl ClipboardGuard {
        fn open() -> Result<Self, OsError> {
            for attempt in 0..5u64 {
                // SAFETY: `OpenClipboard(null)` opens the shared clipboard for the current task.
                let ok = unsafe { OpenClipboard(ptr::null_mut()) };
                if ok != 0 {
                    return Ok(Self);
                }
                if attempt < 4 {
                    std::thread::sleep(Duration::from_millis(12 * (attempt + 1)));
                }
            }
            Err(OsError::ClipboardWrite(
                "OpenClipboard failed after retries".to_string(),
            ))
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Paired with successful `OpenClipboard` in `ClipboardGuard::open`.
            unsafe {
                CloseClipboard();
            }
        }
    }

    fn alloc_global_bytes(bytes: &[u8]) -> Result<HGLOBAL, OsError> {
        // SAFETY: `GlobalAlloc`/`GlobalLock`/`copy_nonoverlapping`/`GlobalUnlock` operate on a
        // freshly allocated movable global buffer of exact length `bytes.len()`.
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if hmem.is_null() {
                return Err(OsError::ClipboardWrite("GlobalAlloc failed".to_string()));
            }
            let ptr_dst = GlobalLock(hmem) as *mut u8;
            if ptr_dst.is_null() {
                GlobalFree(hmem);
                return Err(OsError::ClipboardWrite("GlobalLock failed".to_string()));
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), ptr_dst, bytes.len());
            GlobalUnlock(hmem);
            Ok(hmem)
        }
    }

    fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<(), OsError> {
        let hmem = alloc_global_bytes(bytes)?;
        // SAFETY: Clipboard is open via `ClipboardGuard`; on success Windows owns `hmem`.
        let res = unsafe { SetClipboardData(format, hmem as HANDLE) };
        if res.is_null() {
            // SAFETY: `SetClipboardData` failed, so we remain responsible for freeing `hmem`.
            unsafe {
                GlobalFree(hmem);
            }
            return Err(OsError::ClipboardWrite(format!(
                "SetClipboardData failed for format {format}"
            )));
        }
        Ok(())
    }

    pub fn read_text() -> Option<String> {
        let _guard = ClipboardGuard::open().ok()?;
        // SAFETY: Clipboard is open; `GetClipboardData(CF_UNICODETEXT)` returns a Windows-owned handle.
        unsafe {
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                return None;
            }
            let hmem = handle as HGLOBAL;
            let byte_len = GlobalSize(hmem);
            if byte_len == 0 || byte_len > MAX_SNAPSHOT_BYTES + 2 {
                return None;
            }
            let ptr_src = GlobalLock(hmem) as *const u16;
            if ptr_src.is_null() {
                return None;
            }
            let max_u16 = byte_len / 2;
            let slice = std::slice::from_raw_parts(ptr_src, max_u16);
            let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let text = String::from_utf16_lossy(&slice[..nul_pos]);
            GlobalUnlock(hmem);
            if text.is_empty() { None } else { Some(text) }
        }
    }

    fn write_unicode_text(text: &str, exclude_history: bool) -> Result<u64, OsError> {
        let guard = ClipboardGuard::open()?;
        // SAFETY: Clipboard is held open by `guard`.
        if unsafe { EmptyClipboard() } == 0 {
            return Err(OsError::ClipboardWrite("EmptyClipboard failed".to_string()));
        }

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Reinterpreting `Vec<u16>` as little-endian bytes of exact byte length `wide.len() * 2`.
        let bytes =
            unsafe { std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2) };
        set_clipboard_bytes(CF_UNICODETEXT, bytes)?;

        if exclude_history {
            let excl = inkant_os::windows_win32::register_clipboard_exclusion_formats();
            let dword_zero = 0u32.to_ne_bytes();
            if excl.exclude_from_monitor != 0 {
                let _ = set_clipboard_bytes(excl.exclude_from_monitor, &dword_zero);
            }
            if excl.can_include_in_history != 0 {
                let _ = set_clipboard_bytes(excl.can_include_in_history, &dword_zero);
            }
            if excl.can_upload_to_cloud != 0 {
                let _ = set_clipboard_bytes(excl.can_upload_to_cloud, &dword_zero);
            }
        }

        // Explicitly close clipboard BEFORE sampling `GetClipboardSequenceNumber()` so the
        // sequence number reflects the final committed clipboard state.
        drop(guard);
        Ok(inkant_os::windows_win32::clipboard_sequence_number())
    }

    pub struct Win32PasteBackend;

    impl PasteBackend for Win32PasteBackend {
        fn snapshot_clipboard(&self) -> Option<ClipboardSnapshot> {
            let started = Instant::now();
            let text = read_text()?;
            Some(ClipboardSnapshot {
                payload: text.into_bytes(),
                read_elapsed: started.elapsed(),
            })
        }

        fn write_transient_text(&mut self, text: &str) -> Result<u64, OsError> {
            write_unicode_text(text, true)
        }

        fn current_change_count(&self) -> u64 {
            inkant_os::windows_win32::clipboard_sequence_number()
        }

        fn send_paste(&mut self, chord: PasteChord) -> Result<(), OsError> {
            inkant_os::windows_win32::send_paste_chord(chord)
        }

        fn restore_snapshot(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), OsError> {
            let text = String::from_utf8_lossy(&snapshot.payload);
            let _ = write_unicode_text(&text, false)?;
            Ok(())
        }
    }
}

#[cfg(unix)]
mod unix_clipboard {
    use super::*;
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    #[cfg(not(target_os = "macos"))]
    pub fn is_wayland_session() -> bool {
        std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn command_exists(bin: &str) -> bool {
        let Some(paths) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&paths).any(|dir| {
            let candidate = dir.join(bin);
            candidate.is_file()
        })
    }

    fn run_read_cmd(bin: &str, args: &[&str]) -> Option<String> {
        let mut child = Command::new(bin)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;

        let mut stdout = child.stdout.take()?;
        let limit = (MAX_SNAPSHOT_BYTES + 1) as u64;
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::with_capacity(4096);
            let _ = stdout.by_ref().take(limit).read_to_end(&mut buf);
            buf
        });

        let deadline = Instant::now() + Duration::from_millis(500);
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };

        let bytes = reader.join().ok()?;
        if !status.is_some_and(|s| s.success()) || bytes.is_empty() {
            return None;
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.is_empty() { None } else { Some(text) }
    }

    /// Writes `text` to a clipboard CLI tool.
    /// - For fast-exiting tools (`pbcopy`, `xsel`), waits for exit and reaps immediately.
    /// - For selection-owner daemons (`wl-copy`, `xclip`) that intentionally stay alive after
    ///   stdin closes, checks briefly (50ms) for immediate error exit and spawns a lightweight
    ///   reaper thread so the child never stalls 400ms and never becomes a zombie process.
    fn run_write_cmd(bin: &str, args: &[&str], text: &str, may_stay_resident: bool) -> bool {
        let Ok(mut child) = Command::new(bin)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take()
            && stdin.write_all(text.as_bytes()).is_err()
        {
            let _ = child.kill();
            let _ = child.wait();
            return false;
        }

        let wait_window = if may_stay_resident {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(300)
        };
        let deadline = Instant::now() + wait_window;
        loop {
            match child.try_wait() {
                Ok(Some(st)) => return st.success(),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        if may_stay_resident {
                            // Selection daemon stays alive to serve X11/Wayland paste requests;
                            // reap it asynchronously when another app takes ownership.
                            let _ = std::thread::Builder::new()
                                .name("inkant-clip-reaper".to_string())
                                .spawn(move || {
                                    let _ = child.wait();
                                });
                            return true;
                        }
                        let _ = child.kill();
                        let _ = child.wait();
                        return false;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return false,
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub fn read_macos_clipboard() -> Option<String> {
        run_read_cmd("pbpaste", &[])
    }

    #[cfg(not(target_os = "macos"))]
    pub fn read_linux_clipboard() -> Option<String> {
        if is_wayland_session()
            && let Some(text) = run_read_cmd("wl-paste", &["--no-newline"])
        {
            return Some(text);
        }
        if let Some(text) = run_read_cmd("xsel", &["--clipboard", "--output"]) {
            return Some(text);
        }
        run_read_cmd("xclip", &["-o", "-selection", "clipboard"])
    }

    fn write_platform_clipboard(is_wayland: bool, text: &str) -> Result<(), OsError> {
        #[cfg(target_os = "macos")]
        {
            let _ = is_wayland;
            if run_write_cmd("pbcopy", &[], text, false) {
                return Ok(());
            }
            Err(OsError::ClipboardWrite("pbcopy failed".to_string()))
        }
        #[cfg(not(target_os = "macos"))]
        {
            if is_wayland && run_write_cmd("wl-copy", &[], text, true) {
                return Ok(());
            }
            // Prefer `xsel -b -i` on X11: forks cleanly & exits immediately (zero 400ms stall).
            if run_write_cmd("xsel", &["-b", "-i"], text, false)
                || run_write_cmd("xclip", &["-selection", "clipboard", "-in"], text, true)
            {
                return Ok(());
            }
            // Headless CI / display-less Linux without clipboard utilities: don't crash.
            if std::env::var("DISPLAY").is_err() && std::env::var("WAYLAND_DISPLAY").is_err() {
                tracing::debug!(
                    "No X11/Wayland clipboard daemon available in headless session; skipping OS clipboard write"
                );
                return Ok(());
            }
            Err(OsError::ClipboardWrite(
                "no working clipboard utility found (install wl-copy, xsel, or xclip)".to_string(),
            ))
        }
    }

    pub struct UnixPasteBackend {
        is_wayland: bool,
        seq: u64,
        last_written_hash: Option<[u8; 32]>,
    }

    impl UnixPasteBackend {
        pub fn new(is_wayland: bool) -> Self {
            Self {
                is_wayland,
                seq: 1,
                last_written_hash: None,
            }
        }

        fn read_now(&self) -> Option<String> {
            #[cfg(target_os = "macos")]
            {
                read_macos_clipboard()
            }
            #[cfg(not(target_os = "macos"))]
            {
                read_linux_clipboard()
            }
        }
    }

    impl PasteBackend for UnixPasteBackend {
        fn snapshot_clipboard(&self) -> Option<ClipboardSnapshot> {
            let started = Instant::now();
            let text = self.read_now()?;
            Some(ClipboardSnapshot {
                payload: text.into_bytes(),
                read_elapsed: started.elapsed(),
            })
        }

        fn write_transient_text(&mut self, text: &str) -> Result<u64, OsError> {
            write_platform_clipboard(self.is_wayland, text)?;
            self.seq += 1;
            self.last_written_hash = Some(*blake3::hash(text.as_bytes()).as_bytes());
            Ok(self.seq)
        }

        fn current_change_count(&self) -> u64 {
            if let Some(expected) = self.last_written_hash
                && let Some(current) = self.read_now()
            {
                let cur_hash = *blake3::hash(current.as_bytes()).as_bytes();
                if cur_hash != expected {
                    return self.seq + 1;
                }
            }
            self.seq
        }

        fn send_paste(&mut self, chord: PasteChord) -> Result<(), OsError> {
            match chord {
                PasteChord::ClipboardOnlyFallback => Ok(()),
                PasteChord::CmdV => {
                    #[cfg(target_os = "macos")]
                    {
                        let status = Command::new("osascript")
                            .args([
                                "-e",
                                "tell application \"System Events\" to keystroke \"v\" using command down",
                            ])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status()
                            .map_err(|e| OsError::PasteInjection(e.to_string()))?;
                        if !status.success() {
                            return Err(OsError::PasteInjection(
                                "macOS Accessibility permission required for Cmd+V paste"
                                    .to_string(),
                            ));
                        }
                        Ok(())
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        Err(OsError::Unsupported("CmdV is macOS-only".to_string()))
                    }
                }
                PasteChord::CtrlV | PasteChord::CtrlShiftV => {
                    let key_spec = if chord == PasteChord::CtrlShiftV {
                        "ctrl+shift+v"
                    } else {
                        "ctrl+v"
                    };
                    let status = Command::new("xdotool")
                        .args(["key", "--clearmodifiers", key_spec])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .map_err(|e| OsError::PasteInjection(e.to_string()))?;
                    if !status.success() {
                        return Err(OsError::PasteInjection(format!(
                            "xdotool paste `{key_spec}` failed"
                        )));
                    }
                    Ok(())
                }
            }
        }

        fn restore_snapshot(&mut self, snapshot: &ClipboardSnapshot) -> Result<(), OsError> {
            let text = String::from_utf8_lossy(&snapshot.payload);
            write_platform_clipboard(self.is_wayland, &text)
        }
    }
}
