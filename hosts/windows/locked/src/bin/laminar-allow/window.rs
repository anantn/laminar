//! The administrator's window for one device's 4 digits. It looks like the app's own
//! card for pairing. It isn't part of the app, because any program of the person who
//! is signed in can read and steer the app, and could let its own device in.
//!
//! Plain Windows controls, so that a screen reader knows the field and the buttons.
use std::{
    cell::{Cell, RefCell},
    sync::mpsc::{Receiver, Sender, channel},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CLEARTYPE_QUALITY, CreateFontW, CreateSolidBrush, DIB_RGB_COLORS, DRAW_TEXT_FORMAT,
                DT_CALCRECT, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DrawTextW, EndPaint, FillRect, GetMonitorInfoW,
                HBRUSH, HDC, HFONT, InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, PAINTSTRUCT, SRCCOPY, SelectObject,
                SetBkColor, SetBkMode, SetTextColor, StretchDIBits, TRANSPARENT,
            },
        },
        System::{
            Console::GetConsoleWindow,
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            Controls::{DRAWITEMSTRUCT, EM_SETLIMITTEXT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED},
            HiDpi::{AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext},
            Input::KeyboardAndMouse::{EnableWindow, GetFocus, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, w},
};

/// What the window shows. An empty button isn't there.
#[derive(Default)]
pub struct Page {
    pub head: String,
    pub note: String,
    pub digits: bool,
    pub from: String,
    pub no: &'static str,
    pub yes: &'static str,
}
/// What somebody did in it.
#[derive(Debug, PartialEq)]
pub enum Did {
    Yes(String),
    No,
    Closed,
}

const SHOW: u32 = WM_APP;
const CLOSE: u32 = WM_APP + 1;
const YES: i32 = 1; // Windows' own numbers for Enter and Esc
const NO: i32 = 2;
const DIGITS: i32 = 3;
/// In points: 96 of them are an inch.
const SIZE: (i32, i32) = (400, 236);

struct Look {
    back: u32,
    text: u32,
    quiet: u32,
    button: u32,
    edge: u32,
    accent: u32,
    on_accent: u32,
    off: u32,
}
/// Red, green, blue, as one writes them, to Windows' order.
const fn rgb(c: u32) -> COLORREF {
    COLORREF((c & 0xff) << 16 | c & 0xff00 | c >> 16)
}
fn look() -> Look {
    let mut light = 1u32;
    let mut size = 4;
    let mut palette = [0u8; 32];
    let mut all = 32;
    // Safety: the values and their sizes outlive the calls.
    let known = unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None,
            Some((&raw mut light).cast()), Some(&mut size),
        );
        RegGetValueW(
            HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"), w!("AccentPalette"), RRF_RT_REG_BINARY, None,
            Some(palette.as_mut_ptr().cast()), Some(&mut all),
        )
        .is_ok()
    };
    // Eight shades from light to dark. The app's buttons have these two.
    let shade = |n: usize, other| if known { u32::from_be_bytes([0, palette[n * 4], palette[n * 4 + 1], palette[n * 4 + 2]]) } else { other };
    if light == 0 {
        Look { back: 0x202020, text: 0xffffff, quiet: 0xc5c5c5, button: 0x2d2d2d, edge: 0x454545, accent: shade(1, 0x4cc2ff), on_accent: 0, off: 0x787878 }
    } else {
        Look {
            back: 0xf3f3f3, text: 0x1b1b1b, quiet: 0x5d5d5d, button: 0xfdfdfd, edge: 0xcccccc, accent: shade(4, 0x0067c0), on_accent: 0xffffff,
            off: 0xa0a0a0,
        }
    }
}

struct State {
    look: Look,
    back: HBRUSH,
    field: HBRUSH,
    page: RefCell<Page>,
    did: Sender<Did>,
    dpi: Cell<i32>,
    /// Heading, note, small line, digits.
    fonts: Cell<[HFONT; 4]>,
    /// Where the lines go.
    lines: Cell<[RECT; 3]>,
    box_: Cell<RECT>,
}
thread_local!(static STATE: RefCell<Option<&'static State>> = const { RefCell::new(None) });
fn state() -> Option<&'static State> {
    STATE.with_borrow(|s| *s)
}

