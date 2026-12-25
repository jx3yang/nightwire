//! Validate ownership and access on the same handle used to read each credential.
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::Read,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        *,
    },
    Storage::FileSystem::*,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

fn private(file: &File) -> Result<()> {
    struct Descriptor(PSECURITY_DESCRIPTOR);
    impl Drop for Descriptor {
        fn drop(&mut self) {
            // SAFETY: GetSecurityInfo returned this allocation on success.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
    let mut token = null_mut();
    let mut user = [0usize; 32];
    let mut size = 0;
    let mut owner = null_mut();
    let mut acl = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: Windows supplies valid token and ACL data. The aligned user buffer
    // and security descriptor outlive every comparison. Only allow ACEs are
    // interpreted as ACCESS_ALLOWED_ACE and the SID begins at SidStart.
    unsafe {
        ensure!(OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0);
        let ok = GetTokenInformation(
            token,
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of_val(&user) as u32,
            &mut size,
        );
        CloseHandle(token);
        ensure!(ok != 0);
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        ensure!(
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut acl,
                null_mut(),
                &mut descriptor
            ) == 0
        );
        let _guard = Descriptor(descriptor);
        ensure!(!acl.is_null() && !owner.is_null() && EqualSid(owner, sid) != 0);
        for i in 0..(*acl).AceCount {
            let mut ace = null_mut();
            ensure!(GetAce(acl, i.into(), &mut ace) != 0);
            match (*ace.cast::<ACE_HEADER>()).AceType {
                1 => continue, // ACCESS_DENIED_ACE_TYPE
                0 => {
                    // ACCESS_ALLOWED_ACE_TYPE
                    let grantee =
                        std::ptr::addr_of_mut!((*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast();
                    ensure!(
                        EqualSid(grantee, sid) != 0
                            || IsWellKnownSid(grantee, WinBuiltinAdministratorsSid) != 0
                            || IsWellKnownSid(grantee, WinLocalSystemSid) != 0
                            || IsWellKnownSid(grantee, WinCreatorOwnerRightsSid) != 0
                    );
                }
                _ => anyhow::bail!("Unrecognized credential ACL"),
            }
        }
    }
    Ok(())
}

pub fn private_read(path: &Path) -> Result<String> {
    let path = std::path::absolute(path)?;
    for p in path.ancestors() {
        ensure!(fs::symlink_metadata(p)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0);
    }
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    let handle = file.as_raw_handle();
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut name = vec![0u16; 32768];
    // SAFETY: outputs refer to initialized storage, and handle remains open.
    let n = unsafe {
        ensure!(
            GetFileType(handle) == FILE_TYPE_DISK
                && GetFileInformationByHandle(handle, &mut info) != 0
        );
        GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, 0) as usize
    };
    ensure!(
        info.nNumberOfLinks == 1
            && info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                == 0
    );
    ensure!(n > 0 && n < name.len());
    let resolved = PathBuf::from(std::ffi::OsString::from_wide(&name[..n]));
    ensure!(resolved == path.canonicalize()?);
    private(&file)?;
    let mut key = String::new();
    file.take(4097).read_to_string(&mut key)?;
    ensure!(!key.trim().is_empty() && key.len() <= 4096);
    Ok(key)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_hardlinked_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let secret = dir.path().join("key");
        fs::write(&secret, "test")?;
        fs::hard_link(&secret, dir.path().join("other"))?;
        assert!(private_read(&secret).is_err());
        Ok(())
    }
}
