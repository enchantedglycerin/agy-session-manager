//! Native Win32 FFI bindings for Windows Credential Manager (Advapi32), DPAPI (Crypt32), and ShellExecuteW.
//!
//! Struct layouts match the Windows x86_64 SDK (`wincred.h`, `dpapi.h`).

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use crate::config::WINCRED_MAX_BLOB_BYTES;

const CRED_TYPE_GENERIC: u32 = 1;
const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
const ERROR_NOT_FOUND: u32 = 1168;
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x01;
const SW_SHOWNORMAL: i32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
struct FILETIME {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}

#[repr(C)]
struct CREDENTIAL_ATTRIBUTEW {
    keyword: *mut u16,
    flags: u32,
    value_size: u32,
    value: *mut u8,
}

#[repr(C)]
pub(crate) struct CREDENTIALW {
    flags: u32,
    cred_type: u32,
    target_name: *mut u16,
    comment: *mut u16,
    last_written: FILETIME,
    credential_blob_size: u32,
    credential_blob: *mut u8,
    persist: u32,
    attribute_count: u32,
    attributes: *mut CREDENTIAL_ATTRIBUTEW,
    target_alias: *mut u16,
    user_name: *mut u16,
}

#[repr(C)]
struct DATA_BLOB {
    cb_data: u32,
    pb_data: *mut u8,
}

#[link(name = "Advapi32")]
extern "system" {
    fn CredReadW(
        target_name: *const u16,
        cred_type: u32,
        flags: u32,
        credential: *mut *mut CREDENTIALW,
    ) -> i32;
    fn CredWriteW(credential: *const CREDENTIALW, flags: u32) -> i32;
    fn CredDeleteW(target_name: *const u16, cred_type: u32, flags: u32) -> i32;
    fn CredFree(buffer: *mut c_void);
}

#[link(name = "Crypt32")]
extern "system" {
    fn CryptProtectData(
        data_in: *const DATA_BLOB,
        data_descr: *const u16,
        optional_entropy: *const DATA_BLOB,
        reserved: *mut c_void,
        prompt_struct: *mut c_void,
        flags: u32,
        data_out: *mut DATA_BLOB,
    ) -> i32;
    fn CryptUnprotectData(
        data_in: *const DATA_BLOB,
        data_descr: *mut *mut u16,
        optional_entropy: *const DATA_BLOB,
        reserved: *mut c_void,
        prompt_struct: *mut c_void,
        flags: u32,
        data_out: *mut DATA_BLOB,
    ) -> i32;
}

#[link(name = "Kernel32")]
extern "system" {
    fn GetLastError() -> u32;
    fn LocalFree(hmem: *mut c_void) -> *mut c_void;
}

#[link(name = "Shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_cmd: i32,
    ) -> isize;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn wincred_read_generic(target_name: &str) -> Result<Option<Vec<u8>>, String> {
    let target_w = to_wide_null(target_name);
    let mut pcred: *mut CREDENTIALW = ptr::null_mut();
    let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut pcred) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_NOT_FOUND {
            return Ok(None);
        }
        return Err(format!("CredReadW('{target_name}') failed with Win32 error {err}"));
    }

    let result = unsafe {
        let cred = &*pcred;
        let len = cred.credential_blob_size as usize;
        if len == 0 || cred.credential_blob.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(cred.credential_blob, len).to_vec()
        }
    };
    unsafe { CredFree(pcred as *mut c_void) };
    Ok(Some(result))
}

pub fn wincred_write_generic(
    target_name: &str,
    username: &str,
    secret_bytes: &[u8],
) -> Result<(), String> {
    if secret_bytes.len() > WINCRED_MAX_BLOB_BYTES {
        return Err(format!(
            "Credential blob ({} bytes) exceeds Windows limit ({WINCRED_MAX_BLOB_BYTES} bytes)",
            secret_bytes.len()
        ));
    }
    let mut target_w = to_wide_null(target_name);
    let mut user_w = to_wide_null(username);
    let mut blob = secret_bytes.to_vec();

    let cred = CREDENTIALW {
        flags: 0,
        cred_type: CRED_TYPE_GENERIC,
        target_name: target_w.as_mut_ptr(),
        comment: ptr::null_mut(),
        last_written: FILETIME {
            dw_low_date_time: 0,
            dw_high_date_time: 0,
        },
        credential_blob_size: blob.len() as u32,
        credential_blob: if blob.is_empty() {
            ptr::null_mut()
        } else {
            blob.as_mut_ptr()
        },
        persist: CRED_PERSIST_LOCAL_MACHINE,
        attribute_count: 0,
        attributes: ptr::null_mut(),
        target_alias: ptr::null_mut(),
        user_name: user_w.as_mut_ptr(),
    };

    let ok = unsafe { CredWriteW(&cred, 0) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("CredWriteW('{target_name}') failed with Win32 error {err}"));
    }
    Ok(())
}

pub fn wincred_delete_generic(target_name: &str) -> Result<bool, String> {
    let target_w = to_wide_null(target_name);
    let ok = unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        if err == ERROR_NOT_FOUND {
            return Ok(false);
        }
        return Err(format!("CredDeleteW('{target_name}') failed with Win32 error {err}"));
    }
    Ok(true)
}

