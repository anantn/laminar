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
pub fn protected() -> bool { active("Winlogon") }

pub fn active(expected: &str) -> bool {
    // Safety: a buffer of the size that is given, and the handle is closed.
    unsafe {
        let Ok(desk) = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) else { return false };
        let (mut name, mut n) = ([0u16; 64], 0);
        let known = GetUserObjectInformationW(HANDLE(desk.0), UOI_NAME, Some(name.as_mut_ptr().cast()), 128, Some(&mut n));
        let _ = CloseDesktop(desk);
        known.is_ok() && win::text(&name).eq_ignore_ascii_case(expected)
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

/// A foreground test misses a consent process starting behind LogonUI. This asks the kernel
/// itself: the list of Windows' session service comes tens of milliseconds late on a busy PC.
pub fn clear(session: u32) -> bool {
    prompts(session).is_some_and(|all| all.is_empty())
}
/// Windows' consent processes in this session. None: it can't be told.
fn prompts(session: u32) -> Option<Vec<u32>> {
    use windows::Win32::{
        Foundation::ERROR_NO_MORE_FILES,
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            RemoteDesktop::ProcessIdToSessionId,
        },
    };
    // Safety: plain records, and the handle closes at the end.
    unsafe {
        let list = Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?);
        let mut p = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(list.0, &mut p);
        let mut all = vec![];
        more.as_ref().ok()?;
        while more.is_ok() {
            // One that has gone, or that can't be asked, counts as here and as Windows' own.
            if win::text(&p.szExeFile).eq_ignore_ascii_case("consent.exe") {
                let mut at = session;
                let _ = ProcessIdToSessionId(p.th32ProcessID, &mut at);
                if at == session && program(p.th32ProcessID).is_none_or(|path| path.eq_ignore_ascii_case(r"\consent.exe")) {
                    all.push(p.th32ProcessID);
                }
            }
            more = Process32NextW(list.0, &mut p);
        }
        more.is_err_and(|e| e.code() == ERROR_NO_MORE_FILES.to_hresult()).then_some(all)
    }
}
/// Windows shows no prompt while the PC is locked: one that is asked for then waits behind the
/// lock screen, for hours if it has to, and nobody could unlock from afar. Ending it is a No.
pub fn decline_waiting(session: u32) -> usize {
    use windows::Win32::System::Threading::{PROCESS_TERMINATE, TerminateProcess};
    if !locked(session) { return 0; }
    let all = prompts(session).unwrap_or_default();
    all.into_iter().filter(|&process| {
        // Safety: the handle keeps the process its number stood for, and it is asked once more.
        unsafe {
            let Ok(it) = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, process) else { return false };
            let it = Handle(it);
            program(process).is_some_and(|path| path.eq_ignore_ascii_case(r"\consent.exe")) && locked(session)
                && TerminateProcess(it.0, 1).is_ok()
        }
    }).count()
}

fn locked(session: u32) -> bool {
    use windows::Win32::System::RemoteDesktop::*;
    unsafe {
        let (mut data, mut size) = (PWSTR::null(), 0);
        if WTSQuerySessionInformationW(None, session, WTSSessionInfoEx, &mut data, &mut size).is_err() {
            return false;
        }
        let info = data.0.cast::<WTSINFOEXW>();
        let locked = !info.is_null() && size as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1
            && (*info).Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32;
        WTSFreeMemory(data.0.cast());
        locked
    }
}

pub fn login(session: u32, signed_in: bool, expected: Option<(usize, u32)>) -> bool {
    let Some((window, pid)) = expected else { return false };
    // The lock state comes from a service and takes its time, so the look for a prompt is after it.
    protected() && (!signed_in || locked(session)) && program(pid).is_some_and(|path| path.eq_ignore_ascii_case(r"\logonui.exe"))
        && clear(session) && foremost(window, pid) && protected()
}

/// Do the thread that gets the clicks and the one that gets the keys take messages now?
pub fn awake(window: usize) -> bool {
    use windows::Win32::{Foundation::WPARAM, UI::WindowsAndMessaging::{GetForegroundWindow, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_NULL}};
    // Safety: a message without contents. A window that has gone gives 0.
    unsafe {
        [HWND(window as _), GetForegroundWindow()].into_iter()
            .all(|w| SendMessageTimeoutW(w, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 100, None).0 != 0)
    }
}

/// Is this window above all others, and has its program the keys? The sign-in screen has a
/// second window over the one with the keys.
pub fn foremost(window: usize, pid: u32) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetTopWindow, GetWindow, GW_HWNDNEXT};
    // Don't skip an unknown window, even a small one, to find LogonUI underneath.
    unsafe {
        let front = GetForegroundWindow();
        let mut current = 0;
        GetWindowThreadProcessId(front, Some(&mut current));
        if current != pid {
            return false;
        }
        let mut next = GetTopWindow(None);
        for _ in 0..1024 {
            let Ok(w) = next else { return false };
            if IsWindowVisible(w).as_bool() { return w.0 as usize == window; }
            next = GetWindow(w, GW_HWNDNEXT);
        }
        false
    }
}

/// Audit the requested answer, never text or the contents of a password field.
/// Most viewers tap Windows' buttons directly. Only accept a button label from
/// this consent process. Never guess Yes or No from the click's position.
pub fn answer(pid: u32, ask: &laminar_locked::say::Ask, at: RECT) -> Option<String> {
    use laminar_locked::say::{Ask, Key};
    use windows::Win32::{
        Foundation::POINT,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::Accessibility::{CUIAutomation, IUIAutomation, UIA_ButtonControlTypeId},
    };
    let point = match ask {
        Ask::Answer(_, true) => return Some("Yes".into()),
        Ask::Answer(_, false) | Ask::Press(_, Key::Escape) => return Some("No".into()),
        Ask::Click { at: spot, right: false, .. } => Some(POINT { x: at.left + spot.x as i32, y: at.top + spot.y as i32 }),
        Ask::Press(_, Key::Enter) | Ask::Type(_, _, true) => None,
        _ => return None,
    };
    // Safety: COM is initialized on this thread. Query only, never invoke.
    let button = || unsafe {
        let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let element = match point {
            Some(p) => ui.ElementFromPoint(p),
            None => ui.GetFocusedElement(),
        }.ok()?;
        if element.CurrentProcessId().ok()? as u32 != pid || element.CurrentControlType().ok()? != UIA_ButtonControlTypeId
            || element.CurrentIsPassword().ok()?.as_bool() { return None; }
        let text = element.CurrentName().ok()?.to_string();
        (!text.is_empty()).then(|| laminar_locked::allow::shown(&laminar_locked::allow::name(&text)))
    };
    Some(button().unwrap_or_else(|| if point.is_some() { "click (button unknown)" } else { "Enter" }.into()))
}
