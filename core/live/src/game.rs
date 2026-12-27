//! Negotiated SRTP substream. Deltas are relative to neutral, never to the
//! preceding datagram. A lost release cannot poison subsequent samples.
use super::{Live, Message, clock, status};
use anyhow::{Result, ensure};
use std::collections::VecDeque;

/// Buttons, sticks in 8 bits and triggers: all that older peers know.
pub(super) const TAG: &[u8] = b"LMG1";
/// The whole `Pad`, once both sides have the controllers capability.
pub(super) const FULL: &[u8] = b"LMG2";
pub(super) const SLOTS: usize = 4;
const HAPTICS: u8 = 4;
const STAYS: u8 = 8;
/// `Pad::buttons` that fit in the older message.
const PLAIN: u32 = 0x7fff;

/// One controller's whole state. Hosts present as much of it as they can.
///
/// Caps: 1 present, 2 sticks and triggers, 4 rumble. On a host 8 says that the
/// viewer keeps a controller plugged in while its menu is open, so no caps
/// means that it left.
///
/// Kind: 0 unknown, 1 Xbox, 2 DualSense, 3 Steam Controller, 4 DualShock 4.
///
/// Buttons from bit 0: south east west north, L1 R1, L3 R3, d-pad up down left
/// right, start back guide, then share or quick access, L4 L5 R4 R5, left and
/// right pad click, left and right pad touch, L2 R2 click, left and right stick
/// touch, left and right grip touch. A DualSense clicks the left pad, and its
/// two fingers are the left and right touch.
#[derive(Default, Copy, Clone, PartialEq, Debug)]
#[repr(C)]
pub struct Pad {
    pub index: u8,
    pub caps: u8,
    pub kind: u8,
    pub lt: u8,
    pub rt: u8,
    pub buttons: u32,
    /// Right and up are positive.
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    /// Left and right pad, or two fingers: x, y from the top left, pressure.
    pub touch: [[u16; 3]; 2],
    /// x right, y up, z towards the player. 8192 is 1 g, 32768 is 2000 degrees
    /// a second.
    pub accel: [i16; 3],
    pub gyro: [i16; 3],
}
impl Pad {
    /// What an older peer can carry.
    fn plain(self) -> Self {
        let stick = |v| i16::from(coarse(v)) * 258;
        Self {
            index: self.index,
            caps: self.caps,
            lt: self.lt,
            rt: self.rt,
            buttons: self.buttons & PLAIN,
            lx: stick(self.lx),
            ly: stick(self.ly),
            rx: stick(self.rx),
            ry: stick(self.ry),
            ..Default::default()
        }
    }
    fn encode(self, stamp: u64) -> Vec<u8> {
        let mut b = Vec::with_capacity(22);
        b.extend(TAG);
        b.extend(stamp.to_le_bytes());
        b.push(self.index | self.caps << 2);
        b.push(0);
        let stick = |v| coarse(v) as u8;
        for (i, x) in [
            stick(self.lx),
            stick(self.ly),
            stick(self.rx),
            stick(self.ry),
            self.lt,
            self.rt,
        ]
        .into_iter()
        .enumerate()
        {
            if x != 0 {
                b[13] |= 1 << i;
                b.push(x);
            }
        }
        if self.buttons != 0 {
            b[13] |= 64;
            b.extend((self.buttons as u16).to_le_bytes());
        }
        b
    }
    fn decode(bytes: &[u8]) -> Result<(u64, Self)> {
        ensure!(bytes.len() >= 10 && bytes[8] < 32 && bytes[9] < 128);
        let stamp = u64::from_le_bytes(bytes[..8].try_into()?);
        let mut rest = &bytes[10..];
        let mut axes = [0; 6];
        for (i, x) in axes.iter_mut().enumerate() {
            if bytes[9] & (1 << i) != 0 {
                ensure!(!rest.is_empty());
                *x = rest[0];
                rest = &rest[1..];
            }
        }
        let buttons = if bytes[9] & 64 != 0 {
            u16::from_le_bytes(rest.try_into()?)
        } else {
            ensure!(rest.is_empty());
            0
        };
        let [lx, ly, rx, ry, lt, rt] = axes;
        let stick = |v: u8| i16::from((v as i8).max(-127)) * 258;
        let pad = Self {
            index: bytes[8] & 3,
            caps: bytes[8] >> 2,
            buttons: buttons.into(),
            lx: stick(lx),
            ly: stick(ly),
            rx: stick(rx),
            ry: stick(ry),
            lt,
            rt,
            ..Default::default()
        };
        pad.checked(stamp)
    }
    fn checked(self, stamp: u64) -> Result<(u64, Self)> {
        ensure!(self.caps != 0 || self == Self { index: self.index, ..Default::default() });
        Ok((stamp, self))
    }
    fn body(&self) -> [u8; 38] {
        let mut b = [0; 38];
        b[..4].copy_from_slice(&self.buttons.to_le_bytes());
        b[4..6].copy_from_slice(&[self.lt, self.rt]);
        let sticks = [self.lx, self.ly, self.rx, self.ry].map(|v| v as u16);
        let motion = [self.accel, self.gyro].map(|v| v.map(|x| x as u16));
        let words = sticks.iter().chain(self.touch.as_flattened()).chain(motion.as_flattened());
        for (out, v) in b[6..].chunks_exact_mut(2).zip(words) {
            out.copy_from_slice(&v.to_le_bytes());
        }
        b
    }
    /// A stamp, slot and caps, kind, one bit for each group of the body that is
    /// not all zero, then those groups.
    fn encode_full(self, stamp: u64) -> Vec<u8> {
        let mut b = Vec::with_capacity(53);
        b.extend(FULL);
        b.extend(stamp.to_le_bytes());
        b.extend([self.index | self.caps << 2, self.kind, 0]);
        let body = self.body();
        let mut at = 0;
        for (i, n) in GROUPS.into_iter().enumerate() {
            let group = &body[at..at + n];
            if group.iter().any(|&x| x != 0) {
                b[14] |= 1 << i;
                b.extend(group);
            }
            at += n;
        }
        b
    }
    fn decode_full(bytes: &[u8]) -> Result<(u64, Self)> {
        ensure!(bytes.len() >= 11 && bytes[8] < 32);
        let mut body = [0; 38];
        let (mut rest, mut at) = (&bytes[11..], 0);
        for (i, n) in GROUPS.into_iter().enumerate() {
            if bytes[10] & (1 << i) != 0 {
                ensure!(rest.len() >= n);
                body[at..at + n].copy_from_slice(&rest[..n]);
                rest = &rest[n..];
            }
            at += n;
        }
        ensure!(rest.is_empty());
        let w = |i: usize| u16::from_le_bytes([body[6 + 2 * i], body[7 + 2 * i]]);
        let s = |i| w(i) as i16;
        let pad = Self {
            index: bytes[8] & 3,
            caps: bytes[8] >> 2,
            kind: bytes[9],
            buttons: u32::from_le_bytes(body[..4].try_into()?),
            lt: body[4],
            rt: body[5],
            lx: s(0),
            ly: s(1),
            rx: s(2),
            ry: s(3),
            touch: [[w(4), w(5), w(6)], [w(7), w(8), w(9)]],
            accel: [s(10), s(11), s(12)],
            gyro: [s(13), s(14), s(15)],
        };
        pad.checked(u64::from_le_bytes(bytes[..8].try_into()?))
    }
}
/// Buttons, triggers, left stick, right stick, two touches, accel, gyro.
const GROUPS: [usize; 8] = [4, 2, 4, 4, 6, 6, 6, 6];
/// The older message's stick: 8 bits, 127 at the edge.
fn coarse(v: i16) -> i8 {
    (f32::from(v) / 258.).round() as i8
}

