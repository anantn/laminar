//! The Windows clipboard, for the host and the viewer, with a window and a
//! thread of its own. What was copied on the other side is an OLE data
//! object: a program that pastes reads an image or files straight from the
//! session, and Explorer shows its own progress.
use super::{between, Clip, Copied, Entry, Get, IMAGE_LIMIT, News, TEXT_LIMIT, Theirs};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    ffi::c_void,
    io::Read,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        System::{
            Com::*,
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::*,
            Ole::*,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, HRESULT, Interface, Ref, implement, w},
};

/// In the order of preference.
#[derive(Clone, Copy)]
struct Formats {
    promise: u16,
    png: u16,
    descriptor: u16,
    contents: u16,
    effect: u16,
    /// Marks for passwords and the like: a clipboard history leaves them alone.
    exclude: u16,
    ignore: u16,
    history: u16,
    cloud: u16,
}
const TEXT: u16 = CF_UNICODETEXT.0;
const DIB: u16 = CF_DIB.0;

fn formats() -> Formats {
    let f = |name| unsafe { RegisterClipboardFormatW(name) as u16 };
    Formats {
        promise: f(w!("Laminar.Copy")),
        png: f(w!("PNG")),
        descriptor: f(CFSTR_FILEDESCRIPTORW),
        contents: f(CFSTR_FILECONTENTS),
        effect: f(CFSTR_PREFERREDDROPEFFECT),
        exclude: f(w!("ExcludeClipboardContentFromMonitorProcessing")),
        ignore: f(w!("Clipboard Viewer Ignore")),
        history: f(w!("CanIncludeInClipboardHistory")),
        cloud: f(w!("CanUploadToCloudClipboard")),
    }
}

struct Board {
    clip: Clip,
    window: HWND,
    f: Formats,
    news: Arc<Mutex<VecDeque<News>>>,
    /// What this side gave, while it is still there.
    given: Option<(IDataObject, Arc<Fetched>)>,
    /// How often this copy may still be read, if another program is in the way.
    tries: Cell<u32>,
}
thread_local! { static BOARD: RefCell<Option<Board>> = const { RefCell::new(None) } }

/// Share the clipboard of this process's window station through `clip`, until
/// the process ends.
pub fn watch(clip: Clip) -> Result<()> {
    clip.fetches();
    let (tell, told) = mpsc::channel();
    let news = Arc::new(Mutex::new(VecDeque::new()));
    std::thread::Builder::new().name("clipboard".into()).spawn({
        let (clip, news) = (clip.clone(), news.clone());
        move || {
            let window = (|| -> Result<HWND> {
                unsafe { OleInitialize(None)? };
                let window = window()?;
                let board = Board { clip, window, f: formats(), news, given: None, tries: Cell::new(TRIES) };
                board.copied(); // What is there already belongs to this side.
                BOARD.set(Some(board));
                unsafe { AddClipboardFormatListener(window)? };
                Ok(window)
            })();
            let ready = window.is_ok();
            let _ = tell.send(window.map(|w| w.0 as usize));
            let mut m = MSG::default();
            while ready && unsafe { GetMessageW(&mut m, None, 0, 0) }.0 > 0 {
                unsafe { DispatchMessageW(&m) };
            }
        }
    })?;
    let window = told.recv()??;
    std::thread::Builder::new().name("clipboard-news".into()).spawn(move || {
        loop {
            if let Some(n) = clip.next(Duration::from_secs(60)) {
                news.lock().unwrap().push_back(n);
                let window = HWND(window as *mut c_void);
                let _ = unsafe { PostMessageW(Some(window), WM_APP, WPARAM(0), LPARAM(0)) };
            }
        }
    })?;
    Ok(())
}
fn window() -> Result<HWND> {
    let name = w!("LaminarClipboard");
    unsafe {
        let module = GetModuleHandleW(None)?.into();
        let class =
            WNDCLASSW { lpfnWndProc: Some(handle), hInstance: module, lpszClassName: name, ..Default::default() };
        RegisterClassW(&class);
        let (style, plain) = (WINDOW_EX_STYLE(0), WINDOW_STYLE(0));
        Ok(CreateWindowExW(style, name, name, plain, 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(module), None)?)
    }
}
extern "system" fn handle(window: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        // Neither can come while the other is handled, but a paste can.
        WM_CLIPBOARDUPDATE | WM_APP | WM_TIMER => BOARD.with(|b| {
            let Some(mut board) = b.borrow_mut().take() else { return };
            match m {
                WM_APP => board.woken(),
                WM_TIMER => board.again(),
                _ => board.changed(),
            }
            *b.borrow_mut() = Some(board);
        }),
        _ => return unsafe { DefWindowProcW(window, m, w, l) },
    }
    LRESULT(0)
}

