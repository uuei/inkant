//! Platform-isolated OS integration layer (Windows-first, macOS & Linux ready):
//! - Default global hotkeys (never `Ctrl+Space` to avoid Chinese IME conflicts)
//! - Terminal process detection on Windows (`Ctrl+Shift+V` vs `Ctrl+V`)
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

/// Returns the recommended default Spotlight hotkey for the current OS
/// (intentionally avoiding `Ctrl+Space` because it collides with Chinese IME toggles).
pub fn default_spotlight_hotkey() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Alt+Space"
    }
    #[cfg(target_os = "windows")]
    {
        "Alt+Space"
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        "Alt+Space"
    }
}

/// Classifies a foreground process name (case-insensitive) for Windows/Linux/macOS tuning.
pub fn classify_process_name(process_name: &str) -> TargetAppKind {
    let lower = process_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "windowsterminal" | "wt" | "cmd" | "powershell" | "pwsh" | "alacritty" | "wezterm-gui"
        | "wezterm" | "kitty" | "ghostty" | "mintty" | "conhost" | "gnome-terminal" | "konsole" => {
            TargetAppKind::Terminal
        }
        "code" | "cursor" | "windsurf" | "chrome" | "msedge" | "firefox" | "brave" | "arc"
        | "wechat" | "weixin" | "lark" | "feishu" | "slack" | "discord" | "obsidian"
        | "cherry-studio" => TargetAppKind::ElectronOrBrowser,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    Restored,
    SkippedTooLarge,
    SkippedReadTimeout,
    SkippedChangedByOtherApp,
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
/// 3. Send OS paste chord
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
        let wt = classify_process_name("WindowsTerminal.exe");
        assert_eq!(wt, TargetAppKind::Terminal);
        assert_eq!(
            paste_chord_for("windows", wt, false),
            PasteChord::CtrlShiftV
        );

        let wechat = classify_process_name("WeChat.exe");
        assert_eq!(wechat, TargetAppKind::ElectronOrBrowser);
        assert!(restore_delay_for(wechat) >= Duration::from_millis(450));
    }

    #[test]
    fn skips_restore_when_payload_exceeds_5mb() {
        let mut backend = MockBackend {
            snapshot: Some(ClipboardSnapshot {
                payload: vec![0u8; MAX_SNAPSHOT_BYTES + 1],
                read_elapsed: Duration::from_millis(5),
            }),
            change_count: 10,
            external_change_during_paste: false,
            restored: false,
            last_chord: None,
        };
        let out = execute_paste_transaction(&mut backend, "hello", PasteChord::CtrlV).unwrap();
        assert_eq!(out, RestoreOutcome::SkippedTooLarge);
        assert!(!backend.restored);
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
            execute_paste_transaction(&mut backend, "prompt text", PasteChord::CtrlV).unwrap();
        assert_eq!(out, RestoreOutcome::Restored);
        assert!(backend.restored);
        assert_eq!(backend.last_chord, Some(PasteChord::CtrlV));
    }
}
