//! Small Windows helpers: open a URL in the default browser, show an error box,
//! size the tray icon, and hand the foreground to the running copy.

#[cfg(windows)]
pub fn open_in_browser(url: &str) {
    use windows::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    // Only ever hand http(s) URLs to the shell, never a path or command.
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        tracing::warn!(url, "refused to open a non-web URL");
        return;
    }
    // Microsoft asks for COM to be initialised before ShellExecute. On the UI
    // thread it already is (in another mode, which is fine); balance only a
    // call that succeeded.
    // SAFETY: plain COM initialisation for this thread, undone below.
    let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let target = HSTRING::from(url);
    // SAFETY: all strings are valid and NUL-terminated for the call's duration.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    if com.is_ok() {
        // SAFETY: pairs with the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    // ShellExecute returns a value above 32 on success.
    if result.0 as isize <= 32 {
        tracing::error!(url, code = result.0 as isize, "could not open the browser");
    }
}

#[cfg(windows)]
pub fn error_box(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::{HSTRING, w};

    let text = HSTRING::from(text);
    // SAFETY: valid strings; no owner window.
    unsafe { MessageBoxW(None, &text, w!("gpu-mon"), MB_OK | MB_ICONERROR) };
}

/// Shows a panic on the UI thread in a message box as well: with no console,
/// the program would otherwise just vanish. The log has the details.
pub fn show_panics() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if std::thread::current().name() == Some("main") {
            let folder = gpu_mon::log_dir()
                .map_or_else(|| "unknown".to_owned(), |d| d.display().to_string());
            error_box(&format!(
                "gpu-mon stopped because of an internal error:\n\n{info}\n\nLogs: {folder}"
            ));
        }
    }));
}

/// The small-icon size for the system DPI, so the tray icon is drawn sharp
/// instead of being scaled by Windows.
#[cfg(windows)]
pub fn tray_icon_size() -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    // SAFETY: plain queries with no pointers.
    let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    u32::try_from(size).map_or(32, |s| s.clamp(16, 64))
}

/// Lets whichever process we wake next take the foreground (the running copy
/// asked to show its window).
#[cfg(windows)]
pub fn allow_foreground() {
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // SAFETY: no pointers; failure only means Windows keeps the focus rules.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

#[cfg(not(windows))]
pub fn tray_icon_size() -> u32 {
    32
}

#[cfg(not(windows))]
pub fn allow_foreground() {}

#[cfg(not(windows))]
pub fn open_in_browser(url: &str) {
    tracing::warn!(url, "opening a browser is only implemented on Windows");
}

#[cfg(not(windows))]
pub fn error_box(text: &str) {
    eprintln!("gpu-mon: {text}");
}
