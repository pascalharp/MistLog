use crate::error::{MistLogError, Result};

/// Opens a URL or local file path with the operating system's default handler.
///
/// Uses Win32 `ShellExecuteW` on Windows (`SW_SHOWNORMAL`) and `open` / `xdg-open` on macOS/Linux.
///
/// # Errors
///
/// Returns [`MistLogError::Config`] if `target` is empty or contains a NUL byte, or if the
/// platform shell refuses to open `target`. Returns [`MistLogError::IoPath`] if spawning the
/// platform opener fails on non-Windows targets.
pub fn open_in_shell(target: &str) -> Result<()> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(MistLogError::Config(
            "cannot open empty shell target".to_owned(),
        ));
    }
    if trimmed.contains('\0') {
        return Err(MistLogError::Config(
            "shell target must not contain NUL bytes".to_owned(),
        ));
    }

    open_in_shell_impl(trimmed)
}

#[cfg(windows)]
fn open_in_shell_impl(target: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: Both `verb` and `wide_target` are valid NUL-terminated UTF-16 buffers that outlive
    // the call, and optional parameters/directory pointers are null.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            wide_target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };

    let code = result as isize;
    if code <= 32 {
        return Err(MistLogError::Config(format!(
            "ShellExecuteW failed with code {code} for '{target}'"
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_in_shell_impl(target: &str) -> Result<()> {
    use std::path::Path;
    use std::process::{Command, Stdio};

    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };

    Command::new(opener)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| MistLogError::io_path(Path::new(target), err))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_and_nul_targets() {
        assert!(matches!(open_in_shell("   "), Err(MistLogError::Config(_))));
        assert!(matches!(
            open_in_shell("https://example.com/\0bad"),
            Err(MistLogError::Config(_))
        ));
    }
}
