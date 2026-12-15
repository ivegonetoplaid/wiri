//! How wiri ends when it cannot go on: a panic on any thread, or an error that stops startup.
//!
//! Both are written to the log (`%LOCALAPPDATA%\wiri\wiri.log`) with their chain of calls and
//! shown in a message (see `dialog`), then the process exits with a nonzero code.  `wiri.exe` is
//! a GUI-subsystem program with no stderr, so nothing here relies on stderr.  The chain of calls
//! has function names only when `wiri.pdb` is beside `wiri.exe`.

mod dialog;

use std::backtrace::{Backtrace, BacktraceStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::error;

/// Exit code after a panic on any thread (the code Rust itself uses for a panic).
pub const PANIC_EXIT_CODE: i32 = 101;

/// Exit code when startup or the main loop returns an error.
pub const ERROR_EXIT_CODE: i32 = 1;

/// Set by the first panic; a later panic on another thread waits for that one to end wiri.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Set when startup is over or wiri is ending.  The "still starting" notice closes itself then.
static STARTUP_OVER: AtomicBool = AtomicBool::new(false);

/// Set when the "still starting" notice is shown, so that one start shows it at most once.
static NOTICE_SHOWN: AtomicBool = AtomicBool::new(false);

/// Most entries of the chain of calls shown in the message; the copied text has all of them.
const DIALOG_CALLS: usize = 25;

/// What the user is told when wiri stops: the reason up front, the chain of calls behind it.
pub struct CrashReport {
    pub summary: &'static str,
    pub reason: String,
    /// The backtrace as `std::backtrace::Backtrace` prints it.
    pub calls: String,
    pub log: String,
    pub version: String,
}

impl CrashReport {
    /// The text "Copy to clipboard" copies: everything needed to report the crash.
    pub fn clipboard_text(&self) -> String {
        format!(
            "{}\nwiri {}\n\n{}\n\nChain of calls:\n{}\nLog: {}\n",
            self.summary, self.version, self.reason, self.calls, self.log
        )
    }

    /// The chain of calls shown in the message: the frames between Rust's own panic and
    /// thread-start code (the convention of Rust's default panic output), at most
    /// [`DIALOG_CALLS`] of them.  A chain with no panic frames starts at wiri's first frame,
    /// which drops the `std::backtrace` and `anyhow` frames that recorded it.
    pub fn calls_for_dialog(&self) -> String {
        let entries = backtrace_entries(&self.calls);
        let start = entries
            .iter()
            .rposition(|entry| entry.contains("__rust_end_short_backtrace"))
            .map(|end_marker| end_marker + 1)
            .or_else(|| entries.iter().position(|entry| names_wiri(entry)))
            .unwrap_or(0);
        let end = entries[start..]
            .iter()
            .position(|entry| entry.contains("__rust_begin_short_backtrace"))
            .map_or(entries.len(), |begin_marker| start + begin_marker);
        let shown = &entries[start..end];
        let mut text: String = shown
            .iter()
            .take(DIALOG_CALLS)
            .map(String::as_str)
            .collect();
        if shown.len() > DIALOG_CALLS {
            text.push_str(&format!(
                "... {} more in the copied text and the log\n",
                shown.len() - DIALOG_CALLS
            ));
        }
        if text.is_empty() {
            text = self.calls.clone();
        }
        text
    }
}

/// Split a printed backtrace into one entry per function: its name line and its `at` lines.
fn backtrace_entries(calls: &str) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    for line in calls.lines() {
        match entries.last_mut() {
            Some(entry) if line.trim_start().starts_with("at ") => {
                entry.push_str(line);
                entry.push('\n');
            }
            _ => entries.push(format!("{line}\n")),
        }
    }
    entries
}

/// Whether a backtrace entry (`  5: wiri::run::...`) is a function of wiri's own.
fn names_wiri(entry: &str) -> bool {
    entry
        .split_once(": ")
        .is_some_and(|(_, name)| name.starts_with("wiri::") || name.starts_with("<wiri::"))
}

fn chain_of_calls(backtrace: &Backtrace) -> String {
    match backtrace.status() {
        BacktraceStatus::Captured => backtrace.to_string(),
        _ => "(no chain of calls was recorded)".to_string(),
    }
}

