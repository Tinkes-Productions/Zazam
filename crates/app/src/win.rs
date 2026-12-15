//! The few Windows calls the app makes itself.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, HBITMAP,
    ReleaseDC,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetIconInfo, HICON, ICONINFO, PrivateExtractIconsW,
};

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey,
    RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// A text value under HKEY_CURRENT_USER.
fn user_string(subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    reg_string(HKEY_CURRENT_USER, subkey, value)
}

/// A text value under HKEY_LOCAL_MACHINE, like `SOFTWARE\WOW6432Node\...`.
pub fn machine_string(subkey: &str, value: &str) -> Option<String> {
    let subkey = HSTRING::from(subkey);
    let value = HSTRING::from(value);
    reg_string(
        HKEY_LOCAL_MACHINE,
        PCWSTR(subkey.as_ptr()),
        PCWSTR(value.as_ptr()),
    )
}

/// The names of the keys directly under a HKEY_LOCAL_MACHINE key.
pub fn machine_subkeys(subkey: &str) -> Vec<String> {
    let path = HSTRING::from(subkey);
    let mut key = HKEY::default();
    // SAFETY: the path is a valid wide string and `key` receives the handle.
    let opened = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(path.as_ptr()),
            None,
            KEY_READ,
            &mut key,
        )
    };
    if opened.is_err() {
        return Vec::new();
    }
    let mut names = Vec::new();
    // Uninstall lists hold a few thousand keys at most.
    for index in 0..10_000u32 {
        let mut buffer = [0u16; 256];
        let mut len = buffer.len() as u32;
        // SAFETY: the buffer and its length in characters are valid for the call.
        let result = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(buffer.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if result.is_err() {
            break;
        }
        let len = (len as usize).min(buffer.len());
        names.push(String::from_utf16_lossy(&buffer[..len]));
    }
    // SAFETY: `key` was opened above and is closed once.
    let _ = unsafe { RegCloseKey(key) };
    names
}

fn reg_string(root: HKEY, subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: the buffer and its size in bytes are valid for the call.
    let result = unsafe {
        RegGetValueW(
            root,
            subkey,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result.is_err() {
        return None;
    }
    let chars = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..chars]);
    let text = text.trim_end_matches('\0');
    (!text.is_empty()).then(|| text.to_string())
}

/// The folder Steam is installed in, as Steam itself saved it.
/// Windows 11 (build 22000 or later; it still calls itself 10.0).
pub fn is_windows_11() -> bool {
    machine_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )
    .and_then(|build| build.trim().parse::<u32>().ok())
    .is_some_and(|build| build >= 22000)
}

pub fn steam_path() -> Option<PathBuf> {
    let text = user_string(w!("Software\\Valve\\Steam"), w!("SteamPath"))?;
    // Steam saves it with forward slashes, like c:/program files (x86)/steam.
    Some(PathBuf::from(text.replace('/', "\\")))
}

/// The user's Documents folder, wherever it is (OneDrive moves it).
pub fn documents_dir() -> Option<PathBuf> {
    user_string(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\User Shell Folders"),
        w!("Personal"),
    )
    .map(PathBuf::from)
}

/// Is the key with this virtual-key code held down right now?
pub fn key_down(virtual_key: u32) -> bool {
    let Ok(key) = i32::try_from(virtual_key) else {
        return false;
    };
    // SAFETY: plain Win32 call without pointers.
    let state = unsafe { GetAsyncKeyState(key) };
    // The high bit is set while the key is down.
    state < 0
}

/// The icon inside an exe, `size` pixels square, as the bytes of an `.ico`
/// file. Only reads the file; nothing in it runs.
pub fn exe_icon(exe: &Path, size: u32) -> Option<Vec<u8>> {
    let wide: Vec<u16> = exe.as_os_str().encode_wide().collect();
    let mut name = [0u16; 260];
    if wide.len() >= name.len() {
        return None;
    }
    name[..wide.len()].copy_from_slice(&wide);
    let side = i32::try_from(size).ok()?;
    let mut icons = [HICON::default()];
    // SAFETY: the name is NUL-terminated and the slice holds one handle.
    let found = unsafe { PrivateExtractIconsW(&name, 0, side, side, Some(&mut icons), None, 0) };
    if found == 0 || found == u32::MAX || icons[0].is_invalid() {
        return None;
    }
    let icon = icons[0];
    let pixels = icon_pixels(icon, size);
    // SAFETY: the icon came from PrivateExtractIconsW and is destroyed once.
    let _ = unsafe { DestroyIcon(icon) };
    Some(ico_file(size, &pixels?))
}

