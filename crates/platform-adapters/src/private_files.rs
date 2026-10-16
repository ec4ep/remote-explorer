//! Files only their owner can read, on Windows (the device key, D45, D51). Unix mode bits do
//! not exist there: what is created gets a protected DACL granting full control to its owner
//! and SYSTEM only, inheriting nothing; what is read is refused when its DACL lets anyone else
//! read it (the `chmod 600` check of Linux).
use crate::guarded_fs::GuardError;
use std::{
    ffi::c_void,
    fs::File,
    os::windows::{ffi::OsStrExt, io::FromRawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GENERIC_ALL, GENERIC_EXECUTE, GENERIC_READ,
        GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
            SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation, GetTokenInformation,
        IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid,
        WinCreatorOwnerRightsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE, FILE_ATTRIBUTE_NORMAL,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_DATA, FILE_WRITE_DATA, WRITE_DAC,
        WRITE_OWNER,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

/// Owner and SYSTEM, full control; protected (`P`) so nothing is inherited.
const OWNER_ONLY: &str = "D:P(A;;FA;;;OW)(A;;FA;;;SY)";
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
/// Other ACE types that grant access (compound, object, callback, callback object): their
/// conditions are not evaluated here, so any of them fails the check.
const OTHER_ALLOW_TYPES: [u8; 4] = [4, 5, 9, 11];
const INHERIT_ONLY_ACE: u8 = 0x08;

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn last_error() -> GuardError {
    // SAFETY: reads the calling thread's last-error value.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    crate::guarded_fs::win32_error(unsafe { GetLastError() })
}

/// A security descriptor from `OWNER_ONLY`, freed when dropped.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    fn owner_only() -> Result<Self, GuardError> {
        let text: Vec<u16> = OWNER_ONLY.encode_utf16().chain([0]).collect();
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: `text` is NUL-terminated and outlives the call; `sd` receives a LocalAlloc'd
        // descriptor this value owns and frees.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(Self(sd))
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: the pointer came from LocalAlloc (or is null) and is freed once.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        unsafe {
            LocalFree(self.0.cast::<c_void>());
        }
    }
}

/// Creates `path` (and missing parents) as a directory only its owner can use; an existing
/// directory must already be private.
pub fn create_private_dir(path: &Path) -> Result<(), GuardError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| GuardError::Io)?;
    }
    let sd = Descriptor::owner_only()?;
    let sa = sd.attributes();
    let name = wide_path(path);
    // SAFETY: `name` is NUL-terminated; `sa` and the descriptor it points to are live.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let ok = unsafe { CreateDirectoryW(name.as_ptr(), &sa) };
    if ok == 0 {
        // SAFETY: reads the calling thread's last-error value.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        let code = unsafe { GetLastError() };
        if code != ERROR_ALREADY_EXISTS {
            return Err(crate::guarded_fs::win32_error(code));
        }
    }
    if is_private(path)? {
        Ok(())
    } else {
        Err(GuardError::Denied)
    }
}

/// Creates the new file `path` (never an existing one) readable and writable by its owner only.
pub fn create_private_file(path: &Path) -> Result<File, GuardError> {
    let sd = Descriptor::owner_only()?;
    let sa = sd.attributes();
    let name = wide_path(path);
    // SAFETY: `name` is NUL-terminated; `sa` and its descriptor are live; the returned handle
    // is owned right after.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    // SAFETY: a valid handle from CreateFileW that nothing else owns.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    Ok(unsafe { File::from_raw_handle(handle.cast()) })
}

/// The SID of the account this process runs as, as `TOKEN_USER` bytes.
fn current_user() -> Result<Vec<u64>, GuardError> {
    let mut token = ptr::null_mut();
    // SAFETY: the pseudo handle of this process; `token` receives a handle closed below.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if ok == 0 {
        return Err(last_error());
    }
    let mut buffer = vec![0u64; 64];
    let mut needed = 0u32;
    // SAFETY: the buffer is writable, 8-byte aligned and of the size passed; `token` is open.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast::<c_void>(),
            (buffer.len() * 8) as u32,
            &mut needed,
        )
    };
    let failed = (ok == 0).then(last_error);
    // SAFETY: closes the token handle opened above, once.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    unsafe {
        CloseHandle(token);
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(buffer),
    }
}

fn well_known(sid: PSID, kind: i32) -> bool {
    // SAFETY: `sid` points into a live security descriptor.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    unsafe {
        IsWellKnownSid(sid, kind) != 0
    }
}