/// What a game sends back to a controller, beyond one rumble strength.
#[derive(Copy, Clone, PartialEq, Debug)]
#[repr(C)]
pub struct Feel {
    pub index: u8,
    /// 1 motors: low, high, left trigger, right trigger, ms.
    /// 2 a Steam Controller's haptic report, its id first.
    /// 3 light: red, green, blue. 4 player lights: a DualSense's five bits.
    /// 5 a DualSense's trigger effects: mode and ten parameters, left then right.
    pub kind: u8,
    pub length: u8,
    pub data: [u8; 24],
}
const REPORT: u8 = 2;
impl Feel {
    pub(super) fn new(index: u8, kind: u8, bytes: &[u8]) -> Result<Self> {
        let mut f = Self { index, kind, length: bytes.len() as u8, ..Default::default() };
        ensure!(bytes.len() <= f.data.len());
        f.data[..bytes.len()].copy_from_slice(bytes);
        Ok(f)
    }
}
impl Default for Feel {
    fn default() -> Self {
        Self { index: 0, kind: 0, length: 0, data: [0; 24] }
    }
}

#[derive(Default)]
struct Slot {
    stamp: u64,
    pad: Pad,
    fresh: bool,
    rumble: Option<(u8, u8)>,
    feel: VecDeque<Feel>,
}

