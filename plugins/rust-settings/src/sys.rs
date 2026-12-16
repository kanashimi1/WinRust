//! The few helpers this program still needs around Win32. Registry reads/writes go through
//! `common::winapi` (documented Win32 calls only — no reg.exe, no shell, no strings run as commands);
//! the one thing winapi has no wrapper for is enumerating subkeys, so that stays here as a thin
//! `RegEnumKeyExW` loop.
use windows_sys::Win32::{Foundation::*, System::Registry::*, UI::WindowsAndMessaging::*};
use winrust_common::winapi::{self as wapi, RegRoot};

/// The raw HKEY of a root (only for the enumeration helper; everything else goes through winapi).
pub fn root(r: RegRoot) -> HKEY {
    match r {
        RegRoot::Hklm => HKEY_LOCAL_MACHINE,
        RegRoot::Hkcu => HKEY_CURRENT_USER,
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The names of the subkeys of `root\key` (no wrapper for enumeration exists in common::winapi).
pub fn subkeys(root: HKEY, key: &str) -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let mut h: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(root, wide(key).as_ptr(), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
            return out;
        }
        for i in 0.. {
            let mut buf = [0u16; 256];
            let mut n = buf.len() as u32;
            if RegEnumKeyExW(
                h,
                i,
                buf.as_mut_ptr(),
                &mut n,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) != ERROR_SUCCESS
            {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..n as usize]));
        }
        RegCloseKey(h);
    }
    out
}

/// Tells running programs the theme changed. In a thread: a hung window can hold the broadcast for seconds.
pub fn announce_theme() {
    std::thread::spawn(|| {
        let what = wide("ImmersiveColorSet");
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                what.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                std::ptr::null_mut(),
            )
        };
    });
}

/// The current wallpaper's file name ("" when none or a solid colour).
pub fn wallpaper_name() -> String {
    let p = wapi::reg_get_sz(RegRoot::Hkcu, r"Control Panel\Desktop", "WallPaper")
        .ok()
        .flatten()
        .unwrap_or_default();
    p.rsplit('\\').next().unwrap_or_default().to_string()
}

/// Lets the user pick a picture and sets it as the wallpaper. Err(()) when cancelled or refused.
pub fn pick_wallpaper(owner: HWND) -> Result<(), ()> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut file = [0u16; 1024];
    let filter: Vec<u16> = "Images\0*.jpg;*.jpeg;*.png;*.bmp;*.gif;*.tif;*.tiff;*.webp\0\0"
        .encode_utf16()
        .collect();
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if unsafe { GetOpenFileNameW(&mut ofn) } == 0 {
        return Err(());
    }
    // SPI_SETDESKWALLPAPER writes the registry value and tells the desktop (rust-explorer follows it like explorer)
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_SETDESKWALLPAPER,
            0,
            file.as_mut_ptr() as _,
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        )
    };
    if ok != 0 { Ok(()) } else { Err(()) }
}
