//! Each SRTP sample contains the cumulative displacement since the
//! previous reliable boundary. Losing the last move cannot misplace a
//! click. Losing the boundary cannot drag an old click into a new move.
use super::{Action, Live, Message, clock};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

// Adjacent polls can share one short radio loss burst. Preserve the
// fast race against ordered control and add one spaced copy if it could
// beat a round trip. SCTP remains authoritative on expiry or overflow.
#[derive(Default)]
pub(super) struct KeyCopies(VecDeque<(u64, Vec<u8>)>);

impl KeyCopies {
    fn schedule(&mut self, now: u64, rtt: u64, packet: Vec<u8>) {
        if rtt > 32_000_000 {
            self.0.push_back((now + 32_000_000, packet.clone()));
        }
        let fast = now + 2_000_000;
        let index = self.0.partition_point(|(due, _)| *due <= fast);
        self.0.insert(index, (fast, packet));
        self.0.truncate(32);
    }

    fn due(&mut self, now: u64) -> Option<Vec<u8>> {
        while self.0.front().is_some_and(|(due, _)| now >= *due) {
            let (due, packet) = self.0.pop_front()?;
            if now - due < 100_000_000 {
                return Some(packet);
            }
        }
        None
    }
}

// Every boundary (a key, click or the end of a movement) the host hasn't
// confirmed, repeated together in one datagram: soon after it is sent,
// then about once a round trip, and at once when packets arrive again
// after a gap. SCTP still carries every boundary; whichever copy comes
// first is applied and the other is ignored by its epoch, so nothing is
// typed twice, lost or left held after SCTP stalls behind an outage.
#[derive(Default)]
pub(super) struct Unconfirmed {
    // Each boundary with the count of dictation messages sent before it.
    list: VecDeque<(Motion, Option<Action>, u64)>,
    next: u64,
    step: u64,
    /// The epoch of the last boundary in the last datagram.
    last_sent: Option<u64>,
}
// At most this many boundaries wait; older ones are left to SCTP.
const WAITING: usize = 256;
// A repeat datagram stays well under any path's MTU.
const BATCH_BYTES: usize = 1000;
// The longest wait between repeats while nothing is confirmed.
const REPEAT_MAX: u64 = 200_000_000;
/// Between two packets of one movement, 250, 125 or 60 a second for a position and
/// 250 for a game's mouse. One is about 100 bytes.
const FINE: u64 = 4_000_000;
const COARSE: u64 = 16_666_667;

impl Unconfirmed {
    fn push(&mut self, now: u64, boundary: (Motion, Option<Action>, u64)) {
        self.list.push_back(boundary);
        while self.list.len() > WAITING {
            self.list.pop_front();
        }
        self.next = now + 2_000_000;
        self.step = 0;
    }
    /// Packets flow again after a gap: repeat now.
    pub(super) fn resume(&mut self, now: u64) {
        if !self.list.is_empty() {
            (self.next, self.step) = (now, 0);
        }
    }
    /// The host has applied every boundary before `epoch`.
    pub(super) fn confirm(&mut self, epoch: u64) {
        while self.list.front().is_some_and(|(m, ..)| m.epoch < epoch) {
            self.list.pop_front();
        }
        // All of the last datagram arrived and more waits (a burst typed
        // in a gap): send the next part now, not at the next repeat.
        if self.last_sent.is_some_and(|last| last < epoch) && !self.list.is_empty() {
            (self.next, self.step, self.last_sent) = (0, 0, None);
        }
    }
    fn due(&mut self, now: u64, rtt: u64) -> Option<Vec<u8>> {
        if self.list.is_empty() || now < self.next {
            return None;
        }
        let first = rtt.clamp(8_000_000, REPEAT_MAX);
        self.step = if self.step == 0 { first } else { (self.step * 2).min(REPEAT_MAX) };
        self.next = now + self.step;
        let mut batch = Vec::new();
        let mut packet = BATCH.to_vec();
        for b in &self.list {
            batch.push(*b);
            let Ok(encoded) = serde_json::to_vec(&batch) else { return None };
            if encoded.len() > BATCH_BYTES && batch.len() > 1 {
                break;
            }
            packet.truncate(BATCH.len());
            packet.extend(encoded);
            self.last_sent = Some(b.0.epoch);
        }
        Some(packet)
    }
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.list.len()
    }
    #[cfg(test)]
    pub(super) fn last_said(&self) -> Option<u64> {
        self.list.back().map(|b| b.2)
    }
}

