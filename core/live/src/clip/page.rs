//! The clipboard of the web viewer, which has neither threads nor files. The
//! page asks for the next step after each step of the session, reads its own
//! files when a transfer has room, and gets files from the host as one: the
//! file itself, or a ZIP of several.
use super::*;

/// What the page is to do next.
#[derive(Debug, PartialEq)]
pub(crate) enum Say {
    /// Copied on the host: put it on this clipboard.
    Text(String),
    Image(Vec<u8>),
    Read(Ask),
    /// A file of this name comes, in parts, and then `Saved` or `Failed`.
    Save(String),
    Part(Vec<u8>),
    /// That was all. Where in it to put which four bytes: the files' sums, known
    /// only once a file is through, belong before it.
    Saved(Vec<(u32, u32)>),
    Failed(String),
}
pub(crate) struct Page {
    pub clip: Clip,
    /// On its way, with the size that was announced.
    image: Option<(Get, Vec<u8>, usize)>,
    save: Option<Save>,
}
struct Save {
    theirs: Theirs,
    get: Get,
    list: Vec<u8>,
    /// Once the list is whole.
    pack: Option<Pack>,
}
/// An image is fetched before anybody pastes it, so not a very large one.
const EAGER: usize = 16 << 20;
/// Of a file in one message to the page.
const SOME: usize = 1 << 20;

/// Add what has come, up to about `most`. Whether that was all of it.
fn take(get: &mut Get, out: &mut Vec<u8>, most: usize) -> Result<bool> {
    let mut part = [0; 16 << 10];
    while out.len() < most && !get.idle() {
        let n = get.read(&mut part)?;
        if n == 0 {
            return Ok(true);
        }
        out.extend(&part[..n]);
    }
    Ok(false)
}

impl Get {
    /// Nothing to read now, and more is to come.
    fn idle(&self) -> bool {
        let s = self.clip.state();
        s.getting.get(&self.id).is_some_and(|g| g.queue.is_empty() && g.ended.is_none())
    }
}
impl Clip {
    /// Files a web page offers, in the order in which it answers for them.
    pub fn page_files(&self, list: Vec<Entry>, paste: bool) -> Option<u32> {
        let list = checked(list).ok()?;
        let files = list.iter().filter(|e| !e.path.contains('/')).map(|e| e.path.clone().into()).collect();
        self.offer(Copied { files, ..Default::default() }, paste, Some(list))
    }
    /// The next that a page is to read, once there is room. One at a time for
    /// each transfer, answered with `answer`.
    pub(crate) fn ask(&self) -> Option<Ask> {
        let mut s = self.state();
        let room = |t: &Sending| t.queued < WINDOW / 2 && t.ended.is_none();
        let t = s.sending.values_mut().find(|t| room(t) && matches!(t.asks, Some((_, false))))?;
        let (ask, busy) = t.asks.as_mut()?;
        *busy = true;
        Some(Ask { length: ask.length.min(WINDOW as u64 / 4), ..*ask })
    }
    pub fn answer(&self, mark: u32, part: Option<&[u8]>) {
        let mut s = self.state();
        // Gone: no longer wanted, or the session ended.
        let Some(t) = s.sending.values_mut().find(|t| t.mark == mark) else { return };
        let Some((ask, busy)) = &mut t.asks else { return };
        *busy = false;
        let Some(part) = part.filter(|p| p.len() as u64 == ask.length.min(WINDOW as u64 / 4)) else {
            t.ended = Some("a file changed while it was copied".into());
            return;
        };
        (ask.from, ask.length) = (ask.from + part.len() as u64, ask.length - part.len() as u64);
        if ask.length == 0 {
            t.ended = Some(String::new());
        }
        t.queued += part.len();
        t.queue.push_back(part.to_vec());
    }
}
impl Page {
    pub fn new(clip: Clip) -> Self {
        Self { clip, image: None, save: None }
    }
    pub fn save(&mut self, id: u32) -> Result<()> {
        let theirs = self.clip.chosen(id)?;
        let get = self.clip.get(&theirs, What::List, 0, u64::MAX, 0)?;
        self.save = Some(Save { theirs, get, list: vec![], pack: None });
        Ok(())
    }
    pub fn next(&mut self) -> Option<Say> {
        if let Some(News::Copied(theirs)) = self.clip.news() {
            self.image = None;
            if let Some(text) = theirs.text {
                return Some(Say::Text(text));
            }
            if let Some(size) = theirs.image.filter(|n| *n <= EAGER) {
                let get = self.clip.get(&theirs, What::Image, 0, u64::MAX, size as u64);
                self.image = get.ok().map(|g| (g, vec![], size));
            }
        }
        if let Some((get, png, size)) = &mut self.image {
            match take(get, png, EAGER + 1) {
                Ok(false) if png.len() <= EAGER => {}
                Ok(true) if png.len() == *size => return self.image.take().map(|(_, png, _)| Say::Image(png)),
                _ => self.image = None,
            }
        }
        if let Some(ask) = self.clip.ask() {
            return Some(Say::Read(ask));
        }
        let save = self.save.as_mut()?;
        match save.next(&self.clip) {
            Ok(Some(Say::Saved(sums))) => {
                self.save = None;
                Some(Say::Saved(sums))
            }
            Ok(say) => say,
            Err(e) => {
                self.save = None;
                Some(Say::Failed(reason(&e)))
            }
        }
    }
}
impl Save {
    fn next(&mut self, clip: &Clip) -> Result<Option<Say>> {
        let Some(pack) = &mut self.pack else {
            let all = take(&mut self.get, &mut self.list, IMAGE_LIMIT + 1)?;
            ensure!(self.list.len() <= IMAGE_LIMIT, "more than announced");
            if !all {
                return Ok(None);
            }
            let list = entries(&self.list)?;
            let total = list.iter().map(|e| e.size).sum();
            let pack = Pack::new(list)?;
            let name = pack.name.clone();
            self.get = clip.files(&self.theirs, 0, total)?;
            self.pack = Some(pack);
            return Ok(Some(Say::Save(name)));
        };
        if pack.ended {
            return Ok(Some(Say::Saved(std::mem::take(&mut pack.sums))));
        }
        let mut some = vec![];
        let all = take(&mut self.get, &mut some, SOME)?;
        let mut out = pack.add(&some);
        if all {
            ensure!(pack.complete(), "the files ended early");
            out.extend(pack.end());
        }
        Ok((!out.is_empty() || all).then_some(Say::Part(out)))
    }
}