#[derive(Default)]
pub(super) struct Game {
    pub enabled: bool,
    /// Both sides know the whole `Pad` and `Feel`.
    pub full: bool,
    pub hz: u32,
    slots: [Slot; SLOTS],
    started: u64,
}
impl Game {
    // A setup-flight RTT may predate media or even the impaired path.
    // Start conservatively until a *fresh* in-stream reply proves headroom.
    fn period(&mut self, now: u64, pong: u64, rtt: u64) -> u64 {
        if self.started == 0 {
            self.started = now;
        }
        if pong < self.started + 300_000_000
            || now.saturating_sub(pong) > 2_000_000_000
            || rtt >= 120_000_000
        {
            32_000_000
        } else if rtt >= 70_000_000 {
            16_000_000
        } else {
            4_000_000
        }
    }

    pub fn receive(&mut self, data: &[u8], full: bool, now: u64) -> Result<()> {
        let (stamp, mut p) = if full { Pad::decode_full(data)? } else { Pad::decode(data)? };
        if full && p.caps != 0 {
            p.caps |= STAYS;
        }
        let s = &mut self.slots[p.index as usize];
        if stamp > s.stamp {
            let changed = s.pad.plain() != p.plain();
            s.stamp = stamp;
            s.pad = p;
            s.fresh = true;
            // When a controller's state changed, never what was pressed. Not for
            // keepalives, and not for motion or touch, which never rest.
            if changed {
                laminar_laminar::diag::line(&format!("pad,{stamp},{now},{}", p.index));
            }
        }
        Ok(())
    }
    pub fn rumble(&mut self, index: u8, strength: u8, duration: u8) {
        if let Some(slot) = self.slots.get_mut(index as usize)
            && slot.pad.caps & HAPTICS != 0
        {
            slot.rumble = Some((strength, duration));
        }
    }
    /// The newest state of each kind is enough, but every haptic report counts.
    pub fn feel(&mut self, f: Feel) {
        let Some(slot) = self.slots.get_mut(f.index as usize) else { return };
        if slot.pad.caps == 0 {
            return;
        }
        if f.kind != REPORT {
            slot.feel.retain(|x| x.kind != f.kind);
        }
        if slot.feel.len() == 32 {
            slot.feel.pop_front();
        }
        slot.feel.push_back(f);
    }
}

