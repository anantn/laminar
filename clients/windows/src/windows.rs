use super::placement::Rect;
use anyhow::{Context, Result};
use laminar_live::{Sample, viewer::Viewer};
use sdl3::video::Window;
use std::{
    fs,
    io::{BufWriter, Write},
    path::PathBuf,
};
use windows_sys::Win32::{
    Foundation::{HWND, LocalFree, POINT, RECT},
    Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromWindow},
    Security::Cryptography::*,
    UI::{Shell::{DefSubclassProc, SetWindowSubclass}, WindowsAndMessaging::*},
};

/// `--profile=NAME` keeps a second window's pairings and placement apart,
/// so two viewers (e.g. a Mac's desktop and Steam) can run side by side.
pub fn file(stem: &str, ext: &str) -> Result<PathBuf> {
    let profile = std::env::args().find_map(|s| s.strip_prefix("--profile=").map(str::to_owned));
    let name = match profile.filter(|p| p.chars().all(|c| c.is_ascii_alphanumeric())) {
        Some(p) if !p.is_empty() => format!("{stem}-{p}.{ext}"),
        _ => format!("{stem}.{ext}"),
    };
    Ok(directory()?.join(name))
}

/// Beside the exe. But the installer replaces its whole folder with each update, so an
/// installed copy keeps everything in a folder of its own (as Store.cs does).
pub fn directory() -> Result<PathBuf> {
    let beside = std::env::current_exe()?.parent().context("exe directory")?.to_owned();
    if !beside.join("Remove Laminar.exe").exists() {
        return Ok(beside);
    }
    let own = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?).join("Laminar").join("Viewer"); // English
    fs::create_dir_all(&own)?;
    Ok(own)
}

// User-scoped DPAPI. Never show a prompt or fall back to a plaintext file.
pub fn vault(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let input =
        CRYPT_INTEGER_BLOB { cbData: bytes.len().try_into()?, pbData: bytes.as_ptr().cast_mut() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    let null = std::ptr::null();
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(data)
    }
}

pub struct Flight {
    file: BufWriter<fs::File>,
    id: u64,
    width: u32,
    height: u32,
    flush: std::time::Instant,
}

impl Flight {
    pub fn new(id: u64, width: u32, height: u32) -> Result<Self> {
        let name = if id > 0 {
            format!("session-{id}.csv")
        } else {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
            format!("session-{t}.csv")
        };
        let mut file = BufWriter::new(fs::File::create_new(directory()?.join(name))?);
        writeln!(
            file,
            "scene,id,generation,capture,arrival,decoded,offset,rtt,bytes,exact,loss,submit,scanout,host_session,width,height,d3d11_frames,audio,wall_ms,audio_decoded,audio_concealed,audio_late,audio_underruns,audio_queued_ms,input_abs,input_rel,input_button,input_other,captured,host_cursor"
        )?;
        Ok(Self { file, id, width, height, flush: std::time::Instant::now() })
    }
    pub fn record(
        &mut self,
        s: &Sample,
        count: u64,
        audio: bool,
        stats: [u64; 4],
        queued_ms: f32,
        sent: [u64; 4],
        captured: bool,
        host_cursor: u8,
    ) -> Result<()> {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        writeln!(
            self.file,
            "{},{},{},{},{},{},{wall},{},{},{},{},{queued_ms:.1},{},{},{},{},{},{host_cursor}",
            Viewer::frame_row(s),
            self.id,
            self.width,
            self.height,
            count,
            u8::from(audio),
            stats[0],
            stats[1],
            stats[2],
            stats[3],
            sent[0],
            sent[1],
            sent[2],
            sent[3],
            u8::from(captured),
        )?;
        if self.flush.elapsed().as_secs() >= 1 {
            self.file.flush()?;
            self.flush = std::time::Instant::now();
        }
        Ok(())
    }
}

#[test]
fn user_vault_round_trip() -> Result<()> {
    let data = b"test desktop credential";
    let sealed = vault(data, true)?;
    assert_ne!(sealed, data);
    assert_eq!(vault(&sealed, false)?, data);
    assert!(vault(&sealed[..sealed.len() / 2], false).is_err());
    Ok(())
}

/// SDL forgets the keys on focus loss. A held Tab can come back as a fresh press.
pub fn switch_keys() -> (sdl3::keyboard::Mod, bool) {
    use sdl3::keyboard::Mod as M;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
    let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(key)) < 0 };
    let mut mods = M::NOMOD;
    for (key, bit) in [
        (VK_LMENU, M::LALTMOD), (VK_RMENU, M::RALTMOD),
        (VK_LWIN, M::LGUIMOD), (VK_RWIN, M::RGUIMOD),
    ] {
        mods.set(bit, down(key));
    }
    (mods, down(VK_TAB))
}

fn bounds(r: RECT) -> Rect {
    (r.left, r.top, (r.right - r.left) as u32, (r.bottom - r.top) as u32)
}

fn monitor(h: HMONITOR) -> Option<MONITORINFO> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    (unsafe { GetMonitorInfoW(h, &mut info) } != 0).then_some(info)
}