/// One file as it is, or a ZIP of several, made while they come. Nothing in it
/// is packed smaller.
struct Pack {
    name: String,
    zip: bool,
    list: VecDeque<Entry>,
    /// What is still to come of the first.
    left: u64,
    begun: bool,
    crc: crc32fast::Hasher,
    at: u32,
    sums: Vec<(u32, u32)>,
    written: u64,
    /// The ZIP's table of contents.
    table: Vec<u8>,
    count: u16,
    ended: bool,
}
impl Pack {
    fn new(list: Vec<Entry>) -> Result<Self> {
        let zip = list.len() != 1 || list[0].folder;
        let names: usize = list.iter().map(|e| 200 + 2 * e.path.len()).sum();
        let size = list.iter().map(|e| e.size).sum::<u64>() + names as u64;
        let fits = list.len() < 0xFFFF && size < u64::from(u32::MAX);
        ensure!(!zip || fits, "a browser can save up to 4 GB or 65,000 files at once");
        // The other side's list, so a path of one file may still have folders.
        let last = |e: &Entry| e.path.rsplit('/').next().unwrap_or_default().to_owned();
        let name = match &list[..] {
            [one] if zip => format!("{}.zip", last(one)),
            [one] => last(one),
            // A single folder and what is in it.
            [top, rest @ ..] if rest.iter().all(|e| e.path.starts_with(&format!("{}/", top.path))) => {
                format!("{}.zip", last(top))
            }
            _ => "Files.zip".into(),
        };
        Ok(Self {
            name,
            zip,
            list: list.into(),
            left: 0,
            begun: false,
            crc: Default::default(),
            at: 0,
            sums: vec![],
            written: 0,
            table: vec![],
            count: 0,
            ended: false,
        })
    }
    fn add(&mut self, mut b: &[u8]) -> Vec<u8> {
        let mut out = vec![];
        while let Some(e) = self.list.front() {
            if !self.begun {
                (self.begun, self.left) = (true, e.size);
                (self.at, self.crc) = ((self.written + out.len() as u64) as u32, Default::default());
                if self.zip {
                    out.extend(b"PK\x03\x04");
                    out.extend(header(e, 0));
                    out.extend(title(e));
                }
            }
            let (some, rest) = b.split_at(b.len().min(self.left.try_into().unwrap_or(usize::MAX)));
            self.crc.update(some);
            out.extend(some);
            self.left -= some.len() as u64;
            b = rest;
            if self.left > 0 {
                break;
            }
            let crc = std::mem::take(&mut self.crc).finalize();
            if self.zip {
                self.sums.push((self.at + 14, crc));
                self.table.extend(b"PK\x01\x02\x14\x03");
                self.table.extend(header(e, crc));
                // No comment, first disk, and Unix's rights with the kind of file.
                self.table.extend([0; 6]);
                let mode: u32 = if e.folder { 0o40755 << 16 | 0x10 } else { 0o100644 << 16 };
                self.table.extend(mode.to_le_bytes());
                self.table.extend(self.at.to_le_bytes());
                self.table.extend(title(e));
                self.count += 1;
            }
            self.list.pop_front();
            self.begun = false;
        }
        self.written += out.len() as u64;
        out
    }
    fn complete(&self) -> bool {
        self.list.is_empty()
    }
    fn end(&mut self) -> Vec<u8> {
        self.ended = true;
        if !self.zip {
            return vec![];
        }
        let mut out = std::mem::take(&mut self.table);
        let size = out.len() as u32;
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend(self.count.to_le_bytes());
        out.extend(self.count.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend((self.written as u32).to_le_bytes());
        out.extend([0; 2]);
        out
    }
}
/// What a file's own header and its line in the table share: version, flags
/// (names are UTF-8), stored, a date, sum, sizes, lengths.
fn header(e: &Entry, crc: u32) -> Vec<u8> {
    let mut out = vec![20, 0, 0, 8, 0, 0, 0, 0, 0x21, 0];
    for n in [crc, e.size as u32, e.size as u32] {
        out.extend(n.to_le_bytes());
    }
    out.extend(((e.path.len() + usize::from(e.folder)) as u16).to_le_bytes());
    out.extend(9u16.to_le_bytes());
    out
}
/// The name, and when it was last changed as Unix counts.
fn title(e: &Entry) -> Vec<u8> {
    let mut out = e.path.clone().into_bytes();
    if e.folder {
        out.push(b'/');
    }
    out.extend(b"UT\x05\0\x01");
    out.extend((e.modified as u32).to_le_bytes());
    out
}
#[cfg(test)]
pub(crate) fn name(list: Vec<Entry>) -> String {
    Pack::new(list).unwrap().name
}
