//! Revision 6 uses flat JSON keys. Keep those spellings (and ignore unknown
//! extensions) without a second struct full of flags.
use super::*;
use Capability::*;
use std::ffi::c_void;

macro_rules! capabilities {
    ($($name:ident => $key:literal),*) => {
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub enum Capability { $($name),* }
        const TABLE: &[(Capability,&str)] = &[$(($name,$key)),*];
    };
}
capabilities! {
    Edits=>"edits", MediaProbe=>"media_probe", Receipts=>"receipts",
    Cursor=>"cursor", ExtendedInput=>"extended_input", KeyCopy=>"key_copy",
    InlineStamp=>"inline_stamp", Regions=>"regions", NativeVideo=>"native_video",
    Av1=>"av1", ScaledAv1=>"scaled_av1", LockStatus=>"lock_status",
    Gamepad=>"gamepad", GameMode=>"game_mode", TileBatch=>"tile_batch",
    PhysicalKeys=>"physical_keys", AudioRoute=>"audio_route", PlanarBatch=>"planar_batch",
    AtomicRefine=>"atomic_refine", Microphone=>"microphone", Controllers=>"controllers",
    Playing=>"playing", PairBusy=>"pair_busy", HostInfo=>"host_info",
    HostDictation=>"dictation",
    ScaledDesktop=>"scaled_desktop", InputRepeat=>"input_repeat",
    ConfirmedEnd=>"confirmed_end", Clipboard=>"clipboard", Glyphs=>"glyphs", TwoParts=>"two_parts",
    MouseButtons=>"mouse_buttons", MicOnUse=>"mic_on_use",
    H264=>"h264", FreshDial=>"fresh_dial", MovedText=>"moving_text",
    SparePackets=>"spare_packets", Asking=>"asking", DragOut=>"drag_out", PostQuantum=>"post_quantum",
    MicSwitch=>"mic_switch", BigCursor=>"big_cursor", AdminFront=>"admin_front",
    PixelSteps=>"pixel_steps"
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps(u64);
impl Caps {
    pub fn has(self, c: Capability) -> bool {
        self.0 & (1 << c as u64) != 0
    }
    pub fn insert(&mut self, c: Capability) {
        self.0 |= 1 << c as u64
    }
    pub fn remove(&mut self, c: Capability) {
        self.0 &= !(1 << c as u64)
    }
    pub fn common(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}
impl Serialize for Caps {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_map(TABLE.iter().filter(|(c, _)| self.has(*c)).map(|(_, name)| (*name, true)))
    }
}
impl<'de> Deserialize<'de> for Caps {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let fields = BTreeMap::<String, serde_json::Value>::deserialize(d)?;
        let mut result = Self::default();
        for &(c, name) in TABLE {
            if let Some(value) = fields.get(name) {
                match value.as_bool() {
                    Some(true) => result.insert(c),
                    Some(false) => {}
                    None => return Err(serde::de::Error::custom("capability must be boolean")),
                }
            }
        }
        Ok(result)
    }
}

// The entry points are registered before opening. Context is borrowed only
// during live_host_run or live_poll_controllers, never retained by Rust.
use laminar_laminar::VideoSettings;
pub(super) type Encode = Option<
    unsafe extern "C" fn(
        *mut c_void,
        u32,
        u32,
        bool,
        *const VideoSettings,
        *mut u8,
        usize,
        *mut u8,
    ) -> usize,
>;
pub type Inject = Option<extern "C" fn(*mut c_void, Action) -> bool>;
pub type PadSink = Option<extern "C" fn(*mut c_void, game::Pad)>;
pub type CursorSink = Option<extern "C" fn(*mut c_void, bool)>;
pub type LockProbe = Option<extern "C" fn() -> bool>;
pub type PollPads = Option<extern "C" fn(*mut c_void, *mut Live)>;
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct Adapter {
    pub inject: Inject,
    pub controller: PadSink,
    pub cursor: CursorSink,
    pub locked: LockProbe,
    /// Whether that answer is current. A host that has to ask another process
    /// says false and asks now; words wait for it. None: it always is.
    pub sure: LockProbe,
    /// Whether some program may be reading a controller. Asked on every turn.
    pub playing: LockProbe,
    pub poll: PollPads,
    pub surface: Encode,
    /// Why `locked` says yes: a permission prompt is up, and nobody has locked it.
    pub asking: LockProbe,
    /// Whether a window running as administrator is in front on the desktop.
    pub admin_front: LockProbe,
}