// SDL can still list a monitor Windows just removed. Check the actual
// handles and rectangles before writing, even on a close before DISPLAYCHANGE.
pub fn still_here(display: sdl3::video::Display, rect: Rect) -> bool {
    use sdl3::sys::{properties::SDL_GetPointerProperty, video::*};
    let h = unsafe {
        SDL_GetPointerProperty(SDL_GetDisplayProperties(display.to_ll()),
            SDL_PROP_DISPLAY_WINDOWS_HMONITOR_POINTER, std::ptr::null_mut())
    };
    monitor(h).is_some_and(|m| bounds(m.rcMonitor) == rect)
}

// SDL can keep reporting full screen after Windows shrank the borderless window.
pub fn geometry(window: &Window) -> Option<(Rect, Rect, bool)> {
    let hwnd = handle(window);
    let mut origin = POINT::default();
    let mut client = RECT::default();
    unsafe {
        let screen = monitor(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL))?;
        if GetClientRect(hwnd, &mut client) == 0 || ClientToScreen(hwnd, &mut origin) == 0 { return None; }
        let rect = (origin.x, origin.y, client.right as u32, client.bottom as u32);
        Some((bounds(screen.rcMonitor), rect, IsZoomed(hwnd) != 0))
    }
}

// One stream window per UI thread. A drag runs in a Windows modal loop,
// so the SDL moves can all arrive together after WM_EXITSIZEMOVE.
thread_local! {
    pub static DISPLAY_CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DRAGGING: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    pub static DRAGGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "system" fn placement(hwnd: HWND, msg: u32, w: usize, l: isize, _: usize, _: usize) -> isize {
    placement_event(msg);
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn placement_event(msg: u32) {
    match msg {
        WM_DISPLAYCHANGE => {
            DRAGGED.set(false);
            DISPLAY_CHANGED.set(true);
        }
        WM_ENTERSIZEMOVE => DRAGGING.set(Some(false)),
        WM_MOVE | WM_SIZE if DRAGGING.get().is_some() => DRAGGING.set(Some(true)),
        WM_EXITSIZEMOVE if DRAGGING.take() == Some(true) => DRAGGED.set(true),
        _ => {}
    }
}

#[test]
fn a_display_change_cancels_only_an_earlier_drag() {
    let drag = || [WM_ENTERSIZEMOVE, WM_MOVE, WM_EXITSIZEMOVE].map(placement_event);
    drag();
    placement_event(WM_DISPLAYCHANGE);
    assert!(!DRAGGED.take());
    drag();
    assert!(DRAGGED.take());
    assert!(DISPLAY_CHANGED.take());
}

/// UI v1: a dark caption bar in Abyss, so no grey band sits above our surfaces.
pub fn dark_caption(window: &Window) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let hwnd = handle(window);
    if hwnd.is_null() {
        return;
    }
    let dark: i32 = 1;
    let abyss: u32 = 0x0026_0E05; // COLORREF 0x00BBGGRR for #050E26
    let mist: u32 = 0x00F7_EEE6;
    unsafe {
        SetWindowSubclass(hwnd, Some(placement), 1, 0);
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR as u32, (&abyss as *const u32).cast(), 4);
        DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR as u32, (&mist as *const u32).cast(), 4);
    }
}

fn handle(window: &Window) -> HWND {
    unsafe {
        sdl3::sys::properties::SDL_GetPointerProperty(
            sdl3::sys::video::SDL_GetWindowProperties(window.raw()),
            sdl3::sys::video::SDL_PROP_WINDOW_WIN32_HWND_POINTER,
            std::ptr::null_mut(),
        )
    }
}

/// Native push buttons for Narrator. Transparent, click-through children of
/// the picture, with no default button or keyboard shortcut. Each prompt has
/// its own controls, so a pending invocation dies with the old picture.
pub struct PromptActions([HWND; 2]);

unsafe extern "system" fn action(button: HWND, msg: u32, w: usize, l: isize, _: usize, _: usize) -> isize {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as isize,
        // An accessibility invocation, never a physical press on the picture.
        BM_CLICK => {
            unsafe { SetWindowLongPtrW(button, GWLP_USERDATA, 1) };
            0
        }
        _ => unsafe { DefSubclassProc(button, msg, w, l) },
    }
}

impl PromptActions {
    pub fn new(window: &Window) -> Self {
        let parent = handle(window);
        Self([tr!("Yes"), tr!("No")].map(|name| {
            let title: Vec<_> = name.encode_utf16().chain([0]).collect();
            unsafe {
                let button = CreateWindowExW(
                    WS_EX_TRANSPARENT, windows_sys::w!("BUTTON"), title.as_ptr(), WS_CHILD | BS_OWNERDRAW as u32,
                    0, 0, 1, 1, parent, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(),
                );
                if !button.is_null() && SetWindowSubclass(button, Some(action), 1, 0) != 0 {
                    ShowWindow(button, SW_SHOWNOACTIVATE);
                }
                button
            }
        }))
    }
    pub fn take(&self) -> Option<bool> {
        self.0.iter().position(|&b| !b.is_null() && unsafe { SetWindowLongPtrW(b, GWLP_USERDATA, 0) != 0 }).map(|i| i == 0)
    }
}
impl Drop for PromptActions {
    fn drop(&mut self) {
        for b in self.0 {
            if !b.is_null() {
                unsafe { DestroyWindow(b) };
            }
        }
    }
}
