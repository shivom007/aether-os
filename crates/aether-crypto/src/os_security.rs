//! Scoped OS-level defensive hardening primitives (Windows Win32 ACLs,
//! WNet mounts, DLL search path lockdown, secret clipboard flags, capture
//! exclusion, and trusted System32 discovery; plus Unix `0700`/`0600` helpers).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Lock down process DLL search paths at startup so CWD is never searched on Windows.
pub fn harden_process_search_path() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::LibraryLoader::{
            SetDefaultDllDirectories, SetDllDirectoryW, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        let empty = [0u16; 1];
        // SAFETY: Passing a static NUL-terminated empty UTF-16 slice removes CWD
        // from DLL search order; `LOAD_LIBRARY_SEARCH_SYSTEM32` is a bitflag.
        #[allow(unsafe_code)]
        unsafe {
            let _ = SetDllDirectoryW(empty.as_ptr());
            let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        }
    }
}

/// Resolve the OS `System32` directory via `GetSystemDirectoryW` (immune to `PATH` / `SystemRoot`).
pub fn windows_system_directory() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

        let mut buf = vec![0u16; 512];
        // SAFETY: `buf` is a live writable UTF-16 buffer of length `buf.len()`.
        #[allow(unsafe_code)]
        let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 || (len as usize) >= buf.len() {
            return None;
        }
        Some(PathBuf::from(OsString::from_wide(&buf[..len as usize])))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Restrict `path` (file or directory) ACLs to the current user + `SYSTEM` on Windows
