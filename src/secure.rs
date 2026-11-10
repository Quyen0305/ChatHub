use std::{fs, io, path::Path, ptr};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*, Storage::FileSystem::*};

pub fn protect(data: &[u8]) -> io::Result<Vec<u8>> { transform(data, true) }
pub fn unprotect(data: &[u8]) -> io::Result<Vec<u8>> { transform(data, false) }

fn transform(data: &[u8], encrypt: bool) -> io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData:data.len().try_into().map_err(|_| io::Error::other("Session too large"))?, pbData:data.as_ptr() as *mut u8 };
    let mut output: CRYPT_INTEGER_BLOB = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        if encrypt { CryptProtectData(&input, ptr::null(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output) }
        else { CryptUnprotectData(&input, ptr::null_mut(), ptr::null(), ptr::null(), ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output) }
    };
    if ok == 0 { return Err(io::Error::last_os_error()); }
    let result = unsafe { std::slice::from_raw_parts(output.pbData,output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData.cast()); }
    Ok(result)
}

pub fn save(path: &Path, data: &[u8]) -> io::Result<()> {
    let encrypted = protect(data)?;
    let temp = path.with_extension("tmp");
    let mut file = fs::File::create(&temp)?;
    std::io::Write::write_all(&mut file, &encrypted)?;
    file.sync_all()?;
    drop(file);
    use std::os::windows::ffi::OsStrExt;
    let from: Vec<u16> = temp.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    if unsafe { MoveFileExW(from.as_ptr(),to.as_ptr(),MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn load(path: &Path) -> io::Result<Vec<u8>> { unprotect(&fs::read(path)?) }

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
}
