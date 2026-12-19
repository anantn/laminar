//! Serial Rust viewer. The platform owns the event loop and credential storage.
use super::*;
pub use super::{
    game::{Feel, Pad},
    input::{as_key, linux_key, mapped_key, physical_key, special_key},
    pair::{discovery, peer},
};
#[cfg(not(target_vendor = "apple"))]
pub use laminar_laminar::{Movie, Patch, VideoDecoder};
use std::ffi::c_void;

/// A connect that got no answer, in plain words. `unreachable` in
/// clients/apple/Computers.swift says the same.
pub fn unreachable(cause: &str, address: &str) -> Option<String> {
    let cause = cause.to_ascii_lowercase();
    let silent = [
        "timed out",
        "refused",
        "unreachable",
        "no route",
        "lookup",
        // Windows says nothing of a lookup when it doesn't find a name.
        "os error 11001",
        "os error 11002",
        "os error 11004",
        "os error 10060",
        "os error 10061",
        "os error 10065",
        "os error 10051",
    ];
    silent.iter().any(|s| cause.contains(s)).then(|| unanswered(address))
}
fn unanswered(address: &str) -> String {
    let host = address.rsplit_once(':').map_or(address, |(h, _)| h).trim_matches(['[', ']']);
    format!("{} {}", crate::tr!("Can’t reach {host}.", host = host), advice(address))
}
/// What to check when nothing answers at `address`.
pub fn advice(address: &str) -> &'static str {
    let host = address.rsplit_once(':').map_or(address, |(h, _)| h).trim_matches(['[', ']']);
    let parts: Vec<u32> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    let tailnet = (parts.len() == 4 && parts[0] == 100 && (64..=127).contains(&parts[1]))
        || host.ends_with(".ts.net");
    if tailnet {
        crate::tr!("It’s a Tailscale address: this device needs Tailscale turned on, and the computer has to be online.")
    } else {
        crate::tr!("Check that it’s awake, that Laminar there shares on this network, and that the address is right. If it shares over Tailscale only, use its Tailscale address on a device with Tailscale.")
    }
}
/// What to say about an answer to `Viewer::knock`: nothing if the code shows
/// now. `requestCode` in clients/apple/Computers.swift says the same.
pub fn knocked(answer: i32, address: &str) -> String {
    match answer {
        0 => crate::tr!("End this session to pair another device.").into(),
        1 => String::new(),
        2 => crate::texts::said(pair::FULL),
        3 => crate::tr!("No code is showing. Open one in Laminar on that computer, or try again in 30 seconds.").into(),
        4 => crate::tr!("That computer is on, but Laminar didn’t answer. Try again, or open a code there.").into(),
        _ => unanswered(address),
    }
}
/// The port of a host that wasn't given one, on every kind of computer.
/// cbindgen:ignore
pub const PORT: u16 = 8789;
/// What hosts used before 22 December 2026: a Mac, and a Windows PC. Those
/// already set up keep theirs. An address saved without a port means the first.
pub const OLD_PORTS: [u16; 2] = [49761, 49790];

/// The address to dial for what someone typed. Without a port, the ports a
/// host may have are tried, all at once. If none answers it is the usual one,
/// which can take a few seconds for a name with several addresses. Blocks: not
/// for the thread that draws.
pub fn find(typed: &str) -> String {
    find_at(typed, &[PORT, OLD_PORTS[0], OLD_PORTS[1]], |a| Viewer::knock(a) >= 0)
}
fn find_at(typed: &str, ports: &[u16], laminar: impl Fn(&str) -> bool) -> String {
    let typed = typed.trim();
    let bare_v6 = typed.matches(':').count() > 1 && !typed.starts_with('[');
    let host = if bare_v6 { format!("[{typed}]") } else { typed.to_owned() };
    if !bare_v6 && typed.contains(':') && !typed.ends_with(']') {
        return host;
    }
    let all: Vec<_> = ports.iter().map(|p| format!("{host}:{p}")).collect();
    let (tell, answers) = std::sync::mpsc::channel();
    for (i, address) in all.iter().cloned().enumerate() {
        let tell = tell.clone();
        std::thread::spawn(move || tell.send((i, Viewer::reachable(&address) == 1)));
    }
    drop(tell);
    let mut open = Vec::new();
    // Silent ports can take seconds. One that answers is known at once, and
    // the others of the same computer are hardly later.
    let mut wait = Duration::from_secs(10);
    while let Ok((i, up)) = answers.recv_timeout(wait) {
        if up {
            open.push(i);
            wait = Duration::from_millis(100);
        }
    }
    open.sort();
    let open: Vec<_> = open.into_iter().map(|i| &all[i]).collect();
    // Another program can have one of these ports. Asking may open a code on
    // the host, so only when there is a choice.
    let sure = open.len() > 1;
    open.iter().find(|a| !sure || laminar(a)).or(open.first()).unwrap_or(&&all[0]).to_string()
}
#[cfg(not(target_family = "wasm"))]
#[test]
fn a_typed_name_finds_the_host_whatever_its_port() -> Result<()> {
    let open = || std::net::TcpListener::bind("127.0.0.1:0");
    let (a, b, shut) = (open()?, open()?, open()?);
    let [a_port, b_port, c_port] = [&a, &b, &shut].map(|l| l.local_addr().unwrap().port());
    drop(shut);
    let never = |_: &str| panic!("asked, though only one port answers");
    // What was typed with a port stays as it is.
    for (typed, to) in [(" desk.local:5000 ", "desk.local:5000"), ("[fd7a::1]:5000", "[fd7a::1]:5000")] {
        assert_eq!(find_at(typed, &[a_port], never), to);
    }
    assert_eq!(find_at("127.0.0.1", &[c_port, a_port], never), format!("127.0.0.1:{a_port}"));
    // Nothing answers: the usual port, for the message about it.
    assert_eq!(find_at("127.0.0.1", &[c_port], never), format!("127.0.0.1:{c_port}"));
    assert_eq!(find_at("::1", &[c_port], never), format!("[::1]:{c_port}"));
    // Something else has the first port.
    let second = format!("127.0.0.1:{b_port}");
    assert_eq!(find_at("127.0.0.1", &[a_port, b_port], |a| a == second), second);
    assert_eq!(find_at("127.0.0.1", &[a_port, b_port], |_| false), format!("127.0.0.1:{a_port}"));
    Ok(())
}