/// Set 0/60/120 before open. Query with -1 after negotiation.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_game(l: &mut Live, hz: i32) -> i32 {
    if !l.host && l.link.is_none() && matches!(hz, 0 | 60 | 120) {
        l.game.hz = hz as u32;
    }
    l.game.hz as i32
}
/// Host speakers during a session. A viewer sets 0 (mute, the default) or 1
/// (keep playing) before connecting; anyone passes -1 to read. On a host
/// the value is the connected viewer's choice.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_speakers(l: &mut Live, on: i32) -> i32 {
    if !l.host && l.link.is_none() && matches!(on, 0 | 1) {
        l.host_speakers = on == 1;
    }
    i32::from(l.host_speakers)
}
/// Slots 0..3. A viewer sends the slot's state; a host takes the next one.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_pad(l: &mut Live, p: &mut Pad) -> i32 {
    status(|| {
        if !l.game.enabled || !l.link.as_ref().is_some_and(|v| v.peer.media_ready()) {
            return Ok(0);
        }
        if l.host {
            for s in &mut l.game.slots {
                if std::mem::take(&mut s.fresh) {
                    *p = s.pad;
                    l.frames.pad(clock());
                    return Ok(1);
                }
            }
            return Ok(0);
        }
        ensure!(p.index < SLOTS as u8 && p.caps < 8);
        let t = clock();
        let period = l.game.period(t, l.timing.pong, l.timing.rtt);
        if !l.game.full {
            *p = p.plain();
        }
        let s = &mut l.game.slots[p.index as usize];
        if s.pad.caps == 0 && p.caps == 0 {
            return Ok(0);
        }
        if p.caps == 0 {
            s.feel.clear();
        }
        // No replay queue, even during negotiation. Repeat the *current*
        // state as a lease, including neutral after a missed button-up.
        if t < s.stamp + period || (*p == s.pad && (p.caps == 0 || t < s.stamp + 80_000_000)) {
            return Ok(0);
        }
        let changed = s.pad != *p;
        s.pad = *p;
        s.stamp = t;
        if changed {
            l.frames.pad(t);
        }
        let packet = if l.game.full { p.encode_full(t) } else { p.encode(t) };
        l.send_packet(&packet, t, false)?;
        l.flush()?;
        Ok(1)
    })
}

/// Client polls by slot. Result packs strength in the high byte and ms in the low byte.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_rumble(l: &mut Live, index: u8, strength: u8, ms: u8) -> i32 {
    status(|| {
        if !l.game.enabled || index >= SLOTS as u8 || l.link.is_none() {
            return Ok(0);
        }
        let slot = &mut l.game.slots[index as usize];
        if !l.host {
            return Ok(slot.rumble.take().map_or(0, |(v, d)| i32::from(v) * 256 + i32::from(d)));
        }
        if slot.pad.caps & HAPTICS == 0 {
            return Ok(0);
        }
        l.control(Message::Rumble(index, strength, ms))?;
        Ok(1)
    })
}

/// Host: send this to the slot's controller; 0 if the viewer can't take it, and
/// `live_rumble` is what is left. Viewer: take what came for slot `index`.
#[unsafe(no_mangle)]
pub(super) extern "C" fn live_feel(l: &mut Live, f: &mut Feel) -> i32 {
    status(|| {
        if !l.game.full || f.index >= SLOTS as u8 || l.link.is_none() {
            return Ok(0);
        }
        let slot = &mut l.game.slots[f.index as usize];
        if !l.host {
            return Ok(slot.feel.pop_front().map(|next| *f = next).map_or(0, |()| 1));
        }
        ensure!(f.length as usize <= f.data.len());
        if slot.pad.caps == 0 {
            return Ok(0);
        }
        l.control(Message::Feel(f.index, f.kind, f.data[..f.length as usize].to_vec()))?;
        Ok(1)
    })
}

#[test]
fn deltas_survive_loss_reordering_and_release() -> Result<()> {
    let mut game = Game::default();
    let a = Pad {
        index: 3,
        caps: 7,
        buttons: 0x7faa,
        lx: -127 * 258,
        rx: 88 * 258,
        lt: 239,
        rt: 255,
        ..Default::default()
    };
    let b = Pad { index: 3, caps: 7, ly: 42 * 258, ..Default::default() };
    let packet = a.encode(1);
    let bytes = &packet[TAG.len()..];
    for len in 0..bytes.len() {
        assert!(Pad::decode(&bytes[..len]).is_err());
    }
    assert_eq!(Pad::decode(bytes)?, (1, a));
    game.receive(bytes, false, 10)?;
    game.receive(&b.encode(5)[TAG.len()..], false, 11)?;
    game.receive(bytes, false, 12)?;
    assert_eq!(game.slots[3].pad, b);
    game.rumble(3, 100, 50);
    assert_eq!(game.slots[3].rumble, Some((100, 50)));
    game.rumble(0, 100, 50);
    assert_eq!(game.slots[0].rumble, None);
    assert!(b.encode(2).len() < packet.len());
    Ok(())
}

