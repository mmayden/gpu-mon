//! Small Windows helpers: open a URL in the default browser, show an error box.

#[cfg(windows)]
pub fn open_in_browser(url: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    // Only ever hand http(s) URLs to the shell, never a path or command.
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        tracing::warn!(url, "refused to open a non-web URL");
        return;
    }
    let target = HSTRING::from(url);
    // SAFETY: all strings are valid and NUL-terminated for the call's duration.
    let result = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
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

#[cfg(not(windows))]
pub fn open_in_browser(url: &str) {
    tracing::warn!(url, "opening a browser is only implemented on Windows");
}

#[cfg(not(windows))]
pub fn error_box(text: &str) {
    eprintln!("gpu-mon: {text}");
}
