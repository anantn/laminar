//! What is on the protected desktop: which screen, and its picture.
use laminar_keeper::{
    parts::{changed, pack},
    win::{self, Handle},
};
use laminar_locked::{
    say::{AREA, Kind, SIDE},
    stage::Rect,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, HWND, LPARAM, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
            },
            Dxgi::{
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
            },
            Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow},
        },
        System::{
            StationsAndDesktops::{
                CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, EnumDesktopWindows, GetUserObjectInformationW, HDESK,
                OpenInputDesktop, UOI_NAME,
            },
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
        },
        UI::WindowsAndMessaging::{GetWindowRect, GetWindowThreadProcessId, IsWindowVisible},
    },
    core::{BOOL, Interface, PWSTR, Result},
};

/// Is the desktop that takes input now Winlogon's?
pub fn protected() -> bool {
    // Safety: a buffer of the size that is given, and the handle is closed.
    unsafe {
        let Ok(desk) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else { return false };
        let (mut name, mut n) = ([0u16; 64], 0);
        let known = GetUserObjectInformationW(HANDLE(desk.0), UOI_NAME, Some(name.as_mut_ptr().cast()), 128, Some(&mut n));
        let _ = CloseDesktop(desk);
        known.is_ok() && win::text(&name) == "Winlogon"
    }
}

/// Who asks there: the process of the foremost window that belongs to one of
/// Windows' two programs for this.
#[derive(Clone, Copy)]
pub struct Asker {
    pub kind: Kind,
    pub process: u32,
    pub window: HWND,
}
pub fn asker(winlogon: HDESK, signed_in: bool) -> Option<Asker> {
    extern "system" fn each(window: HWND, to: LPARAM) -> BOOL {
        // Safety: `to` is the list below, and this runs only during that call.
        unsafe { (*(to.0 as *mut Vec<HWND>)).push(window) };
        true.into()
    }
    let mut windows = Vec::<HWND>::new();
    // Safety: the list outlives the call.
    let _ = unsafe { EnumDesktopWindows(Some(winlogon), Some(each), LPARAM(&raw mut windows as isize)) };
    windows.into_iter().find_map(|window| {
        let (mut at, mut process) = (RECT::default(), 0);
        // Safety: plain records. A window that has gone gives nothing.
        unsafe {
            if !IsWindowVisible(window).as_bool() || GetWindowRect(window, &mut at).is_err() {
                return None;
            }
            GetWindowThreadProcessId(window, Some(&mut process));
        }
        if at.right - at.left < 64 || at.bottom - at.top < 64 {
            return None;
        }
        let kind = match &*program(process).or(cfg!(feature = "any-window").then(String::new))?.to_lowercase() {
            r"\consent.exe" => Kind::Prompt,
            r"\logonui.exe" if signed_in => Kind::Lock,
            r"\logonui.exe" => Kind::SignIn,
            _ if cfg!(feature = "any-window") => Kind::Prompt,
            _ => return None,
        };
        Some(Asker { kind, process, window })
    })
}
/// The name of a program in Windows' own folder. None for any other.
fn program(process: u32) -> Option<String> {
    let (mut path, mut n) = ([0u16; 512], 512);
    // Safety: a buffer of the size that is given.
    unsafe {
        let it = Handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?);
        QueryFullProcessImageNameW(it.0, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut n).ok()?;
    }
    let path = win::text(&path);
    let folder = win::system32().to_string_lossy().into_owned();
    path.get(..folder.len()).filter(|f| f.eq_ignore_ascii_case(&folder))?;
    Some(path[folder.len()..].into())
}

/// A display and the graphics device for it, kept over switches: making one
/// takes much longer than opening the picture.
struct Card {
    factory: IDXGIFactory1,
    monitor: HMONITOR,
    at: RECT,
    output: IDXGIOutput1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}
impl Card {
    fn of(monitor: HMONITOR) -> Result<Option<Card>> {
        // Safety: COM calls with plain records.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for i in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(i) else { break };
                for k in 0.. {
                    let Ok(output) = adapter.EnumOutputs(k) else { break };
                    let about = output.GetDesc()?;
                    let at = about.DesktopCoordinates;
                    let (w, h) = (at.right - at.left, at.bottom - at.top);
                    let small = w <= SIDE as i32 && h <= SIDE as i32 && w * h <= AREA as i32;
                    if about.Monitor != monitor || !small {
                        continue;
                    }
                    let (mut device, mut context) = (None, None);
                    let flags = D3D11_CREATE_DEVICE_FLAG(0);
                    D3D11CreateDevice(
                        &adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), flags, None, D3D11_SDK_VERSION,
                        Some(&mut device), None, Some(&mut context),
                    )?;
                    let (Some(device), Some(context)) = (device, context) else { break };
                    return Ok(Some(Card { monitor, at, output: output.cast()?, device, context, factory }));
                }
            }
        }
        Ok(None)
    }
    /// Is it still this display, of this size and in this place?
    fn holds(&self, monitor: HMONITOR) -> bool {
        // Safety: it only asks.
        self.monitor == monitor && unsafe { self.factory.IsCurrent() }.as_bool()
    }
}