#[test]
fn whole_controllers_and_what_games_send_back() -> Result<()> {
    let steam = Pad {
        index: 2,
        caps: 7,
        kind: 3,
        lt: 9,
        buttons: 0x3000_8001,
        ry: -32767,
        touch: [[1, 2, 3], [65535, 0, 0]],
        accel: [-1, 8192, 0],
        gyro: [0, 0, i16::MIN],
        ..Default::default()
    };
    let packet = steam.encode_full(7);
    let bytes = &packet[FULL.len()..];
    assert_eq!(packet.len(), 15 + 4 + 2 + 4 + 6 + 6 + 6 + 6);
    assert_eq!(Pad::decode_full(bytes)?, (7, steam));
    for len in 0..bytes.len() {
        assert!(Pad::decode_full(&bytes[..len]).is_err());
    }
    let every = Pad { lx: 1, ..steam };
    assert_eq!(Pad::decode_full(&every.encode_full(8)[4..])?, (8, every));
    // An older host gets what it knows, in the bytes it knows.
    let plain = steam.plain();
    assert_eq!(Pad::decode(&steam.plain().encode(9)[4..])?, (9, plain));
    assert_eq!((plain.buttons, plain.ry, plain.kind), (1, -32766, 0));

    let mut game = Game::default();
    game.feel(Feel::new(2, 1, &[1; 5])?);
    assert!(game.slots[2].feel.is_empty(), "nothing for an empty slot");
    game.receive(bytes, true, 10)?;
    assert_eq!(game.slots[2].pad.caps, 7 | STAYS);
    game.receive(&Pad { index: 2, ..Default::default() }.encode_full(8)[4..], true, 11)?;
    assert_eq!(game.slots[2].pad.caps, 0);
    game.receive(&steam.encode_full(9)[4..], true, 12)?;
    for i in 0..40 {
        game.feel(Feel::new(2, 1, &[i; 5])?);
        game.feel(Feel::new(2, REPORT, &[0x81, i])?);
    }
    let kept: Vec<_> = game.slots[2].feel.iter().map(|f| (f.kind, f.data[1])).collect();
    assert_eq!(kept.len(), 32);
    assert_eq!(kept[31], (REPORT, 39));
    assert_eq!(kept.iter().filter(|x| x.0 == 1).collect::<Vec<_>>(), [&(1, 39)]);
    assert!(Feel::new(0, 1, &[0; 25]).is_err());
    Ok(())
}

#[test]
fn cadence_requires_live_feedback() {
    let mut game = Game::default();
    assert_eq!(game.period(1, 0, 0), 32_000_000);
    assert_eq!(game.period(900_000_000, 800_000_000, 18_000_000), 4_000_000);
    assert_eq!(game.period(900_000_000, 800_000_000, 78_000_000), 16_000_000);
    assert_eq!(game.period(900_000_000, 800_000_000, 130_000_000), 32_000_000);
    assert_eq!(game.period(3_000_000_000, 800_000_000, 18_000_000), 32_000_000);
}

#[test]
fn game_and_function_keys_require_support() -> Result<()> {
    let mut viewer = Live::new(false);
    let mut pad = Pad { caps: 7, buttons: 1, ..Default::default() };
    assert_eq!(live_pad(&mut viewer, &mut pad), 0);
    assert_eq!(live_rumble(&mut viewer, 0, 0, 0), 0);
    assert_eq!(live_game(&mut viewer, 144), 0);
    assert_eq!(live_game(&mut viewer, 120), 120);
    for key in [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111] {
        let mut action = super::Action { kind: 9, key, modifiers: 15, ..Default::default() };
        assert!(action.valid());
        assert_eq!(super::live_input(&mut viewer, &mut action), 0);
        let mut host = Live::new(true);
        host.enqueue_input(action)?;
        assert_eq!(host.inputs.pop_front().unwrap().key, key);
    }
    Ok(())
}