/// Whether `path` belongs to this account (or SYSTEM, or Administrators) and nobody else may
/// read, change, re-permission or remove it (the `chmod 600` check, security review of GW, L1).
pub fn is_private(path: &Path) -> Result<bool, GuardError> {
    let name = wide_path(path);
    let mut owner: PSID = ptr::null_mut();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; the out pointers are live locals; `sd` is freed below
    // and `owner`/`dacl` point into it.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let code = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    if code != 0 {
        return Err(crate::guarded_fs::win32_error(code));
    }
    let freed = Descriptor(sd);
    // A missing DACL lets everyone in.
    if dacl.is_null() || owner.is_null() {
        drop(freed);
        return Ok(false);
    }
    let user = current_user()?;
    // SAFETY: the buffer holds a TOKEN_USER whose SID pointer points into the same buffer.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: both SIDs are live (the descriptor and the token buffer).
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let owned_by_us = unsafe { EqualSid(owner, user_sid) } != 0
        || well_known(owner, WinLocalSystemSid)
        || well_known(owner, WinBuiltinAdministratorsSid);
    if !owned_by_us {
        drop(freed);
        return Ok(false);
    }
    let mut size = ACL_SIZE_INFORMATION::default();
    // SAFETY: `dacl` points into the live descriptor; `size` is a local of the size passed.
    #[allow(unsafe_code, reason = "Win32 call (D51)")]
    let ok = unsafe {
        GetAclInformation(
            dacl,
            ptr::from_mut(&mut size).cast::<c_void>(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    if ok == 0 {
        return Err(last_error());
    }
    let reaches = FILE_READ_DATA
        | FILE_GENERIC_READ
        | FILE_WRITE_DATA
        | FILE_GENERIC_WRITE
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER
        | GENERIC_READ
        | GENERIC_WRITE
        | GENERIC_EXECUTE
        | GENERIC_ALL;
    for index in 0..size.AceCount {
        let mut ace: *mut c_void = ptr::null_mut();
        // SAFETY: `index` is below the ACE count of this live ACL.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        let ok = unsafe { GetAce(dacl, index, &mut ace) };
        if ok == 0 {
            return Err(last_error());
        }
        // SAFETY: every ACE starts with an ACE_HEADER.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        if header.AceFlags & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        if OTHER_ALLOW_TYPES.contains(&header.AceType) {
            return Ok(false);
        }
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            continue;
        }
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: an ACCESS_ALLOWED_ACE: its mask, then its SID starting at `SidStart`.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        let (mask, sid) = unsafe {
            (
                (*allowed).Mask,
                ptr::addr_of_mut!((*allowed).SidStart).cast::<c_void>(),
            )
        };
        if mask & reaches == 0 {
            continue;
        }
        // SAFETY: both SIDs point into the live descriptor.
        #[allow(unsafe_code, reason = "Win32 call (D51)")]
        let is_owner = !owner.is_null() && unsafe { EqualSid(sid, owner) } != 0;
        let trusted = is_owner
            || well_known(sid, WinCreatorOwnerRightsSid)
            || well_known(sid, WinLocalSystemSid)
            || well_known(sid, WinBuiltinAdministratorsSid);
        if !trusted {
            return Ok(false);
        }
    }
    drop(freed);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn a_private_file_is_private_and_never_replaced() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("state");
        create_private_dir(&dir).unwrap();
        assert!(is_private(&dir).unwrap());
        let key = dir.join("device.key");
        create_private_file(&key)
            .unwrap()
            .write_all(b"secret")
            .unwrap();
        assert!(is_private(&key).unwrap());
        assert_eq!(create_private_file(&key).err(), Some(GuardError::Exists));
        let mut back = String::new();
        File::open(&key).unwrap().read_to_string(&mut back).unwrap();
        assert_eq!(back, "secret");
    }

    #[test]
    fn a_file_others_can_read_is_not_private() {
        let base = tempfile::tempdir().unwrap();
        let open = base.path().join("open.key");
        File::create_new(&open).unwrap();
        // Everyone may read it: what a key in a shared folder could look like.
        let status = std::process::Command::new("icacls")
            .arg(&open)
            .args(["/grant", "*S-1-1-0:R"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!is_private(&open).unwrap());
        // Write access alone is enough to swap the key: refused too.
        let writable = base.path().join("writable.key");
        File::create_new(&writable).unwrap();
        let status = std::process::Command::new("icacls")
            .arg(&writable)
            .args(["/grant", "*S-1-1-0:W"])
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!is_private(&writable).unwrap());
    }
}