/// Replace the default panic hook (stderr only) with one that puts back hidden windows and the
/// pointer, logs the panic with its thread, location and backtrace, optionally tells the user,
/// and exits with [`PANIC_EXIT_CODE`].  A panic on any thread ends wiri: a window manager with
/// one of its threads gone does not work and must not look as if it does.
pub fn install_panic_hook(show_message: bool) {
    std::panic::set_hook(Box::new(move |info| {
        restore_desktop();
        let thread = std::thread::current();
        let calls = chain_of_calls(&Backtrace::force_capture());
        let reason = panic_message(info);
        error!(
            "PANIC on thread '{}': {reason}\nbacktrace:\n{calls}",
            thread.name().unwrap_or("<unnamed>")
        );
        if ENDING.swap(true, Ordering::SeqCst) {
            // The first panic is already ending the process.
            loop {
                std::thread::park();
            }
        }
        STARTUP_OVER.store(true, Ordering::SeqCst);
        if show_message {
            show_crash(CrashReport {
                summary: "wiri stopped after an internal error",
                reason,
                calls,
                log: log_location(),
                version: crate::version_string(),
            });
            // The windows were put back above, but wiri's other threads ran on while the
            // message was open.
            restore_desktop();
        }
        std::process::exit(PANIC_EXIT_CODE);
    }));
}

/// Log an error that ended wiri, put back hidden windows and the pointer, tell the user, and
/// exit with [`ERROR_EXIT_CODE`].  The chain of calls is where the error was made when the user
/// set `RUST_LIB_BACKTRACE` or `RUST_BACKTRACE`, and otherwise where it ended wiri.  wiri never
/// sets either: its environment is what every program it starts inherits.
pub fn exit_with_error(err: &anyhow::Error) -> ! {
    let calls = match err.backtrace().status() {
        BacktraceStatus::Captured => err.backtrace().to_string(),
        _ => chain_of_calls(&Backtrace::force_capture()),
    };
    error!("wiri stopped: {err:#}\nbacktrace:\n{calls}");
    STARTUP_OVER.store(true, Ordering::SeqCst);
    restore_desktop();
    show_crash(CrashReport {
        summary: "wiri stopped",
        reason: format!("{err:#}"),
        calls,
        log: log_location(),
        version: crate::version_string(),
    });
    std::process::exit(ERROR_EXIT_CODE);
}

/// Tell the user, without waiting for them, that startup is slow.  Shown at most once; it
/// closes itself when [`startup_finished`] is called.
pub fn show_still_starting(text: String) {
    if NOTICE_SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }
    dialog::show_still_starting("wiri is still starting".to_string(), text, &STARTUP_OVER);
}

/// Startup is over: close the "still starting" notice if it is open.
pub fn startup_finished() {
    STARTUP_OVER.store(true, Ordering::SeqCst);
}

fn restore_desktop() {
    crate::backend::hidden::restore_all_hidden();
    crate::input::cursor_hide::panic_restore();
}

fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let message = info.payload_as_str().unwrap_or("(no message)");
    match info.location() {
        Some(location) => format!("{message} (at {location})"),
        None => message.to_string(),
    }
}

fn log_location() -> String {
    crate::logging::default_log_path()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "wiri.log (LOCALAPPDATA is not set)".to_string())
}

/// Show the crash message and wait until the user closes it.  The message runs on a thread of
/// its own: its modal loop would otherwise dispatch messages to the windows of the calling
/// thread, which after a panic is in an unknown state.
fn show_crash(report: CrashReport) {
    let shown = std::thread::Builder::new()
        .name("wiri-error".to_string())
        .spawn(move || dialog::show_crash(&report));
    match shown {
        Ok(thread) => {
            if thread.join().is_err() {
                error!("The crash message panicked");
            }
        }
        Err(e) => error!("Could not show the crash message: {e}"),
    }
}

/// Triggers for the driven crash test, compiled only with the `crash-test` feature (release
/// builds leave it off).  `WIRI_CRASH_TEST=panic` panics on a new thread three seconds after
/// startup; `stall-hook` makes the EVENT_OBJECT_LOCATIONCHANGE registration take ten seconds;
/// `fail-startup` makes startup return an error.
#[cfg(feature = "crash-test")]
pub mod crash_test {
    use std::time::Duration;

    fn requested(kind: &str) -> bool {
        std::env::var("WIRI_CRASH_TEST").is_ok_and(|value| value == kind)
    }

    pub fn fail_startup() -> anyhow::Result<()> {
        if requested("fail-startup") {
            anyhow::bail!("crash test: startup failed on purpose");
        }
        Ok(())
    }

    pub fn panic_after_startup() {
        if requested("panic") {
            tracing::warn!("crash test: a thread will panic in 3 s");
            let spawned = std::thread::Builder::new()
                .name("wiri-crash-test".to_string())
                .spawn(|| {
                    std::thread::sleep(Duration::from_secs(3));
                    panic!("crash test: forced panic");
                });
            if let Err(e) = spawned {
                tracing::error!("crash test: could not start the thread: {e}");
            }
        }
    }