/// (`PROTECTED_DACL_SECURITY_INFORMATION` drops inherited broad ACEs), or `0700`/`0600` on Unix.
pub fn restrict_path_owner_only(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
        use windows_sys::Win32::Security::Authorization::{
            SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W, GRANT_ACCESS,
            NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
            TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_W,
        };
        use windows_sys::Win32::Security::{
            CreateWellKnownSid, GetTokenInformation, TokenUser, WinLocalSystemSid,
            DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
            SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER,
        };
        use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let wide_path: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let mut token: HANDLE = core::ptr::null_mut();
        // SAFETY: Reading the current process token handle cleanly into `token`.
        #[allow(unsafe_code)]
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if opened == 0 {
            return Err("OpenProcessToken failed".into());
        }

        let mut needed: u32 = 0;
        // SAFETY: Querying required `TOKEN_USER` buffer size with null output pointer.
        #[allow(unsafe_code)]
        unsafe {
            GetTokenInformation(token, TokenUser, core::ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            // SAFETY: `token` is a valid opened handle.
            #[allow(unsafe_code)]
            unsafe {
                CloseHandle(token);
            }
            return Err("GetTokenInformation size query failed".into());
        }

        let mut user_buf = vec![0u8; needed as usize];
        // SAFETY: `user_buf` is sized to `needed` bytes reported by `GetTokenInformation`.
        #[allow(unsafe_code)]
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                user_buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            )
        };
        // SAFETY: `token` is no longer needed once copied into `user_buf`.
        #[allow(unsafe_code)]
        unsafe {
            CloseHandle(token);
        }
        if ok == 0 {
            return Err("GetTokenInformation failed".into());
        }

        // SAFETY: `user_buf` starts with an initialized `TOKEN_USER` followed by the SID bytes.
        #[allow(unsafe_code)]
        let user_sid: PSID = unsafe { (*(user_buf.as_ptr().cast::<TOKEN_USER>())).User.Sid };

        let mut system_sid = vec![0u8; 68];
        let mut sys_len = system_sid.len() as u32;
        // SAFETY: Creating well-known `NT AUTHORITY\SYSTEM` SID into preallocated buffer.
        #[allow(unsafe_code)]
        let sys_ok = unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                core::ptr::null_mut(),
                system_sid.as_mut_ptr().cast(),
                &mut sys_len,
            )
        };
        if sys_ok == 0 {
            return Err("CreateWellKnownSid(SYSTEM) failed".into());
        }

        let inherit = if path.is_dir() {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            0
        };

        let entries = [
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ALL_ACCESS,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: inherit,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: core::ptr::null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: user_sid.cast(),
                },
            },
            EXPLICIT_ACCESS_W {
                grfAccessPermissions: FILE_ALL_ACCESS,
                grfAccessMode: GRANT_ACCESS,
                grfInheritance: inherit,
                Trustee: TRUSTEE_W {
                    pMultipleTrustee: core::ptr::null_mut(),
                    MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
                    ptstrName: system_sid.as_mut_ptr().cast(),
                },
            },
        ];

        let mut new_acl = core::ptr::null_mut();
        // SAFETY: Both `user_buf` and `system_sid` remain live for `SetEntriesInAclW` and `SetNamedSecurityInfoW`.
        #[allow(unsafe_code)]
        let acl_err = unsafe {
            SetEntriesInAclW(
                entries.len() as u32,
                entries.as_ptr(),
                core::ptr::null(),
                &mut new_acl,
            )
        };
        if acl_err != 0 || new_acl.is_null() {
            return Err(format!("SetEntriesInAclW failed ({acl_err})"));
        }

        // SAFETY: `wide_path` is NUL-terminated UTF-16 and `new_acl` is a valid Win32 ACL.
        #[allow(unsafe_code)]
        let set_err = unsafe {
            SetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                new_acl,
                core::ptr::null(),
            )
        };
        // SAFETY: `new_acl` was allocated by `SetEntriesInAclW` and must be freed via `LocalFree`.
        #[allow(unsafe_code)]
        unsafe {
            LocalFree(new_acl.cast());
        }
        if set_err != 0 {
            return Err(format!("SetNamedSecurityInfoW failed ({set_err})"));
        }
        Ok(())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if path.is_dir() { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Connect a UNC WebDAV target using Win32 `WNetUseConnectionW` so the bearer
/// drive URL never enters process creation command lines (`net.exe` argv).
pub fn windows_wnet_connect(remote_unc: &str) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::NetworkManagement::WNet::{
            WNetUseConnectionW, CONNECT_REDIRECT, CONNECT_TEMPORARY, NETRESOURCEW,
            RESOURCETYPE_DISK,
        };

        let mut remote_wide: Vec<u16> = OsStr::new(remote_unc)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let nr = NETRESOURCEW {
            dwType: RESOURCETYPE_DISK,
            lpRemoteName: remote_wide.as_mut_ptr(),
            ..Default::default()
        };
        let mut access_buf = vec![0u16; 260];
        let mut access_len = access_buf.len() as u32;
        let mut result_flags = 0u32;

        // SAFETY: Pointers to `nr`, `access_buf`, `access_len`, and `result_flags` are valid live memory.
        #[allow(unsafe_code)]
        let err = unsafe {
            WNetUseConnectionW(
                core::ptr::null_mut(),
                &nr,
                core::ptr::null(),
                core::ptr::null(),
                CONNECT_TEMPORARY | CONNECT_REDIRECT,
                access_buf.as_mut_ptr(),
                &mut access_len,
                &mut result_flags,
            )
        };
        if err != 0 {
            return Err(format!("Windows WebClient error code {err}"));
        }
        let nul_pos = access_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(access_buf.len());
        let assigned = String::from_utf16_lossy(&access_buf[..nul_pos]).trim().to_owned();
        if assigned.len() >= 2 && assigned.as_bytes()[1] == b':' {
            Ok(Some(assigned[..2].to_ascii_uppercase()))
        } else {
            Ok(None)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = remote_unc;
        Err("WNetUseConnectionW is Windows-only".into())
    }
}

/// Disconnect a mounted Windows drive letter or UNC target via `WNetCancelConnection2W`.
pub fn windows_wnet_disconnect(target: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::NetworkManagement::WNet::WNetCancelConnection2W;

        let wide: Vec<u16> = OsStr::new(target)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string.
        #[allow(unsafe_code)]
        let err = unsafe { WNetCancelConnection2W(wide.as_ptr(), 0, 1) };
        if err == 0 {
            Ok(())
        } else {
            Err(format!("WNetCancelConnection2W failed ({err})"))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Ok(())
    }
}

