//! Thin reusable Win32 layer: registry, SCM service start type, silent commands.
//!
//! No byte-string slicing anywhere (`clippy::string_slice = "deny"`); UTF-16 conversion goes
//! through `encode_utf16().chain(once(0))`. Handles are RAII-owned and closed in `Drop`.

use core::mem::size_of;
use core::ptr::{null, null_mut};

use std::io;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SUCCESS,
    GetLastError,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfigW, CloseServiceHandle, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfigW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG, SERVICE_NO_CHANGE,
    SERVICE_QUERY_CONFIG,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Serializable registry root (kept in `backup.json` and mocked in tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum RegRoot {
    Hklm,
    Hkcu,
}

impl RegRoot {
    fn as_hkey(self) -> HKEY {
        match self {
            Self::Hklm => HKEY_LOCAL_MACHINE,
            Self::Hkcu => HKEY_CURRENT_USER,
        }
    }
}

struct OwnedHkey(HKEY);

impl Drop for OwnedHkey {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct OwnedScHandle(SC_HANDLE);

impl Drop for OwnedScHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    let mut buf: Vec<u16> = s.encode_utf16().filter(|&u| u != 0).collect();
    buf.push(0);
    buf
}

fn open_key(root: RegRoot, subkey: &str, access: u32) -> io::Result<Option<OwnedHkey>> {
    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = null_mut();
    let status = unsafe { RegOpenKeyExW(root.as_hkey(), subkey_w.as_ptr(), 0, access, &mut hkey) };
    if status == ERROR_SUCCESS {
        Ok(Some(OwnedHkey(hkey)))
    } else if status == ERROR_FILE_NOT_FOUND {
        Ok(None)
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn create_key(root: RegRoot, subkey: &str, access: u32) -> io::Result<OwnedHkey> {
    let subkey_w = to_wide(subkey);
    let mut hkey: HKEY = null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            root.as_hkey(),
            subkey_w.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            access,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if status == ERROR_SUCCESS {
        Ok(OwnedHkey(hkey))
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// Reads a `REG_DWORD`; `Ok(None)` when the key or value is missing.
pub fn reg_get_dword(root: RegRoot, subkey: &str, name: &str) -> io::Result<Option<u32>> {
    let Some(key) = open_key(root, subkey, KEY_READ)? else {
        return Ok(None);
    };
    let name_w = to_wide(name);
    let mut val = 0u32;
    let mut val_type = 0u32;
    let mut size = size_of::<u32>() as u32;

    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut val_type,
            (&mut val as *mut u32).cast::<u8>(),
            &mut size,
        )
    };

    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if val_type != REG_DWORD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected registry value type (expected REG_DWORD)",
        ));
    }
    Ok(Some(val))
}

