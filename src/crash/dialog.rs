//! The two messages of `wiri::crash`, as Windows task dialogs.
//!
//! The crash message gives the reason up front, the chain of calls under "Show the chain of
//! calls", and a "Copy to clipboard" button.  The "still starting" notice closes itself once
//! startup is over.  `TaskDialogIndirect` exists only in Common Controls 6, which a process gets
//! from its manifest (`wiri.exe` has one; a test binary has none), so it is looked up at run time
//! and a missing one falls back to a plain message box.

use super::CrashReport;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::error;
use windows::core::{s, w, HRESULT, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, BOOL, HANDLE, HWND, LPARAM, S_FALSE, S_OK, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS, TDCBF_CLOSE_BUTTON, TDE_FOOTER,
    TDF_ALLOW_DIALOG_CANCELLATION, TDF_CALLBACK_TIMER, TDM_CLICK_BUTTON, TDM_SET_ELEMENT_TEXT,
    TDN_BUTTON_CLICKED, TDN_CREATED, TDN_TIMER, TD_ERROR_ICON, TD_INFORMATION_ICON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, PostMessageW, SendMessageW, SetForegroundWindow, SetWindowPos, HWND_TOPMOST,
    IDCLOSE, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, SWP_NOMOVE, SWP_NOSIZE,
};

const COPY_BUTTON: i32 = 100;
const CF_UNICODETEXT: u32 = 13;

type TaskDialogIndirect =
    unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;

