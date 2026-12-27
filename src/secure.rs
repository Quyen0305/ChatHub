use std::{
    ffi::c_void,
    fs, io,
    path::Path,
    ptr,
    sync::atomic::{AtomicU64, Ordering, compiler_fence},
    thread,
    time::Duration,
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*, Storage::FileSystem::*};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(
        h_algorithm: *mut c_void,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> i32;
}

const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;

pub fn random_token_hex(byte_len: usize) -> io::Result<String> {
    let mut bytes = vec![0u8; byte_len];
    let len_u32 = u32::try_from(bytes.len()).map_err(|_| io::Error::other("Token too large"))?;
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            len_u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(io::Error::other(format!("BCryptGenRandom failed: {status:#x}")));
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(byte_len * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    Ok(out)
}

pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> {
    transform(data, true)
}

pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> {
    transform(data, false)
}

fn transform(data: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data
            .len()
            .try_into()
            .map_err(|_| io::Error::other("Session too large"))?,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output: CRYPT_INTEGER_BLOB = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let len = output.cbData as usize;
    let result = if output.pbData.is_null() || len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(output.pbData, len).to_vec() }
    };
    if !output.pbData.is_null() {
        if !encrypt && len > 0 {
            unsafe {
                let slice = std::slice::from_raw_parts_mut(output.pbData, len);
                for byte in slice {
                    ptr::write_volatile(byte, 0);
                }
                compiler_fence(Ordering::SeqCst);
            }
        }
        unsafe {
            LocalFree(output.pbData.cast());
        }
    }
    Ok(result)
}

fn is_transient_move_error(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    )
}

pub fn save(path: &Path, data: &[u8]) -> io::Result<()> {
    save_limited(path, data, usize::MAX)
}

pub fn save_limited(path: &Path, data: &[u8], limit: usize) -> io::Result<()> {
    let encrypted = protect(data)?;
    if encrypted.len() > limit {
        return Err(io::Error::other("Encrypted file exceeds size limit"));
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session");
    let temp = path.with_file_name(format!("{base}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        std::io::Write::write_all(&mut file, &encrypted)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }

    use std::os::windows::ffi::OsStrExt;
    let from: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let backoffs_ms = [15u64, 30, 60, 100, 150, 200];
    let mut last_err = None;
    for (attempt, delay) in std::iter::once(0u64).chain(backoffs_ms).enumerate() {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(delay));
        }
        let ok = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        let retryable = is_transient_move_error(&err);
        last_err = Some(err);
        if !retryable {
            break;
        }
    }
    let _ = fs::remove_file(&temp);
    Err(last_err.unwrap_or_else(|| io::Error::other("MoveFileExW failed")))
}

pub fn load(path: &Path) -> io::Result<Vec<u8>> {
    unprotect(&fs::read(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_protection_roundtrip_and_no_plaintext_on_disk() {
        let secret = b"sample-session-not-real-credentials";
        let encrypted = protect(secret).unwrap();
        assert!(!encrypted.windows(secret.len()).any(|w| w == secret));
        assert_eq!(unprotect(&encrypted).unwrap(), secret);
    }

    #[test]
    fn corrupt_session_is_not_treated_as_authenticated() {
        assert!(unprotect(b"invalid encrypted data").is_err());
    }

    #[test]
    fn save_and_load_roundtrip_overwrites_atomically_and_leaves_no_tmp() {
        let dir = std::env::temp_dir().join(format!(
            "chathub-secure-test-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("zalo.session");
        save(&target, br#"{"v":1,"secret":"first"}"#).unwrap();
        assert_eq!(load(&target).unwrap(), br#"{"v":1,"secret":"first"}"#);
        save(&target, br#"{"v":2,"secret":"second"}"#).unwrap();
        assert_eq!(load(&target).unwrap(), br#"{"v":2,"secret":"second"}"#);
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn random_token_hex_is_unique_and_hex() {
        let a = random_token_hex(24).unwrap();
        let b = random_token_hex(24).unwrap();
        assert_eq!(a.len(), 48);
        assert_eq!(b.len(), 48);
        assert_ne!(a, b);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert!(b.bytes().all(|c| c.is_ascii_hexdigit()));
    }
}