    pub fn stall_hook_registration(hook: &str) {
        if hook == "EVENT_OBJECT_LOCATIONCHANGE" && requested("stall-hook") {
            tracing::warn!("crash test: stalling the {hook} registration for 10 s");
            std::thread::sleep(Duration::from_secs(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::Command;

    const CHILD_LOG: &str = "WIRI_PANIC_HOOK_TEST_LOG";
    const TEST_NAME: &str = "crash::tests::a_panic_on_any_thread_is_logged_and_ends_the_process";

    /// Runs twice: as the test, which starts this test binary again as a child, and as that
    /// child, which installs wiri's logging and panic hook and panics on a second thread.
    #[test]
    fn a_panic_on_any_thread_is_logged_and_ends_the_process() {
        if let Some(log) = std::env::var_os(CHILD_LOG) {
            crate::logging::init(Some(PathBuf::from(log)), tracing::Level::INFO);
            install_panic_hook(false);
            let worker = std::thread::Builder::new()
                .name("doomed-worker".to_string())
                .spawn(|| panic!("forced panic for the hook test"))
                .unwrap();
            let _ = worker.join();
            // Only reached when the hook did not end the process.
            std::process::exit(0);
        }

        let dir = std::env::temp_dir().join(format!("wiri-panic-hook-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = dir.join("wiri.log");
        let status = Command::new(std::env::current_exe().unwrap())
            .args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD_LOG, &log)
            .status()
            .unwrap();
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(status.code(), Some(PANIC_EXIT_CODE), "log:\n{text}");
        assert!(
            text.contains("forced panic for the hook test"),
            "log:\n{text}"
        );
        assert!(text.contains("doomed-worker"), "log:\n{text}");
        assert!(text.contains("crash.rs:"), "log:\n{text}");
    }

    #[inline(never)]
    fn record_calls_here() -> String {
        chain_of_calls(&Backtrace::force_capture())
    }

    fn report_from_a_thread() -> CrashReport {
        let calls = std::thread::spawn(record_calls_here).join().unwrap();
        CrashReport {
            summary: "wiri stopped",
            reason: "forced".to_string(),
            calls,
            log: r"C:\Users\someone\AppData\Local\wiri\wiri.log".to_string(),
            version: crate::version_string(),
        }
    }

    #[test]
    fn the_copied_text_has_the_whole_chain_of_calls_the_version_and_the_log() {
        let report = report_from_a_thread();
        let copied = report.clipboard_text();
        assert!(copied.contains(&report.calls), "copied:\n{copied}");
        assert!(copied.contains("record_calls_here"), "copied:\n{copied}");
        assert!(
            copied.contains(&crate::version_string()),
            "copied:\n{copied}"
        );
        assert!(copied.contains(&report.log), "copied:\n{copied}");
    }

    #[test]
    fn a_chain_without_a_panic_is_shown_from_wiris_first_frame() {
        let report = CrashReport {
            calls: concat!(
                "   0: std::backtrace::Backtrace::force_capture\n",
                "             at /rustc/library/std/src/backtrace.rs:312\n",
                "   1: anyhow::error::<impl anyhow::Error>::msg\n",
                "   2: wiri::run::async_fn$0\n",
                "             at C:\\dev\\wiri\\src\\main.rs:193\n",
                "   3: wiri::main\n",
                "   4: std::sys::backtrace::__rust_begin_short_backtrace\n",
                "   5: main\n",
            )
            .to_string(),
            ..report_from_a_thread()
        };
        let shown = report.calls_for_dialog();
        assert!(
            shown.starts_with("   2: wiri::run::async_fn$0\n"),
            "shown:\n{shown}"
        );
        assert!(shown.contains("main.rs:193"), "shown:\n{shown}");
        assert!(shown.contains("3: wiri::main"), "shown:\n{shown}");
        assert!(!shown.contains("anyhow"), "shown:\n{shown}");
        assert!(!shown.contains("__rust_begin"), "shown:\n{shown}");
        assert!(report.clipboard_text().contains("force_capture"));
    }

    #[test]
    fn the_shown_chain_keeps_wiris_frames_and_drops_rusts_thread_start() {
        let report = report_from_a_thread();
        let shown = report.calls_for_dialog();
        assert!(shown.contains("record_calls_here"), "shown:\n{shown}");
        assert!(
            !shown.contains("__rust_begin_short_backtrace"),
            "shown:\n{shown}"
        );
    }
}