fn task_dialog_indirect() -> Option<TaskDialogIndirect> {
    // SAFETY: the name is a NUL-terminated literal; the module stays loaded for the life of the
    // process, and the export has the documented `TaskDialogIndirect` signature.
    unsafe {
        let module = LoadLibraryW(w!("comctl32.dll")).ok()?;
        let export = GetProcAddress(module, s!("TaskDialogIndirect"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            TaskDialogIndirect,
        >(export))
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Show the crash message and wait until the user closes it.
pub(super) fn show_crash(report: &CrashReport) {
    let Some(task_dialog) = task_dialog_indirect() else {
        error!("TaskDialogIndirect is not available; showing a plain message box");
        message_box(&format!(
            "{}\n\n{}\n\nThe details are in {}.",
            report.summary, report.reason, report.log
        ));
        return;
    };
    let summary = wide(report.summary);
    let reason = wide(&report.reason);
    let calls = wide(&report.calls_for_dialog());
    let about = format!("wiri {}", report.version);
    let footer = wide(&format!("{about}. Log: {}", report.log));
    let copy_label = wide("Copy to clipboard");
    let buttons = [TASKDIALOG_BUTTON {
        nButtonID: COPY_BUTTON,
        pszButtonText: PCWSTR(copy_label.as_ptr()),
    }];
    let context = CrashDialog {
        clipboard: report.clipboard_text().encode_utf16().chain([0]).collect(),
        about,
        log: report.log.clone(),
        footers: RefCell::new(Vec::new()),
    };
    let mut config = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        dwCommonButtons: TDCBF_CLOSE_BUTTON,
        pszWindowTitle: w!("wiri"),
        pszMainInstruction: PCWSTR(summary.as_ptr()),
        pszContent: PCWSTR(reason.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDCLOSE.0,
        pszExpandedInformation: PCWSTR(calls.as_ptr()),
        pszCollapsedControlText: w!("Show the chain of calls"),
        pszExpandedControlText: w!("Hide the chain of calls"),
        pszFooter: PCWSTR(footer.as_ptr()),
        pfCallback: Some(crash_callback),
        lpCallbackData: &context as *const CrashDialog as isize,
        ..Default::default()
    };
    config.Anonymous1.pszMainIcon = TD_ERROR_ICON;
    // SAFETY: every string, the button array and `context` outlive the call, which returns only
    // after the dialog is gone; the callback reads `context` only while the dialog exists.
    if let Err(e) = unsafe {
        task_dialog(
            &config,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
    .ok()
    {
        error!("The crash message could not be shown: {e}");
    }
}

/// What the crash message's callback needs while the dialog is open.
struct CrashDialog {
    /// The report as UTF-16 with its terminating NUL, ready for `CF_UNICODETEXT`.
    clipboard: Vec<u16>,
    /// `wiri <version>`, kept in the footer after a copy.
    about: String,
    log: String,
    /// Every footer text set so far; the dialog may keep a pointer to the one it shows.
    footers: RefCell<Vec<Vec<u16>>>,
}

unsafe extern "system" fn crash_callback(
    hwnd: HWND,
    msg: TASKDIALOG_NOTIFICATIONS,
    wparam: WPARAM,
    _lparam: LPARAM,
    data: isize,
) -> HRESULT {
    if msg == TDN_CREATED {
        bring_to_front(hwnd);
    }
    if msg != TDN_BUTTON_CLICKED || wparam.0 != COPY_BUTTON as usize {
        return S_OK;
    }
    // SAFETY: `data` is the `CrashDialog` that `show_crash` keeps alive while the dialog exists.
    let dialog = unsafe { &*(data as *const CrashDialog) };
    let footer = match unsafe { copy_to_clipboard(hwnd, &dialog.clipboard) } {
        Ok(()) => format!(
            "{}. Copied to the clipboard. Log: {}",
            dialog.about, dialog.log
        ),
        Err(e) => {
            error!("Copying the crash report to the clipboard failed: {e}");
            format!(
                "{}. Could not copy to the clipboard: {e}. Log: {}",
                dialog.about, dialog.log
            )
        }
    };
    let mut footers = dialog.footers.borrow_mut();
    footers.push(wide(&footer));
    if let Some(text) = footers.last() {
        // SAFETY: the text stays in `footers` for as long as the dialog exists.
        unsafe {
            SendMessageW(
                hwnd,
                TDM_SET_ELEMENT_TEXT.0 as u32,
                WPARAM(TDE_FOOTER.0 as usize),
                LPARAM(text.as_ptr() as isize),
            );
        }
    }
    // Keep the dialog open after a copy.
    S_FALSE
}

/// Put `text` (UTF-16 with its NUL) on the clipboard as `CF_UNICODETEXT`, owned by `owner`.
unsafe fn copy_to_clipboard(owner: HWND, text: &[u16]) -> windows::core::Result<()> {
    unsafe {
        OpenClipboard(owner)?;
        let copied = put_text(text);
        let _ = CloseClipboard();
        copied
    }
}

unsafe fn put_text(text: &[u16]) -> windows::core::Result<()> {
    unsafe {
        EmptyClipboard()?;
        let memory = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(text))?;
        let target = GlobalLock(memory);
        if target.is_null() {
            let error = windows::core::Error::from_win32();
            let _ = GlobalFree(memory);
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(text.as_ptr(), target.cast::<u16>(), text.len());
        let _ = GlobalUnlock(memory);
        if let Err(e) = SetClipboardData(CF_UNICODETEXT, HANDLE(memory.0)) {
            let _ = GlobalFree(memory);
            return Err(e);
        }
        // The clipboard owns the memory from here on.
        Ok(())
    }
}

/// Show the "still starting" notice on a thread of its own and return at once.  The notice
/// closes itself once `over` is set; the user may close it earlier.
pub(super) fn show_still_starting(instruction: String, text: String, over: &'static AtomicBool) {
    let shown = std::thread::Builder::new()
        .name("wiri-notice".to_string())
        .spawn(move || still_starting(&instruction, &text, over));
    if let Err(e) = shown {
        error!("Could not show the \"still starting\" message: {e}");
    }
}

fn still_starting(instruction: &str, text: &str, over: &'static AtomicBool) {
    if over.load(Ordering::SeqCst) {
        return;
    }
    let Some(task_dialog) = task_dialog_indirect() else {
        error!("TaskDialogIndirect is not available; the \"still starting\" notice is not shown");
        return;
    };
    let instruction = wide(instruction);
    let text = wide(text);
    let mut config = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_CALLBACK_TIMER,
        dwCommonButtons: TDCBF_CLOSE_BUTTON,
        pszWindowTitle: w!("wiri"),
        pszMainInstruction: PCWSTR(instruction.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        pfCallback: Some(notice_callback),
        lpCallbackData: over as *const AtomicBool as isize,
        ..Default::default()
    };
    config.Anonymous1.pszMainIcon = TD_INFORMATION_ICON;
    // SAFETY: the strings outlive the call; `over` is 'static.
    if let Err(e) = unsafe {
        task_dialog(
            &config,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    }
    .ok()
    {
        error!("The \"still starting\" message could not be shown: {e}");
    }
}

/// Closes the notice once startup is over: checked when the dialog appears and on its timer
/// (about every 200 ms).
unsafe extern "system" fn notice_callback(
    hwnd: HWND,
    msg: TASKDIALOG_NOTIFICATIONS,
    _wparam: WPARAM,
    _lparam: LPARAM,
    data: isize,
) -> HRESULT {
    // SAFETY: `data` is the `&'static AtomicBool` given in `still_starting`.
    let over = unsafe { &*(data as *const AtomicBool) };
    if msg == TDN_CREATED {
        bring_to_front(hwnd);
    }
    if (msg == TDN_CREATED || msg == TDN_TIMER) && over.load(Ordering::SeqCst) {
        // SAFETY: `hwnd` is this task dialog.
        unsafe {
            let _ = PostMessageW(
                hwnd,
                TDM_CLICK_BUTTON.0 as u32,
                WPARAM(IDCLOSE.0 as usize),
                LPARAM(0),
            );
        }
    }
    S_OK
}

/// Keep a message above other windows, as a top-most message box is.
fn bring_to_front(hwnd: HWND) {
    // SAFETY: `hwnd` is a task dialog that exists for the duration of its callback.
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn message_box(text: &str) {
    let text = wide(text);
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("wiri"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}