pub(super) const BATCH: &[u8] = b"LMB1";
pub(super) const CONFIRM: &[u8] = b"LMA1";
pub(super) const KEY: &[u8] = b"LMK1";
pub(super) const TAG: &[u8] = b"LMM1";
#[derive(Default, Clone, Copy, Serialize, Deserialize)]
pub(super) struct Motion {
    epoch: u64,
    number: u64,
    action: Action,
}

impl Motion {
    fn encode(self) -> Vec<u8> {
        let mut data = TAG.to_vec();
        for n in [self.epoch, self.number, self.action.input_seq] {
            data.extend(n.to_le_bytes());
        }
        data.extend(self.action.x.to_le_bytes());
        data.extend(self.action.y.to_le_bytes());
        data.extend([
            self.action.kind as u8,
            self.action.phase as u8,
            self.action.momentum as u8,
            self.action.modifiers as u8,
        ]);
        data
    }
    pub(super) fn decode(b: &[u8]) -> Result<Self> {
        ensure!(b.len() == 36);
        Ok(Self {
            epoch: u64::from_le_bytes(b[..8].try_into()?),
            number: u64::from_le_bytes(b[8..16].try_into()?),
            action: Action {
                input_seq: u64::from_le_bytes(b[16..24].try_into()?),
                x: i32::from_le_bytes(b[24..28].try_into()?),
                y: i32::from_le_bytes(b[28..32].try_into()?),
                kind: b[32].into(),
                phase: b[33].into(),
                momentum: b[34].into(),
                modifiers: b[35].into(),
                key: 0,
            },
        })
    }
}

#[derive(Default)]
pub(super) struct Stream {
    current: Motion,
    future: Option<Motion>,
    due: u64,
    pending: bool,
    finish: u64,
}

#[cfg(target_family = "wasm")]
impl Stream {
    pub(super) fn active(&self) -> bool {
        self.current.number > 0
    }
}

impl Action {
    pub(super) fn continuous(self) -> bool {
        matches!(self.kind, 1 | 8) || (self.kind == 3 && (self.phase == 2 || self.momentum == 2))
    }
    /// Two moves as one, if nothing is lost by it.
    pub(super) fn with(self, next: Action) -> Option<Action> {
        let one = Action { x: self.x.saturating_add(next.x), y: self.y.saturating_add(next.y), ..next };
        (next.kind != 8 && next.continuous() && self.same(next) && one.valid()).then_some(one)
    }
    fn same(self, other: Action) -> bool {
        (self.kind, self.phase, self.momentum, self.modifiers)
            == (other.kind, other.phase, other.momentum, other.modifiers)
    }
}

