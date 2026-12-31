//! Serial C interface. The caller owns the capture and display queues.
//! Pointer lifetimes and buffer sizes are specified in Live.h.
// The page build keeps only the viewer.
#![cfg_attr(target_family = "wasm", allow(dead_code, unused_imports))]
mod ahead;
mod ask;
mod away;
mod batch;
pub mod clip;
pub mod fit;
mod edit;
mod game;
mod gate;
#[cfg_attr(target_family = "wasm", path = "web/ice.rs")]
mod ice;
#[cfg_attr(target_family = "wasm", path = "web/listen.rs")]
mod listen;
#[cfg(not(target_family = "wasm"))]
pub mod locked;
#[cfg(test)]
use std::net::TcpListener;
mod motion;
#[cfg(test)]
mod nat;
mod pacer;
mod pair;
mod preview;
#[cfg(test)]
mod properties;
mod quality;
// Public only for tests/arrivals.rs, which must run apart from the
// parallel unit tests.
#[cfg(not(target_family = "wasm"))]
#[doc(hidden)]
pub mod reader;
mod reading;
pub mod report;
mod stamp;
mod upload;
/// A viewer's code for [live_open]: show one of its own (event 5 of
/// [live_pairing], hidden by event 0), to be typed on the host.
pub const NEW_CODE: &str = "new";
use preview::Preview;
#[cfg(target_os = "macos")]
mod record;
mod sound;
// Public only for examples/pipe.rs, which measures it.
#[doc(hidden)]
pub mod pipe;
use anyhow::{Context, Result, anyhow, ensure};
use laminar_laminar::api::{Capture, Costs, Endpoint, Frame, Receiver, Rect, Sender, Stream};
use laminar_laminar::{Rx, Tx};
use pair::{Hello, Pair};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    ffi::{CStr, c_char},
    io::ErrorKind,
    net::{TcpStream, ToSocketAddrs},
    slice,
    time::{Duration, Instant},
};