/// One display's picture. It is opened anew at every switch of the desktop:
/// Windows ends it then, and that is also how a switch is never missed.
pub struct Screen {
    monitor: HMONITOR,
    pub at: RECT,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    source: IDXGIOutputDuplication,
    copy: Option<ID3D11Texture2D>,
    /// The picture as it is, and as the viewer has it. Blue, green, red, unused.
    now: Vec<u8>,
    sent: Vec<u8>,
    fresh: bool,
}
/// What is kept between two of them.
#[derive(Default)]
pub struct Cards(Option<Card>);
impl Screen {
    pub fn open(asker: &Asker, cards: &mut Cards) -> Result<Option<Screen>> {
        if cfg!(feature = "no-picture") {
            win::note("Opened");
        }
        // Safety: it only looks up a number.
        let monitor = unsafe { MonitorFromWindow(asker.window, MONITOR_DEFAULTTOPRIMARY) };
        if !cards.0.as_ref().is_some_and(|c| c.holds(monitor)) {
            cards.0 = Card::of(monitor)?;
        }
        let Some(card) = &cards.0 else { return Ok(None) };
        // Safety: a COM call.
        match unsafe { card.output.DuplicateOutput(&card.device) } {
            Ok(source) => Ok(Some(Screen {
                monitor,
                at: card.at,
                device: card.device.clone(),
                context: card.context.clone(),
                source,
                copy: None,
                now: vec![],
                sent: vec![],
                fresh: false,
            })),
            Err(e) => {
                // Maybe the device is lost: the next try makes a new one.
                cards.0 = None;
                Err(e)
            }
        }
    }
    pub fn size(&self) -> (u16, u16) {
        ((self.at.right - self.at.left) as u16, (self.at.bottom - self.at.top) as u16)
    }
    /// Which parts wait to be sent.
    pub fn waiting(&self) -> Vec<Rect> {
        let (w, h) = self.size();
        if self.fresh { changed(&self.sent, &self.now, w, h) } else { vec![] }
    }
    /// Has there been a picture?
    pub fn seen(&self) -> bool {
        !self.now.is_empty()
    }
    /// Is it still the display where this window is?
    pub fn shows(&self, asker: &Asker) -> bool {
        // Safety: it only looks up a number.
        unsafe { MonitorFromWindow(asker.window, MONITOR_DEFAULTTOPRIMARY) == self.monitor }
    }
    /// Takes in what Windows has drawn. An error: the desktop has switched, or
    /// the display has changed, and this is over.
    pub fn look(&mut self) -> Result<()> {
        if cfg!(feature = "no-picture") {
            return Err(DXGI_ERROR_ACCESS_LOST.into());
        }
        let (mut about, mut got) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
        // Safety: COM calls with plain records.
        unsafe {
            match self.source.AcquireNextFrame(0, &mut about, &mut got) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(()),
                Err(e) => return Err(e),
                Ok(()) => {}
            }
            let taken = match got {
                // Only the pointer moved: that has no time. The first is always whole.
                Some(got) if about.LastPresentTime != 0 || self.now.is_empty() => self.take(&got.cast()?),
                _ => Ok(()),
            };
            self.source.ReleaseFrame()?;
            taken
        }
    }
    fn take(&mut self, from: &ID3D11Texture2D) -> Result<()> {
        // Safety: the mapped memory has at least `RowPitch` bytes for each row.
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            from.GetDesc(&mut d);
            // A display that is turned has its picture lying down here.
            if (d.Width as i32, d.Height as i32) != (self.at.right - self.at.left, self.at.bottom - self.at.top) {
                return Err(windows::Win32::Foundation::E_NOTIMPL.into());
            }
            if self.copy.is_none() {
                (d.Usage, d.BindFlags, d.MiscFlags) = (D3D11_USAGE_STAGING, 0, 0);
                d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                self.device.CreateTexture2D(&d, None, Some(&mut self.copy))?;
            }
            let Some(copy) = &self.copy else { return Ok(()) };
            self.context.CopyResource(copy, from);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let row = d.Width as usize * 4;
            self.now.resize(row * d.Height as usize, 0);
            for (y, to) in self.now.chunks_exact_mut(row).enumerate() {
                to.copy_from_slice(std::slice::from_raw_parts(m.pData.cast::<u8>().add(y * m.RowPitch as usize), row));
            }
            self.context.Unmap(copy, 0);
            self.fresh = true;
            Ok(())
        }
    }
    /// The viewer has nothing of this picture yet.
    pub fn anew(&mut self) {
        self.sent.clear();
        self.fresh = !self.now.is_empty();
    }
    /// What has changed since the last time, as JPEG.
    pub fn changes(&mut self) -> Vec<(Rect, Vec<u8>)> {
        if !std::mem::take(&mut self.fresh) {
            return vec![];
        }
        let (w, h) = self.size();
        let mut parts = vec![];
        for r in changed(&self.sent, &self.now, w, h) {
            pack(&self.now, w, r, &mut parts);
        }
        self.sent.clone_from(&self.now);
        parts
    }
}