/// Writes a `REG_DWORD`, creating intermediate keys when missing.
pub fn reg_set_dword(root: RegRoot, subkey: &str, name: &str, value: u32) -> io::Result<()> {
    let key = create_key(root, subkey, KEY_SET_VALUE)?;
    let name_w = to_wide(name);
    let bytes = value.to_le_bytes();
    let status = unsafe {
        RegSetValueExW(
            key.0,
            name_w.as_ptr(),
            0,
            REG_DWORD,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// Reads a `REG_SZ` as UTF-8; `Ok(None)` when the key or value is missing.
pub fn reg_get_sz(root: RegRoot, subkey: &str, name: &str) -> io::Result<Option<String>> {
    let Some(key) = open_key(root, subkey, KEY_READ)? else {
        return Ok(None);
    };
    let name_w = to_wide(name);
    let mut val_type = 0u32;
    let mut bytes_len = 0u32;

    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut val_type,
            null_mut(),
            &mut bytes_len,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if bytes_len == 0 {
        return Ok(Some(String::new()));
    }

    let mut raw = vec![0u8; bytes_len as usize];
    let status = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null_mut(),
            &mut val_type,
            raw.as_mut_ptr(),
            &mut bytes_len,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }

    let data = raw.get(..bytes_len as usize).unwrap_or(&[]);
    let mut units = Vec::with_capacity(data.len() / 2);
    let mut i = 0;
    while i + 2 <= data.len() {
        units.push(u16::from_le_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    while units.last() == Some(&0) {
        units.pop();
    }
    Ok(Some(String::from_utf16_lossy(&units)))
}

/// Writes a `REG_SZ`, creating intermediate keys when missing.
pub fn reg_set_sz(root: RegRoot, subkey: &str, name: &str, value: &str) -> io::Result<()> {
    let key = create_key(root, subkey, KEY_SET_VALUE)?;
    let name_w = to_wide(name);
    let val_w = to_wide(value);
    let byte_len = (val_w.len() * size_of::<u16>()) as u32;

    let status = unsafe {
        RegSetValueExW(
            key.0,
            name_w.as_ptr(),
            0,
            REG_SZ,
            val_w.as_ptr().cast::<u8>(),
            byte_len,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// Deletes one value; deleting a missing value succeeds.
pub fn reg_delete_value(root: RegRoot, subkey: &str, name: &str) -> io::Result<()> {
    let Some(key) = open_key(root, subkey, KEY_SET_VALUE)? else {
        return Ok(());
    };
    let name_w = to_wide(name);
    let status = unsafe { RegDeleteValueW(key.0, name_w.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

/// Reads a service's `dwStartType` (2 = Auto, 3 = Manual, 4 = Disabled).
/// `Ok(None)` when the service does not exist (e.g. trimmed LTSC installs).
pub fn service_get_start(name: &str) -> io::Result<Option<u32>> {
    let scm_raw = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if scm_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let scm = OwnedScHandle(scm_raw);

    let name_w = to_wide(name);
    let svc_raw = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), SERVICE_QUERY_CONFIG) };
    if svc_raw.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(None);
        }
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    let svc = OwnedScHandle(svc_raw);

    let mut needed = 0u32;
    let first = unsafe { QueryServiceConfigW(svc.0, null_mut(), 0, &mut needed) };
    if first == 0 {
        let err = unsafe { GetLastError() };
        if err != ERROR_INSUFFICIENT_BUFFER {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
    }
    if (needed as usize) < size_of::<QUERY_SERVICE_CONFIGW>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short service config",
        ));
    }

    // u64-aligned allocation so the `QUERY_SERVICE_CONFIGW` pointer requirements hold.
    let words = (needed as usize).div_ceil(size_of::<u64>());
    let mut buf = vec![0u64; words];
    let ok = unsafe {
        QueryServiceConfigW(
            svc.0,
            buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
            (words * size_of::<u64>()) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    let cfg = unsafe { &*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
    Ok(Some(cfg.dwStartType))
}

/// Changes a service's start type (2 = Auto, 3 = Manual, 4 = Disabled).
/// A missing service is treated as success (trimmed LTSC installs).
pub fn service_set_start(name: &str, start_type: u32) -> io::Result<()> {
    let scm_raw = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if scm_raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let scm = OwnedScHandle(scm_raw);

    let name_w = to_wide(name);
    let svc_raw = unsafe { OpenServiceW(scm.0, name_w.as_ptr(), SERVICE_CHANGE_CONFIG) };
    if svc_raw.is_null() {
        let err = unsafe { GetLastError() };
        if err == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        return Err(io::Error::from_raw_os_error(err as i32));
    }
    let svc = OwnedScHandle(svc_raw);

    let ok = unsafe {
        ChangeServiceConfigW(
            svc.0,
            SERVICE_NO_CHANGE,
            start_type,
            SERVICE_NO_CHANGE,
            null(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Runs a system utility (`schtasks`, `sc`, ...) with no visible console window.
pub fn run_silent_cmd(program: &str, args: &[&str]) -> io::Result<(i32, String)> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;

    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    Ok((code, stdout))
}