#[repr(C)]
pub struct Settings {
    width: u32,
    height: u32,
    scale: u32,
    relay: u32,
    mirror: u32,
    saved: [u8; 8192],
    length: usize,
    pc_screen: u32,
    phone_session: u32,
}
impl Settings {
    fn store(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(bytes.len() <= self.saved.len(), "vault too large");
        self.saved.fill(0);
        self.saved[..bytes.len()].copy_from_slice(bytes);
        self.length = bytes.len();
        Ok(())
    }
    fn credentials(&self) -> Result<&[u8]> {
        self.saved.get(..self.length).context("vault length")
    }
}
/// Command or Ctrl: with V it pastes on this system.
const PASTES: u16 = if cfg!(target_os = "macos") { 1 } else { 4 };
/// 1 relative, 2 click, 3 pixel scroll, 4 UTF-16, 5 right click, 6/7 down/up,
/// 8 absolute (0..65535), 9 revision-5 virtual key, 10 bring active window,
/// 11/12 negotiated USB HID key down/up.
/// Buttons 0/1/2 left/right/middle. Modifiers cmd/opt/ctrl/shift from bit 0.
#[repr(C)]
#[derive(Default, Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Action {
    pub kind: i32,
    pub x: i32,
    pub y: i32,
    pub phase: i32,
    pub momentum: i32,
    pub key: u16,
    pub modifiers: u16,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub input_seq: u64,
}
fn is_zero32(n: &u32) -> bool {
    *n == 0
}
fn is_zero(n: &u64) -> bool {
    *n == 0
}
impl Action {
    fn valid(self) -> bool {
        self.modifiers <= 15
            && match self.kind {
                1 => self.x.unsigned_abs().max(self.y.unsigned_abs()) <= 16384,
                2 | 6 | 7 => self.key < input::MOUSE_BUTTONS,
                4 | 5 | 10 => true,
                11 | 12 => input::physical_key(self.key).is_some(),
                3 => {
                    self.x.unsigned_abs().max(self.y.unsigned_abs()) <= 16384
                        && matches!((self.phase, self.momentum), (1 | 2 | 4, 0) | (0, 1..=3))
                }
                8 => (0..=65535).contains(&self.x) && (0..=65535).contains(&self.y),
                9 => {
                    matches!(self.key, 48 | 53 | 55 | 96..=101 | 103 | 109 | 111 | 115..=126)
                }
                _ => false,
            }
    }
    /// Keeps `held`, a bit for each physical modifier (224 to 231), as this leaves them.
    fn holds(self, held: &mut u8) {
        if let (11 | 12, key @ 224..=231) = (self.kind, self.key) {
            let bit = 1 << (key - 224);
            *held = if self.kind == 11 { *held | bit } else { *held & !bit };
        }
    }
    /// Whether this pastes on this host: Command V on a Mac, elsewhere Ctrl+V, a
    /// terminal's Ctrl+Shift+V, or Shift+Insert. `held`: the physical modifiers (224 to 231) that the host
    /// has pressed, a bit each.
    fn pastes(self, held: u8) -> bool {
        let has = |bit, keys: [u16; 2]| self.modifiers & bit != 0 || keys.iter().any(|k| held & 1 << (k - 224) != 0);
        match (self.kind, self.key) {
            (4, 0x56 | 0x76) => self.modifiers & PASTES != 0,
            (11, 25) => has(PASTES, if PASTES == 1 { [227, 231] } else { [224, 228] }),
            (11, 73) => PASTES != 1 && has(8, [225, 229]),
            _ => false,
        }
    }
}
#[repr(C)]
#[derive(Default)]
pub struct Sample {
    id: u64,
    capture: u64,
    arrival: u64,
    decoded: u64,
    bytes: u64,
    rtt: u64,
    offset: i64,
    exact: u32,
    loss: u32,
    pub generation: u32,
    scene: u32,
    pub pointer_x: f32,
    pub pointer_y: f32,
    tailnet: u32,
    focus_x: f32,
    focus_y: f32,
    x_height: f32,
    focus_exact: u32,
    pub movie_width: u32,
    pub movie_height: u32,
    pub controlling: u32,
    /// 1 locked, 2 a permission prompt is up.
    pub locked: u32,
    pub opaque_movie: u32,
    pointer_seq: u64,
    input_ack: u64,
    /// 1 while the session feels rough, by one rule for every client
    /// (felt.rs): the mark in the bar is yellow.
    pub rough: u32,
    /// 1 while the host takes what is copied or chosen here (clip.rs).
    pub takes_copies: u32,
    /// 1 while a window running as administrator is in front on the desktop.
    pub admin_front: u32,
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Stamp {
    cursor: Option<Position>,
    id: u64,
    capture: u64,
    crc: u32,
    reading: Option<reading::Reading>,
    scene: u32,
    x_height: f32,
}
type Position = (u64, u64, f32, f32);

mod sprite;
/// The largest cursor a viewer gets, and the largest a host may hand in, each way.
pub const SPRITE_SIDE: u32 = 256;
pub const SPRITE_SOURCE: u32 = 1024;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sprite {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub desktop_w: u32,
    pub desktop_h: u32,
}
impl Sprite {
    fn length(self, limit: u32) -> Result<usize> {
        ensure!(
            (1..=limit).contains(&self.width)
                && (1..=limit).contains(&self.height)
                && self.hot_x < self.width
                && self.hot_y < self.height
                && self.desktop_w > 1
                && self.desktop_h > 1,
            "invalid sprite"
        );
        Ok((self.width * self.height * 4) as usize)
    }
}
#[derive(Serialize, Deserialize)]
enum Message {
    Paired,
    Leave,
    Reconfigure,
    /// A phone or TV put its app away and may be back in a moment. Older hosts
    /// fail to read it, which also ends the session at once.
    Away,
    Listen(bool),
    Dictate(u32, bool),
    Speech(u32, #[serde(with = "pair::inventory")] Vec<u8>),
    Heard(u32, u8, String),
    Ping(u64),
    Receipt(u64, u64, u64),
    Pong(u64, u64, u64, u64),
    Boundary(motion::Motion, Option<Action>),
    Controlling(bool),
    Locked(bool),
    Shape(Sprite, String),
    Correction(u64, u64, u64, u64, Position),
    Focus(f32, f32),
    Rumble(u8, u8, u8),
    /// Host to viewer: false while no program here has a controller open.
    Playing(bool),
    /// Host to a viewer with mic_on_use: whether an app here is listening to
    /// the virtual microphone. Each session starts with nobody listening.
    Listening(bool),
    /// Viewer to a host with mic_switch: whether the person has the microphone
    /// switched on. Each session starts with off.
    MicSwitch(bool),
    /// Host to the viewer it is leaving: another paired device took over.
    TakenOver,
    /// Host to its viewer: the session ended on purpose, for this reason.
    /// Older viewers fail to read it and redial, as after Leave.
    Ended(Ended),
    /// Host to a viewer with the controllers capability: slot, kind and bytes
    /// of a `Feel`.
    Feel(u8, u8, Vec<u8>),
    /// Host to a viewer with host_info: a line for the viewer's .events
    /// (its hardware, its codec), without the time.
    About(String),
    /// Host to a viewer with host_info, once a second: its app cpu,
    /// machine cpu and gpu, as in a .seconds row.
    Load(u16, u16, u16),
    /// Viewer to a host with the clipboard capability: press the paste keys
    /// once the clipboard has this offer.
    Paste(u32),
    /// Host to a viewer with asking, before the next Locked(true) and whenever
    /// it changes: whether that is a permission prompt.
    Asking(bool),
    /// Host to viewer with admin_front, initially and on changes.
    AdminFront(bool),
}

/// Why a session ended on purpose. A network drop is none of these.
/// Takeover keeps its own message, which viewers from before this know.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ended {
    /// Someone pressed Disconnect on the host: final.
    Disconnected,
    /// This viewer's pairing was removed on the host: final, pair again.
    Removed,
    /// The host is restarting (an install): dial again straight away.
    Restarting,
    /// A permission prompt on the host's screen blocks the session: dial
    /// again later. Hosts before this sent nothing, viewers read it as Other.
    Asking,
    /// Local to the viewer. A host cannot send this reason.
    #[serde(skip)]
    NoHevc,
    /// A reason from a newer host: final.
    #[serde(other)]
    Other,
}
impl Ended {
    /// The text a session ends with, and live_path reads after it.
    pub fn text(self) -> &'static str {
        match self {
            Ended::Disconnected | Ended::Other => pair::DISCONNECTED,
            Ended::Removed => pair::REMOVED,
            Ended::Restarting => pair::RESTARTING,
            Ended::Asking => pair::ASKING,
            Ended::NoHevc => "no HEVC decoder",
        }
    }
    fn code(self) -> i32 {
        match self {
            Ended::Disconnected | Ended::Other => 2,
            Ended::Removed => 3,
            Ended::Restarting => 4,
            Ended::Asking => 5,
            Ended::NoHevc => 6,
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[path = "../../../hosts/windows/platform.rs"]
mod platform;

#[cfg(all(test, not(any(windows, target_os = "linux"))))]
#[path = "../../../hosts/windows/units.rs"]
mod windows_units;

/// Whether this host only encodes H.264, on its processor or an older chip (live_processor).
static PROCESSOR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn processor() -> bool {
    PROCESSOR.load(std::sync::atomic::Ordering::Relaxed)
}

// Tests drive the clock; live sessions never set it.
thread_local! {static SIM_TIME:std::cell::Cell<u64>=const{std::cell::Cell::new(0)};}
#[doc(hidden)]
pub fn clock() -> u64 {
    if SIM_TIME.get() != 0 {
        return SIM_TIME.get();
    }
    uptime()
}
#[cfg(not(target_vendor = "apple"))]
fn uptime() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    60_000_000_000 + START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}
#[cfg(target_vendor = "apple")]
fn uptime() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // Same uptime base as the display clock.
    unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}
fn engine<T>(r: laminar_laminar::api::Result<T>) -> Result<T> {
    r.map_err(|e| anyhow!("engine {e}"))
}
// Fallback only when reliable signalling within DTLS is stalled. These
// probes ride the same authenticated SRTP stream as the frame stamps.
const PROBE: &[u8] = b"LM-probe-1";
const ECHO: &[u8] = b"LM-echo-1";

#[derive(Default)]
struct Timing {
    #[cfg(not(target_family = "wasm"))]
    desktop_input: Vec<Action>,
    /// Dials that reach the host during a session, checked off this thread.
    dials: session::Dials,
    /// The paired viewers from live_pairings, and whether that removed the
    /// session's own viewer.
    pairings_vault: Option<pair::Vault>,
    viewer_removed: bool,
    /// How many of pair::GONE this session has taken off its list.
    removed: usize,
    /// A host is closing: it serves nobody else until the next open.
    closing: bool,
    phone_session: bool,
    /// The host makes a display at the viewer's size, so tell it about a resize.
    own_size: bool,
    reconfigure: bool,
    away: bool,
    paired: bool,
    /// This side has told the other that the pairing works.
    confirmed: bool,
    controlling: bool,
    locked: bool,
    /// It is a permission prompt and no lock.
    asking: bool,
    // None until the first report, even if the first answer is false.
    admin_front: Option<bool>,
    /// The host said that its controller has no reader.
    pad_idle: bool,
    deskpad: deskpad::DeskPad,
    desktop_size: Option<(u32, u32)>,
    game_holds_mouse: bool,
    /// Host: when the mouse last moved by a distance, not to a place.
    mouse_taken_at: u64,
    /// An app on the host listens to the viewer's microphone, as the host last said.
    listening: bool,
    /// The viewer's microphone switch, as it last told the host.
    mic_switch: bool,
    delivery: laminar_laminar::Delivery,
    pacer: Option<pacer::Pacer>,
    release: u64,
    focus: Option<(f32, f32)>,
    pointer: Option<(f32, f32)>,
    retry_keys: motion::KeyCopies,
    unconfirmed: motion::Unconfirmed,
    /// Viewer: the host confirmed this viewer's Leave (ffi::live_close).
    left: bool,
    /// Viewer: a step failed (link lost, taken over, ended): nobody is left
    /// to confirm a Leave.
    failed: bool,
    /// Viewer: HURRY when this session connected (live_hurry).
    hurry: u64,
    /// Host: the viewer's Leave was heard (its last words may still be typed).
    heard_leave: bool,
    /// Host: when the first repeated Leave arrived ahead of the ordinary one.
    plain_leave: Option<u64>,
    /// Dictation messages sent (viewer) or received (host) this session.
    said: u64,
    pending_input: u64,
    /// Host: the mouse buttons that are down, as bits.
    buttons: u16,
    host_move: bool,
    cursor_due: u64,
    moves: motion::Stream,
    input_ack: u64,
    pointer_seq: u64,
    sprite: Option<(Sprite, Vec<u8>)>,
    waiting_sprite: Option<(Sprite, Vec<u8>)>,
    tailnet: bool,
    relay: bool,
    rate_pin: Option<String>,
    selected: Option<laminar_net::Route>,
    interface: String,
    checks: BTreeMap<([u8; 12], laminar_net::Route), u64>,
    ice_rtt: BTreeMap<laminar_net::Route, u64>,
    ping: u64,
    pong: u64,
    /// The round trip and time of the measurement behind `offset`.
    best: (u64, u64),
    rtt: u64,
    offset: i64,
    arrival: u64,
    packet_time: u64,
    // When the datagram being processed was read from its socket.
    read_at: u64,
    /// When the last round of reading began: it left what was there before only for want of time.
    round: u64,
    /// Host, until the connection is up: its last step, and how long it has listened.
    unmet: (u64, u64),
    /// The connection was up once.
    met: bool,
    // Host: when the oldest key or click still waiting to be injected
    // arrived; viewer: when the receipt on its way to the socket was made.
    key_arrival: u64,
    // Host: how long the key or click just handed over waited (key_wait).
    key_waited: u64,
    receipt_at: u64,
    decoded: u64,
    submitted: u64,
    // Sequence of the engine packet on its way to the socket.
    sequence: Option<u32>,
    bytes: u64,
    outbound: u64,
    sent: u64,
    received: u64,
    loss: u32,
    setup: VecDeque<(u64, laminar_net::Route, Vec<u8>)>,
    setup_at: u64,
    // Records sent by `repeat_first`.
    first_records: u8,
    // The same for handshake records after this end is connected: kept apart,
    // so a host's resent flight can't use up the first data's copies.
    late_handshake: u8,
    // Data records copied to other pairs (`copy_setup`).
    copied_data: u8,
    public_at: u64,
    receipts: bool,
    media_sequence: u64,
    challenge: Option<u64>,
    edits: VecDeque<edit::Edit>,
    retry_edit: Option<edit::Retry>,
    /// When the host last got a click or let a button go.
    clicked_at: u64,
    keyboard_at: u64,
    preview: Option<Preview>,
    underlay: Vec<u8>,
    preview_at: u64,
    pending: VecDeque<Message>,
    #[cfg(test)]
    simulated_backlog: usize,
    #[cfg(test)]
    simulated_full: bool,
    #[cfg(test)]
    datagrams: Vec<Vec<u8>>,
    last_preview: u64,
    input_at: u64,
    presented: u64,
    /// The newest picture or preview shown, not counting edits.
    pictured: u64,
    stamps: BTreeMap<u32, Stamp>,
}
#[derive(Default)]
pub struct Live {
    #[cfg(not(target_family = "wasm"))]
    locked: Option<locked::Locked>,
    host: bool,
    /// Host: the paired viewers as last given by live_pairings.
    pairings: Option<Vec<u8>>,
    /// Devices paired while busy (the vault and their ids), until an open
    /// adds them to the host's Settings and the host has saved them (live_saved).
    busy_paired: Option<(Vec<u8>, Vec<u64>)>,
    /// Host: new devices on their way to the list on file.
    saving: saving::Saving,
    /// This open added busy_paired to the Settings.
    adopted: bool,
    /// Host: the devices whose pairing this open brought, so far in its
    /// Settings only: the one that paired, and those from busy_paired.
    fresh: Vec<u64>,
    /// Viewer: this connect is a person's own, so it may take the session
    /// from another viewer. Automatic reconnects leave it false.
    takeover: bool,
    /// Viewer: this dial is fresh only (Hello::fresh, viewer::Redial).
    fresh_only: bool,
    /// Viewer: nothing answered the last connect (`wake::silent`).
    silent: bool,
    /// Host: why live_close ends this session (live_end); None sends Leave.
    /// Viewer: why the last session ended on purpose.
    ended: Option<Ended>,
    /// Host: the viewer has left, and its last words are typed until then.
    leaving: Option<u64>,
    /// Host: physical keys that are down.
    down: Vec<u16>,
    /// Host: the modifiers among them, as far as `next_input` gave them out.
    with: u8,
    /// Viewer: keys that are down on the host.
    held: input::Holds,
    /// Host: how the last session ended (live_left).
    left: i32,
    session: u64,
    w: u32,
    h: u32,
    reports: upload::Reports,
    listener: listen::Listeners,
    identity: Option<laminar_net::DtlsCert>,
    computer: std::ffi::CString,
    person_key: Option<String>,
    path: &'static str,
    gate: gate::Gate,
    /// Viewer: the host's monitors that a further window can show (beside.rs).
    further: Vec<monitors::Monitor>,
    remote_windows: bool,
    remote_mac: bool,
    // Host: what it offers, if not the usual for its system. Viewer: what the
    // host said, 0 if nothing.
    screens: u32,
    // Viewer: the host shares its own screen because it couldn't set up the
    // display that was asked for.
    screen_failed: bool,
    adapter: caps::Adapter,
    negotiated: caps::Caps,
    // Viewer: it offered to decode AV1. Only a viewer offers it, so the
    // common set never has it; the host picks the codec from this offer.
    offered_av1: bool,
    link: Option<Pair>,
    audio: Option<sound::Duplex>,
    tap: Option<quality::Tap>,
    tx: Tx,
    /// Host: the encoder may hold `tx` for a picture (away.rs).
    away: away::Away,
    rx: Rx,
    // Viewer: `base` isn't looked at while a movie covers it (Rx::lean).
    lean: bool,
    #[cfg(not(target_vendor = "apple"))]
    decoder: Option<Box<dyn laminar_laminar::VideoDecoder>>,
    /// The decoder that will be set after connecting decodes AV1.
    #[cfg(not(target_vendor = "apple"))]
    decoder_av1: bool,
    latest: Stamp,
    /// Host: the last capture handed to the encoder.
    encoded: u64,
    /// Host: the last capture that waited for a key to be handled.
    keys_first: u64,
    game: game::Game,
    /// Viewer: ask the host to keep its speakers playing. Host: what the viewer asked.
    host_speakers: bool,
    /// Host: the launchers it has, and the one this session opened.
    launch: launch::Launch,
    /// Viewer: what the host said it can open, and the id of what this viewer
    /// would like open, empty for the desktop.
    launchers: Vec<(String, String)>,
    /// Viewer: the host's own monitors.
    monitors: Vec<monitors::Monitor>,
    /// Viewer: the one to ask for with the host's own screen. Empty: the main one.
    monitor: String,
    /// Both: the one this session shows. Empty: the main one, or none of them.
    showing: String,
    start_in: String,
    /// Host: a virtual input device is ready for the viewer's microphone.
    microphone: bool,
    /// Host: it can also tell when an app here listens to that device.
    mic_on_use: bool,
    dictation: dictate::Dictation,
    /// This computer's clipboard, shared if both sides have one.
    clip: Option<clip::Clip>,
    pipe: pipe::Pipe,
    /// Viewer: the scale this screen would like its desktop drawn at. Host: 2
    /// when it draws a virtual desktop at the offered scale. See live_desktop_scale.
    desktop_scale: u32,
    /// Viewer: pixels per point on the display we got.
    display_scale: u32,
    pixel_steps: bool,
    max_bps: u32,
    /// The limit of this session's viewer, 0 for none, and what this stream has of it.
    asked: u32,
    part: parts::Part,
    timing: Timing,
    frames: frames::Frames,
    /// Host: what it tells its viewer about itself.
    share: seconds::Share,
    inputs: VecDeque<Action>,
    input_time: u64,
    #[cfg(target_os = "macos")]
    recorder: Option<record::Recorder>,
    consent: u64,
    /// When the other side was heard again after HOST_SILENT_MS or more of
    /// silence (see Live::heard).
    recovered: u64,
    /// The last control message and the last datagram from the other side:
    /// datagrams without control for CONTROL_STALL_MS means control is
    /// stuck (see Live::recovering).
    last_control: u64,
    last_datagram: u64,
    /// When any UDP datagram last came (media, control, ICE): Heard::quiet_ms.
    last_heard: u64,
    /// Since when datagrams have kept arriving (no gap over 1.5 s; probes
    /// keep them coming while control is quiet).
    datagram_since: u64,
    /// Closed to dial again (live_abandon): no Leave, so the host keeps
    /// its display for the new session.
    abandon: bool,
    waiting_capture: bool,
}
#[cfg(test)]
#[path = "../../../tests/fuzz/live.rs"]
mod fuzz;

mod caps;
use caps::Capability::*;
mod client;
mod deskpad;
mod dictate;
mod ffi;
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod login;

/// How the network by itself does, as Sessions names it among the reasons
/// (history.rs): 2 all well, 1 slowing, 0 in trouble. The mark in a viewer's bar
/// goes by what is felt instead (felt.rs). `loss` is packets lost in the last
/// two seconds, `stalled` true while nothing arrives. This is the raw reading;
/// [`HealthState::step`] waits before it changes.
/// `rtt_ms` is how far the round trip stands above the link's own (what a
/// queue or a stall adds), not the round trip itself: a phone network's 80 ms
/// feels as smooth as a desk's 5 when it holds steady.
fn health(rtt_ms: f32, loss: u32, stalled: bool) -> u8 {
    if stalled || rtt_ms > 80. || loss > 20 {
        0
    } else if rtt_ms > 40. || loss > 2 {
        1
    } else {
        2
    }
}

/// The same, steadied: a worse reading counts once it has lasted a second, a
/// better one once it has lasted two. A stalled link counts at once.
#[derive(Clone, Copy, Debug, Default)]
struct HealthState {
    /// The level shown (2 well, 1 slowing, 0 in trouble); starts well.
    pub shown: u8,
    /// The reading waiting to be shown, and since when (seconds).
    pub pending: u8,
    pub since: f64,
    pub started: u8,
    /// The link's own round trip (ms): the lowest seen, rising 2 ms a second
    /// so that a move to a slower network settles within a minute or so.
    pub floor: f32,
    pub at: f64,
}

impl HealthState {
    const WORSE_AFTER: f64 = 1.;
    const BETTER_AFTER: f64 = 2.;
    pub fn step(&mut self, now: f64, rtt_ms: f32, loss: u32, stalled: bool) -> u8 {
        if self.started == 0 {
            *self = Self { shown: 2, pending: 2, since: now, started: 1, floor: f32::MAX, at: now };
        }
        if rtt_ms > 0. {
            let risen = self.floor + 2. * (now - self.at).max(0.) as f32;
            self.floor = rtt_ms.min(if self.floor == f32::MAX { f32::MAX } else { risen });
        }
        self.at = now;
        let above = if self.floor == f32::MAX { 0. } else { rtt_ms - self.floor };
        let raw = health(above.max(0.), loss, stalled);
        if raw == self.shown || stalled {
            self.shown = raw;
            self.pending = raw;
            self.since = now;
            return raw;
        }
        if raw != self.pending {
            self.pending = raw;
            self.since = now;
        }
        let wait = if raw < self.shown { Self::WORSE_AFTER } else { Self::BETTER_AFTER };
        if now - self.since >= wait {
            self.shown = raw;
        }
        self.shown
    }
}

#[cfg(test)]
mod health_tests {
    use super::HealthState;
    #[test]
    fn one_late_packet_does_not_blink() {
        let mut h = HealthState::default();
        assert_eq!(h.step(0., 9., 0, false), 2);
        assert_eq!(h.step(0.1, 120., 0, false), 2, "a single slow reading");
        assert_eq!(h.step(0.2, 9., 0, false), 2);
        // Slow for over a second: yellow, then back only after two calm seconds.
        for i in 0..=11 {
            h.step(1. + i as f64 * 0.1, 55., 0, false);
        }
        assert_eq!(h.shown, 1);
        assert_eq!(h.step(2.2, 9., 0, false), 1);
        assert_eq!(h.step(3.5, 9., 0, false), 1);
        assert_eq!(h.step(4.3, 9., 0, false), 2);
        // Nothing arriving shows at once.
        assert_eq!(h.step(4.4, 9., 0, true), 0);
    }
    #[test]
    fn a_steady_phone_network_stays_well() {
        // A session over cellular: 63 to 126 ms, mostly about 80. It
        // felt smooth and showed yellow and red, by a desk's 40 and 80 ms.
        let mut h = HealthState::default();
        let mut worst = 2;
        for i in 0..600 {
            let rtt = [63., 80., 78., 95., 82., 126., 79., 70., 88., 81.][i % 10];
            worst = worst.min(h.step(i as f64 * 0.1, rtt, 0, false));
        }
        assert_eq!(worst, 2);
        // A queue on it still shows: 200 ms for over a second is red.
        for i in 0..15 {
            h.step(60. + i as f64 * 0.1, 200., 0, false);
        }
        assert_eq!(h.shown, 0);
    }
    #[test]
    fn a_slower_network_becomes_the_new_floor() {
        let mut h = HealthState::default();
        for i in 0..50 {
            h.step(i as f64 * 0.1, 8., 0, false);
        }
        // Wi-Fi to mobile: 70 ms steady is a queue at first, then the link.
        let mut last = 0;
        for i in 0..900 {
            last = h.step(5. + i as f64 * 0.1, 70., 0, false);
        }
        assert_eq!(last, 2);
    }
}
#[macro_use]
pub mod texts;
pub mod felt;
pub mod frames;
mod host;
pub mod logs;
pub mod seconds;
use ffi::*;
pub mod gestures;
pub mod history;
mod input;
mod launch;
pub mod monitors;
pub mod ring;
#[cfg(not(target_family = "wasm"))]
mod beside;
mod parts;
#[cfg(not(target_family = "wasm"))]
pub mod wake;
/// A browser is never a host.
#[cfg(target_family = "wasm")]
mod beside {
    pub fn can() -> bool {
        false
    }
    pub const WAIT: std::time::Duration = std::time::Duration::from_secs(20);
    pub fn listens(_: u16) {}
    pub fn here(_: u64) {}
    pub fn left(_: bool) {}
    pub fn kept(_: &crate::pair::Vault) {}
    pub fn part(limit: u32) -> u32 {
        limit
    }
    pub fn uses(_: u32, _: u32) {}
    pub fn replaced() -> bool {
        false
    }
    pub fn open(_: &crate::pair::Vault, _: &str, _: std::net::IpAddr) -> anyhow::Result<u16> {
        anyhow::bail!("not a host")
    }
}
/// A browser can't send the packet that wakes a computer.
#[cfg(target_family = "wasm")]
mod wake {
    pub fn cards() -> Vec<String> {
        vec![]
    }
    pub fn accept(_: &[String]) -> Vec<String> {
        vec![]
    }
    pub fn call(_: &[String]) -> usize {
        0
    }
    pub fn silent(_: &str) -> bool {
        false
    }
}
#[cfg(not(target_family = "wasm"))]
mod model;
#[cfg_attr(target_family = "wasm", path = "web/recognize.rs")]
mod recognize;
pub use recognize::live_recognize;
#[cfg(not(target_family = "wasm"))]
mod saving;
/// A page is never the host.
#[cfg(target_family = "wasm")]
mod saving {
    #[derive(Default)]
    pub(crate) struct Saving;
    impl Saving {
        pub fn checking(&self) -> bool {
            true
        }
        pub fn check(&mut self, _: String, _: std::net::IpAddr, _: crate::gate::Opener, _: impl FnOnce(&str) -> anyhow::Result<crate::pair::BusyPaired>) {}
    }
    impl crate::Live {
        pub(crate) fn trying_here(&self) -> bool {
            self.gate.trying_code()
        }
    }
}
mod session;
#[cfg(not(target_family = "wasm"))]
mod reach;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod announce;
#[cfg(not(target_family = "wasm"))]
pub mod page;
pub mod share;
pub mod shortcut;
#[cfg(test)]
mod tests;
pub mod touch;
#[cfg(not(target_family = "wasm"))]
pub mod viewer;
#[cfg(not(target_family = "wasm"))]
pub use pair::vouch;
pub use pair::{ASKING, BUSY, BUSY_GRACE, DISCONNECTED, FORGOTTEN, NO_FURTHER, REMOVED, RESTARTING, TAKEN_OVER};
pub mod viewport;
/// cbindgen:ignore
#[cfg(target_family = "wasm")]
mod web;
/// cbindgen:ignore
#[cfg(target_family = "wasm")]
#[path = "web/audio.rs"]
mod audio;

/// The most datagrams read before a session's thread goes on with the rest: at
/// 200 Mb/s, what comes while a viewer decodes and draws for 20 ms. Less than a
/// file has on its way (pipe.rs), which sees what this leaves lying.
const ROUND: usize = 512;

/// How long a host waits for a viewer that went quiet, from its last sign of
/// life: the session ends after this much silence, and a host that keeps its
/// display for a viewer that may come back keeps it this long in all
/// (live_silent_ms gives what is left to wait).
pub const KEEP_MS: u32 = 30_000;
/// A host listens this long for a viewer whose connection never comes up after
/// the first exchange. That viewer gave this dial up and has no way to say so,
/// and its next one waits meanwhile. As long as a viewer itself tries.
pub(crate) const MEET_MS: u64 = 6_000;
/// From this much host silence a viewer also dials again, alongside the
/// silent session (viewer::Redial). The host takes that dial over a session
/// silent for 3 s, or just back from an outage this long (RECOVERING_MS),
/// keeping its display: after an outage this long the viewer moves to a fresh
/// session, since the old one's ICE, DTLS and SCTP state may still fail.
/// Shorter outages carry on with the old session.
pub const HOST_SILENT_MS: u32 = 15_000;
/// After a session is lost, every viewer dials again every REDIAL_MS for
/// REDIAL_FOR_MS; then the Apple viewers show Lost and the desktop viewers
/// back off.
pub const REDIAL_MS: u32 = 1_000;
/// After a permission prompt refused a session, wait this long from the refusal.
pub const REDIAL_ASKING_MS: u32 = 2_000;
/// After an outage of HOST_SILENT_MS or more, the viewer keeps dialing and
/// the host takes its dial for this long, even with packets flowing again.
pub const RECOVERING_MS: u32 = 10_000;
/// Datagrams arriving again for this long with no control message (input,
/// pongs, Leave) since they resumed: control is stuck behind SCTP's
/// retransmission backoff, which after an outage can be as long as the
/// outage. Both sides then prefer a fresh session, as after a long outage.
/// Control normally arrives every 2 s; after a pause of up to 3 s SCTP is
/// back within about 4 s, so pauses that short never count.
pub const CONTROL_STALL_MS: u32 = 5_000;
pub const REDIAL_FOR_MS: u32 = 60_000;
/// From this long without any packet from a host that offers fresh_dial, a
/// viewer that dials beside its session (viewer::Redial) also sends dials
/// that only a host without a session takes: a host that restarted or
/// crashed is back within seconds, and one in a Wi-Fi pause keeps its
/// session. Each such dial holds up the next for at most FRESH_DIAL_FOR_MS.
pub const FRESH_DIAL_MS: u32 = 2_500;
pub const FRESH_DIAL_FOR_MS: u32 = 2_000;

/// The screen a viewer asks for when nobody chose one for that computer:
/// 2, the separate display alone ("Viewer only"): the host's own monitors go
/// dark for the session and come back with its windows at the end. Hosts
/// that cannot turn their screens off serve a separate display instead.
/// Every viewer reads it from here (live_default_screen on Apple).
pub const DEFAULT_SCREEN: u32 = 2;

/// Session logs (decision log, timing rows, the viewer's flight files, the
/// session hook) for sessions that start from now on. On unless the app's
/// setting turned them off or LAMINAR_LOGS=0.
static LOGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static LOGS_ENV: std::sync::Once = std::sync::Once::new();
pub fn set_logs(on: bool) {
    logs();
    LOGS.store(on, std::sync::atomic::Ordering::Relaxed);
    if !on {
        laminar_laminar::diag::folder(None);
    }
}
pub fn logs() -> bool {
    LOGS_ENV.call_once(|| {
        if std::env::var_os("LAMINAR_LOGS").is_some_and(|v| v == "0") {
            LOGS.store(false, std::sync::atomic::Ordering::Relaxed);
        }
    });
    LOGS.load(std::sync::atomic::Ordering::Relaxed)
}

/// The commit this was built from, short enough for an About box.
pub fn build() -> String {
    let source = laminar_laminar::SOURCE["laminar-source ".len()..].trim_end_matches(';');
    let commit = source.split('+').next().unwrap_or_default();
    let changed = if source.contains('+') { "+" } else { "" };
    format!("{}{changed}", &commit[..commit.len().min(7)])
}
/// How long a key let go during a network gap stays down on the host after
/// the network is back. Both ends are real, over loopback; a gap drops every datagram.
#[cfg(test)]
mod gap_proof {
    use super::*;
    use std::thread;
    extern "C" fn inject(_: *mut std::ffi::c_void, _: Action) -> bool { true }
    extern "C" fn locked() -> bool { false }
    unsafe extern "C" fn encode(_: *mut std::ffi::c_void, _: u32, _: u32, _: bool, _: *const laminar_laminar::VideoSettings, _: *mut u8, _: usize, _: *mut u8) -> usize { 0 }
    /// A host that takes physical keys. On Linux and Windows that is one with an encoder.
    fn adapter() -> caps::Adapter {
        let surface = if cfg!(target_os = "macos") { None } else { Some(encode as _) };
        caps::Adapter { inject: Some(inject), locked: Some(locked), surface, ..Default::default() }
    }
    fn key(kind: i32, key: u16) -> Action { Action { kind, key, ..Default::default() } }