/// The Lost sheet's words once a stream that ran is gone and REDIAL_FOR_MS
/// of dialing again didn't bring it back. `lostText` in
/// clients/apple/Client.swift and Android's Lost say the same.
pub fn lost_text(host: &str) -> String {
    const { assert!(crate::REDIAL_FOR_MS == 60_000, "the words say a minute") };
    crate::tr!(
        "The network dropped and didn’t come back within a minute. Your session stays open on {host} for 5 minutes.",
        host = host
    )
}
/// Why pairing with a typed code failed.
pub fn unpaired(cause: &str, address: &str, name: &str) -> String {
    // A cause can carry what was being done before it.
    let known = [pair::FULL, pair::BUSY, pair::UNAVAILABLE].into_iter().chain(pair::ASK_ENDS);
    if let Some(plain) = known.into_iter().find(|p| cause.ends_with(p)) {
        return crate::texts::said(plain);
    }
    if cause.contains("incompatible") {
        return crate::tr!("{name} runs another version of Laminar. Update both, then pair again.", name = name);
    }
    unreachable(cause, address)
        .unwrap_or_else(|| crate::tr!("That code didn’t work. Check it, or get a new one on {name}.", name = name))
}

/// Pairing by [crate::NEW_CODE] ended because the computer is too old for it:
/// ask for the code it shows itself (`Viewer::knock`).
pub fn shows_its_own(cause: &str) -> bool {
    // As the connect gave it, or as `unpaired` said it.
    cause.ends_with(pair::ASK_OLD) || cause == crate::texts::said(pair::ASK_OLD)
}
/// The person gave up on a connect that shows a code. Any thread.
#[cfg(not(target_family = "wasm"))]
pub fn stop_asking() {
    crate::ffi::live_stop_asking();
}

static NAME: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// Phones are all "localhost": the app knows a better name.
pub fn call_me(name: &str) {
    name.clone_into(&mut NAME.lock().unwrap());
}
/// What this device is called, as computers get to hear it.
pub fn device_name() -> String {
    let given = NAME.lock().unwrap().clone();
    if !given.is_empty() {
        return given;
    }
    #[cfg(windows)]
    return std::env::var("COMPUTERNAME").unwrap_or_default();
    #[cfg(unix)]
    {
        let mut name = [0u8; 256];
        unsafe { libc::gethostname(name.as_mut_ptr().cast(), 255) };
        String::from_utf8_lossy(name.split(|b| *b == 0).next().unwrap_or_default()).into_owned()
    }
    #[cfg(not(any(unix, windows)))]
    String::new()
}
/// What a paired phone gave a new device ([crate::vouch::Invite::poll]).
#[derive(Default, Debug)]
pub struct Granted {
    /// The phone's name.
    pub by: String,
    pub added: Vec<GrantedHost>,
    /// Computers it couldn't add, each with the reason.
    pub failed: Vec<(String, String)>,
}
#[derive(Default, Debug)]
pub struct GrantedHost {
    pub name: String,
    pub addresses: Vec<String>,
    /// As `saved` in [Viewer::dial].
    pub saved: Vec<u8>,
}
pub fn granted(text: &str) -> Option<Granted> {
    use base64ct::{Base64, Encoding};
    let all: serde_json::Value = serde_json::from_str(text).ok()?;
    let word = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
    let added = all["added"].as_array()?.iter().filter_map(|c| {
        Some(GrantedHost {
            name: word(&c["name"]),
            addresses: c["addresses"].as_array()?.iter().map(word).collect(),
            saved: Base64::decode_vec(c["saved"].as_str()?).ok()?,
        })
    });
    let failed = all["failed"].as_array()?.iter().map(|f| (word(&f["name"]), word(&f["why"])));
    Some(Granted { by: word(&all["by"]), added: added.collect(), failed: failed.collect() })
}

pub trait Controllers {
    fn sample(&self, slot: usize) -> Option<Pad>;
    fn rumble(&mut self, slot: usize, strength: u8, ms: u8);
    /// Whatever a rumble can't say. Only from hosts that present more than an
    /// ordinary pad.
    fn feel(&mut self, slot: usize, feel: Feel);
}

// The same synchronous registration supplies Hello and the wire polling loop.
extern "C" fn poll(ctx: *mut c_void, live: *mut Live) {
    // Only called by Viewer::controllers with both exclusive borrows alive.
    let (pads, l) = unsafe { (&mut *ctx.cast::<&mut dyn Controllers>(), &mut *live) };
    for i in 0..4 {
        let mut pad = pads.sample(i).unwrap_or_default();
        pad.index = i as u8;
        game::live_pad(l, &mut pad);
        let pulse = game::live_rumble(l, pad.index, 0, 0);
        if pulse > 0 {
            pads.rumble(i, (pulse >> 8) as u8, pulse as u8);
        }
        let mut feel = Feel { index: i as u8, ..Default::default() };
        while game::live_feel(l, &mut feel) > 0 {
            pads.feel(i, feel);
        }
    }
}

