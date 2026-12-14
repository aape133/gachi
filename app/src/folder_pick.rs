//! Windows' own folder picker: the settings' "Change…" for the recordings' folder.

use std::path::{Path, PathBuf};

/// Shows the picker over the window `owner` (its handle), opened at `start`, with `title`:
/// the folder picked, or `None` when it was cancelled. Blocks until it is closed: run it
/// off the async runtime.
#[cfg(windows)]
pub fn pick(
    owner: Option<isize>,
    start: Option<&Path>,
    title: &str,
) -> Result<Option<PathBuf>, String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
        FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };

    // SAFETY: COM is started on this thread for the picker and ended after it; every
    // pointer handed over lives through the call it is handed to.
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let picked = (|| -> windows::core::Result<Option<PathBuf>> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let options = dialog.GetOptions()?;
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            if let Some(start) = start.filter(|p| p.is_dir()) {
                if let Ok(item) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start), None)
                {
                    let _ = dialog.SetFolder(&item);
                }
            }
            if let Err(e) = dialog.Show(owner.map(|h| HWND(h as *mut _))) {
                if e.code() == ERROR_CANCELLED.to_hresult() {
                    return Ok(None);
                }
                return Err(e);
            }
            let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string();
            CoTaskMemFree(Some(name.0 as *const _));
            Ok(path.ok().map(PathBuf::from))
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        picked.map_err(|e| e.message())
    }
}

#[cfg(not(windows))]
pub fn pick(_: Option<isize>, _: Option<&Path>, _: &str) -> Result<Option<PathBuf>, String> {
    Err("no folder picker on this system yet".into())
}