impl Live {
    pub(super) fn send_input(&mut self, mut a: Action) -> Result<()> {
        if !a.continuous() {
            self.pipe.typed(clock());
            return self.finish_motion(Some(a));
        }
        let old = self.timing.moves.current;
        // Each half-range endpoint is at most one valid delta from
        // any other endpoint, even if intermediate packets are lost.
        let split = a.kind != 8
            && (old
                .action
                .x
                .saturating_add(a.x)
                .unsigned_abs()
                .max(old.action.y.saturating_add(a.y).unsigned_abs())
                > 8192);
        if old.number != 0 && (!old.action.same(a) || split) {
            self.finish_motion(None)?;
        }
        if a.kind != 8 && a.x.unsigned_abs().max(a.y.unsigned_abs()) > 8192 {
            return self.finish_motion(Some(a));
        }
        let stream = &mut self.timing.moves;
        if a.kind != 8 {
            a.x = a.x.saturating_add(stream.current.action.x);
            a.y = a.y.saturating_add(stream.current.action.y);
        }
        stream.current.number += 1;
        stream.current.action = a;
        stream.pending = true;
        stream.finish = clock() + 65_000_000;
        self.send_motion(clock())
    }
    fn finish_motion(&mut self, action: Option<Action>) -> Result<()> {
        let m = self.timing.moves.current;
        if m.number > 0 || action.is_some() {
            if action.is_some_and(|a| a.kind != 12) {
                self.speech_before_input()?;
            }
            self.control(Message::Boundary(m, action))?;
            let repeat = self.negotiated.has(super::caps::Capability::InputRepeat);
            // Repeats carry the dictation messages sent before them: the
            // host applies one only after those, so none overtakes words.
            if repeat && self.ready() {
                self.timing.unconfirmed.push(clock(), (m, action, self.timing.said));
            }
            // The older key copies can't wait for words: none while
            // speech may still be under way.
            let overtakes = !repeat && self.speech_under_way();
            // A lost SCTP segment can withhold a whole line of typing.
            // Keep the ordered copy authoritative and race it with a
            // protected datagram only when there is no motion to flush.
            if !repeat
                && !overtakes
                && m.number == 0
                && let Some(key) = action.filter(|a| matches!(a.kind, 4 | 9))
                && self.ready()
                && let Ok(encoded) = serde_json::to_vec(&(m.epoch, key))
            {
                let mut packet = KEY.to_vec();
                packet.extend(encoded);
                self.timing.retry_keys.schedule(clock(), self.timing.rtt, packet);
            }
            self.timing.moves = Stream::default();
            self.timing.moves.current.epoch = m.epoch + 1;
        }
        Ok(())
    }
    pub(super) fn send_motion(&mut self, now: u64) -> Result<()> {
        if let Some(packet) = self.timing.retry_keys.due(now) {
            let _ = self.send_packet(&packet, now, false);
        }
        if let Some(packet) = self.timing.unconfirmed.due(now, self.timing.rtt) {
            let _ = self.send_packet(&packet, now, false);
        }
        let stream = &mut self.timing.moves;
        if stream.current.number == 0 {
            return Ok(());
        }
        if now >= stream.finish {
            return self.finish_motion(None);
        }
        if stream.pending && now >= stream.due {
            let data = stream.current.encode();
            let period = match stream.current.action.kind {
                1 => FINE,
                // A game reads the pointer more often than it draws. The farther the
                // host, the less a few ms count, and a slow uplink shows in the round trip:
                // one packet alone takes 3 ms at the 0.25 Mb/s that 250 a second fill.
                8 if (1..3_000_000).contains(&self.timing.rtt) => FINE,
                8 => (self.timing.rtt / 4).clamp(2 * FINE, COARSE),
                _ => COARSE,
            };
            stream.due = stream.due.max(now.saturating_sub(period / 4)) + period;
            stream.pending = false;
            self.send_packet(&data, now, false)?;
        }
        Ok(())
    }
    pub(super) fn receive_key_copy(&mut self, epoch: u64, key: Action) -> Result<()> {
        let current = self.timing.moves.current;
        // Never overtake an earlier key, modifier transition or mouse-up.
        // Future copies are expendable. SCTP still delivers every boundary.
        ensure!(matches!(key.kind, 4 | 9) && key.valid());
        if epoch == current.epoch && current.number == 0 {
            self.receive_motion(current, Some(Some(key)))?;
        }
        Ok(())
    }

    /// Host: apply the boundaries it hasn't yet, in order, and confirm.
    /// A batch that starts past the next boundary waits for SCTP to fill
    /// the hole.
    pub(super) fn receive_batch(&mut self, batch: &[u8]) -> Result<()> {
        let list: Vec<(Motion, Option<Action>, u64)> = serde_json::from_slice(batch)?;
        for (m, a, said) in list {
            // A hole, or words spoken before it not here yet: SCTP brings
            // them, in order, and the boundary after them.
            if m.epoch > self.timing.moves.current.epoch || said > self.timing.said {
                break;
            }
            self.receive_motion(m, Some(a))?;
        }
        let mut packet = CONFIRM.to_vec();
        packet.extend(self.timing.moves.current.epoch.to_le_bytes());
        // A confirmation that can't be sent is repeated with the next batch.
        let _ = self.send_packet(&packet, clock(), false);
        Ok(())
    }

