//! Protection for tokens that are saved to disk.
//!
//! On Windows, secrets are encrypted with DPAPI (`CryptProtectData`) so they
//! can only be decrypted by the same Windows user on the same PC. On other
//! platforms they are stored as plain text (the config file is still only
//! readable by the user that owns the home directory).

#[cfg(windows)]
use base64::{Engine, engine::general_purpose::STANDARD as B64};

const DPAPI_PREFIX: &str = "dpapi:";

/// Encrypt a secret for storage. Empty strings are stored as-is.
pub fn protect(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    #[cfg(windows)]
    {
        if let Some(bytes) = win::protect(plain.as_bytes()) {
            return format!("{DPAPI_PREFIX}{}", B64.encode(bytes));
        }
    }
    plain.to_owned()
}

/// Decrypt a stored secret. Values that were not encrypted are returned as-is,
/// so hand-edited config files keep working.
pub fn unprotect(stored: &str) -> String {
    if let Some(encoded) = stored.strip_prefix(DPAPI_PREFIX) {
        #[cfg(windows)]
        {
            if let Ok(bytes) = B64.decode(encoded)
                && let Some(plain) = win::unprotect(&bytes)
            {
                return String::from_utf8_lossy(&plain).into_owned();
            }
            tracing::warn!(
                "could not decrypt a saved token (was the config copied from another PC or user?)"
            );
            return String::new();
        }
        #[cfg(not(windows))]
        {
            let _ = encoded;
            tracing::warn!(
                "found a Windows-encrypted token in the config, which can't be read on this OS"
            );
            return String::new();
        }
    }
    stored.to_owned()
}

/// Serde helpers so secret fields are transparently protected on disk.
pub mod serde_secret {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &str, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::protect(value))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        let stored = String::deserialize(d)?;
        Ok(super::unprotect(&stored))
    }
}

/// Same as [`serde_secret`] but for `Option<String>`.
pub mod serde_secret_opt {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(v) => s.serialize_some(&super::protect(v)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
        let stored = Option::<String>::deserialize(d)?;
        Ok(stored
            .map(|s| super::unprotect(&s))
            .filter(|s| !s.is_empty()))
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        }
    }

    unsafe fn take(out: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe { LocalFree(out.pbData as HLOCAL) };
        v
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        let input = blob(data);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        Some(unsafe { take(&out) })
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        let input = blob(data);
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            return None;
        }
        Some(unsafe { take(&out) })
    }
}