#[unsafe(no_mangle)]
extern "C" fn live_adapter(l: &mut Live, adapter: Adapter) {
    l.adapter = adapter;
}
#[unsafe(no_mangle)]
pub(super) unsafe extern "C" fn live_poll_controllers(l: *mut Live, ctx: *mut c_void) {
    if unsafe { (*l).game.enabled }
        && let Some(poll) = unsafe { (*l).adapter.poll }
    {
        poll(ctx, l)
    }
}

// Test only: this thread's Live acts as one from before input_repeat.
#[cfg(test)]
thread_local! {
    pub(super) static NO_REPEAT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// This thread's Live acts as one from before fresh_dial.
    pub(super) static NO_FRESH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// This thread's Live acts as one from before post_quantum.
    pub(super) static NO_PQ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The host counts relative pointer steps in picture pixels.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_pixel_steps(l: &mut Live) {
    l.pixel_steps = true;
}

impl Live {
    pub(super) fn offers(&self, reports: bool, av1: bool, hevc: bool) -> Caps {
        let mut caps = self.capabilities(reports, av1);
        if !self.host && !hevc {
            caps.insert(H264);
        }
        caps
    }

    pub(super) fn capabilities(&self, reports: bool, av1: bool) -> Caps {
        let mut caps = Caps::default();
        let a = self.adapter;
        // Shared features are provided by the linked core on both sides.
        // Keep the actual implementation references here so removing one
        // fails at compile time, even when CI only builds a single target.
        macro_rules! register {
            ($cap:ident,$implementation:path) => {{
                let _ = $implementation;
                caps.insert($cap)
            }};
        }
        register!(Edits, edit::Edit::read);
        register!(MediaProbe, Live::probe);
        register!(KeyCopy, Live::receive_key_copy);
        #[cfg(test)]
        let old = NO_REPEAT.get();
        #[cfg(not(test))]
        let old = false;
        if !old {
            register!(InputRepeat, Live::receive_batch);
            register!(ConfirmedEnd, Live::confirm_leave);
        }
        register!(InlineStamp, Stamp::header);
        register!(Regions, Tx::start_stream);
        register!(TileBatch, Tx::start_stream);
        register!(PlanarBatch, Tx::planar_batches);
        register!(MovedText, Tx::moved_text);
        register!(AtomicRefine, Tx::atomic_refinements);
        register!(SparePackets, Tx::spare_packets);
        // LAMINAR_GLYPHS=0 on either side turns text held at the viewer off,
        // to compare a session with and without it.
        if std::env::var_os("LAMINAR_GLYPHS").is_none_or(|v| v != "0") {
            register!(Glyphs, Rx::glyphs);
        }
        register!(GameMode, game::live_game);
        register!(AudioRoute, Live::audio_route);
        register!(PairBusy, pair::pair_busy);
        // Host: it refuses a fresh-only dial over any session it has, so a
        // viewer may send one after a short silence (viewer::Redial).
        #[cfg(test)]
        let old = NO_FRESH.get();
        #[cfg(not(test))]
        let old = false;
        if !old {
            register!(FreshDial, pair::Takeover::verify);
        }
        // DTLS 1.3 with X25519MLKEM768 only (docs/post-quantum.md). A
        // browser's own DTLS can't, so the web client never claims it.
        #[cfg(test)]
        let old = NO_PQ.get();
        #[cfg(not(test))]
        let old = cfg!(target_family = "wasm");
        if !old {
            caps.insert(PostQuantum);
        }
        register!(HostInfo, seconds::Share::default);
        if self.clip.is_some() {
            register!(Clipboard, Live::clip_step);
        }
        // Host: it can tell what is being dragged. Viewer: it can go on with the drag.
        if self.clip.as_ref().is_some_and(|c| c.drags(self.host)) {
            register!(DragOut, clip::Clip::drag_out);
        }
        if self.desktop_scale > 1 {
            // Viewer: it would like a desktop drawn at this scale. Host: it
            // draws its virtual desktop at the offered scale.
            register!(ScaledDesktop, Hello::scaled);
        }
        if reports {
            register!(Receipts, upload::Reports::receipt);
        }
        if self.host {
            if self.pixel_steps {
                register!(PixelSteps, live_pixel_steps);
            }
            if a.inject.is_some() {
                caps.insert(ExtendedInput);
                register!(MouseButtons, input::live_translate)
            }
            if a.controller.is_some() {
                caps.insert(Gamepad);
                register!(Controllers, game::live_feel)
            }
            if a.cursor.is_some() {
                caps.insert(Cursor)
            }
            if a.locked.is_some() {
                caps.insert(LockStatus)
            }
            if a.asking.is_some() {
                caps.insert(Asking)
            }
            if a.admin_front.is_some() {
                caps.insert(AdminFront)
            }
            if a.playing.is_some() {
                caps.insert(Playing)
            }
            if self.microphone {
                register!(Microphone, sound::live_microphone);
                register!(MicSwitch, sound::live_mic_wanted);
                if self.mic_on_use {
                    register!(MicOnUse, sound::live_mic_use)
                }
            }
            if self.dictation.offers() && a.inject.is_some() {
                register!(HostDictation, dictate::live_dictation)
            }
            if a.surface.is_some() || cfg!(target_os = "macos") {
                register!(NativeVideo, Tx::surface_encoder)
            }
            if a.surface.is_none() && cfg!(target_os = "macos") {
                register!(TwoParts, Tx::two_parts);
                // Offered only by a viewer that can't decode HEVC.
                register!(H264, Tx::h264)
            }
        } else {
            register!(Cursor, live_sprite);
            register!(ExtendedInput, Live::send_input);
            register!(MouseButtons, live_input);
            register!(LockStatus, Live::layers);
            register!(Asking, Live::layers);
            register!(AdminFront, Live::layers);
            register!(PixelSteps, touch::live_touch_scale);
            #[cfg(not(target_family = "wasm"))]
            register!(Playing, viewer::Viewer::pad_idle);
            register!(Microphone, sound::live_microphone);
            register!(MicOnUse, sound::live_mic_use);
            register!(MicSwitch, sound::live_microphone);
            register!(HostDictation, Live::dictate);
            register!(NativeVideo, Rx::direct_video);
            // The Windows viewer joins two parts as the Mac does. The other
            // decoders take one unit for each picture. Phones and the
            // Apple TV could, but nobody has tried it on one yet.
            #[cfg(test)]
            let one = std::env::var_os("LAMINAR_ONE_PART").is_some(); // to compare the two
            #[cfg(not(test))]
            let one = false;
            if cfg!(any(target_os = "macos", windows)) && !one {
                register!(TwoParts, Rx::direct_video);
            }
            if a.poll.is_some() {
                caps.insert(Gamepad);
                register!(Controllers, game::live_feel)
            }
            if av1 {
                register!(Av1, laminar_laminar::av1_supported);
                register!(ScaledAv1, Tx::av1_capabilities);
            }
        }
        // Browsers can ignore CSS cursors larger than 128 pixels.
        if caps.has(Cursor) && !cfg!(target_family = "wasm") {
            register!(BigCursor, Sprite::message);
        }
        // Every viewer can send keys down and up: a desktop's keyboard, and a
        // phone's key row held by a finger (Esc held in a game).
        if !self.host
            || self.reports.desktop
            || (cfg!(any(target_os = "linux", windows))
                && self.host
                && a.inject.is_some()
                && a.surface.is_some())
            || (self.host
                && a.inject.is_some()
                && a.locked.is_some()
                && a.surface.is_none()
                && cfg!(target_os = "macos"))
        {
            register!(PhysicalKeys, input::physical_key);
        }
        caps
    }
}

#[test]
fn hevc_offer_changes_only_h264() -> Result<()> {
    let viewer = Live::new(false);
    let hello = |caps| viewer.hello(&tests::settings(1920, 1080), 1, caps);
    for av1 in [false, true] {
        let before = hello(viewer.capabilities(true, av1))?;
        let now = hello(viewer.offers(true, av1, true))?;
        assert_eq!(serde_json::to_vec(&before)?, serde_json::to_vec(&now)?);
        assert!(!now.caps.has(H264));
    }
    let mut expected = serde_json::to_value(hello(viewer.capabilities(true, false))?)?;
    expected["h264"] = true.into();
    assert_eq!(serde_json::to_value(hello(viewer.offers(true, false, false))?)?, expected);
    Ok(())
}

#[test]
fn parity() {
    extern "C" fn inject(_: *mut c_void, _: Action) -> bool {
        true
    }
    extern "C" fn pad(_: *mut c_void, _: game::Pad) {}
    extern "C" fn cursor(_: *mut c_void, _: bool) {}
    extern "C" fn locked() -> bool {
        false
    }
    extern "C" fn poll(_: *mut c_void, _: *mut Live) {}
    let mut mac = Live::new(true);
    let mut pc = Live::new(true);
    let mut viewer = Live::new(false);
    let shared = Adapter {
        inject: Some(inject),
        cursor: Some(cursor),
        locked: Some(locked),
        ..Default::default()
    };
    live_adapter(&mut mac, Adapter { controller: Some(pad), ..shared });
    unsafe extern "C" fn encode(
        _: *mut c_void,
        _: u32,
        _: u32,
        _: bool,
        _: *const VideoSettings,
        _: *mut u8,
        _: usize,
        _: *mut u8,
    ) -> usize {
        0
    }
    live_adapter(&mut pc, Adapter { surface: Some(encode), controller: Some(pad), asking: Some(locked), admin_front: Some(locked), ..shared });
    live_adapter(&mut viewer, Adapter { poll: Some(poll), ..Default::default() });
    let mut linux = Live::new(true);
    live_adapter(
        &mut linux,
        Adapter {
            surface: Some(encode),
            controller: Some(pad),
            ..shared
        },
    );
    for host in [&mut mac, &mut pc, &mut linux] {
        let caps = host.capabilities(false, false);
        assert!(!caps.has(Microphone) && !caps.has(HostDictation));
        sound::live_microphone(host, 1);
        assert!(!host.capabilities(false, false).has(MicOnUse));
        sound::live_microphone(host, 2);
        dictate::live_dictation(host, 1);
    }
    live_desktop_scale(&mut mac, 2); // on a screen made for the viewer
    live_desktop_scale(&mut pc, 2); // its virtual display at 200%
    live_pixel_steps(&mut linux); // X11 only
    let mut desktop = viewer::desktop();
    desktop.reports.desktop = true;
    for l in [&mut mac, &mut pc, &mut linux, &mut viewer] {
        l.clip = Some(Default::default());
    }
    desktop.clip = Some(Default::default());
    let mut mac_caps = mac.capabilities(true, true);
    mac_caps.insert(NativeVideo);
    mac_caps.insert(PhysicalKeys); // generated table describes macOS even on Linux CI
    mac_caps.insert(TwoParts);
    mac_caps.insert(H264);
    mac_caps.insert(DragOut); // once its clipboard runs (clip/mac.rs)
    let mut pc_caps = pc.capabilities(true, true);
    let mut linux_caps = linux.capabilities(false, false);
    pc_caps.insert(PhysicalKeys); // generated table describes Windows even elsewhere
    linux_caps.insert(PhysicalKeys);
    // Every viewer holds keys: one that can but doesn't offer it sends 0 ms
    // taps that games never see.
    assert!(viewer.capabilities(true, true).has(PhysicalKeys), "every viewer holds keys");
    assert!(desktop.capabilities(true, true).has(PhysicalKeys), "the desktop viewer holds keys");
    let mut apple_caps = viewer.offers(true, true, false);
    apple_caps.insert(TwoParts);
    apple_caps.insert(DragOut); // macOS: live_can_drag
    let mut desktop_caps = desktop.capabilities(true, true);
    // Linux; Windows has it, as the note says. A new viewer's decoder must leave out
    // coded rows that the stream crops, 160 of them at 2560x1440 (Video.swift, Compressors).
    desktop_caps.remove(TwoParts);
    let platforms = [mac_caps, pc_caps, linux_caps, apple_caps, desktop_caps];
    assert!(platforms.iter().all(|p| p.has(ExtendedInput) && p.has(GameMode)));
    assert!(platforms[..3].iter().all(|p| p.has(Gamepad) && p.has(Controllers)));
    assert!(platforms[4].has(Gamepad) && platforms[4].has(Receipts));
    assert!(!Live::new(true).capabilities(false, false).has(Gamepad));
}

#[test]
fn absent_callbacks_and_wire_extensions() {
    let mut mac = Live::new(true);
    live_adapter(&mut mac, Adapter::default());
    let caps = mac.capabilities(false, false);
    assert_eq!(caps.has(NativeVideo), cfg!(target_os = "macos"));
    for cap in [ExtendedInput, Gamepad, Cursor, LockStatus, Receipts] {
        assert!(!caps.has(cap));
    }
    let viewer = Live::new(false).capabilities(false, false);
    for cap in [Gamepad, Av1, ScaledAv1] {
        assert!(!viewer.has(cap));
    }
    let peer: Caps =
        serde_json::from_str(r#"{"cursor":true,"energy":true,"future":[123]}"#).unwrap();
    // `energy` from an older phone is an unknown key now.
    assert!(peer.has(Cursor));
    assert_eq!(peer.common(caps), Caps::default());
    assert!(serde_json::from_str::<Caps>(r#"{"cursor":1}"#).is_err());
}