    pub(super) fn receive_motion(
        &mut self,
        m: Motion,
        boundary: Option<Option<Action>>,
    ) -> Result<()> {
        let old = self.timing.moves.current;
        ensure!(
            (boundary.is_some() && m.number == 0)
                || (m.action.continuous() && m.action.valid() && m.number > 0)
        );
        if m.epoch < old.epoch {
            // Late datagram or reliable duplicate of an applied key.
            return Ok(());
        }
        if m.epoch != old.epoch {
            ensure!(boundary.is_none());
            if m.epoch > old.epoch
                && self
                    .timing
                    .moves
                    .future
                    .is_none_or(|s| (s.epoch, s.number) < (m.epoch, m.number))
            {
                self.timing.moves.future = Some(m);
            }
            return Ok(());
        }
        if m.number > old.number {
            let mut a = m.action;
            ensure!(old.number == 0 || a.same(old.action));
            if a.kind != 8 {
                a.x = a.x.saturating_sub(old.action.x);
                a.y = a.y.saturating_sub(old.action.y);
            }
            ensure!(a.valid());
            self.timing.moves.current = m;
            self.enqueue_input(a)?;
        }
        if let Some(action) = boundary {
            if let Some(a) = action {
                self.enqueue_input(a)?;
            }
            self.timing.moves.current = Motion { epoch: old.epoch + 1, ..Default::default() };
            if let Some(next) = self.timing.moves.future.take() {
                self.receive_motion(next, None)?;
            }
        }
        Ok(())
    }
}

#[test]
fn loss_reordering_and_final_position() -> Result<()> {
    let mut host = Live::new(true);
    let sample = |number, x| Motion {
        epoch: 0,
        number,
        action: Action { kind: 1, x, ..Default::default() },
    };
    host.receive_motion(sample(2, 40), None)?;
    host.receive_motion(sample(1, 20), None)?;
    host.receive_motion(sample(4, 45), Some(None))?;
    host.receive_motion(sample(3, 42), None)?;
    assert_eq!(host.inputs.iter().map(|a| a.x).collect::<Vec<_>>(), [40, 5]);
    Ok(())
}

#[test]
fn reordered_drag_waits_for_button_and_scroll_keeps_total() -> Result<()> {
    let mut host = Live::new(true);
    let sample = |epoch, number, kind, x| Motion {
        epoch,
        number,
        action: Action { kind, x, phase: if kind == 3 { 2 } else { 0 }, ..Default::default() },
    };
    host.receive_motion(sample(1, 2, 1, 40), None)?;
    assert!(host.inputs.is_empty());
    let button = |kind| Some(Some(Action { kind, ..Default::default() }));
    host.receive_motion(Motion::default(), button(6))?;
    host.receive_motion(sample(1, 3, 1, 57), button(7))?;
    host.receive_motion(sample(2, 3, 3, -12), None)?;
    host.receive_motion(sample(2, 5, 3, -21), Some(None))?;
    assert_eq!(
        host.inputs.iter().map(|a| (a.kind, a.x)).collect::<Vec<_>>(),
        [(6, 0), (1, 40), (1, 17), (7, 0), (3, -12), (3, -9)]
    );
    Ok(())
}

#[test]
fn key_copies_outlast_a_short_burst_without_overwriting_fast_input() {
    let mut copies = KeyCopies::default();
    for i in 0..3 {
        copies.schedule(i * 4_000_000, 80_000_000, vec![i as u8]);
    }
    for i in 0..3 {
        assert_eq!(copies.due(i * 4_000_000 + 2_000_000), Some(vec![i as u8]));
    }
    assert!(copies.due(25_000_000).is_none());
    assert_eq!(copies.due(32_000_000), Some(vec![0]));
    assert_eq!(copies.due(36_000_000), Some(vec![1]));
    assert_eq!(copies.due(40_000_000), Some(vec![2]));
    assert!(copies.due(41_000_000).is_none());
    for i in 0..33 {
        copies.schedule(50_000_000, 80_000_000, vec![i]);
    }
    assert_eq!(copies.0.len(), 32);
    assert_eq!(copies.due(82_000_000), Some(vec![0]));
    assert!(copies.due(182_000_000).is_none());
}