pub(super) fn desktop() -> Live {
    let mut l = Live::new(false);
    l.adapter.poll = Some(poll);
    l.game.hz = 60;
    l.lean = true;
    NAME.lock().unwrap().clone_into(&mut l.gate.asks.name);
    l
}

/// The window is on a Wayland desktop, through this `wl_display`: its clipboard
/// is used instead of an X11 one. Null before that connection closes, which it
/// may not do after a false: the desktop doesn't answer, and a thread waits for it.
///
/// # Safety
/// It stays open until this is called with null.
#[cfg(target_os = "linux")]
pub unsafe fn wayland(display: *mut c_void) -> bool {
    crate::clip::WAYLAND.store(display, std::sync::atomic::Ordering::Release);
    !display.is_null() || crate::clip::wayland::end()
}

/// This device's clipboard. A session goes on without one.
pub fn clipboard() -> Option<crate::clip::Clip> {
    #[cfg(not(any(target_family = "wasm", target_os = "tvos")))]
    return crate::clip::shared(None).unwrap_or_else(|e| {
        eprintln!("no clipboard: {e:#}");
        None
    });
    #[cfg(any(target_family = "wasm", target_os = "tvos"))]
    None
}

pub struct Viewer(Live, bool);

/// A viewer connected without its decoder (see [Viewer::dial]). It holds
/// no decoder, window or device, only the session's state and sockets, so
/// it may move from the thread that dialled to the one that streams, as the
/// Apple viewer's session queue already does with the same state.
pub struct Dialed(Viewer);
unsafe impl Send for Dialed {}
impl Dialed {
    /// Ready to stream, decoding with `decoder`.
    pub fn viewer(self, #[cfg(not(target_vendor = "apple"))] decoder: Box<dyn VideoDecoder>) -> Viewer {
        #[allow(unused_mut)]
        let mut v = self.0;
        #[cfg(not(target_vendor = "apple"))]
        v.0.rx.set_decoder(decoder);
        v
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        live_close(&mut self.0);
    }
}
impl Viewer {
    /// Ask the host to show a pairing code. 1 shown, 2 full, 3 no code, 4 it
    /// is there but didn't say, else unknown.
    pub fn knock(addr: &str) -> i32 {
        let answer = std::ffi::CString::new(addr).map_or(-1, |a| unsafe { live_knock(a.as_ptr()) });
        if answer < 0 && Self::reachable(addr) == 1 { 4 } else { answer }
    }
    /// A quiet probe: 1 if the host answers, else 0. Never asks for a code.
    pub fn reachable(addr: &str) -> i32 {
        std::ffi::CString::new(addr).map_or(0, |a| unsafe { live_reachable(a.as_ptr()) })
    }
    /// What to show for `offer`: the program chosen for this computer stays, as the
    /// last known (`before`), when it isn't open there now. The host opens it.
    pub fn startable(mut offer: Vec<(String, String)>, before: &[(String, String)], chosen: &str) -> Vec<(String, String)> {
        if chosen.starts_with("app:") && offer.iter().all(|l| l.0 != chosen) {
            offer.extend(before.iter().find(|l| l.0 == chosen).cloned());
        }
        offer
    }
    /// What a paired computer can start in now, as id and name, without connecting
    /// to it. None: no answer, or a host that is too old for the question.
    pub fn offer(addr: &str, saved: &[u8]) -> Option<crate::pair::Offer> {
        let to = addr.to_socket_addrs().ok()?.find(|a| crate::pair::allowed(a.ip()))?;
        let tcp = std::net::TcpStream::connect_timeout(&to, Duration::from_secs(2)).ok()?;
        let (launchers, monitors) = crate::pair::ask_offer(tcp, saved).ok()?;
        Some((crate::launch::accept(&launchers), crate::monitors::named(monitors)))
    }
    /// One more monitor of the computer this viewer streams from: the address to stream it
    /// from. It takes a few seconds, as a second host starts there.
    pub fn beside(addr: &str, saved: &[u8], monitor: &str) -> anyhow::Result<std::net::SocketAddr> {
        let mut to = addr
            .to_socket_addrs()?
            .find(|a| crate::pair::allowed(a.ip()))
            .context("private address required")?;
        let tcp = std::net::TcpStream::connect_timeout(&to, Duration::from_secs(2))?;
        to.set_port(crate::pair::ask_beside(tcp, saved, monitor)?);
        Ok(to)
    }
    pub fn connect(
        addr: &str,
        code: &str,
        saved: &mut Vec<u8>,
        display: Option<[u32; 3]>,
        // Connect-time screen choice: 1 streams the host's own screen, 0 (the
        // default) asks for a separate display sized to `display`, 2 asks for
        // that display alone: the host turns its own monitors off for the
        // session and restores them afterwards (Windows hosts).
        screen: u32,
        // Keep the host's speakers playing; false (the default) mutes them
        // for the session and the host restores them afterwards.
        host_speakers: bool,
        max_bps: u32,
        game_hz: Option<u32>,
        // A person's own connect, which takes the session from another
        // viewer. Automatic reconnects pass false and wait while it is busy.
        takeover: bool,
        compare: extern "C" fn(i32, *const c_char, u32) -> i32,
        #[cfg(not(target_vendor = "apple"))] decoder: Box<dyn VideoDecoder>,
    ) -> Result<Self> {
        let mut l = desktop();
        if cfg!(test) {
            l.clip = clipboard();
            // A test viewer that asks as a phone does: a size in points, wanted at 2x.
            if std::env::var_os("SCREEN_PHONE").is_some() {
                l.desktop_scale = 2;
            }
        }
        live_pairing(&mut l, Some(compare), 0);
        #[cfg(not(target_vendor = "apple"))]
        {
            l.decoder = Some(decoder);
        }
        let start_in = if cfg!(test) { std::env::var("SCREEN_START").unwrap_or_default() } else { String::new() };
        Self::open(l, addr, code, saved, display, screen, host_speakers, max_bps, game_hz, takeover, &start_in, "")
    }
    /// The same connect, without the decoder, so it can run on a thread of
    /// its own while the window stays responsive. `compare` is called on
    /// that thread. Hand the result to [Dialed::viewer] with the decoder
    /// before streaming; `av1` says whether that decoder decodes AV1.
    #[allow(clippy::too_many_arguments)]
    pub fn dial(
        addr: &str,
        code: &str,
        saved: &mut Vec<u8>,
        display: Option<[u32; 3]>,
        screen: u32,
        host_speakers: bool,
        max_bps: u32,
        game_hz: Option<u32>,
        takeover: bool,
        // With takeover: the id of the launcher to open there, from
        // `launchers`, or empty for the plain desktop.
        start_in: &str,
        // With screen 1: the id of the monitor to show, from `monitors`, or
        // empty for the main one.
        monitor: &str,
        compare: extern "C" fn(i32, *const c_char, u32) -> i32,
        av1: bool,
    ) -> Result<Dialed> {
        let mut l = desktop();
        l.clip = clipboard();
        l.monitor = monitor.into();
        live_pairing(&mut l, Some(compare), 0);
        #[cfg(not(target_vendor = "apple"))]
        {
            l.decoder_av1 = av1;
        }
        #[cfg(target_vendor = "apple")]
        let _ = av1;
        Self::open(l, addr, code, saved, display, screen, host_speakers, max_bps, game_hz, takeover, start_in, "").map(Dialed)
    }
    #[allow(clippy::too_many_arguments)]
    fn open(
        mut l: Live,
        addr: &str,
        code: &str,
        saved: &mut Vec<u8>,
        display: Option<[u32; 3]>,
        screen: u32,
        host_speakers: bool,
        max_bps: u32,
        game_hz: Option<u32>,
        takeover: bool,
        start_in: &str,
        rendezvous: &str,
    ) -> Result<Self> {
        l.reports.desktop = display.is_some();
        l.host_speakers = host_speakers;
        l.takeover = takeover;
        l.fresh_only = fresh_dial();
        l.start_in = start_in.into();
        l.max_bps = max_bps;
        l.game.hz = game_hz.unwrap_or(if display.is_some() { 0 } else { 60 });
        ensure!(matches!(l.game.hz, 0 | 60 | 120), "expected 60 or 120 Hz");
        let [width, height, scale] = display.unwrap_or([1920, 1080, 1]);
        let mut s = Settings {
            width,
            height,
            scale,
            pc_screen: if display.is_none() { 1 } else { screen.min(2) },
            phone_session: 0,
            relay: 0,
            mirror: 0,
            saved: [0; 8192],
            length: saved.len(),
        };
        s.saved.get_mut(..s.length).context("vault too large")?.copy_from_slice(saved);
        let connected = l.connect(addr, code, "", rendezvous, &mut s);
        *saved = s.credentials()?.to_vec();
        connected.map_err(|e| match pair::ASK_ENDS.contains(&l.path) || !rendezvous.is_empty() && !l.path.is_empty() {
            true => anyhow!(l.path),
            false => e,
        })?;
        *saved = s.credentials()?.to_vec();
        Ok(Self(l, s.mirror != 0))
    }
    /// The next connect only changes the size, so a host that can keeps the
    /// session's display for it.
    pub fn resizing(&mut self) {
        crate::ffi::live_reconfigure(&mut self.0);
    }
    /// The way the pictures take: `direct LAN`, `tailnet` or `internet, direct`.
    pub fn path(&self) -> &str {
        self.0.path
    }
    /// The host is a Mac (from hosts that say so).
    pub fn mac_host(&self) -> bool {
        self.0.remote_mac
    }
    /// The host offers a display at the viewer's size, but couldn't set it up
    /// this time and shows its own screen instead.
    pub fn screen_failed(&self) -> bool {
        self.0.screen_failed
    }
    /// The screen choices that do something on this host, one bit for each
    /// value of `screen` in `connect`. 0 if the host is too old to say.
    pub fn screens(&self) -> u32 {
        self.0.screens
    }
    /// The host's own monitors, the main one first. Empty if it doesn't say.
    pub fn monitors(&self) -> &[crate::monitors::Monitor] {
        &self.0.monitors
    }
    /// Those that another window can show beside this one's picture (`beside`).
    pub fn further(&self) -> &[crate::monitors::Monitor] {
        &self.0.further
    }
    /// The launchers the host can open, as id and name.
    pub fn launchers(&self) -> &[(String, String)] {
        &self.0.launchers
    }
    /// The host is a Windows PC.
    pub fn windows_host(&self) -> bool {
        self.0.remote_windows
    }
    pub fn physical_keys(&self) -> bool {
        self.0.negotiated.has(PhysicalKeys)
    }
    /// A shortcut of the person's own: its keys (USB usages, modifiers
    /// first) pressed together on the host. False when nothing was sent.
    pub fn combo(&mut self, keys: &[u16]) -> bool {
        self.0.timing.controlling && self.0.combo(keys)
    }
    /// The host knows that no program there is reading a controller.
    pub fn pad_idle(&self) -> bool {
        self.0.timing.pad_idle
    }
    /// Milliseconds since the host's last sign of life (see Redial).
    pub fn silent_ms(&self) -> u64 {
        crate::clock().saturating_sub(self.0.consent) / 1_000_000
    }
    /// Just back from a long outage (see Redial).
    pub fn recovering(&self) -> bool {
        self.0.recovering()
    }
    /// What Redial needs to know of this session.
    pub fn redial_state(&self) -> Heard {
        Heard::of(&self.0)
    }
    pub fn report_id(&self) -> u64 {
        self.0.reports.host_id
    }
    /// Log each picture's timing into `dir`.
    pub fn log_frames(&mut self, dir: &std::path::Path) {
        self.0.log_frames(dir, self.report_id());
    }
    /// When a picture was given to the display and when it was seen, 0 if unknown.
    pub fn shown(&mut self, generation: u32, submitted: u64, shown: u64) {
        self.0.frames.shown(generation, submitted, shown);
    }
    /// A decoder on a thread of its own took a picture at `asked` and finished
    /// it at `done`. To be told before the picture of `s` is `shown`.
    pub fn decoded(&mut self, s: &mut Sample, asked: u64, done: u64) {
        s.decoded = s.decoded.max(done);
        self.0.frames.finished(asked, done);
    }
    /// This viewer's clock, the one its timing rows use.
    pub fn now() -> u64 {
        clock()
    }
    pub fn mirrored(&self) -> bool {
        self.0.remote_windows || self.1
    }
    pub fn frame_row(s: &Sample) -> String {
        // Timestamp immediately after Present. Submission, not scanout.
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},0",
            s.scene,
            s.id,
            s.generation,
            s.capture,
            s.arrival,
            s.decoded,
            s.offset,
            s.rtt,
            s.bytes,
            s.exact,
            s.loss,
            clock()
        )
    }
    pub fn name(&self) -> &str {
        self.0.computer.to_str().unwrap_or_default()
    }
    pub fn size(&self) -> (u32, u32) {
        (self.0.w, self.0.h)
    }
    /// A new session replaces this one: close it without Leave, so its
    /// close never waits for a host that already let it go (live_abandon).
    pub fn abandon(&mut self) {
        super::ffi::live_abandon(&mut self.0);
    }
    pub fn step(&mut self) -> Result<bool> {
        let r = self.0.step();
        if let Err(e) = &r {
            self.0.timing.failed = true;
            self.0.frames.ended(super::clock(), e);
        }
        Ok(r? > 0)
    }
    /// Rests until a packet arrives, one of `bells` can be read (-1 is none),
    /// or this session has something due: `most` at the longest, and never
    /// over 5 ms.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn rest(&self, bells: [i32; 2], most: Duration) {
        let packets = self.0.link.as_ref().map_or(-1, |l| l.media.waiting());
        let ns = super::ffi::live_wait_ns(&self.0).min(most.as_nanos() as u64);
        let mut fds = [packets, bells[0], bells[1]].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        let wait = libc::timespec { tv_sec: 0, tv_nsec: ns as _ };
        unsafe { libc::ppoll(fds.as_mut_ptr(), 3, &wait, std::ptr::null()) };
    }
    pub fn layers(&mut self, base: &mut [u8], video: &mut [u8], s: &mut Sample) -> Result<bool> {
        Ok(self.0.layers(base, video, s)? > 0)
    }
    /// From now on `layers` only writes the tiles of `base` that changed, so it
    /// always needs the same one.
    pub fn keep_base(&mut self) {
        self.0.rx.keep_base();
    }
    /// Fewer parts to upload, for a comparison by the processor.
    pub fn compare_base(&mut self) {
        self.0.rx.compare_base();
    }
    /// The parts of `base` to upload, as x, y, w, h: what changed since the last call.
    pub fn changed(&mut self) -> Vec<[usize; 4]> {
        areas(self.0.rx.take_changed())
    }
    /// Round trip (ms), bytes received and the mark in the bar (2 all well,
    /// 1 rough), for status displays.
    pub fn link(&self) -> (f32, u64, u8) {
        let t = &self.0.timing;
        (t.rtt as f32 / 1e6, t.bytes, 2 - u8::from(self.0.frames.felt.rough(clock())))
    }
    /// Outgoing datagrams on the selected path dropped so far by a full send
    /// queue or a missing route.
    pub fn send_drops(&self) -> u64 {
        self.0.link.as_ref().map_or(0, |l| l.media.dropped.get())
    }
    pub fn cursor(&mut self) -> Option<(Sprite, Vec<u8>)> {
        self.0.timing.sprite.take()
    }
    /// For [crate::touch::Touch], which sends its own actions.
    pub fn live(&mut self) -> &mut Live {
        &mut self.0
    }
    pub fn input(&mut self, mut a: Action) -> Result<()> {
        if self.0.timing.controlling {
            ensure!(a.valid() && live_input(&mut self.0, &mut a) >= 0, "input failed");
        }
        Ok(())
    }
    /// Send the movement that is due, while a decoder keeps `step` waiting.
    pub fn moves(&mut self) -> Result<()> {
        if self.0.ready() && self.0.timing.controlling {
            self.0.send_motion(super::clock())?;
            self.0.flush()?;
        }
        Ok(())
    }
    /// Files dropped where the host was just clicked. False if it takes none.
    pub fn dropped(&self, files: Vec<std::path::PathBuf>) -> bool {
        let Some(clip) = self.0.clip.as_ref().filter(|_| self.0.takes_copies()) else { return false };
        clip.paste(crate::clip::Copied { files, ..Default::default() })
    }
    pub fn controllers(&mut self, mut pads: &mut dyn Controllers) {
        unsafe { caps::live_poll_controllers(&mut self.0, std::ptr::from_mut(&mut pads).cast()) }
    }
    /// Playout counters since the stream opened (decoded, concealed, late,
    /// underruns); zero before the first packet.
    pub fn audio_stats(&self) -> [u64; 4] {
        let s = self
            .0
            .audio
            .as_ref()
            .and_then(|a| a.rx.as_ref())
            .map(|rx| rx.stats)
            .unwrap_or_default();
        [s.decoded, s.concealed, s.late, s.underruns]
    }
    /// The host has a virtual microphone for this viewer's voice.
    pub fn microphone(&self) -> bool {
        self.0.negotiated.has(Microphone)
    }
    /// Tells the host whether the person has it switched on, on every pass.
    pub fn mic_switch(&mut self, on: bool) {
        crate::sound::live_microphone(&mut self.0, on.into());
    }
    /// Whether an app on the host listens to that microphone. None: it can't tell.
    pub fn listening(&mut self) -> Option<bool> {
        match crate::sound::live_mic_use(&mut self.0, -1) {
            -1 => None,
            on => Some(on == 1),
        }
    }
    /// Mono 48 kHz while the microphone is on; empty once when it goes off.
    pub fn speak(&mut self, pcm: &[f32]) -> Result<()> {
        self.0.speak(pcm)
    }
    /// The host turns speech into text and types it.
    pub fn dictation(&self) -> bool {
        self.0.negotiated.has(HostDictation)
    }
    /// Begin, or settle the last words and end.
    pub fn dictate(&mut self, on: bool) -> Result<()> {
        self.0.dictate(on).map(|_| ())
    }
    /// Mono 48 kHz while dictating.
    pub fn say(&mut self, pcm: &[f32]) -> Result<()> {
        self.0.say(pcm)
    }
    /// When it changed: 1 getting ready, 2 listening, 0 off, with what was
    /// heard and not typed yet, or why it stopped.
    pub fn heard(&mut self) -> Option<(u8, String)> {
        self.0.heard_words()
    }
    /// The milliseconds of sound to keep ready, asked on every pass right before `audio`.
    /// `kept`: what was ready after the last pass, if the app keeps more than asked, else 0.
    pub fn sound_ahead(&mut self, kept: u32) -> u32 {
        self.0.audio.as_mut().map_or(20, |a| a.ahead(clock(), kept))
    }
    pub fn audio(&mut self, pcm: &mut [f32; 960]) -> Result<()> {
        if self.0.audio.as_ref().context("closed")?.rx.is_none() {
            self.0.audio_route(true)?;
        }
        self.0.audio.as_mut().unwrap().rx.as_mut().unwrap().render(clock(), pcm);
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn desktop_pair_resize_and_reports() -> Result<()> {
    // Real loopback transport with an in-memory host. Never call an OS input sink.
    extern "C" fn compare(_: i32, _: *const c_char, _: u32) -> i32 {
        1
    }
    extern "C" fn inject(_: *mut c_void, _: Action) -> bool {
        false
    }
    extern "C" fn locked() -> bool {
        false
    }
    let dir = tempfile::tempdir()?;
    let mut saved = Vec::new();
    let mut host_settings = crate::tests::settings(0, 0);
    let mut ids = vec![];
    for display in [[1920, 1080, 1], [3440, 1440, 1], [1280, 720, 2]] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let code = if saved.is_empty() { "12345678" } else { "" };
        std::thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(|| -> Result<()> {
                let mut host = Live::new(true);
                host.reports.dir = Some(dir.path().to_owned());
                host.listener.set(listener);
                host.adapter.inject = Some(inject);
                host.adapter.locked = Some(locked);
                host.gate.ui.automatic = true;
                host.connect(&addr, code, "", "", &mut host_settings)?;
                assert_eq!(
                    [host_settings.width, host_settings.height, host_settings.scale],
                    display
                );
                assert_eq!(host.game.hz, 0);
                // The connect-time sound choice reaches the host; absent means mute.
                let speakers = display[0] == 3440;
                assert_eq!(crate::game::live_speakers(&mut host, -1), i32::from(speakers));
                assert!(host.negotiated.has(PhysicalKeys));
                let start = Instant::now();
                let mut ready = false;
                let mut received = vec![];
                while received.len() < 2 {
                    ensure!(start.elapsed() < Duration::from_secs(5), "timeout");
                    if host.step()? > 0 && !ready {
                        assert_eq!(live_controlling(&mut host, 1), 1);
                        ready = true;
                    }
                    while let Some(a) = host.inputs.pop_front() {
                        received.push((a.kind, a.key));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(received, [(11, 227), (12, 227)]);
                live_close(&mut host);
                Ok(())
            });
            let mut client = Viewer::connect(
                &addr,
                code,
                &mut saved,
                Some(display),
                0,
                display[0] == 3440,
                2_000_000,
                None,
                false,
                compare,
            )?;
            assert!(client.physical_keys() && !client.mirrored());
            assert_eq!(client.size(), (display[0], display[1]));
            let id = client.report_id();
            assert!(id > 0 && !ids.contains(&id));
            ids.push(id);
            let start = Instant::now();
            let mut sent = false;
            while !server.is_finished() {
                ensure!(start.elapsed() < Duration::from_secs(6), "timeout");
                if client.step().is_err() {
                    break;
                }
                if client.0.timing.controlling && !sent {
                    for kind in [11, 12] {
                        client.input(Action { kind, key: 227, ..Default::default() })?;
                    }
                    sent = true;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            server.join().unwrap()?;
            // The host's decisions are in its frame file now.
            assert!(dir.path().join(format!("{id}.host.0.frames.zst")).is_file());
            Ok(())
        })?;
        assert!(!saved.is_empty());
    }
    Ok(())
}

const LAST_DIAL: std::time::Duration = std::time::Duration::from_secs(5);
thread_local! {
    static FRESH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// On a Redial's thread: this dial is fresh only (Hello::fresh). The dial
/// functions read it, so no viewer's dial needs another argument.
pub fn fresh_dial() -> bool {
    FRESH.get()
}
/// A session as Redial sees it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Heard {
    /// Since the host's last sign of life (Viewer::silent_ms).
    pub silent_ms: u64,
    /// Since its last packet of any kind.
    pub quiet_ms: u64,
    /// Just back from a long outage (Viewer::recovering).
    pub recovering: bool,
    /// The host offered fresh_dial.
    pub fresh: bool,
}
impl Heard {
    pub(crate) fn of(l: &Live) -> Self {
        let now = crate::clock();
        let silent_ms = now.saturating_sub(l.consent) / 1_000_000;
        // Any datagram counts, an answer from a STUN or TURN server too: a
        // viewer whose session goes through one may not dial fresh after a
        // host restart, and finds it at HOST_SILENT_MS as before.
        // Never more than the silence: a new session on the same Live starts
        // its consent afresh, while the packet times may be an old session's.
        let quiet_ms = match l.last_heard.max(l.last_datagram) {
            0 => silent_ms,
            at => (now.saturating_sub(at) / 1_000_000).min(silent_ms),
        };
        Self { silent_ms, quiet_ms, recovering: l.recovering(), fresh: l.negotiated.has(crate::caps::Capability::FreshDial) }
    }
}
/// A viewer's dial alongside a silent session, the same on every viewer:
/// from HOST_SILENT_MS of silence it dials every REDIAL_MS (one dial at a
/// time); a dial that connects is the session from then on, whatever the old
/// one does, since the host took it over the old one. While the old session
/// is heard again no new dial starts. To a host with fresh_dial it also
/// dials from FRESH_DIAL_MS without packets, fresh only: a host that
/// restarted takes it at once, one with a session refuses it.
pub struct Redial<T> {
    dial: std::sync::Arc<dyn Fn() -> Result<T> + Send + Sync>,
    running: Option<std::sync::mpsc::Receiver<Result<T>>>,
    /// The running dial is fresh only and holds up no other dial after this.
    fresh_until: Option<std::time::Instant>,
    /// A fresh-only dial past FRESH_DIAL_FOR_MS: its session is still
    /// taken if one comes, but it no longer holds up the next dial.
    late: Option<std::sync::mpsc::Receiver<Result<T>>>,
    /// When the next dial may start: REDIAL_MS after the last one started,
    /// so a dial that took longer (an outage) is followed at once.
    next: std::time::Instant,
}
impl<T: Send + 'static> Redial<T> {
    pub fn new(dial: impl Fn() -> Result<T> + Send + Sync + 'static) -> Self {
        Self { dial: std::sync::Arc::new(dial), running: None, fresh_until: None, late: None, next: std::time::Instant::now() }
    }
    /// Call often with the session's silence and whether it is just back
    /// from a long outage (Viewer::silent_ms, Viewer::recovering). Some: the
    /// new session to switch to. No fresh-only dials: see poll_heard.
    pub fn poll(&mut self, silent_ms: u64, recovering: bool) -> Option<T> {
        self.poll_heard(Heard { silent_ms, quiet_ms: 0, recovering, fresh: false })
    }
    /// The same, with fresh-only dials to a host that offers them
    /// (Viewer::heard).
    pub fn poll_heard(&mut self, h: Heard) -> Option<T> {
        use std::sync::mpsc::TryRecvError::{Disconnected, Empty};
        let now = std::time::Instant::now();
        if let Some(rx) = &self.late {
            match rx.try_recv() {
                Ok(Ok(t)) => {
                    self.late = None;
                    return Some(t);
                }
                Ok(Err(_)) | Err(Disconnected) => self.late = None,
                Err(Empty) => {}
            }
        }
        if let Some(rx) = &self.running {
            match rx.try_recv() {
                Ok(Ok(t)) => {
                    self.running = None;
                    return Some(t);
                }
                Ok(Err(_)) | Err(Disconnected) => self.running = None,
                Err(Empty) if self.fresh_until.is_some_and(|until| now >= until) && self.late.is_none() => {
                    self.late = self.running.take();
                }
                Err(Empty) => return None,
            }
        }
        let ordinary = h.silent_ms >= u64::from(crate::HOST_SILENT_MS) || h.recovering;
        let fresh = !ordinary && h.fresh && h.quiet_ms >= u64::from(crate::FRESH_DIAL_MS) && self.late.is_none();
        if (ordinary || fresh) && now >= self.next {
            let (tx, rx) = std::sync::mpsc::channel();
            let dial = self.dial.clone();
            std::thread::spawn(move || {
                FRESH.set(fresh);
                let _ = tx.send(dial());
            });
            self.running = Some(rx);
            self.fresh_until = fresh.then(|| now + std::time::Duration::from_millis(crate::FRESH_DIAL_FOR_MS.into()));
            self.next = now + std::time::Duration::from_millis(crate::REDIAL_MS.into());
        }
        None
    }
    /// When the session ends: the dial on its way, if any. The host may have
    /// ended the session for it, so wait for its result before dialing again.
    /// After LAST_DIAL without one the channel closes, and a session that
    /// still comes is dropped, which closes it.
    pub fn take(self) -> Option<std::sync::mpsc::Receiver<Result<T>>> {
        let dial = self.running.or(self.late)?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok(result) = dial.recv_timeout(LAST_DIAL) {
                let _ = tx.send(result);
            }
        });
        Some(rx)
    }
    /// A dial is on its way.
    pub fn dialing(&self) -> bool {
        self.running.is_some()
    }
}

