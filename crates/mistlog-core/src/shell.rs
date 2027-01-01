use crate::error::{MistLogError, Result};

/// Opens a URL or local file path with Windows' default handler via `ShellExecuteW`
/// (`SW_SHOWNORMAL`).
///
/// # Errors
///
/// Returns [`MistLogError::Config`] if `target` is empty or contains a NUL byte, or if
/// `ShellExecuteW` refuses to open `target`.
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

/// Returns `true` only for HTTPS URLs hosted on official `dps.report` domains
/// with no embedded credentials.
pub fn is_trusted_dps_report_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some("dps.report" | "a.dps.report" | "b.dps.report")
        )
        && url.username().is_empty()
        && url.password().is_none()
}

/// Returns `true` only for HTTPS URLs hosted on `gw2wingman.nevermindcreations.de`
/// with no embedded credentials.
pub fn is_trusted_wingman_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("gw2wingman.nevermindcreations.de")
        && url.username().is_empty()
        && url.password().is_none()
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

    #[test]
    fn validates_trusted_dps_report_urls() {
        assert!(is_trusted_dps_report_url("https://dps.report/abc123"));
        assert!(is_trusted_dps_report_url("https://a.dps.report/abc123"));
        assert!(is_trusted_dps_report_url("https://b.dps.report/abc123"));
        assert!(is_trusted_dps_report_url("  https://dps.report/abc123  "));

        assert!(!is_trusted_dps_report_url("http://dps.report/abc123"));
        assert!(!is_trusted_dps_report_url(
            "file:///C:/Windows/System32/calc.exe"
        ));
        assert!(!is_trusted_dps_report_url("https://evil.example.com/phish"));
        assert!(!is_trusted_dps_report_url(
            "https://user:pass@dps.report/abc123"
        ));
        assert!(!is_trusted_dps_report_url(""));
    }

    #[test]
    fn validates_trusted_wingman_urls() {
        assert!(is_trusted_wingman_url(
            "https://gw2wingman.nevermindcreations.de/log/abc123"
        ));
        assert!(is_trusted_wingman_url(
            "  https://gw2wingman.nevermindcreations.de/  "
        ));

        assert!(!is_trusted_wingman_url(
            "http://gw2wingman.nevermindcreations.de/log/abc123"
        ));
        assert!(!is_trusted_wingman_url(
            "file:///C:/Windows/System32/calc.exe"
        ));
        assert!(!is_trusted_wingman_url("https://evil.example.com/log/abc"));
        assert!(!is_trusted_wingman_url(
            "https://user:pass@gw2wingman.nevermindcreations.de/log/abc"
        ));
        assert!(!is_trusted_wingman_url(""));
    }
}
