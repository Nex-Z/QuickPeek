use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::PathBuf,
    sync::Mutex,
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::ConvertSidToStringSidW, *},
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND},
        System::{Pipes::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, PWSTR, w},
};

static SELECTION: Mutex<Option<(isize, PathBuf)>> = Mutex::new(None);

pub(super) fn desktop_view(host: HWND) -> Option<HWND> {
    unsafe {
        let view = FindWindowExW(Some(host), None, w!("SHELLDLL_DefView"), None).ok()?;
        FindWindowExW(Some(view), None, w!("_cls_desk_"), None).ok()
    }
}

pub(super) fn selected_path(view: HWND) -> Option<PathBuf> {
    SELECTION
        .lock()
        .ok()?
        .as_ref()
        .filter(|(source, _)| *source == view.0 as isize)
        .map(|(_, path)| path.clone())
}

pub(super) unsafe extern "system" fn mouse(code: i32, message: WPARAM, event: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 && message.0 == WM_LBUTTONDOWN as usize {
            let click = &*(event.0 as *const MSLLHOOKSTRUCT);
            let host = GetAncestor(WindowFromPoint(click.pt), GA_ROOT);
            // A click can clear Coodesker's selection without giving us a new path.
            // Discard the old one before Coodesker processes the click.
            if super::is_desktop_window(host)
                && let Some(view) = desktop_view(host)
                && let Ok(mut selection) = SELECTION.lock()
                && selection
                    .as_ref()
                    .is_some_and(|(source, _)| *source == view.0 as isize)
            {
                *selection = None;
            }
        }
        CallNextHookEx(None, code, message, event)
    }
}

fn active_desktop_view() -> Option<HWND> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_invalid() {
            return None;
        }
        if let Some(view) = desktop_view(shell) {
            return Some(view);
        }
        let mut previous = None;
        while let Ok(host) = FindWindowExW(None, previous, w!("WorkerW"), None) {
            if super::is_desktop_window(host)
                && let Some(view) = desktop_view(host)
            {
                return Some(view);
            }
            previous = Some(host);
        }
        None
    }
}

fn pipe_name() -> Option<HSTRING> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let _token_owner = OwnedHandle::from_raw_handle(token.0);
        let mut len = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            token,
            TokenUser,
            Some(data.as_mut_ptr().cast()),
            len,
            &mut len,
        )
        .ok()?;
        let user = &*data.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid).ok()?;
        let text = sid.to_string();
        LocalFree(Some(HLOCAL(sid.0.cast())));
        Some(HSTRING::from(format!(
            r"\\.\pipe\QuickLook.App.Pipe.{}",
            text.ok()?
        )))
    }
}

enum SelectionUpdate {
    Selected(PathBuf),
    Cleared,
}

fn parse_selection(message: &str) -> Option<SelectionUpdate> {
    let message = message
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\n', '\r', '\0']);
    let message = message.strip_prefix("QuickLook.App.PipeMessages.")?;
    let (command, argument) = message.split_once('|').unwrap_or((message, ""));
    match command {
        "Switch" | "Toggle" | "Invoke" => {
            let argument = argument.split('|').next().unwrap_or_default();
            if argument.is_empty() {
                return Some(SelectionUpdate::Cleared);
            }
            let path = PathBuf::from(argument);
            (path.is_absolute() && !argument.contains('\0'))
                .then_some(SelectionUpdate::Selected(path))
        }
        "Close" | "Forget" => Some(SelectionUpdate::Cleared),
        _ => None,
    }
}

fn receive_selection(view: HWND, message: &str) {
    if let Some(update) = parse_selection(message)
        && let Ok(mut current) = SELECTION.lock()
    {
        *current = match update {
            SelectionUpdate::Selected(path) => Some((view.0 as isize, path)),
            SelectionUpdate::Cleared => None,
        };
    }
}

pub(super) fn start() {
    thread::spawn(|| unsafe {
        let Some(name) = pipe_name() else { return };
        while active_desktop_view().is_none() {
            thread::sleep(Duration::from_secs(2));
        }
        // Coodesker sends selection changes through QuickLook's local pipe.
        // Leave an existing server in control if QuickLook already owns it.
        const MAX_MESSAGE: u64 = 128 * 1024;
        let handle = CreateNamedPipeW(
            &name,
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            4096,
            0,
            None,
        );
        if handle.is_invalid() {
            return;
        }
        let mut pipe = File::from_raw_handle(handle.0);
        loop {
            if let Err(error) = ConnectNamedPipe(handle, None)
                && error.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                return;
            }
            if let Some(view) = active_desktop_view() {
                let mut owner = 0;
                let mut sender = 0;
                GetWindowThreadProcessId(view, Some(&mut owner));
                if GetNamedPipeClientProcessId(handle, &mut sender).is_ok() && owner == sender {
                    let mut message = String::new();
                    let mut reader = BufReader::new((&mut pipe).take(MAX_MESSAGE));
                    if reader
                        .read_line(&mut message)
                        .is_ok_and(|len| (len as u64) < MAX_MESSAGE)
                    {
                        receive_selection(view, &message);
                    }
                }
            }
            let _ = DisconnectNamedPipe(handle);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{SelectionUpdate, parse_selection};
    use std::path::Path;

    #[test]
    fn handles_coodesker_selection_messages() {
        let selected = "QuickLook.App.PipeMessages.Switch|C:\\样例 图片.png\r\n";
        assert!(
            matches!(parse_selection(selected), Some(SelectionUpdate::Selected(path))
            if path == Path::new(r"C:\样例 图片.png"))
        );
        assert!(matches!(
            parse_selection("QuickLook.App.PipeMessages.Close|"),
            Some(SelectionUpdate::Cleared)
        ));
        assert!(matches!(
            parse_selection("QuickLook.App.PipeMessages.Switch|"),
            Some(SelectionUpdate::Cleared)
        ));
        assert!(parse_selection("QuickLook.App.PipeMessages.Switch|relative.png").is_none());
        assert!(parse_selection("QuickLook.App.PipeMessages.Quit|").is_none());
    }
}