/// Copy `secret` onto the Windows clipboard with Cloud Clipboard & Clipboard History
/// exclusion formats set (`CanIncludeInClipboardHistory = 0`, `CanUploadToCloudClipboard = 0`,
/// `ExcludeClipboardContentFromMonitorProcessing = 1`). Returns `SHA-256(secret)`.
pub fn write_secret_clipboard(secret: &str) -> Result<[u8; 32], String> {
    let hash: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
    #[cfg(windows)]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

        #[allow(unsafe_code)]
        unsafe fn alloc_bytes(bytes: &[u8]) -> Result<HANDLE, String> {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if h.is_null() {
                return Err("GlobalAlloc failed".into());
            }
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                return Err("GlobalLock failed".into());
            }
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast(), bytes.len());
            GlobalUnlock(h);
            Ok(h)
        }

        let wide: Vec<u16> = OsStr::new(secret)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let byte_slice: Vec<u8> = wide.iter().flat_map(|w| w.to_le_bytes()).collect();

        // SAFETY: Standard Win32 clipboard sequence protected by `OpenClipboard`/`CloseClipboard`.
        #[allow(unsafe_code)]
        unsafe {
            if OpenClipboard(core::ptr::null_mut()) == 0 {
                return Err("OpenClipboard failed".into());
            }
            let _ = EmptyClipboard();
            let h_text = match alloc_bytes(&byte_slice) {
                Ok(h) => h,
                Err(e) => {
                    CloseClipboard();
                    return Err(e);
                }
            };
            if SetClipboardData(CF_UNICODETEXT as u32, h_text).is_null() {
                CloseClipboard();
                return Err("SetClipboardData(CF_UNICODETEXT) failed".into());
            }

            let hints: &[(&str, u32)] = &[
                ("CanIncludeInClipboardHistory", 0),
                ("CanUploadToCloudClipboard", 0),
                ("ExcludeClipboardContentFromMonitorProcessing", 1),
            ];
            for &(name, val) in hints {
                let wname: Vec<u16> = OsStr::new(name)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let fmt = RegisterClipboardFormatW(wname.as_ptr());
                if fmt != 0 {
                    if let Ok(h_hint) = alloc_bytes(&val.to_le_bytes()) {
                        let _ = SetClipboardData(fmt, h_hint);
                    }
                }
            }
            CloseClipboard();
        }
    }
    Ok(hash)
}

/// Clear the Windows clipboard ONLY if its current Unicode text hashes to `expected_sha256`.
pub fn clear_clipboard_if_matches_sha256(expected_sha256: &[u8; 32]) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
        };
        use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

        // SAFETY: Reads clipboard handle safely inside `OpenClipboard`/`CloseClipboard` and empties only on match.
        #[allow(unsafe_code)]
        unsafe {
            if OpenClipboard(core::ptr::null_mut()) == 0 {
                return;
            }
            let mut should_clear = false;
            let h = GetClipboardData(CF_UNICODETEXT as u32);
            if !h.is_null() {
                let byte_len = GlobalSize(h);
                if (2..=1024 * 1024).contains(&byte_len) {
                    let ptr = GlobalLock(h);
                    if !ptr.is_null() {
                        let raw = core::slice::from_raw_parts(ptr.cast::<u8>(), byte_len);
                        let u16s: Vec<u16> = raw
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|&c| u16::from_le_bytes(c))
                            .take_while(|&w| w != 0)
                            .collect();
                        let txt = String::from_utf16_lossy(&u16s);
                        let digest: [u8; 32] = Sha256::digest(txt.as_bytes()).into();
                        should_clear = &digest == expected_sha256;
                        GlobalUnlock(h);
                    }
                }
            }
            if should_clear {
                let _ = EmptyClipboard();
            }
            CloseClipboard();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = expected_sha256;
    }
}

/// Toggle `WDA_EXCLUDEFROMCAPTURE` across all top-level windows owned by this process.
pub fn set_process_windows_capture_excluded(excluded: bool) {
    #[cfg(windows)]
    {
        use windows_sys::core::BOOL;
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::System::Threading::GetCurrentProcessId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowThreadProcessId, SetWindowDisplayAffinity,
            WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
        };

        struct Ctx {
            pid: u32,
            affinity: u32,
        }

        #[allow(unsafe_code)]
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &*(lparam as *const Ctx);
            let mut win_pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut win_pid);
            if win_pid == ctx.pid {
                let _ = SetWindowDisplayAffinity(hwnd, ctx.affinity);
            }
            1
        }

        // SAFETY: `ctx` outlives `EnumWindows` synchronous callback execution.
        #[allow(unsafe_code)]
        unsafe {
            let ctx = Ctx {
                pid: GetCurrentProcessId(),
                affinity: if excluded { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE },
            };
            let _ = EnumWindows(Some(enum_cb), (&raw const ctx) as LPARAM);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = excluded;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn windows_hardening_helpers_work_cleanly() {
        harden_process_search_path();
        set_process_windows_capture_excluded(false);

        #[cfg(windows)]
        {
            let sys = windows_system_directory().expect("System32 must resolve");
            assert!(sys.is_dir());
        }

        let dir = TempDir::new().unwrap();
        let secret_file = dir.path().join("instance.json");
        std::fs::write(&secret_file, b"{}").unwrap();
        restrict_path_owner_only(dir.path()).unwrap();
        restrict_path_owner_only(&secret_file).unwrap();
    }
}
