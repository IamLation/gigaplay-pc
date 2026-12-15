//! WebView2Loader's functions, ours: the GNU target can only import its DLL at start, and updates bring only the exe.

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
};

use windows_sys::Win32::{
    Foundation::{E_INVALIDARG, E_POINTER, ERROR_FILE_NOT_FOUND, ERROR_PROC_NOT_FOUND},
    System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY, RRF_SUBKEY_WOW6464KEY},
};

/// Stable, Beta, Dev, Canary, Internal: the order Microsoft's loader tries them.
const CHANNELS: [&str; 5] = [
    "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
    "{2CD8A007-E189-409D-A2C8-9AF4EF3C72AA}",
    "{0D50BFEC-CD6A-4F9A-964C-C7416E3ACB10}",
    "{65C35B14-6C1D-4122-AC46-7148CC9D6497}",
    "{BE59E8FD-089A-411B-A3B0-051D9E417818}",
];
const CLIENT_STATE: &str = r"Software\Microsoft\EdgeUpdate\ClientState\";
const MINIMUM: [u32; 4] = [86, 0, 616, 0];
const CLIENT_DLL: &str = r"EBWebView\x64\EmbeddedBrowserWebView.dll";

pub const DOWNLOAD: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runtime {
    pub version: [u32; 4],
    pub folder: PathBuf,
}

impl Runtime {
    pub fn dll(&self) -> PathBuf {
        self.folder.join(CLIENT_DLL)
    }

    pub fn version_text(&self) -> String {
        self.version.map(|n| n.to_string()).join(".")
    }
}

fn version(text: &str) -> Option<[u32; 4]> {
    let parts: Vec<u32> = text.trim().split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// A channel and its `EBWebView` folder.
type Registered = (usize, String);

pub fn pick(registered: &[Registered], exists: impl Fn(&Path) -> bool) -> Option<Runtime> {
    (0..CHANNELS.len()).find_map(|channel| {
        registered
            .iter()
            .filter(|(c, _)| *c == channel)
            .filter_map(|(_, folder)| {
                let folder = PathBuf::from(folder.trim().trim_end_matches(['\\', '/']));
                let version = version(&folder.file_name()?.to_string_lossy())?;
                let runtime = Runtime { version, folder };
                (version >= MINIMUM && exists(&runtime.dll())).then_some(runtime)
            })
            .max_by_key(|runtime| runtime.version)
    })
}

fn registered() -> Vec<Registered> {
    let places = [(HKEY_CURRENT_USER, 0), (HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6432KEY), (HKEY_LOCAL_MACHINE, RRF_SUBKEY_WOW6464KEY)];
    let mut found = Vec::new();
    for (channel, guid) in CHANNELS.iter().enumerate() {
        let key = format!("{CLIENT_STATE}{guid}");
        for (hive, view) in places {
            if let Some(folder) = crate::win::reg_text_in_view(hive, &key, "EBWebView", view) {
                found.push((channel, folder));
            }
        }
    }
    found
}

pub fn find() -> Option<Runtime> {
    pick(&registered(), Path::is_file)
}

type Hresult = i32;
type CreateInternal = unsafe extern "system" fn(bool, i32, *const u16, *mut c_void, *mut c_void) -> Hresult;

const fn from_win32(code: u32) -> Hresult {
    ((code & 0xffff) | 0x8007_0000) as Hresult
}

const INSTALLED: i32 = 0;

unsafe extern "system" fn create_with_options(_browser_folder: *const u16, user_data: *const u16, options: *mut c_void, handler: *mut c_void) -> Hresult {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    if handler.is_null() {
        return E_POINTER;
    }
    let Some(runtime) = find() else {
        tracing::warn!("no WebView2 runtime on this PC");
        return from_win32(ERROR_FILE_NOT_FOUND);
    };
    let module = unsafe { LoadLibraryW(crate::win::wide(runtime.dll()).as_ptr()) };
    if module.is_null() {
        let err = std::io::Error::last_os_error();
        tracing::warn!("couldn't load WebView2 {}: {err}", runtime.version_text());
        return from_win32(err.raw_os_error().unwrap_or(ERROR_FILE_NOT_FOUND as i32) as u32);
    }
    let Some(create) = (unsafe { GetProcAddress(module, c"CreateWebViewEnvironmentWithOptionsInternal".as_ptr().cast()) }) else {
        tracing::warn!("WebView2 {} has no CreateWebViewEnvironmentWithOptionsInternal", runtime.version_text());
        return from_win32(ERROR_PROC_NOT_FOUND);
    };
    tracing::info!(version = %runtime.version_text(), "WebView2");
    let create: CreateInternal = unsafe { std::mem::transmute(create) };
    unsafe { create(true, INSTALLED, user_data, options, handler) }
}

unsafe extern "system" fn create(handler: *mut c_void) -> Hresult {
    unsafe { create_with_options(std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), handler) }
}

