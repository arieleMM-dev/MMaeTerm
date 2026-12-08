//! Safe entry points for the small amount of Win32 integration the window needs.
#![allow(unsafe_code)]

use minifb::Window;
use mmaeterm_core::shell::Shell;
use std::cell::Cell;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::{io, ptr};
use winapi::Interface;
use winapi::shared::minwindef::{LPARAM, LRESULT, UINT, WPARAM};
use winapi::shared::windef::{HWND, POINT};
use winapi::shared::winerror::{ERROR_CANCELLED, HRESULT_FROM_WIN32};
use winapi::shared::wtypesbase::CLSCTX_INPROC_SERVER;
use winapi::um::combaseapi::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use winapi::um::commctrl::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use winapi::um::dwmapi::DwmSetWindowAttribute;
use winapi::um::libloaderapi::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use winapi::um::objbase::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use winapi::um::shobjidl::{
    FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
    IFileOpenDialog,
};
use winapi::um::shobjidl_core::{
    CLSID_FileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use winapi::um::unknwnbase::IUnknown;
use winapi::um::winuser::{
    AppendMenuW, ClientToScreen, CreatePopupMenu, DestroyMenu, IDYES, MB_DEFBUTTON2, MB_ICONERROR,
    MB_ICONQUESTION, MB_OK, MB_YESNO, MF_GRAYED, MF_STRING, MessageBoxW, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TrackPopupMenu, WM_CLOSE,
};

pub struct Fullscreen {
    style: i32,
    placement: winapi::um::winuser::WINDOWPLACEMENT,
    pub normal_size: (usize, usize),
}

impl Fullscreen {
    pub fn enter(window: &Window) -> io::Result<Self> {
        use winapi::um::winuser::*;
        let hwnd = window.get_window_handle().cast();
        // SAFETY: All pointers are to live Win32 structures owned by this UI thread.
        unsafe {
            let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
            placement.length = size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(hwnd, &mut placement) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut screen: MONITORINFO = std::mem::zeroed();
            screen.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                &mut screen,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let style = GetWindowLongW(hwnd, GWL_STYLE);
            let full = Self {
                style,
                placement,
                normal_size: window.get_size(),
            };
            let rect = screen.rcMonitor;
            set_style(hwnd, style & !((WS_OVERLAPPEDWINDOW | WS_MAXIMIZE) as i32))?;
            if SetWindowPos(
                hwnd,
                ptr::null_mut(),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
            ) == 0
            {
                let error = io::Error::last_os_error();
                let _ = full.restore(window);
                return Err(error);
            }
            Ok(full)
        }
    }

    pub fn restore(&self, window: &Window) -> io::Result<()> {
        use winapi::um::winuser::*;
        let hwnd = window.get_window_handle().cast();
        set_style(hwnd, self.style)?;
        // SAFETY: The placement was read from this window before entering fullscreen.
        unsafe {
            if SetWindowPlacement(hwnd, &self.placement) == 0
                || SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
                ) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

fn set_style(hwnd: HWND, style: i32) -> io::Result<()> {
    use winapi::um::errhandlingapi::{GetLastError, SetLastError};
    use winapi::um::winuser::{GWL_STYLE, SetWindowLongW};
    // SAFETY: The caller supplies the live top-level window on the UI thread.
    unsafe {
        SetLastError(0);
        if SetWindowLongW(hwnd, GWL_STYLE, style) == 0 && GetLastError() != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub struct CloseRequest {
    hwnd: HWND,
    requested: Box<Cell<bool>>,
}

impl CloseRequest {
    pub fn attach(window: &Window) -> io::Result<Self> {
        let hwnd = window.get_window_handle().cast();
        let requested = Box::new(Cell::new(false));
        // SAFETY: The window and subclass are owned by this UI thread. The boxed
        // flag stays at a stable address until the subclass is removed in Drop.
        if unsafe {
            SetWindowSubclass(
                hwnd,
                Some(on_close),
                1,
                ptr::from_ref(requested.as_ref()) as usize,
            )
        } == 0
        {
            return Err(io::Error::other(
                "No se pudo habilitar la confirmación de cierre.",
            ));
        }
        Ok(Self { hwnd, requested })
    }

    pub fn take(&self) -> bool {
        self.requested.replace(false)
    }
}

impl Drop for CloseRequest {
    fn drop(&mut self) {
        // SAFETY: This is the subclass installed by attach on this thread.
        unsafe {
            RemoveWindowSubclass(self.hwnd, Some(on_close), 1);
        }
    }
}

unsafe extern "system" fn on_close(
    hwnd: HWND,
    message: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    if message == WM_CLOSE {
        // SAFETY: attach registers a live Cell<bool>, removed before it is freed.
        unsafe {
            (*(data as *const Cell<bool>)).set(true);
        }
        0
    } else {
        // SAFETY: Forward the unmodified window message to the next handler.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: Paired with a successful initialization on this UI thread.
        unsafe {
            CoUninitialize();
        }
    }
}

struct ComPtr<T>(*mut T);

impl<T> Drop for ComPtr<T> {
    fn drop(&mut self) {
        // SAFETY: These interfaces inherit IUnknown and each successful call returns one reference.
        unsafe {
            (*self.0.cast::<IUnknown>()).Release();
        }
    }
}

pub fn choose_folder(window: &Window, initial: &Path) -> io::Result<Option<PathBuf>> {
    fn check(code: i32) -> io::Result<()> {
        if code >= 0 {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "El selector de carpetas devolvió 0x{:08x}.",
                code as u32
            )))
        }
    }
    // SAFETY: All interfaces used below are retrieved and released on this thread.
    unsafe {
        check(CoInitializeEx(
            ptr::null_mut(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        ))?;
        let _apartment = ComApartment;
        let mut dialog = ptr::null_mut();
        check(CoCreateInstance(
            &CLSID_FileOpenDialog,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IFileOpenDialog::uuidof(),
            &mut dialog,
        ))?;
        let dialog = ComPtr(dialog.cast::<IFileOpenDialog>());
        let mut options = 0;
        check((*dialog.0).GetOptions(&mut options))?;
        check((*dialog.0).SetOptions(
            options
                | FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR
                | FOS_DONTADDTORECENT,
        ))?;
        check((*dialog.0).SetTitle(wide("Abrir carpeta en MMaeTerm").as_ptr()))?;
        let current = initial
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let mut item = ptr::null_mut();
        if SHCreateItemFromParsingName(
            current.as_ptr(),
            ptr::null_mut(),
            &IShellItem::uuidof(),
            &mut item,
        ) >= 0
        {
            let item = ComPtr(item.cast::<IShellItem>());
            (*dialog.0).SetFolder(item.0);
        }
        let shown = (*dialog.0).Show(window.get_window_handle().cast());
        if shown == HRESULT_FROM_WIN32(ERROR_CANCELLED) {
            return Ok(None);
        }
        check(shown)?;
        let mut item: *mut IShellItem = ptr::null_mut();
        check((*dialog.0).GetResult(&mut item))?;
        let item = ComPtr(item);
        let mut path = ptr::null_mut();
        check((*item.0).GetDisplayName(SIGDN_FILESYSPATH, &mut path))?;
        let length = (0..).find(|&index| *path.add(index) == 0).unwrap();
        let directory = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(
            path, length,
        )));
        CoTaskMemFree(path.cast());
        Ok(Some(directory))
    }
}

pub fn restrict_dll_search() -> io::Result<()> {
    // SAFETY: This process owns its loader configuration and passes a documented flag.
    if unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn dark_caption(window: &Window, dark: bool) {
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let enabled = i32::from(dark);
    // SAFETY: minifb returns this live window's HWND. DWM reads a BOOL during the call.
    unsafe {
        DwmSetWindowAttribute(
            window.get_window_handle().cast(),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            ptr::from_ref(&enabled).cast(),
            size_of::<i32>() as u32,
        );
    }
}

pub fn error_dialog(message: &str) {
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: Both temporary buffers are NUL terminated and live through the call.
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(message).as_ptr(),
            wide("MMaeTerm").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn choose_shell(window: &Window, x: i32, y: i32) -> Option<Shell> {
    const SHELLS: [Shell; 4] = [Shell::Cmd, Shell::PowerShell, Shell::Pwsh, Shell::Wsl];
    // SAFETY: The live HWND owns the menu while it is tracked. AppendMenuW
    // copies each NUL-terminated label before the temporary buffer is freed.
    unsafe {
        let owner = window.get_window_handle().cast();
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        for (index, &shell) in SHELLS.iter().enumerate() {
            let mut flags = MF_STRING;
            if shell.executable().is_err() {
                flags |= MF_GRAYED;
            }
            let label = wide(crate::tabs::shell_label(shell));
            AppendMenuW(menu, flags, index + 1, label.as_ptr());
        }
        let mut anchor = POINT { x, y };
        let selection = if ClientToScreen(owner, &mut anchor) != 0 {
            TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                anchor.x,
                anchor.y,
                0,
                owner,
                ptr::null(),
            )
        } else {
            0
        };
        DestroyMenu(menu);
        SHELLS
            .get(selection.saturating_sub(1) as usize)
            .copied()
            .filter(|_| selection > 0)
    }
}

pub fn confirm_tab_close(window: &Window, title: &str) -> bool {
    let text = wide(&format!("Se cerrará la sesión «{title}». ¿Continuar?"));
    let caption = wide("Cerrar pestaña");
    // SAFETY: The HWND and both NUL-terminated buffers remain valid.
    let answer = unsafe {
        MessageBoxW(
            window.get_window_handle().cast(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        )
    };
    answer == IDYES
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

use std::mem::size_of_val;
use winapi::um::winbase::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalFree, GlobalLock, GlobalSize, GlobalUnlock,
};
use winapi::um::winuser::{
    CF_UNICODETEXT, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    SetClipboardData,
};

struct Clipboard;

impl Clipboard {
    fn open(window: &Window) -> io::Result<Self> {
        // SAFETY: minifb owns a live HWND for the duration of this call.
        if unsafe { OpenClipboard(window.get_window_handle().cast()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: This guard is constructed only after opening the clipboard.
        unsafe { CloseClipboard() };
    }
}

pub fn clipboard_text(window: &Window) -> io::Result<Option<String>> {
    let _clipboard = Clipboard::open(window)?;
    // SAFETY: We borrow a clipboard-owned Unicode allocation only while the
    // clipboard is open. GlobalSize bounds all reads, and the handle is unlocked.
    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            return Ok(None);
        }
        let capacity = GlobalSize(handle) / size_of::<u16>();
        let cap = capacity.min(crate::panes::INPUT_LIMIT + 1);
        let data = GlobalLock(handle).cast::<u16>();
        if data.is_null() {
            return Err(io::Error::last_os_error());
        }
        let units = std::slice::from_raw_parts(data, cap);
        let answer = units
            .iter()
            .position(|&unit| unit == 0)
            .ok_or_else(|| {
                io::Error::other("El texto del portapapeles es demasiado largo o no es válido.")
            })
            .map(|end| String::from_utf16_lossy(&units[..end]));
        GlobalUnlock(handle);
        answer.map(Some)
    }
}

pub fn set_clipboard_text(window: &Window, text: &str) -> io::Result<()> {
    let _clipboard = Clipboard::open(window)?;
    let text = wide(text);
    // SAFETY: A moveable allocation of the exact size is locked for writing.
    // On success SetClipboardData owns the handle; on failure we free it.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, size_of_val(text.as_slice()));
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let data = GlobalLock(handle).cast::<u16>();
        if data.is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(handle);
            return Err(error);
        }
        ptr::copy_nonoverlapping(text.as_ptr(), data, text.len());
        GlobalUnlock(handle);
        if EmptyClipboard() == 0 || SetClipboardData(CF_UNICODETEXT, handle).is_null() {
            let error = io::Error::last_os_error();
            GlobalFree(handle);
            return Err(error);
        }
    }
    Ok(())
}

pub fn confirm_multiline_paste(window: &Window) -> bool {
    confirm_action(
        window,
        "Pegar varias líneas",
        "El texto tiene saltos de línea y el shell podría ejecutar varios comandos. ¿Pegar en el panel activo?",
    )
}

pub fn confirm_pane_close(window: &Window) -> bool {
    confirm_action(
        window,
        "Cerrar panel",
        "Se cerrará la sesión del panel activo. ¿Continuar?",
    )
}

pub(crate) fn confirm_action(window: &Window, caption: &str, message: &str) -> bool {
    let caption = wide(caption);
    let message = wide(message);
    // SAFETY: The live HWND and both NUL-terminated buffers remain valid.
    let result = unsafe {
        MessageBoxW(
            window.get_window_handle().cast(),
            message.as_ptr(),
            caption.as_ptr(),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        )
    };
    result == IDYES
}

pub(crate) fn open_url(window: &Window, url: &str) -> io::Result<()> {
    let verb = wide("open");
    let url = wide(url);
    // SAFETY: The window handle and both terminated UTF-16 strings remain valid during the call.
    let result = unsafe {
        winapi::um::shellapi::ShellExecuteW(
            window.get_window_handle().cast(),
            verb.as_ptr(),
            url.as_ptr(),
            ptr::null(),
            ptr::null(),
            1,
        )
    };
    if result as isize <= 32 {
        Err(io::Error::other("Windows no pudo abrir el navegador."))
    } else {
        Ok(())
    }
}

pub(crate) fn choose_color(window: &Window, initial: u32) -> io::Result<Option<u32>> {
    use winapi::um::commdlg::{
        CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW, CommDlgExtendedError,
    };
    let bgr = |rgb: u32| ((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff);
    let mut slots = [bgr(initial); 16];
    let mut request = CHOOSECOLORW {
        lStructSize: size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: window.get_window_handle().cast(),
        hInstance: ptr::null_mut(),
        rgbResult: bgr(initial),
        lpCustColors: slots.as_mut_ptr(),
        Flags: CC_FULLOPEN | CC_RGBINIT,
        lCustData: 0,
        lpfnHook: None,
        lpTemplateName: ptr::null(),
    };
    // SAFETY: The dialog is synchronous and borrows the live HWND and all 16 slots.
    if unsafe { ChooseColorW(&mut request) } != 0 {
        return Ok(Some(bgr(request.rgbResult)));
    }
    let code = unsafe { CommDlgExtendedError() };
    if code == 0 {
        Ok(None)
    } else {
        Err(io::Error::other(format!(
            "El selector de color devolvió {code}."
        )))
    }
}
