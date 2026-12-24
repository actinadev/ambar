//! Sign-in tokens at rest. On Windows they are encrypted with DPAPI for the current Windows user, so a
//! copied config.json is worth nothing on another computer or account. Elsewhere the file mode
//! protects them.

use ambar_core::model::*;

const PREFIX: &str = "dpapi:";

/// The form a token is stored in. If Windows cannot encrypt it, it stays as it is: being signed out
/// at every start would be worse.
pub(crate) fn seal(stored: &str) -> String {
    #[cfg(windows)]
    if !stored.is_empty() && !stored.starts_with(PREFIX) {
        use base64::Engine;
        match dpapi::protect(stored.as_bytes()) {
            Ok(b) => return format!("{PREFIX}{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(b)),
            Err(e) => tracing::warn!("Windows could not encrypt the sign-in, so it is stored readable for this user: {e}"),
        }
    }
    stored.to_string()
}

/// The token behind a stored form, which may be one from before encryption. None: it was encrypted by
/// another computer or user, or is damaged.
pub(crate) fn open(stored: &str) -> Option<String> {
    let Some(sealed) = stored.strip_prefix(PREFIX) else { return Some(stored.to_string()) };
    #[cfg(windows)]
    {
        use base64::Engine;
        let b = base64::engine::general_purpose::STANDARD_NO_PAD.decode(sealed).ok()?;
        String::from_utf8(dpapi::unprotect(&b).ok()?).ok()
    }
    #[cfg(not(windows))]
    {
        let _ = sealed;
        None
    }
}

/// Whether two stored forms hold the same token; encrypting twice gives different ones.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a == b || matches!((open(a), open(b)), (Some(a), Some(b)) if a == b)
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};

    pub fn protect(data: &[u8]) -> std::io::Result<Vec<u8>> {
        call(data, |i, o| unsafe {
            CryptProtectData(i, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, o)
        })
    }

    pub fn unprotect(data: &[u8]) -> std::io::Result<Vec<u8>> {
        call(data, |i, o| unsafe {
            CryptUnprotectData(i, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, o)
        })
    }

    pub(super) fn call(data: &[u8], f: impl FnOnce(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> i32) -> std::io::Result<Vec<u8>> {
        // Neither function writes through the input pointer; the C type just has no const.
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if f(&input, &mut out) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // A slice must not be made from a null pointer, not even an empty one.
        if out.pbData.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: on success `out` is a buffer of cbData bytes from LocalAlloc, owned by us.
        unsafe {
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            Ok(bytes)
        }
    }
}

/// What requests to `server` fail with when this computer has no usable session there.
pub(crate) fn signed_out(server: &str, stored: &str) -> AmbarError {
    let message = if stored.is_empty() {
        format!("You are signed out of {server}.")
    } else {
        format!("The sign-in to {server} was saved by another Windows user or on another computer and cannot be used here.")
    };
    AmbarError::new(Code::Unauthorized, message).hint("Sign in again with `ambar login`.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_sealed_and_opened() {
        assert_eq!(seal(""), "");
        assert_eq!(open("0123abcd").as_deref(), Some("0123abcd"), "from before encryption");
        let sealed = seal("0123abcd");
        assert_eq!(open(&sealed).as_deref(), Some("0123abcd"));
        assert_eq!(seal(&sealed), sealed, "once");
        assert_eq!(sealed.starts_with(PREFIX), cfg!(windows));
        for bad in ["dpapi:", "dpapi:!!", "dpapi:AQAAANCMnd8BFdERjHoAwE/Cl+sBAAAA"] {
            assert_eq!(open(bad), None, "{bad}");
        }
        assert!(!sealed.contains("0123abcd") || !cfg!(windows));
    }

    /// Windows may answer "nothing" without a buffer.
    #[cfg(windows)]
    #[test]
    fn an_empty_blob_is_empty() {
        assert_eq!(dpapi::unprotect(&dpapi::protect(b"").unwrap()).unwrap(), b"");
        assert_eq!(dpapi::call(b"x", |_, _| 1).unwrap(), b"");
    }
}