unsafe extern "system" fn available_version(_browser_folder: *const u16, out: *mut *mut u16) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(runtime) = find() else {
        unsafe { *out = std::ptr::null_mut() };
        return from_win32(ERROR_FILE_NOT_FOUND);
    };
    let text = crate::win::wide(runtime.version_text());
    let copy = unsafe { windows_sys::Win32::System::Com::CoTaskMemAlloc(text.len() * 2) } as *mut u16;
    if !copy.is_null() {
        unsafe { std::ptr::copy_nonoverlapping(text.as_ptr(), copy, text.len()) };
    }
    unsafe { *out = copy };
    0
}

unsafe extern "system" fn available_version_with_options(browser_folder: *const u16, _options: *mut c_void, out: *mut *mut u16) -> Hresult {
    unsafe { available_version(browser_folder, out) }
}

unsafe fn text_of(text: *const u16) -> String {
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) })
}

unsafe extern "system" fn compare_versions(a: *const u16, b: *const u16, result: *mut i32) -> Hresult {
    if result.is_null() {
        return E_POINTER;
    }
    if a.is_null() || b.is_null() {
        return E_INVALIDARG;
    }
    let (Some(a), Some(b)) = (version(&unsafe { text_of(a) }), version(&unsafe { text_of(b) })) else { return E_INVALIDARG };
    unsafe { *result = a.cmp(&b) as i32 };
    0
}

/// What the import library would have supplied.
mod exported {
    #![allow(non_upper_case_globals)]
    use std::ffi::c_void;

    use super::Hresult;