#[test]
fn a_slow_fresh_dial_holds_up_the_next_for_two_seconds_at_most() {
    use std::time::{Duration, Instant};
    let mut redial = Redial::new(|| -> Result<bool> {
        if fresh_dial() {
            std::thread::sleep(Duration::from_secs(4));
        }
        Ok(fresh_dial())
    });
    let quiet = Heard { silent_ms: 3_000, quiet_ms: 3_000, recovering: false, fresh: true };
    assert!(redial.poll_heard(quiet).is_none());
    assert!(redial.dialing());
    // The host from before fresh_dial never gets one.
    let mut old = Redial::new(|| -> Result<bool> { Ok(true) });
    assert!(old.poll_heard(Heard { fresh: false, ..quiet }).is_none() && !old.dialing());
    // Silent 15 s while the fresh one hangs: the ordinary dial goes out by
    // FRESH_DIAL_FOR_MS, and is the one that connects.
    let start = Instant::now();
    let silent = Heard { silent_ms: 15_000, quiet_ms: 15_000, ..quiet };
    let got = loop {
        if let Some(fresh) = redial.poll_heard(silent) {
            break fresh;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(!got);
    let took = start.elapsed();
    assert!(took >= Duration::from_millis(1_900) && took < Duration::from_millis(3_000), "{took:?}");
}
#[test]
fn a_slow_last_dial_is_given_up_and_closed() {
    use std::{sync::mpsc::channel, time::Instant};
    // Stands in for a session: says when it is dropped.
    struct Session(std::sync::mpsc::Sender<()>);
    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.0.send(());
        }
    }
    let ((go, wait), (closed, dropped)) = (channel::<()>(), channel());
    let wait = std::sync::Mutex::new(wait);
    let mut redial = Redial::new(move || {
        wait.lock().unwrap().recv()?;
        Ok(Session(closed.clone()))
    });
    assert!(redial.poll(u64::MAX, false).is_none());
    let start = Instant::now();
    assert!(redial.take().unwrap().recv().is_err());
    assert!(start.elapsed() >= LAST_DIAL && start.elapsed() < LAST_DIAL * 2);
    go.send(()).unwrap();
    dropped.recv_timeout(LAST_DIAL).unwrap();
}
#[test]
fn the_lost_words_say_how_long_every_viewer_tried() {
    assert!(lost_text("office-pc").contains("within a minute"));
}