/// Five seconds in all: a paste of a slow program may hold the clipboard.
const TRIES: u32 = 20;
/// The open clipboard, closed when dropped.
struct Open;
impl Open {
    fn new(window: HWND) -> Result<Self> {
        let mut tries = 0;
        while let Err(e) = unsafe { OpenClipboard(Some(window)) } {
            // Another program may have it for a moment.
            tries += 1;
            ensure!(tries < 20, "the clipboard is busy: {e}");
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Self)
    }
    fn read(&self, format: u16, most: usize) -> Result<Vec<u8>> {
        let memory = HGLOBAL(unsafe { GetClipboardData(format.into())? }.0);
        bytes(memory, most)
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}
fn bytes(memory: HGLOBAL, most: usize) -> Result<Vec<u8>> {
    unsafe {
        let size = GlobalSize(memory);
        ensure!(size <= most, "too large");
        let p = GlobalLock(memory);
        ensure!(!p.is_null(), "no memory");
        let out = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec();
        let _ = GlobalUnlock(memory);
        Ok(out)
    }
}
fn memory(bytes: &[u8]) -> windows::core::Result<HGLOBAL> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let p = GlobalLock(memory);
        if p.is_null() {
            return Err(E_OUTOFMEMORY.into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast(), bytes.len());
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}
fn has(format: u16) -> bool {
    unsafe { IsClipboardFormatAvailable(format.into()) }.is_ok()
}

impl Board {
    // What is copied here.

    /// What is there came from the other side.
    fn ours(&self) -> bool {
        self.given.as_ref().is_some_and(|g| current(&g.0)) || unsafe { GetClipboardOwner() }.is_ok_and(|w| w == self.window)
    }
    fn changed(&mut self) {
        if self.ours() {
            return;
        }
        self.given = None;
        self.tries.set(TRIES);
        self.copied();
    }
    fn copied(&self) {
        let copied = self.read_all();
        // Nobody says when the other program is done, so look again: without
        // this the other computer would go on pasting an older copy.
        let left = self.tries.get();
        if copied.is_err() && left > 0 {
            self.tries.set(left - 1);
            unsafe { SetTimer(Some(self.window), 1, 250, None) };
        }
        self.clip.local(copied.unwrap_or_default(), None);
    }
    fn again(&mut self) {
        let _ = unsafe { KillTimer(Some(self.window), 1) };
        if !self.ours() {
            self.copied();
        }
    }
    fn read_all(&self) -> Result<(Copied, Vec<u8>)> {
        let (f, mut c) = (self.f, Copied::default());
        let open = Open::new(self.window)?;
        let no = |format| has(format) && open.read(format, 64).is_ok_and(|b| b.iter().all(|b| *b == 0));
        if has(f.ignore) || no(f.history) || no(f.cloud) {
            return Ok((c, vec![]));
        }
        if has(f.exclude) || has(f.promise) {
            let marker = if has(f.exclude) && has(f.promise) { open.read(f.promise, between::MOST)? } else { vec![] };
            return Ok((c, marker));
        }
        if has(CF_HDROP.0) {
            let drop = HDROP(unsafe { GetClipboardData(CF_HDROP.0.into())? }.0);
            for i in 0..unsafe { DragQueryFileW(drop, u32::MAX, None) } {
                let mut name = vec![0; unsafe { DragQueryFileW(drop, i, None) } as usize + 1];
                let n = unsafe { DragQueryFileW(drop, i, Some(&mut name)) } as usize;
                c.files.push(PathBuf::from(std::ffi::OsString::from_wide(&name[..n])));
            }
            return Ok((c, vec![]));
        }
        if has(f.png) {
            c.image = open.read(f.png, IMAGE_LIMIT).ok();
        } else if has(DIB) {
            // Encoded after the clipboard is free again.
            let dib = open.read(DIB, 4 * IMAGE_LIMIT);
            c.text = self.text(&open);
            drop(open);
            c.image = dib.and_then(|d| to_png(&d)).ok();
            return Ok((c, vec![]));
        }
        c.text = self.text(&open);
        Ok((c, vec![]))
    }
    fn text(&self, open: &Open) -> Option<String> {
        let text = open.read(TEXT, 2 * TEXT_LIMIT + 2).ok().filter(|_| has(TEXT))?;
        let wide = text.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0);
        let text = String::from_utf16_lossy(&wide.collect::<Vec<_>>());
        Some(text.replace("\r\n", "\n"))
    }

