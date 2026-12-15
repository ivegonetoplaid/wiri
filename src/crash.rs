//! How wiri ends when it cannot go on: a panic on any thread, or an error that stops startup.
//!
//! Both are written to the log (`%LOCALAPPDATA%\wiri\wiri.log`) and shown in a message box,
//! then the process exits with a nonzero code.  `wiri.exe` is a GUI-subsystem program with no
//! stderr, so nothing here relies on stderr.

use std::sync::atomic::{AtomicBool, Ordering};
use tracing::error;

/// Exit code after a panic on any thread (the code Rust itself uses for a panic).
pub const PANIC_EXIT_CODE: i32 = 101;

/// Exit code when startup or the main loop returns an error.
pub const ERROR_EXIT_CODE: i32 = 1;

/// Set by the first panic; a later panic on another thread waits for that one to end wiri.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Replace the default panic hook (stderr only) with one that puts back hidden windows and the
/// pointer, logs the panic with its thread, location and backtrace, optionally tells the user,
/// and exits with [`PANIC_EXIT_CODE`].  A panic on any thread ends wiri: a window manager with
/// one of its threads gone does not work and must not look as if it does.
pub fn install_panic_hook(show_message: bool) {
    std::panic::set_hook(Box::new(move |info| {
        restore_desktop();
        let thread = std::thread::current();
        let report = panic_report(
            thread.name().unwrap_or("<unnamed>"),
            info,
            &std::backtrace::Backtrace::force_capture(),
        );
        error!("{report}");
        if ENDING.swap(true, Ordering::SeqCst) {
            // The first panic is already ending the process.
            loop {
                std::thread::park();
            }
        }
        if show_message {
            show_error(&format!(
                "wiri stopped after an internal error:\n\n{}\n\nThe details are in {}.",
                panic_message(info),
                log_location()
            ));
            // The windows were put back above, but wiri's other threads ran on while the
            // message was open.
            restore_desktop();
        }
        std::process::exit(PANIC_EXIT_CODE);
    }));
}

/// Log an error that ended wiri, put back hidden windows and the pointer, tell the user, and
/// exit with [`ERROR_EXIT_CODE`].
pub fn exit_with_error(err: &anyhow::Error) -> ! {
    error!("wiri stopped: {err:#}");
    restore_desktop();
    show_error(&format!(
        "wiri stopped:\n\n{err:#}\n\nThe details are in {}.",
        log_location()
    ));
    std::process::exit(ERROR_EXIT_CODE);
}

/// Tell the user, without waiting for them, that startup is slow.
pub fn show_still_starting(text: String) {
    let shown = std::thread::Builder::new()
        .name("wiri-notice".to_string())
        .spawn(move || message_box(&text, MessageKind::Information));
    if let Err(e) = shown {
        error!("Could not show the \"still starting\" message: {e}");
    }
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

fn panic_report(
    thread: &str,
    info: &std::panic::PanicHookInfo<'_>,
    backtrace: &std::backtrace::Backtrace,
) -> String {
    format!(
        "PANIC on thread '{thread}': {}\nbacktrace:\n{backtrace}",
        panic_message(info)
    )
}

fn log_location() -> String {
    crate::logging::default_log_path()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "wiri.log (LOCALAPPDATA is not set)".to_string())
}

/// Show an error and wait until the user closes it.  The box runs on a thread of its own: its
/// modal loop would otherwise dispatch messages to the windows of the calling thread, which
/// after a panic is in an unknown state.
fn show_error(text: &str) {
    let text = text.to_string();
    let shown = std::thread::Builder::new()
        .name("wiri-error".to_string())
        .spawn(move || message_box(&text, MessageKind::Error));
    match shown {
        Ok(thread) => {
            if thread.join().is_err() {
                error!("The error message box panicked");
            }
        }
        Err(e) => error!("Could not show the error message: {e}"),
    }
}

enum MessageKind {
    Error,
    Information,
}

fn message_box(text: &str, kind: MessageKind) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    };
    let icon = match kind {
        MessageKind::Error => MB_ICONERROR,
        MessageKind::Information => MB_ICONINFORMATION,
    };
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            windows::core::w!("wiri"),
            MB_OK | icon | MB_SETFOREGROUND | MB_TOPMOST,
        );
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
}