    /// Seconds from the network's return to the release arriving; negative if before.
    fn late(gap: f64, down: Action, up: Action, moves: bool) -> Result<f64> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        host.adapter = adapter();
        let (mut hs, mut vs) = (tests::settings(320, 240), tests::settings(320, 240));
        let mut v = viewer::desktop();
        v.reports.desktop = true;
        v = thread::scope(|s| -> Result<Live> {
            struct Held(Live);
            unsafe impl Send for Held {}
            let held = Held(v);
            let vs = &mut vs;
            let addr2 = addr.clone();
            let other = s.spawn(move || -> Result<Held> {
                let mut held = held;
                let h = &mut held;
                h.0.connect(&addr2, "12345678", "", "", vs)?;
                Ok(held)
            });
            host.connect(&addr, "12345678", "", "", &mut hs)?;
            Ok(other.join().unwrap()?.0)
        })?;
        ensure!(live_controlling(&mut host, 1) >= 0);
        let begun = Instant::now();
        let at = |t: f64| Duration::from_secs_f64(t);
        let (cut, back) = (2.0, 2.0 + gap);
        let (mut pressed, mut let_go, mut held, mut released, mut next) = (false, false, None, None, cut);
        while begun.elapsed() < at(back + 12.) && released.is_none() {
            let t = begun.elapsed().as_secs_f64();
            ice::GAP.set(t >= cut && t < back);
            host.transport()?;
            v.step()?; // as a real viewer does
            if t > 1.5 && !pressed {
                pressed = true;
                ensure!(live_input(&mut v, &mut down.clone()) > 0, "press");
            }
            if t > cut + 0.1 && !let_go {
                let_go = true;
                ensure!(live_input(&mut v, &mut up.clone()) > 0, "release");
            }
            // The person's mouse goes on moving.
            if moves && let_go && t > next {
                next = t + 0.02;
                live_input(&mut v, &mut Action { kind: 8, x: (t * 1000.) as i32 % 65535, y: 9, ..Default::default() });
            }
            let mut a = Action::default();
            while live_input(&mut host, &mut a) > 0 {
                if a.kind == down.kind { held = Some(t) }
                if a.kind == up.kind { released = Some(begun.elapsed().as_secs_f64()) }
            }
            thread::sleep(Duration::from_millis(1));
        }
        ice::GAP.set(false);
        ensure!(held.is_some_and(|t| t < cut), "never pressed");
        live_close(&mut v);
        live_close(&mut host);
        Ok(released.context("never let go")? - back)
    }
    #[test]
    fn a_release_in_a_gap_arrives_with_the_network() -> Result<()> {
        let mut worst: f64 = 0.;
        for (gap, moves) in [(0.5, false), (1.5, false), (3., false), (3.5, false), (4., false), (4., true), (4.9, false), (8., false)] {
            let k = late(gap, key(11, 26), key(12, 26), moves)?;
            println!("gap {gap} s{}: W let go {k:.2} s after the network was back", if moves { ", mouse moving" } else { "" });
            worst = worst.max(k);
        }
        let b = late(4., key(6, 0), key(7, 0), false)?;
        println!("gap 4 s: mouse button let go {b:.2} s after the network was back");
        ensure!(worst.max(b) < 0.5, "held {:.2} s too long", worst.max(b));
        Ok(())
    }
    /// Seconds from the network's return to the pointer moving again. The
    /// person moves the mouse on and off all along; `press` also clicks a key in the gap.
    fn pointer(gap: f64, press: bool) -> Result<f64> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        host.adapter = adapter();
        let (mut hs, mut vs) = (tests::settings(320, 240), tests::settings(320, 240));
        let mut v = Live::new(false);
        v.reports.desktop = true;
        struct Held(Live);
        unsafe impl Send for Held {}
        let held = Held(v);
        let mut v = thread::scope(|s| -> Result<Live> {
            let (vs, addr2) = (&mut vs, addr.clone());
            let other = s.spawn(move || -> Result<Held> {
                let mut held = held;
                let h = &mut held;
                h.0.connect(&addr2, "12345678", "", "", vs)?;
                Ok(held)
            });
            host.connect(&addr, "12345678", "", "", &mut hs)?;
            Ok(other.join().unwrap()?.0)
        })?;
        ensure!(live_controlling(&mut host, 1) >= 0);
        let (begun, cut, back) = (Instant::now(), 2., 2. + gap);
        let (mut next, mut done, mut seen, mut before) = (1., false, None, 0);
        while begun.elapsed().as_secs_f64() < back + 12. && seen.is_none() {
            let t = begun.elapsed().as_secs_f64();
            ice::GAP.set(t >= cut && t < back);
            host.transport()?;
            v.step()?; // as a real viewer does
            // Half a second of movement, then half a second still.
            if t > next && t.fract() < 0.5 {
                next = t + 0.01;
                live_input(&mut v, &mut Action { kind: 8, x: (t * 1000.) as i32 % 65535, y: 9, ..Default::default() });
            }
            if press && !done && t > cut + 0.1 {
                done = true;
                live_input(&mut v, &mut key(4, 97));
            }
            let mut a = Action::default();
            while live_input(&mut host, &mut a) > 0 {
                if a.kind == 8 && t < cut { before += 1 }
                if a.kind == 8 && t > back { seen = Some(t) }
            }
            thread::sleep(Duration::from_millis(1));
        }
        ice::GAP.set(false);
        ensure!(before > 0, "never moved");
        live_close(&mut v);
        live_close(&mut host);
        Ok(seen.context("never moved again")? - back)
    }
    #[test]
    fn the_pointer_comes_back_with_the_network() -> Result<()> {
        let mut worst: f64 = 0.;
        for (gap, press) in [(1., false), (3., false), (4., false), (4., true)] {
            let p = pointer(gap, press)?;
            println!("gap {gap} s{}: pointer moved {p:.2} s after the network was back", if press { ", one letter typed in it" } else { "" });
            worst = worst.max(p);
        }
        ensure!(worst < 0.7, "{worst:.2} s"); // up to 0.5 s of it is the script standing still
        Ok(())
    }

    /// One session over loopback; `old` makes the viewer one from before
    /// input_repeat. Each step: the viewer as a real one (step), the host
    /// reading; `script(t, viewer)` sends input; returns what the host got
    /// with the time it got it.
    fn session(
        old: bool,
        seconds: f64,
        net: impl Fn(f64) -> (bool, u32),
        mut script: impl FnMut(f64, &mut Live),
        until: impl Fn(f64, &[(f64, Action)]) -> bool,
    ) -> Result<(Vec<(f64, Action)>, usize)> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        let mut host = Live::new(true);
        host.gate.ui.automatic = true;
        host.listener.set(listener);
        host.adapter = adapter();
        let (mut hs, mut vs) = (tests::settings(320, 240), tests::settings(320, 240));
        struct Held(Live);
        unsafe impl Send for Held {}
        let mut v = viewer::desktop();
        v.reports.desktop = true;
        let held = Held(v);
        let mut v = thread::scope(|s| -> Result<Live> {
            let (vs, addr2) = (&mut vs, addr.clone());
            let other = s.spawn(move || -> Result<Held> {
                caps::NO_REPEAT.set(old);
                let mut held = held;
                held.0.connect(&addr2, "12345678", "", "", vs)?;
                Ok(held)
            });
            host.connect(&addr, "12345678", "", "", &mut hs)?;
            Ok(other.join().unwrap()?.0)
        })?;
        ensure!(live_controlling(&mut host, 1) >= 0);
        ensure!(v.negotiated.has(caps::Capability::InputRepeat) != old);
        let begun = Instant::now();
        let mut got = Vec::new();
        let mut waiting = 0;
        while begun.elapsed().as_secs_f64() < seconds {
            let t = begun.elapsed().as_secs_f64();
            let (gap, loss) = net(t);
            ice::GAP.set(gap);
            ice::LOSS.set(loss);
            host.transport()?;
            v.step()?;
            script(t, &mut v);
            waiting = waiting.max(v.timing.unconfirmed.len());
            let mut a = Action::default();
            while live_input(&mut host, &mut a) > 0 {
                got.push((begun.elapsed().as_secs_f64(), a));
            }
            if until(t, &got) {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        ice::GAP.set(false);
        ice::LOSS.set(0);
        live_close(&mut v);
        live_close(&mut host);
        Ok((got, waiting))
    }
    fn typed(c: u16) -> Action {
        key(4, c)
    }
    /// Key to host at 5% loss, 150 keys 40 ms apart: (p50, p95, max) ms.
    fn typing_at_loss(old: bool) -> Result<(f64, f64, f64)> {
        let mut sent = Vec::new();
        let (got, _) = session(old, 9.5, |_| (false, 50), |t, v| {
            let n = sent.len();
            if t > 1.5 && n < 150 && t > 1.5 + n as f64 * 0.04 {
                sent.push(t);
                live_input(v, &mut typed(1000 + n as u16));
            }
        }, |_, _| false)?;
        let mut late: Vec<f64> = Vec::new();
        for (i, at) in sent.iter().enumerate() {
            let arrived = got.iter().find(|(_, a)| a.kind == 4 && a.key == 1000 + i as u16);
            late.push(arrived.map_or(f64::INFINITY, |(t, _)| (t - at) * 1000.));
        }
        let typed: Vec<u16> = got.iter().filter(|(_, a)| a.kind == 4).map(|(_, a)| a.key).collect();
        ensure!(typed == (1000..1150).collect::<Vec<_>>(), "keys lost, repeated or out of order: {typed:?}");
        late.sort_by(f64::total_cmp);
        Ok((late[late.len() / 2], late[late.len() * 95 / 100], late[late.len() - 1]))
    }
    #[test]
    #[ignore = "a measurement: about 4 minutes"]
    fn typing_at_five_percent_loss() -> Result<()> {
        for rtt in [0u64, 5, 30] {
            for seed in [1u64, 2, 3, 4] {
                let mut line = format!("5% loss, round trip {rtt} ms, seed {seed}:");
                for old in [true, false] {
                    ice::SEED.set(0x9E37_79B9_7F4A_7C15 ^ (seed * 0x1234_5678_9ABC));
                    ice::DELAY_US.set(rtt * 500);
                    let r = typing_at_loss(old);
                    ice::DELAY_US.set(0);
                    let (p50, p95, max) = r?;
                    line += &format!("  {} p50 {p50:.1} p95 {p95:.1} max {max:.1} ms", if old { "SCTP only" } else { "repeated" });
                }
                println!("{line}");
            }
        }
        Ok(())
    }
    /// 40 keys typed in a 3 s gap all reach the host soon after it: a
    /// burst bigger than one datagram goes on as each part is confirmed.
    #[test]
    fn a_burst_typed_in_a_gap_arrives_soon_after_it() -> Result<()> {
        let mut n = 0u16;
        let (got, _) = session(false, 6.5, |t| ((2.0..5.0).contains(&t), 0), |t, v| {
            if (2.5..4.5).contains(&t) && n < 40 && t > 2.5 + n as f64 * 0.05 {
                live_input(v, &mut typed(3000 + n));
                n += 1;
            }
        }, |_, _| false)?;
        let keys: Vec<_> = got.iter().filter(|(_, a)| a.kind == 4).collect();
        ensure!(keys.iter().map(|(_, a)| a.key).eq(3000..3040), "keys lost, repeated or out of order");
        let last = keys.last().map_or(f64::INFINITY, |(t, _)| t - 5.0);
        println!("40 keys typed in a 3 s gap: the last arrived {last:.2} s after it");
        ensure!(last < 0.3, "the last key arrived {last:.2} s after the gap");
        Ok(())
    }
    /// Keys, clicks, physical keys and movement through 5% loss and gaps of
    /// 1 and 3 s: the host gets every key and click exactly once, in order,
    /// nothing stays down, and the pointer ends where the viewer left it.
    fn exactly_once(old: bool) -> Result<usize> {
        let mut sent: Vec<Action> = Vec::new();
        let mut last_move = None;
        let (mut c, mut next) = (0u16, 1.5);
        // Loss throughout with repeats. SCTP alone backs off after the 3 s
        // gap, and loss on its retries doubles the wait again (up to a
        // minute): for it, no loss after the gaps, so the test is about
        // order and not about SCTP's timers. Either way it ends as soon as
        // everything arrived.
        let net = |t: f64| ((4.0..5.0).contains(&t) || (8.0..11.0).contains(&t), if old && t >= 11. { 0 } else { 50 });
        let expected = std::cell::Cell::new(0usize);
        let until = |t: f64, got: &[(f64, Action)]| t > 13.5 && got.iter().filter(|(_, a)| a.kind != 8).count() >= expected.get();
        let (got, waiting) = session(old, 45., net, |t, v| {
            if t < next || t > 13. {
                return;
            }
            // A busy computer steps late, and then sends what it missed.
            next += 0.015;
            c += 1;
            let mut a = match c % 10 {
                0 => key(11, 26),
                1 => key(12, 26),
                2 => key(6, 0),
                3 => key(7, 0),
                4 | 5 => typed(2000 + c),
                _ => Action { kind: 8, x: (c as i32 * 97) % 65535, y: (c as i32 * 31) % 65535, ..Default::default() },
            };
            if a.kind == 8 {
                last_move = Some((a.x, a.y));
            } else {
                sent.push(a);
                expected.set(sent.len());
            }
            live_input(v, &mut a);
        }, until)?;
        let keys = |a: &Action| (a.kind, a.key);
        let mine: Vec<_> = sent.iter().map(keys).collect();
        let theirs: Vec<_> = got.iter().filter(|(_, a)| a.kind != 8).map(|(_, a)| keys(a)).collect();
        ensure!(mine.len() > 400);
        ensure!(mine == theirs, "sent {} keys and clicks, the host got {}: first difference at {:?}", mine.len(), theirs.len(),
            mine.iter().zip(&theirs).position(|(a, b)| a != b));
        let end = got.iter().rev().find(|(_, a)| a.kind == 8).map(|(_, a)| (a.x, a.y));
        ensure!(end == last_move, "pointer ended at {end:?}, not {last_move:?}");
        Ok(waiting)
    }
    #[test]
    fn every_key_and_click_once_in_order_through_loss_and_gaps() -> Result<()> {
        let waiting = exactly_once(false)?;
        ensure!(waiting > 0, "nothing was ever repeated");
        Ok(())
    }
    #[test]
    fn a_viewer_from_before_still_gets_every_key_through_sctp() -> Result<()> {
        let waiting = exactly_once(true)?;
        ensure!(waiting == 0, "repeated to a host that didn't ask");
        Ok(())
    }
}