/// The icon's pixels as bottom-up BGRA rows, with real transparency.
fn icon_pixels(icon: HICON, size: u32) -> Option<Vec<u8>> {
    let mut info = ICONINFO::default();
    // SAFETY: `info` receives two bitmaps, deleted below.
    unsafe { GetIconInfo(icon, &mut info) }.ok()?;
    let color = bitmap_bits(info.hbmColor, size);
    let mask = bitmap_bits(info.hbmMask, size);
    // SAFETY: both bitmaps belong to this call.
    unsafe {
        let _ = DeleteObject(info.hbmColor.into());
        let _ = DeleteObject(info.hbmMask.into());
    }
    let mut pixels = color?;
    // Old icons have no alpha channel; their mask says what is transparent.
    if pixels.chunks(4).all(|p| p[3] == 0) {
        let mask = mask?;
        for (pixel, m) in pixels.chunks_mut(4).zip(mask.chunks(4)) {
            pixel[3] = if m[0] == 0 { 255 } else { 0 };
        }
    }
    Some(pixels)
}

fn bitmap_bits(bitmap: HBITMAP, size: u32) -> Option<Vec<u8>> {
    if bitmap.is_invalid() {
        return None;
    }
    let side = i32::try_from(size).ok()?;
    let mut header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            // Positive height: bottom-up rows, as an .ico file wants them.
            biHeight: side,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = vec![0u8; (size * size * 4) as usize];
    // SAFETY: the screen DC is released below; the buffer fits the rows asked for.
    let lines = unsafe {
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            size,
            Some(bits.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        lines
    };
    (lines == side).then_some(bits)
}

/// Wraps bottom-up BGRA pixels in a one-image `.ico` file.
fn ico_file(size: u32, pixels: &[u8]) -> Vec<u8> {
    let mask_row = size.div_ceil(32) * 4;
    let image_len = 40 + pixels.len() as u32 + mask_row * size;
    let side = if size >= 256 { 0 } else { size as u8 };
    let mut out = Vec::with_capacity(22 + image_len as usize);
    out.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    out.extend_from_slice(&[side, side, 0, 0, 1, 0, 32, 0]);
    out.extend_from_slice(&image_len.to_le_bytes());
    out.extend_from_slice(&22u32.to_le_bytes());
    // BITMAPINFOHEADER; the height counts the colour rows and the mask rows.
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(size * 2).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    out.extend_from_slice(pixels);
    // The alpha channel does the masking, so the AND mask stays empty.
    out.resize(out.len() + (mask_row * size) as usize, 0);
    out
}

/// Whether hotkeys beep (Settings).
pub static HOTKEY_SOUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// A short rising (on) or falling (off) beep, so the player hears that a
/// hotkey worked even in a fullscreen game. Plays on its own thread.
pub fn hotkey_beep(on: bool) {
    if !HOTKEY_SOUND.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let tones = if on { [660, 990] } else { [990, 660] };
    let _ = std::thread::Builder::new()
        .name("zazam-beep".into())
        .spawn(move || {
            for freq in tones {
                // SAFETY: Beep only takes two numbers.
                let _ = unsafe { windows::Win32::System::Diagnostics::Debug::Beep(freq, 60) };
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_an_icon_from_a_windows_exe() {
        let Some(windir) = std::env::var_os("WINDIR") else {
            return;
        };
        let ico = exe_icon(&PathBuf::from(windir).join("explorer.exe"), 32).unwrap();
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico.len(), 22 + 40 + 32 * 32 * 4 + 4 * 32);
    }
}