#[test]
fn keys_race_reliable_delivery_without_reordering_or_repetition() -> Result<()> {
    let mut host = Live::new(true);
    let key = |key| Action { kind: 4, key, ..Default::default() };
    let reliable = |host: &mut Live, epoch, value| {
        host.receive_motion(Motion { epoch, ..Default::default() }, Some(Some(key(value))))
    };
    host.receive_key_copy(1, key(66))?;
    assert!(host.inputs.is_empty());
    host.receive_key_copy(0, key(65))?;
    host.receive_key_copy(0, key(65))?;
    reliable(&mut host, 0, 65)?;
    reliable(&mut host, 1, 66)?;
    host.receive_key_copy(1, key(66))?;
    assert_eq!(host.inputs.iter().map(|a| a.key).collect::<Vec<_>>(), [65, 66]);
    Ok(())
}

#[test]
fn compact_momentum_packet_preserves_cumulative_displacement() -> Result<()> {
    let m = Motion {
        epoch: 7,
        number: 90,
        action: Action {
            kind: 3,
            momentum: 2,
            input_seq: 1 << 48,
            x: -35,
            y: 219,
            ..Default::default()
        },
    };
    let packet = m.encode();
    assert!(Motion::decode(&packet[5..]).is_err());
    let received = Motion::decode(&packet[TAG.len()..])?;
    assert!(received.action.continuous());
    assert_eq!(received.encode(), packet);
    Ok(())
}

#[test]
fn a_repeat_waits_for_the_words_spoken_before_it() -> Result<()> {
    let mut host = Live::new(true);
    let key = |key| Action { kind: 4, key, ..Default::default() };
    let batch = |list: &[(u64, u16, u64)]| {
        let list: Vec<_> =
            list.iter().map(|&(epoch, k, said)| (Motion { epoch, ..Default::default() }, Some(key(k)), said)).collect();
        serde_json::to_vec(&list).unwrap()
    };
    // Typed after two dictation messages the host hasn't had yet.
    host.receive_batch(&batch(&[(0, 65, 0), (1, 66, 2)]))?;
    assert_eq!(host.inputs.iter().map(|a| a.key).collect::<Vec<_>>(), [65]);
    host.timing.said = 2; // the words arrived (SCTP, in order)
    host.receive_batch(&batch(&[(1, 66, 2)]))?;
    assert_eq!(host.inputs.iter().map(|a| a.key).collect::<Vec<_>>(), [65, 66]);
    Ok(())
}

#[test]
fn positions_are_sent_often_where_it_counts() -> Result<()> {
    // A mouse that tells 1000 times a second, for one second.
    let sent = |kind, rtt_ms: u64| -> Result<(usize, u64)> {
        let mut v = Live::new(false);
        v.timing.rtt = rtt_ms * 1_000_000;
        let (mut said, mut worst) = (vec![], 0);
        for ms in 0..1000u64 {
            super::SIM_TIME.set((1000 + ms) * 1_000_000);
            let phase = if kind == 3 { 2 } else { 0 };
            v.send_input(Action { kind, x: 1, phase, input_seq: ms + 1, ..Default::default() })?;
            v.send_motion(clock())?;
            for p in v.timing.datagrams.drain(..).filter(|p| p.starts_with(TAG)) {
                said.push(Motion::decode(&p[TAG.len()..])?.action.input_seq);
            }
            worst = worst.max(ms + 1 - said.last().copied().unwrap_or(0));
        }
        super::SIM_TIME.set(0);
        Ok((said.len(), worst))
    };
    for (kind, rtt, count, behind) in
        [(1, 1, 250, 4), (1, 200, 250, 4), (8, 1, 250, 4), (8, 4, 125, 8), (8, 32, 125, 8), (8, 70, 60, 17), (8, 200, 60, 17), (3, 1, 60, 17)]
    {
        let (n, worst) = sent(kind, rtt)?;
        assert!(n.abs_diff(count) <= count / 20 && worst <= behind, "{kind} at {rtt} ms: {n}, {worst} ms behind");
    }
    Ok(())
}