    #[unsafe(no_mangle)]
    pub static __imp_CreateCoreWebView2EnvironmentWithOptions: unsafe extern "system" fn(*const u16, *const u16, *mut c_void, *mut c_void) -> Hresult =
        super::create_with_options;
    #[unsafe(no_mangle)]
    pub static __imp_CreateCoreWebView2Environment: unsafe extern "system" fn(*mut c_void) -> Hresult = super::create;
    #[unsafe(no_mangle)]
    pub static __imp_GetAvailableCoreWebView2BrowserVersionString: unsafe extern "system" fn(*const u16, *mut *mut u16) -> Hresult = super::available_version;
    #[unsafe(no_mangle)]
    pub static __imp_GetAvailableCoreWebView2BrowserVersionStringWithOptions: unsafe extern "system" fn(*const u16, *mut c_void, *mut *mut u16) -> Hresult =
        super::available_version_with_options;
    #[unsafe(no_mangle)]
    pub static __imp_CompareBrowserVersions: unsafe extern "system" fn(*const u16, *const u16, *mut i32) -> Hresult = super::compare_versions;

    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn CreateCoreWebView2EnvironmentWithOptions(
        folder: *const u16,
        data: *const u16,
        options: *mut c_void,
        handler: *mut c_void,
    ) -> Hresult {
        unsafe { super::create_with_options(folder, data, options, handler) }
    }
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn CreateCoreWebView2Environment(handler: *mut c_void) -> Hresult {
        unsafe { super::create(handler) }
    }
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn GetAvailableCoreWebView2BrowserVersionString(folder: *const u16, out: *mut *mut u16) -> Hresult {
        unsafe { super::available_version(folder, out) }
    }
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn GetAvailableCoreWebView2BrowserVersionStringWithOptions(
        folder: *const u16,
        options: *mut c_void,
        out: *mut *mut u16,
    ) -> Hresult {
        unsafe { super::available_version_with_options(folder, options, out) }
    }
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn CompareBrowserVersions(a: *const u16, b: *const u16, result: *mut i32) -> Hresult {
        unsafe { super::compare_versions(a, b, result) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYSTEM: &str = r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application";

    fn all(_: &Path) -> bool {
        true
    }

    #[test]
    fn the_newest_stable_runtime_wins() {
        let found = [
            (0, format!(r"{SYSTEM}\120.0.2210.91")),
            (0, r"C:\Users\x\AppData\Local\Microsoft\EdgeWebView\Application\131.0.2903.112\".to_string()),
            (0, format!(r"{SYSTEM}\131.0.2903.99")),
            (3, format!(r"{SYSTEM}\140.0.1.0")),
        ];
        let runtime = pick(&found, all).unwrap();
        assert_eq!(runtime.version_text(), "131.0.2903.112");
        assert_eq!(
            runtime.dll(),
            PathBuf::from(r"C:\Users\x\AppData\Local\Microsoft\EdgeWebView\Application\131.0.2903.112\EBWebView\x64\EmbeddedBrowserWebView.dll")
        );
    }

    #[test]
    fn a_preview_channel_only_without_stable() {
        let found = [(2, format!(r"{SYSTEM}\133.0.1.0")), (1, format!(r"{SYSTEM}\132.0.1.0"))];
        assert_eq!(pick(&found, all).unwrap().version, [132, 0, 1, 0]);
    }

    #[test]
    fn only_a_runtime_whose_dll_is_there() {
        let found = [(0, format!(r"{SYSTEM}\131.0.2903.112")), (0, format!(r"{SYSTEM}\130.0.1.0"))];
        let only_130 = |dll: &Path| dll.to_string_lossy().contains("130.0.1.0");
        assert_eq!(pick(&found, only_130).unwrap().version, [130, 0, 1, 0]);
        assert_eq!(pick(&found, |_| false), None);
        assert_eq!(pick(&[], all), None);
    }

    #[test]
    fn odd_folders_and_old_runtimes_are_skipped() {
        for folder in [format!(r"{SYSTEM}\86.0.615.9"), format!(r"{SYSTEM}\latest"), format!(r"{SYSTEM}\131.0.2903"), String::new(), r"\".to_string()] {
            assert_eq!(pick(&[(0, folder.clone())], all), None, "{folder}");
        }
        assert_eq!(pick(&[(0, format!(r"{SYSTEM}\86.0.616.0"))], all).unwrap().version, MINIMUM);
    }

    #[test]
    fn versions_compare_as_numbers() {
        let wide = |s: &str| crate::win::wide(s);
        let mut result = 9;
        assert_eq!(unsafe { compare_versions(wide("131.0.2903.112").as_ptr(), wide("131.0.2903.99").as_ptr(), &mut result) }, 0);
        assert_eq!(result, 1);
        assert_eq!(unsafe { compare_versions(wide("1.2.3.4").as_ptr(), wide("1.2.3.4").as_ptr(), &mut result) }, 0);
        assert_eq!(result, 0);
        assert_eq!(unsafe { compare_versions(wide("x").as_ptr(), wide("1.2.3.4").as_ptr(), &mut result) }, E_INVALIDARG);
        assert_eq!(from_win32(ERROR_FILE_NOT_FOUND) as u32, 0x8007_0002);
    }
}