/// The other side of a window, for the thread that does the work.
#[derive(Clone, Copy)]
pub struct Window(isize);
impl Window {
    pub fn show(self, page: Page) {
        let page = Box::into_raw(Box::new(page));
        // Safety: our own window, which takes the page back. If it has gone, we do.
        unsafe {
            if PostMessageW(Some(HWND(self.0 as _)), SHOW, WPARAM(0), LPARAM(page as isize)).is_err() {
                drop(Box::from_raw(page));
            }
        }
    }
    fn close(self) {
        // Safety: as above.
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

/// Opens the window, and stays until `work`, which runs beside it, has ended.
pub fn open(first: Page, work: impl FnOnce(Window, Receiver<Did>) + Send + 'static) -> windows::core::Result<()> {
    // Safety: what we point to is a constant, or leaked on purpose for this program's life.
    unsafe {
        let console = GetConsoleWindow();
        if !console.is_invalid() {
            let _ = ShowWindow(console, SW_HIDE);
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module = GetModuleHandleW(None)?;
        let look = look();
        let (did, does) = channel();
        let (back, field) = (CreateSolidBrush(rgb(look.back)), CreateSolidBrush(rgb(look.button)));
        let dark = BOOL::from(look.back < 0x808080);
        let caption = rgb(look.back);
        let state: &'static State = Box::leak(Box::new(State {
            look, back, field, page: RefCell::default(), did, dpi: Cell::new(96), fonts: Cell::default(), lines: Cell::default(), box_: Cell::default(),
        }));
        STATE.set(Some(state));
        let class = WNDCLASSW {
            lpfnWndProc: Some(on),
            hInstance: module.into(),
            hIcon: LoadIconW(Some(module.into()), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: back,
            lpszClassName: w!("LaminarAllow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(mouse, MONITOR_DEFAULTTOPRIMARY), &mut screen);
        let work_area = screen.rcWork;
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("LaminarAllow"), w!("Laminar"), style, work_area.left, work_area.top, 100, 100, None, None, Some(module.into()), None,
        )?;
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(window, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
        let child = |class: PCWSTR, name: PCWSTR, style: u32, id: i32| {
            CreateWindowExW(
                WINDOW_EX_STYLE(0), class, name, WS_CHILD | WS_TABSTOP | WINDOW_STYLE(style), 0, 0, 0, 0, Some(window), Some(HMENU(id as usize as _)),
                Some(module.into()), None,
            )
        };
        let digits = child(w!("EDIT"), w!(""), (ES_NUMBER | ES_CENTER) as u32, DIGITS)?;
        SendMessageW(digits, EM_SETLIMITTEXT, Some(WPARAM(4)), None);
        child(w!("BUTTON"), w!(""), BS_OWNERDRAW as u32, NO)?;
        child(w!("BUTTON"), w!(""), BS_OWNERDRAW as u32, YES)?;
        // No ring around a button until somebody uses the keyboard for them.
        SendMessageW(window, WM_CHANGEUISTATE, Some(WPARAM((UIS_SET | UISF_HIDEFOCUS << 16) as usize)), None);
        let dpi = GetDpiForWindow(window);
        let mut size = RECT { right: SIZE.0 * dpi as i32 / 96, bottom: SIZE.1 * dpi as i32 / 96, ..Default::default() };
        AdjustWindowRectExForDpi(&mut size, style, false, WINDOW_EX_STYLE(0), dpi)?;
        let (wide, high) = (size.right - size.left, size.bottom - size.top);
        SetWindowPos(
            window, None, (work_area.left + work_area.right - wide) / 2, (work_area.top + work_area.bottom - high) / 2, wide, high, SWP_NOZORDER,
        )?;
        scale(window, dpi as i32);
        turn(window, first);
        // The first one may do what the app asked for this program, which is to hide it.
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(window);
        let other = Window(window.0 as isize);
        std::thread::spawn(move || {
            // Also if it breaks off: some pages have no button to close them with.
            struct Close(Window);
            impl Drop for Close {
                fn drop(&mut self) {
                    self.0.close();
                }
            }
            let close = Close(other);
            work(close.0, does);
        });
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if !IsDialogMessageW(window, &message).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        Ok(())
    }
}

/// The fonts for this screen.
fn scale(window: HWND, dpi: i32) {
    let Some(s) = state() else { return };
    s.dpi.set(dpi);
    let font = |size: i32, weight: i32, name: PCWSTR| {
        // Safety: a constant name.
        unsafe { CreateFontW(-size * dpi / 96, 0, 0, 0, weight, 0, 0, 0, Default::default(), Default::default(), Default::default(), CLEARTYPE_QUALITY, 0, name) }
    };
    let ui = w!("Segoe UI");
    s.fonts.set([font(18, 600, ui), font(14, 400, ui), font(12, 400, ui), font(28, 400, w!("Consolas"))]);
    // Safety: our own controls.
    unsafe {
        for (id, n) in [(DIGITS, 3), (NO, 1), (YES, 1)] {
            if let Ok(it) = GetDlgItem(Some(window), id) {
                SendMessageW(it, WM_SETFONT, Some(WPARAM(s.fonts.get()[n].0 as usize)), Some(LPARAM(1)));
            }
        }
    }
}

/// Shows a page: from top to bottom, in the middle of the window.
fn turn(window: HWND, page: Page) {
    let Some(s) = state() else { return };
    let px = |n: i32| n * s.dpi.get() / 96;
    // Safety: our own window and controls, and the text outlives the calls.
    unsafe {
        let texts = [&page.head, &page.note, &page.from].map(|t| t.encode_utf16().collect::<Vec<_>>());
        let dc = windows::Win32::Graphics::Gdi::GetDC(Some(window));
        let high: Vec<i32> = texts
            .into_iter()
            .zip(s.fonts.get())
            .map(|(mut text, font)| {
                let mut r = RECT { right: px(SIZE.0 - 48), ..Default::default() };
                SelectObject(dc, font.into());
                if text.is_empty() { 0 } else { DrawTextW(dc, &mut text, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_CENTER | DT_NOPREFIX) }
            })
            .collect();
        windows::Win32::Graphics::Gdi::ReleaseDC(Some(window), dc);
        let buttons = !page.no.is_empty() || !page.yes.is_empty();
        let gap = |there: bool, n: i32| if there { px(n) } else { 0 };
        let whole = high[0]
            + gap(high[1] > 0, 6) + high[1]
            + gap(page.digits, 16 + 48)
            + gap(buttons, 20 + 32)
            + gap(high[2] > 0, 12) + high[2];
        let mut y = (px(SIZE.1) - whole) / 2;
        let line = |y: &mut i32, before: i32, high: i32| {
            *y += gap(high > 0, before);
            let r = RECT { left: px(24), right: px(SIZE.0 - 24), top: *y, bottom: *y + high };
            *y += high;
            r
        };
        let head = line(&mut y, 0, high[0]);
        let note = line(&mut y, 6, high[1]);
        let place = |id: i32, there: bool, r: RECT| {
            let Ok(it) = GetDlgItem(Some(window), id) else { return };
            let _ = SetWindowPos(it, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(it, if there { SW_SHOW } else { SW_HIDE });
        };
        let middle = px(SIZE.0) / 2;
        let field = RECT { left: middle - px(75), right: middle + px(75), top: y + px(16), bottom: y + px(64) };
        s.box_.set(field);
        place(DIGITS, page.digits, RECT { left: field.left + px(8), right: field.right - px(8), top: field.top + px(8), bottom: field.bottom - px(6) });
        y += gap(page.digits, 64);
        y += gap(buttons, 20);
        let wide = px(104);
        let both = !page.no.is_empty() && !page.yes.is_empty();
        let left = if both { middle - px(4) - wide } else { middle - wide / 2 };
        let second = if both { middle + px(4) } else { left };
        place(NO, !page.no.is_empty(), RECT { left, right: left + wide, top: y, bottom: y + px(32) });
        place(YES, !page.yes.is_empty(), RECT { left: second, right: second + wide, top: y, bottom: y + px(32) });
        y += gap(buttons, 32);
        s.lines.set([head, note, line(&mut y, 12, high[2])]);
        for (id, name) in [(NO, page.no), (YES, page.yes)] {
            let _ = SetDlgItemTextW(window, id, &HSTRING::from(name));
        }
        // What a screen reader says when the window or the field comes up.
        let _ = SetWindowTextW(window, w!("Laminar"));
        let (digits, focus) = (page.digits, if page.digits { DIGITS } else if page.yes.is_empty() { NO } else { YES });
        s.page.replace(page);
        let _ = SetDlgItemTextW(window, DIGITS, w!(""));
        if let Ok(yes) = GetDlgItem(Some(window), YES) {
            let _ = EnableWindow(yes, !digits);
        }
        if let Ok(it) = GetDlgItem(Some(window), focus) {
            let _ = SetFocus(Some(it));
        }
        let _ = InvalidateRect(Some(window), None, true);
    }
}

fn typed(window: HWND) -> String {
    let mut text = [0u16; 8];
    // Safety: our own control and a buffer of ours.
    let n = unsafe { GetDlgItemTextW(window, DIGITS, &mut text) };
    String::from_utf16_lossy(&text[..n as usize])
}

extern "system" fn on(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(s) = state() else {
        // Safety: as Windows gave them.
        return unsafe { DefWindowProcW(window, message, w, l) };
    };
    // Safety: the pointers in these messages are Windows' own or, for SHOW, from
    // Window::show: nothing with fewer rights can send us one, as Windows keeps
    // messages from programs without an administrator's rights away from ours.
    unsafe {
        match message {
            SHOW => turn(window, *Box::from_raw(l.0 as *mut Page)),
            WM_PAINT => {
                let mut p = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut p);
                FillRect(dc, &p.rcPaint, s.back);
                SetBkMode(dc, TRANSPARENT);
                let page = s.page.borrow();
                let colours = [s.look.text, s.look.quiet, s.look.quiet];
                for (((text, r), font), colour) in [&page.head, &page.note, &page.from].into_iter().zip(s.lines.get()).zip(s.fonts.get()).zip(colours) {
                    write(dc, text, r, font, colour, DT_WORDBREAK);
                }
                if page.digits {
                    round(dc, s.box_.get(), 4 * s.dpi.get() / 96, s.look.button, s.look.edge, s.look.back);
                    let r = s.box_.get();
                    let line = CreateSolidBrush(rgb(s.look.accent));
                    FillRect(dc, &RECT { left: r.left + 3, right: r.right - 3, top: r.bottom - (2 * s.dpi.get() / 96), bottom: r.bottom }, line);
                    let _ = windows::Win32::Graphics::Gdi::DeleteObject(line.into());
                }
                let _ = EndPaint(window, &p);
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(w.0 as _);
                SetTextColor(dc, rgb(s.look.text));
                SetBkColor(dc, rgb(s.look.button));
                return LRESULT(s.field.0 as isize);
            }
            WM_DRAWITEM => button(s, &*(l.0 as *const DRAWITEMSTRUCT)),
            WM_COMMAND => {
                let (id, what) = ((w.0 & 0xffff) as i32, (w.0 >> 16) as u32);
                let Ok(yes) = GetDlgItem(Some(window), YES) else { return LRESULT(0) };
                if id == DIGITS {
                    if what == EN_CHANGE {
                        let _ = EnableWindow(yes, typed(window).len() == 4);
                    }
                    return LRESULT(0);
                }
                // Windows also tells of a double click's second one, among others.
                if what != BN_CLICKED {
                    return LRESULT(0);
                }
                // Enter is Windows' own yes, also while the other button has the focus.
                let no = GetDlgItem(Some(window), NO).is_ok_and(|it| l.0 == 0 && GetFocus() == it);
                let page = s.page.borrow();
                let (can_yes, can_no) = (!page.yes.is_empty(), !page.no.is_empty());
                drop(page);
                if id == YES && !no {
                    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
                    if can_yes && IsWindowEnabled(yes).as_bool() {
                        let _ = s.did.send(Did::Yes(typed(window)));
                    }
                } else if can_no && (id == NO || id == YES) {
                    let _ = s.did.send(Did::No);
                } else if id == NO && can_yes {
                    // Esc where there is only one button.
                    let _ = s.did.send(Did::Closed);
                }
            }
            WM_CLOSE => {
                let page = s.page.borrow();
                // While the service is being set up there is no button, and no way out either.
                if !page.yes.is_empty() || !page.no.is_empty() {
                    let _ = s.did.send(Did::Closed);
                }
            }
            CLOSE => {
                let _ = DestroyWindow(window);
            }
            WM_DESTROY => PostQuitMessage(0),
            WM_DPICHANGED => {
                let r = &*(l.0 as *const RECT);
                let _ = SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                scale(window, (w.0 & 0xffff) as i32);
                let (page, digits) = (s.page.take(), typed(window));
                turn(window, page);
                let _ = SetDlgItemTextW(window, DIGITS, &HSTRING::from(digits));
            }
            _ => return DefWindowProcW(window, message, w, l),
        }
    }
    LRESULT(0)
}

fn write(dc: HDC, text: &str, mut r: RECT, font: HFONT, colour: u32, how: DRAW_TEXT_FORMAT) {
    let mut text: Vec<u16> = text.encode_utf16().collect();
    if !text.is_empty() {
        // Safety: the text and the place outlive the calls.
        unsafe {
            SelectObject(dc, font.into());
            SetTextColor(dc, rgb(colour));
            DrawTextW(dc, &mut text, &mut r, DT_CENTER | DT_NOPREFIX | how);
        }
    }
}

fn button(s: &State, it: &DRAWITEMSTRUCT) {
    let page = s.page.borrow();
    let yes = it.CtlID as i32 == YES;
    let is = |what: u32| it.itemState.0 & what != 0;
    let l = &s.look;
    let (mut fill, mut edge, mut text) = if yes { (l.accent, l.accent, l.on_accent) } else { (l.button, l.edge, l.text) };
    if is(ODS_DISABLED.0) {
        (fill, edge, text) = (l.button, l.button, l.off);
    } else if is(ODS_SELECTED.0) {
        fill = mix(fill, l.back, 80);
        edge = fill;
    }
    let r = it.rcItem;
    let radius = 4 * s.dpi.get() / 96;
    if is(ODS_FOCUS.0) && !is(ODS_NOFOCUSRECT.0) {
        round(it.hDC, r, radius + 2, l.back, l.text, l.back);
        let inner = RECT { left: r.left + 3, top: r.top + 3, right: r.right - 3, bottom: r.bottom - 3 };
        round(it.hDC, inner, radius, fill, edge, l.back);
    } else {
        round(it.hDC, r, radius, fill, edge, l.back);
    }
    // Safety: Windows' own drawing context for this button.
    unsafe { SetBkMode(it.hDC, TRANSPARENT) };
    write(it.hDC, if yes { page.yes } else { page.no }, r, s.fonts.get()[1], text, DT_SINGLELINE | DT_VCENTER);
}

/// `much` of 100 parts of the first colour.
fn mix(a: u32, b: u32, much: u32) -> u32 {
    [16, 8, 0].into_iter().fold(0, |all, at| all | ((a >> at & 0xff) * much + (b >> at & 0xff) * (100 - much)) / 100 << at)
}

/// A rounded box with a thin edge. Windows' own has ragged corners.
fn round(dc: HDC, r: RECT, radius: i32, fill: u32, edge: u32, back: u32) {
    let (wide, high) = (r.right - r.left, r.bottom - r.top);
    let inside = |x: i32, y: i32, less: f32| {
        // How much of the pixel is within the box that is `less` smaller on each side.
        let radius = radius as f32 - less;
        let far = |at: i32, size: i32| ((at as f32 + 0.5 - size as f32 / 2.0).abs() - (size as f32 / 2.0 - less - radius)).max(0.0);
        ((radius + 0.5 - far(x, wide).hypot(far(y, high))).clamp(0.0, 1.0) * 100.0) as u32
    };
    let pixels: Vec<u32> = (0..high)
        .flat_map(|y| (0..wide).map(move |x| (x, y)))
        .map(|(x, y)| mix(fill, mix(edge, back, inside(x, y, 0.0)), inside(x, y, 1.0)))
        .collect();
    let about = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: wide, biHeight: -high, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // Safety: as many pixels as the header says.
    unsafe { StretchDIBits(dc, r.left, r.top, wide, high, 0, 0, wide, high, Some(pixels.as_ptr().cast()), &about, DIB_RGB_COLORS, SRCCOPY) };
}
