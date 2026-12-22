//! The regular Windows dialog for choosing a folder or a file.
use crate::rda::Res;
use rfd::FileDialog;
use std::{
    num::NonZeroIsize,
    path::{Path, PathBuf},
    sync::Mutex,
};
use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use wry::raw_window_handle::{DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};

static OPEN: Mutex<()> = Mutex::new(());

/// The window that was just clicked: the dialog is then placed in front of it.
struct Front(NonZeroIsize);

impl HasWindowHandle for Front {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: Windows validates the window itself; if it has been closed, the dialog does not open
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0))) })
    }
}

impl HasDisplayHandle for Front {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// Choose a folder or, with pattern (description, extension), a file. None if cancelled.
pub fn choose(title: &str, start: &Path, pattern: Option<(&str, &str)>) -> Res<Option<PathBuf>> {
    let _open = OPEN.try_lock().map_err(|_| "Das Auswahlfenster ist schon offen.")?;
    let mut d = FileDialog::new().set_title(title);
    if start.is_dir() {
        d = d.set_directory(start);
    }
    // SAFETY: plain query
    if let Some(front) = NonZeroIsize::new(unsafe { GetForegroundWindow() } as isize) {
        d = d.set_parent(&Front(front));
    }
    Ok(match pattern {
        Some((name, ending)) => d.add_filter(name, &[ending]).pick_file(),
        None => d.pick_folder(),
    })
}