pub fn dpapi_protect(plaintext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let in_len = u32::try_from(plaintext.len())
        .map_err(|_| "DPAPI plaintext exceeds u32::MAX bytes".to_string())?;
    let ent_len = u32::try_from(entropy.len())
        .map_err(|_| "DPAPI entropy exceeds u32::MAX bytes".to_string())?;
    let mut in_buf = plaintext.to_vec();
    let in_blob = DATA_BLOB {
        cb_data: in_len,
        pb_data: in_buf.as_mut_ptr(),
    };
    let mut ent_buf = entropy.to_vec();
    let ent_blob = DATA_BLOB {
        cb_data: ent_len,
        pb_data: if ent_buf.is_empty() {
            ptr::null_mut()
        } else {
            ent_buf.as_mut_ptr()
        },
    };
    let descr_w = to_wide_null("Antigravity Session Manager Vault");
    let mut out_blob = DATA_BLOB {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            descr_w.as_ptr(),
            if ent_buf.is_empty() {
                ptr::null()
            } else {
                &ent_blob
            },
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("CryptProtectData failed with Win32 error {err}"));
    }

    let ct = if out_blob.cb_data == 0 || out_blob.pb_data.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec() }
    };
    unsafe {
        if !out_blob.pb_data.is_null() {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
    }
    Ok(ct)
}

pub fn dpapi_unprotect(ciphertext: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let in_len = u32::try_from(ciphertext.len())
        .map_err(|_| "DPAPI ciphertext exceeds u32::MAX bytes".to_string())?;
    let ent_len = u32::try_from(entropy.len())
        .map_err(|_| "DPAPI entropy exceeds u32::MAX bytes".to_string())?;
    let mut in_buf = ciphertext.to_vec();
    let in_blob = DATA_BLOB {
        cb_data: in_len,
        pb_data: in_buf.as_mut_ptr(),
    };
    let mut ent_buf = entropy.to_vec();
    let ent_blob = DATA_BLOB {
        cb_data: ent_len,
        pb_data: if ent_buf.is_empty() {
            ptr::null_mut()
        } else {
            ent_buf.as_mut_ptr()
        },
    };
    let mut out_blob = DATA_BLOB {
        cb_data: 0,
        pb_data: ptr::null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            if ent_buf.is_empty() {
                ptr::null()
            } else {
                &ent_blob
            },
            ptr::null_mut(),
            ptr::null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!("CryptUnprotectData failed with Win32 error {err}"));
    }

    let pt = if out_blob.cb_data == 0 || out_blob.pb_data.is_null() {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize).to_vec() }
    };
    unsafe {
        if !out_blob.pb_data.is_null() {
            LocalFree(out_blob.pb_data as *mut c_void);
        }
    }
    Ok(pt)
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Refusing to open non-http(s) URL".into());
    }
    let op = to_wide_null("open");
    let target = to_wide_null(url);
    let rc = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if rc <= 32 {
        return Err(format!("ShellExecuteW failed with code {rc}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    fn win64_credentialw_abi_matches_windows_sdk() {
        assert_eq!(size_of::<CREDENTIALW>(), 0x50);
        assert_eq!(offset_of!(CREDENTIALW, flags), 0x00);
        assert_eq!(offset_of!(CREDENTIALW, cred_type), 0x04);
        assert_eq!(offset_of!(CREDENTIALW, target_name), 0x08);
        assert_eq!(offset_of!(CREDENTIALW, comment), 0x10);
        assert_eq!(offset_of!(CREDENTIALW, last_written), 0x18);
        assert_eq!(offset_of!(CREDENTIALW, credential_blob_size), 0x20);
        assert_eq!(offset_of!(CREDENTIALW, credential_blob), 0x28);
        assert_eq!(offset_of!(CREDENTIALW, persist), 0x30);
        assert_eq!(offset_of!(CREDENTIALW, attribute_count), 0x34);
        assert_eq!(offset_of!(CREDENTIALW, attributes), 0x38);
        assert_eq!(offset_of!(CREDENTIALW, target_alias), 0x40);
        assert_eq!(offset_of!(CREDENTIALW, user_name), 0x48);
    }

    #[test]
    fn dpapi_roundtrip_and_tamper_failure() {
        let ent = b"agy-session-manager-vault-v1";
        let secret = br#"{"refresh_token":"1//rust-dpapi-test","email":"rust@example.com"}"#;
        let mut ct = dpapi_protect(secret, ent).unwrap();
        assert_eq!(dpapi_unprotect(&ct, ent).unwrap(), secret);
        assert!(dpapi_unprotect(&ct, b"wrong-entropy").is_err());
        let last = ct.len() - 1;
        ct[last] ^= 0xFF;
        assert!(dpapi_unprotect(&ct, ent).is_err());

        // Empty plaintext roundtrip must not trigger null-slice UB
        let empty_ct = dpapi_protect(b"", ent).unwrap();
        assert_eq!(dpapi_unprotect(&empty_ct, ent).unwrap(), b"");
    }
}
