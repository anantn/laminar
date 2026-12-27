use anyhow::{Context, Result, ensure};
use laminar_live::{Sample, viewer::Viewer};
use sdl3::video::{FullscreenType, Window, WindowPos};
use std::{
    fs,
    io::{BufWriter, Write},
    path::PathBuf,
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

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

#[derive(serde::Serialize, serde::Deserialize, Default, Clone, PartialEq)]
pub struct Placement {
    window: Option<(i32, i32, u32, u32)>,
    monitor: (i32, i32),
    fullscreen: bool,
    /// Ctrl as Command on Mac hosts, once the person chose (`input::mac_keys`).
    /// The old `swap` was saved false without anyone choosing, so it's ignored.
    #[serde(default)]
    pub mac_keys: Option<bool>,
}

impl Placement {
    pub fn restore(window: &mut Window) -> Result<Self> {
        let mut saved: Self = fs::read(file("window", "json")?)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let mut displays = window
            .subsystem()
            .displays()?
            .iter()
            .filter_map(|d| d.get_bounds().ok())
            .collect::<Vec<_>>();
        displays.sort_by_key(|r| (r.x(), r.y()));
        let requested =
            std::env::args().find_map(|s| s.strip_prefix("--monitor=")?.parse::<usize>().ok());
        let selected = if let Some(i) = requested {
            Some(displays.get(i.saturating_sub(1)).context("unknown monitor")?)
        } else {
            displays.iter().find(|r| (r.x(), r.y()) == saved.monitor)
        };
        let (x, y, w, h) = saved.window.unwrap_or((0, 0, 1280, 720));
        let mut pos = None;
        if let Some(rect) = selected {
            let (w, h) =
                (w.clamp(540, rect.width().max(540)), h.clamp(300, rect.height().max(300)));
            window.set_size(w, h)?;
            pos = Some(
                if requested.is_none() && saved.window.is_some() && rect.contains_point((x, y)) {
                    (x, y)
                } else {
                    (
                        rect.x() + (rect.width().saturating_sub(w) / 2) as i32,
                        rect.y() + (rect.height().saturating_sub(h) / 2) as i32,
                    )
                },
            );
        }
        if let Some((x, y)) = pos {
            window.set_position(WindowPos::Positioned(x), WindowPos::Positioned(y));
        }
        let old_keys = saved.mac_keys;
        if std::env::args().any(|s| s == "--ctrl-cmd") {
            saved.mac_keys = Some(true);
        }
        if std::env::args().any(|s| s == "--win-cmd") {
            saved.mac_keys = Some(false);
        }
        if saved.mac_keys != old_keys {
            saved.save_keys()?;
        }
        let full = (saved.fullscreen || std::env::args().any(|s| s == "--fullscreen"))
            && !std::env::args().any(|s| s == "--windowed");
        window.sync();
        window.set_fullscreen(full)?;
        window.sync();
        Ok(saved)
    }

    pub fn save_keys(&self) -> Result<()> {
        super::storage::change(&file("window", "json")?, |p: &mut Self| p.mac_keys = self.mac_keys)?;
        Ok(())
    }

    pub fn remember(&mut self, window: &Window) -> Result<()> {
        if window.is_minimized() {
            return Ok(());
        }
        let before = self.clone();
        self.fullscreen = window.fullscreen_state() != FullscreenType::Off;
        let rect = window.get_display()?.get_bounds()?;
        self.monitor = (rect.x(), rect.y());
        if !self.fullscreen && !window.is_maximized() {
            let (x, y) = window.position();
            let (w, h) = window.size();
            self.window = Some((x, y, w, h));
        }
        if *self != before {
            super::storage::change(&file("window", "json")?, |p: &mut Self| {
                if self.window != before.window { p.window = self.window; }
                if self.monitor != before.monitor { p.monitor = self.monitor; }
                if self.fullscreen != before.fullscreen { p.fullscreen = self.fullscreen; }
            })?;
        }
        Ok(())
    }
}

pub fn display(window: &Window) -> Result<[u32; 3]> {
    let (w, h) = window.size_in_pixels();
    ensure!(
        w.min(h) >= 120 && w.max(h) <= 3840 && w * h <= 3840 * 2160,
        "Resize to at most 3840 x 2160 pixels"
    );
    let scale = if window.display_scale() >= 1.5 && (w | h) & 1 == 0 { 2 } else { 1 };
    Ok([w, h, scale])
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

/// UI v1: a dark caption bar in Abyss, so no grey band sits above our surfaces.
pub fn dark_caption(window: &Window) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let hwnd = unsafe {
        sdl3::sys::properties::SDL_GetPointerProperty(
            sdl3::sys::video::SDL_GetWindowProperties(window.raw()),
            sdl3::sys::video::SDL_PROP_WINDOW_WIN32_HWND_POINTER,
            std::ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        return;
    }
    let dark: i32 = 1;
    let abyss: u32 = 0x0026_0E05; // COLORREF 0x00BBGGRR for #050E26
    let mist: u32 = 0x00F7_EEE6;
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const i32).cast(), 4);
        DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR as u32, (&abyss as *const u32).cast(), 4);
        DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR as u32, (&mist as *const u32).cast(), 4);
    }
}