/// Joins tiles, which come row by row, into few areas. Each upload has a cost
/// of its own, so scattered tiles become one area around all of them.
fn areas(tiles: Vec<(usize, usize, usize, usize)>) -> Vec<[usize; 4]> {
    let mut out: Vec<[usize; 4]> = Vec::new();
    for (x, y, w, h) in tiles {
        match out.last_mut() {
            Some(r) if r[1] == y && r[0] + r[2] == x => r[2] += w,
            _ => out.push([x, y, w, h]),
        }
        // The run ends here at the latest: is it below one just as wide?
        if let [.., above, run] = &mut out[..]
            && (above[0], above[2], above[1] + above[3]) == (run[0], run[2], run[1])
        {
            above[3] += run[3];
            out.pop();
        }
    }
    if out.len() > 8 {
        let (x, y) = (out.iter().map(|r| r[0]).min().unwrap(), out.iter().map(|r| r[1]).min().unwrap());
        let right = out.iter().map(|r| r[0] + r[2]).max().unwrap();
        let below = out.iter().map(|r| r[1] + r[3]).max().unwrap();
        out = vec![[x, y, right - x, below - y]];
    }
    out
}

#[test]
fn changed_tiles_join_into_few_areas() {
    let tile = |x: usize, y: usize| (64 * x, 64 * y, 64, 64);
    assert!(areas(vec![]).is_empty());
    // A key: the letter and the cursor, a line apart.
    assert_eq!(areas(vec![tile(3, 1), tile(9, 2)]), [[192, 64, 64, 64], [576, 128, 64, 64]]);
    // A window: one area, whatever its height.
    let window: Vec<_> = (2..12).flat_map(|y| (4..9).map(move |x| tile(x, y))).collect();
    assert_eq!(areas(window), [[256, 128, 320, 640]]);
    // Scattered tiles: one around them all.
    let spots: Vec<_> = (0..10).map(|y| tile(1 + y % 3, y)).collect();
    assert_eq!(areas(spots), [[64, 0, 192, 640]]);
}