    // What was copied there.

    fn woken(&mut self) {
        loop {
            let Some(news) = self.news.lock().unwrap().pop_front() else { return };
            if let Err(e) = match news {
                News::Copied(theirs) => self.give(theirs),
                News::Gone => self.gone(),
                News::Wanted(theirs) => self.fetch(theirs.id),
            } {
                eprintln!("clipboard: {e}"); // never what is on it
            }
        }
    }
    fn give(&mut self, theirs: Theirs) -> Result<()> {
        self.given = None;
        if theirs.image.is_none() && theirs.count == 0 {
            // Plain, so that it stays when this program closes.
            self.give_text(theirs.text.as_deref().unwrap_or_default())?;
            self.clip.given(&theirs);
            return Ok(());
        }
        let reader = Arc::new(Mutex::new(Reader { clip: self.clip.clone(), theirs: theirs.clone(), at: 0, get: None }));
        let fetched = Arc::new(Fetched {
            clip: self.clip.clone(),
            theirs: theirs.clone(),
            image: Mutex::default(),
            list: Mutex::default(),
            files: Mutex::default(),
        });
        let object: IDataObject = Object {
            promise: between::publish(&self.clip, &theirs),
            fetched: fetched.clone(),
            f: self.f,
            reader,
            busy: Mutex::new(false),
        }.into();
        let mut tries = 0;
        while let Err(e) = unsafe { OleSetClipboard(&object) } {
            tries += 1;
            ensure!(e.code() == CLIPBRD_E_CANT_OPEN && tries < 20, e);
            std::thread::sleep(Duration::from_millis(10));
        }
        self.clip.given(&theirs);
        self.given = Some((object, fetched));
        Ok(())
    }
    /// Before the program asks that pastes it.
    fn fetch(&self, id: u32) -> Result<()> {
        let Some((_, fetched)) = self.given.as_ref().filter(|(_, f)| f.theirs.id == id) else {
            self.clip.ready(id);
            return Ok(());
        };
        let fetched = fetched.clone();
        std::thread::Builder::new().name("clipboard-paste".into()).spawn(move || {
            // Who asks gets the error, or tries once more.
            let _ = if fetched.theirs.count > 0 { fetched.files().map(drop) } else { fetched.image().map(drop) };
            fetched.clip.ready(id);
        })?;
        Ok(())
    }
    fn give_text(&self, text: &str) -> Result<()> {
        let _open = Open::new(self.window)?;
        unsafe {
            EmptyClipboard()?;
            let memory = memory(&wide(text))?;
            if let Err(e) = SetClipboardData(TEXT.into(), Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(e.into());
            }
        }
        Ok(())
    }
    fn gone(&mut self) -> Result<()> {
        let Some((object, fetched)) = self.given.take() else { return Ok(()) };
        if current(&object) {
            match &fetched.theirs.text {
                Some(text) => self.give_text(text)?,
                None => unsafe { OleSetClipboard(None)? },
            }
        }
        Ok(())
    }
}
/// The crate's own says yes to both answers.
fn current(object: &IDataObject) -> bool {
    windows_core::link!("ole32.dll" "system" fn OleIsCurrentClipboard(object: *mut c_void) -> i32);
    unsafe { OleIsCurrentClipboard(object.as_raw()) == S_OK.0 }
}
/// As Windows wants text: CR LF, UTF-16 and a zero.
fn wide(text: &str) -> Vec<u8> {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// Reads the files' contents one after the other, as a copy does, so that
/// many small ones don't cost a round trip each.
struct Reader {
    clip: Clip,
    theirs: Theirs,
    at: u64,
    get: Option<Get>,
}
impl Reader {
    fn read(&mut self, from: u64, out: &mut [u8]) -> Result<()> {
        if self.get.is_none() || self.at != from {
            self.get = None;
            self.get = Some(self.clip.files(&self.theirs, from, u64::MAX)?);
            self.at = from;
        }
        let done = self.get.as_mut().unwrap().read_exact(out);
        if done.is_err() {
            self.get = None;
        }
        self.at += out.len() as u64;
        Ok(done?)
    }
}

/// What was copied there, as far as somebody asked for it.
struct Fetched {
    clip: Clip,
    theirs: Theirs,
    image: Mutex<Option<Arc<Vec<u8>>>>,
    /// With where each file begins.
    list: Mutex<Option<Arc<Vec<(Entry, u64)>>>>,
    /// For programs that take only files that exist, such as browsers.
    files: Mutex<Option<Vec<PathBuf>>>,
}
impl Fetched {
    fn image(&self) -> Result<Arc<Vec<u8>>> {
        let mut image = self.image.lock().unwrap();
        if image.is_none() {
            *image = Some(Arc::new(self.clip.image(&self.theirs)?));
        }
        Ok(image.clone().unwrap())
    }
    fn list(&self) -> Result<Arc<Vec<(Entry, u64)>>> {
        let mut list = self.list.lock().unwrap();
        if list.is_none() {
            let mut from = 0;
            let place = |e: Entry| {
                let at = from;
                from += e.size;
                (e, at)
            };
            *list = Some(Arc::new(self.clip.list(&self.theirs)?.into_iter().map(place).collect()));
        }
        Ok(list.clone().unwrap())
    }
    fn files(&self) -> Result<Vec<PathBuf>> {
        let mut files = self.files.lock().unwrap();
        if files.is_none() {
            // Explorer copies larger ones by itself and shows how far it is.
            ensure!(size(&self.list()?) <= super::AHEAD_MOST, "too large to fetch while a program waits");
            let folder = super::folder(&std::env::temp_dir().join("Laminar"))?;
            *files = Some(self.clip.save(&self.theirs, &folder, |_, _| true)?);
        }
        Ok(files.clone().unwrap())
    }
}

fn size(list: &[(Entry, u64)]) -> u64 {
    list.last().map_or(0, |(e, at)| at + e.size)
}

#[implement(IDataObject, IDataObjectAsyncCapability)]
struct Object {
    promise: Option<Arc<between::Published>>,
    fetched: Arc<Fetched>,
    f: Formats,
    reader: Arc<Mutex<Reader>>,
    busy: Mutex<bool>,
}
impl Object {
    fn offers(&self) -> Vec<(u16, TYMED)> {
        let (f, memory, theirs) = (self.f, TYMED_HGLOBAL, &self.fetched.theirs);
        let mut all = vec![];
        if theirs.count > 0 {
            all.extend([(f.descriptor, memory), (f.contents, TYMED_ISTREAM), (f.effect, memory)]);
            // Unless they are known to be too large for it.
            if self.fetched.list.try_lock().is_ok_and(|l| l.as_ref().is_none_or(|l| size(l) <= super::AHEAD_MOST)) {
                all.push((CF_HDROP.0, memory));
            }
        }
        if theirs.image.is_some() {
            all.extend([(f.png, memory), (DIB, memory)]);
        }
        if theirs.text.is_some() {
            all.push((TEXT, memory));
        }
        // A clipboard history would fetch an image nobody pasted.
        all.push((f.exclude, memory));
        if self.promise.is_some() {
            all.push((f.promise, memory));
        }
        all
    }
    /// Where the files are, as Explorer says it.
    fn drop(&self) -> Result<Vec<u8>> {
        use std::os::windows::ffi::OsStrExt;
        let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
        let mut out = unsafe { std::slice::from_raw_parts((&raw const head).cast::<u8>(), size_of::<DROPFILES>()) }.to_vec();
        for path in self.fetched.files()? {
            out.extend(path.as_os_str().encode_wide().chain([0]).flat_map(u16::to_le_bytes));
        }
        out.extend([0, 0]);
        Ok(out)
    }
    fn descriptors(&self) -> Result<Vec<u8>> {
        let list = self.fetched.list()?;
        let mut out = (list.len() as u32).to_le_bytes().to_vec();
        for (e, _) in list.iter() {
            let name: Vec<u16> = e.path.replace('/', "\\").encode_utf16().collect();
            ensure!(name.len() < 260, "a path is too long for Windows");
            let mut d = FILEDESCRIPTORW {
                dwFlags: (FD_ATTRIBUTES.0 | FD_FILESIZE.0 | FD_PROGRESSUI.0 | FD_UNICODE.0) as u32,
                dwFileAttributes: if e.folder { 0x10 } else { 0x80 },
                nFileSizeHigh: (e.size >> 32) as u32,
                nFileSizeLow: e.size as u32,
                ..Default::default()
            };
            if e.modified > 0 {
                let t = e.modified.saturating_add(11_644_473_600).saturating_mul(10_000_000);
                d.dwFlags |= FD_WRITESTIME.0 as u32;
                d.ftLastWriteTime = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
            }
            let mut padded = [0; 260];
            padded[..name.len()].copy_from_slice(&name);
            d.cFileName = padded;
            let size = size_of::<FILEDESCRIPTORW>();
            out.extend(unsafe { std::slice::from_raw_parts((&raw const d).cast::<u8>(), size) });
        }
        Ok(out)
    }
    fn give(&self, format: u16, index: i32) -> Result<STGMEDIUM> {
        let f = self.f;
        let bytes = match format {
            _ if format == f.contents => {
                let list = self.fetched.list()?;
                let (e, from) = list.get(usize::try_from(index)?).context("no such file")?;
                let stream: IStream = Contents {
                    reader: self.reader.clone(),
                    from: *from,
                    size: e.size,
                    at: Mutex::new(0),
                }
                .into();
                let u = STGMEDIUM_0 { pstm: std::mem::ManuallyDrop::new(Some(stream)) };
                return Ok(STGMEDIUM { tymed: TYMED_ISTREAM.0 as u32, u, ..Default::default() });
            }
            _ if format == f.descriptor => self.descriptors()?,
            _ if format == f.effect => DROPEFFECT_COPY.0.to_le_bytes().to_vec(),
            _ if format == f.promise => self.promise.as_ref().context("no promise")?.bytes.clone(),
            _ if format == f.exclude => vec![0; 4],
            _ if format == f.png => self.fetched.image()?.to_vec(),
            _ if format == CF_HDROP.0 => self.drop()?,
            DIB => to_dib(&self.fetched.image()?)?,
            TEXT => wide(self.fetched.theirs.text.as_deref().unwrap_or_default()),
            _ => bail!("not offered"),
        };
        let u = STGMEDIUM_0 { hGlobal: memory(&bytes)? };
        Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u, ..Default::default() })
    }
}
#[allow(non_snake_case)]
impl IDataObject_Impl for Object_Impl {
    fn GetData(&self, f: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
        self.QueryGetData(f).ok()?;
        let f = unsafe { &*f };
        // Whoever pastes shows an error of its own.
        self.give(f.cfFormat, f.lindex).map_err(|_| STG_E_READFAULT.into())
    }
    fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn QueryGetData(&self, f: *const FORMATETC) -> HRESULT {
        let Some(f) = (unsafe { f.as_ref() }) else { return E_POINTER };
        match self.offers().iter().any(|(format, kind)| *format == f.cfFormat && kind.0 as u32 & f.tymed != 0) {
            true => S_OK,
            false => DV_E_FORMATETC,
        }
    }
    fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, out: *mut FORMATETC) -> HRESULT {
        if let Some(out) = unsafe { out.as_mut() } {
            out.ptd = std::ptr::null_mut();
        }
        E_NOTIMPL
    }
    fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn EnumFormatEtc(&self, direction: u32) -> windows::core::Result<IEnumFORMATETC> {
        if direction != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let all: Vec<_> = self
            .offers()
            .iter()
            .map(|(format, kind)| FORMATETC {
                cfFormat: *format,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: kind.0 as u32,
            })
            .collect();
        unsafe { SHCreateStdEnumFmtEtc(&all) }
    }
    fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> windows::core::Result<u32> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
    fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
        Err(OLE_E_ADVISENOTSUPPORTED.into())
    }
}
/// Explorer then copies beside its window, which stays usable.
#[allow(non_snake_case)]
impl IDataObjectAsyncCapability_Impl for Object_Impl {
    fn SetAsyncMode(&self, _: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
    fn GetAsyncMode(&self) -> windows::core::Result<BOOL> {
        Ok(true.into())
    }
    fn StartOperation(&self, _: Ref<IBindCtx>) -> windows::core::Result<()> {
        *self.busy.lock().unwrap() = true;
        Ok(())
    }
    fn InOperation(&self) -> windows::core::Result<BOOL> {
        Ok((*self.busy.lock().unwrap()).into())
    }
    fn EndOperation(&self, _: HRESULT, _: Ref<IBindCtx>, _: u32) -> windows::core::Result<()> {
        *self.busy.lock().unwrap() = false;
        Ok(())
    }
}

#[implement(IStream)]
struct Contents {
    reader: Arc<Mutex<Reader>>,
    from: u64,
    size: u64,
    at: Mutex<u64>,
}
#[allow(non_snake_case)]
impl ISequentialStream_Impl for Contents_Impl {
    fn Read(&self, out: *mut c_void, n: u32, done: *mut u32) -> HRESULT {
        let mut at = self.at.lock().unwrap();
        let n = self.size.saturating_sub(*at).min(n.into()) as usize;
        if n > 0 {
            let out = unsafe { std::slice::from_raw_parts_mut(out.cast::<u8>(), n) };
            if self.reader.lock().unwrap().read(self.from + *at, out).is_err() {
                return STG_E_READFAULT;
            }
        }
        *at += n as u64;
        if let Some(done) = unsafe { done.as_mut() } {
            *done = n as u32;
        }
        S_OK
    }
    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}
#[allow(non_snake_case)]
impl IStream_Impl for Contents_Impl {
    fn Seek(&self, by: i64, origin: STREAM_SEEK, now: *mut u64) -> windows::core::Result<()> {
        let mut at = self.at.lock().unwrap();
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *at,
            STREAM_SEEK_END => self.size,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        *at = base.checked_add_signed(by).ok_or(STG_E_INVALIDFUNCTION)?;
        if let Some(now) = unsafe { now.as_mut() } {
            *now = *at;
        }
        Ok(())
    }
    fn SetSize(&self, _: u64) -> windows::core::Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }
    fn CopyTo(&self, to: Ref<IStream>, n: u64, read: *mut u64, written: *mut u64) -> windows::core::Result<()> {
        let (to, mut buffer, mut all) = (to.ok()?, vec![0u8; 256 << 10], 0);
        while all < n {
            let (most, mut got) = (buffer.len().min((n - all).try_into().unwrap_or(usize::MAX)), 0);
            self.Read(buffer.as_mut_ptr().cast(), most as u32, &mut got).ok()?;
            if got == 0 {
                break;
            }
            unsafe { to.Write(buffer.as_ptr().cast(), got, None).ok()? };
            all += u64::from(got);
        }
        for out in [read, written] {
            if let Some(out) = unsafe { out.as_mut() } {
                *out = all;
            }
        }
        Ok(())
    }
    fn Commit(&self, _: &STGC) -> windows::core::Result<()> {
        Ok(())
    }
    fn Revert(&self) -> windows::core::Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> windows::core::Result<()> {
        Err(STG_E_INVALIDFUNCTION.into())
    }
    fn Stat(&self, out: *mut STATSTG, _: &STATFLAG) -> windows::core::Result<()> {
        let out = unsafe { out.as_mut() }.ok_or(E_POINTER)?;
        *out = STATSTG { r#type: STGTY_STREAM.0 as u32, cbSize: self.size, ..Default::default() };
        Ok(())
    }
    fn Clone(&self) -> windows::core::Result<IStream> {
        let at = Mutex::new(*self.at.lock().unwrap());
        Ok(Contents { reader: self.reader.clone(), from: self.from, size: self.size, at }.into())
    }
}

// Most programs give and take a DIB, not PNG.

fn to_png(dib: &[u8]) -> Result<Vec<u8>> {
    let u32_at = |i: usize| -> Result<u32> {
        Ok(u32::from_le_bytes(dib.get(i..i + 4).context("short")?.try_into()?))
    };
    let (header, w, h) = (u32_at(0)? as usize, u32_at(4)? as i32, u32_at(8)? as i32);
    let (bits, kind) = (u32_at(12)? >> 16, u32_at(16)?);
    ensure!(header >= 40 && w > 0 && h != 0 && w <= 32_768 && h.unsigned_abs() <= 32_768, "size");
    // Plain, or masks that say the same.
    ensure!(matches!((bits, kind), (24, 0) | (32, 0 | 3)), "an unusual bitmap");
    let mut at = header;
    if kind == 3 {
        ensure!([u32_at(40)?, u32_at(44)?, u32_at(48)?] == [0xff0000, 0xff00, 0xff], "unusual masks");
        at += if header == 40 { 12 } else { 0 };
    }
    let (w, rows, n) = (w as usize, h.unsigned_abs() as usize, bits as usize / 8);
    let line = (w * n).next_multiple_of(4);
    let pixels = dib.get(at..at + line * rows).context("short")?;
    let mut rgb = Vec::with_capacity(w * rows * 3);
    for y in 0..rows {
        let y = if h > 0 { rows - 1 - y } else { y };
        for p in pixels[y * line..][..w * n].chunks_exact(n) {
            rgb.extend([p[2], p[1], p[0]]);
        }
    }
    let mut out = vec![];
    let mut png = png::Encoder::new(&mut out, w as u32, rows as u32);
    png.set_color(png::ColorType::Rgb);
    png.set_compression(png::Compression::Fast);
    png.write_header()?.write_image_data(&rgb)?;
    Ok(out)
}
fn to_dib(png: &[u8]) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let size = reader.output_buffer_size().context("size")?;
    ensure!(size <= 4 * IMAGE_LIMIT, "too large");
    let mut pixels = vec![0; size];
    let info = reader.next_frame(&mut pixels)?;
    let (w, h, n) = (info.width as usize, info.height as usize, info.color_type.samples());
    let mut out = vec![];
    for v in [40, info.width, info.height, 1 | 32 << 16, 0, (w * h * 4) as u32, 0, 0, 0, 0] {
        out.extend(v.to_le_bytes());
    }
    for line in pixels[..info.buffer_size()].chunks_exact(info.line_size).rev() {
        for p in line[..w * n].chunks_exact(n) {
            // On white: these programs know no transparency.
            let (rgb, a) = match *p {
                [g] => ([g; 3], 255),
                [g, a] => ([g; 3], a),
                [r, g, b] => ([r, g, b], 255),
                [r, g, b, a] => ([r, g, b], a),
                _ => bail!("color"),
            };
            let on = |c: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
            out.extend([on(rgb[2]), on(rgb[1]), on(rgb[0]), 255]);
        }
    }
    Ok(out)
}

/// The window station's name, to be sure a test has a clipboard of its own.
#[cfg(test)]
pub fn station() -> String {
    use windows::Win32::System::StationsAndDesktops::*;
    unsafe {
        let mut name = [0u16; 128];
        let station = HANDLE(GetProcessWindowStation().unwrap().0);
        GetUserObjectInformationW(station, UOI_NAME, Some(name.as_mut_ptr().cast()), 256, None).unwrap();
        String::from_utf16_lossy(&name).trim_end_matches('\0').into()
    }
}
#[cfg(test)]
#[path = "windows_tests.rs"]
mod tests;
