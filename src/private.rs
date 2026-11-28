//! A file only its owner may read: on Unix mode 0600; on Windows the
//! protected access list optokens gives its token file (optokens
//! `src/access.rs`), granting only the owner, SYSTEM and the Administrators
//! group.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Writes `bytes` to `path` as a new file, owner-only before any byte is in
/// it.
pub fn create(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    restrict(&file)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Opens `path` to read and write, created if missing, and makes it
/// owner-only: one a tool or an older opcore left readable by others is
/// tightened here.
pub fn open(path: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    restrict(&file)?;
    Ok(file)
}

#[cfg(unix)]
fn restrict(file: &File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))
}

#[cfg(windows)]
fn restrict(file: &File) -> std::io::Result<()> {
    windows::restrict(file).map_err(std::io::Error::other)
}

#[cfg(not(any(unix, windows)))]
fn restrict(_file: &File) -> std::io::Result<()> {
    Ok(())
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SetSecurityInfo,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };

    /// A security descriptor Windows allocated, freed on drop.
    struct Descriptor(PSECURITY_DESCRIPTOR);

    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: allocated by Windows, freed once.
            unsafe { LocalFree(self.0 as _) };
        }
    }

    /// Replaces `file`'s access list by a protected one (nothing inherited)
    /// granting full control to its owner, SYSTEM and the Administrators group.
    pub fn restrict(file: &File) -> Result<(), String> {
        let (mut owner, mut sd): (PSID, PSECURITY_DESCRIPTOR) = (null_mut(), null_mut());
        // SAFETY: a valid open handle; the out pointers are written by the call.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle() as _,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("GetSecurityInfo failed with error {status}"));
        }
        // `owner` points into `sd`, alive until `_owned` drops.
        let _owned = Descriptor(sd);
        let sddl = format!(
            "D:P(A;;FA;;;{})(A;;FA;;;SY)(A;;FA;;;BA)",
            sid_string(owner)?
        );
        let wide: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut built: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: a NUL-terminated wide string; the call allocates `built`, freed by `_built`.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut built,
                null_mut(),
            )
        } == 0
        {
            return Err(format!("the access list `{sddl}` does not parse"));
        }
        let _built = Descriptor(built);
        let (mut present, mut defaulted, mut dacl) = (0, 0, null_mut());
        // SAFETY: `built` is a valid descriptor; the out pointers are written by the call.
        if unsafe { GetSecurityDescriptorDacl(built, &mut present, &mut dacl, &mut defaulted) } == 0
        {
            return Err("GetSecurityDescriptorDacl failed".to_string());
        }
        // SAFETY: a valid open handle and the list inside `built`.
        let status = unsafe {
            SetSecurityInfo(
                file.as_raw_handle() as _,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                dacl,
                null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("SetSecurityInfo failed with error {status}"));
        }
        Ok(())
    }

    fn sid_string(sid: PSID) -> Result<String, String> {
        let mut text = null_mut();
        // SAFETY: `sid` is valid; the call allocates `text`, freed below.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return Err("the file's owner has no SID string".to_string());
        }
        // SAFETY: a NUL-terminated wide string from the call.
        let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
        // SAFETY: `len` wide chars are there.
        let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
        // SAFETY: allocated by ConvertSidToStringSidW, freed once.
        unsafe { LocalFree(text as _) };
        Ok(s)
    }
}
