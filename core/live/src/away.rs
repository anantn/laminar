//! Host: keys and clicks while a picture is coded.
//!
//! The encoder used to run inside the session loop, which reads the network
//! and injects input only between steps. A picture of 3456x2168 took up to
//! 35 ms, so a key that arrived meanwhile waited in the socket for the rest of
//! it. Now the reader thread stamps arrivals (reader.rs), and the encoder call
//! runs on its own thread (engine beside.rs) while the session thread goes on
//! reading datagrams and injecting input. The viewer's acknowledgements still
//! wait for the picture, and the sender times them when it handles them: the
//! round trip from them still has that wait in it until the sender is given
//! their arrival (the reader's stamp).
//!
//! While the encoder has it, the sender (`tx`) is out of the Live: in its place
//! is a spare that nothing may use. The loop then handles only control messages
//! that never touch the sender: input boundaries, pings, pongs and receipts,
//! and the packets of a movement and of a controller. Anything else waits, with
//! every message after it, so order holds: a key and a click after it go in the
//! order sent, and dictated words before a key still come first. Engine packets
//! (the viewer's acknowledgements) and what input tells the encoder wait too.
//! All of it is handled, in order, as soon as the picture is done.
use super::*;

#[derive(Default)]
pub(super) struct Away {
    /// The encoder has the sender.
    pub on: bool,
    /// The host's loop injects input itself (live_host_run), with this
    /// context: input may then go in from here too.
    pub lane: bool,
    pub ctx: usize,
    /// The encoder may run beside it (LAMINAR_ENCODE_INLINE turns it off).
    pub beside: bool,
    /// Until a pointer move's own echo can be told apart (host.rs cursor).
    pub position: u64,
    presses: input::Presses,
    held: VecDeque<Held>,
    holding: bool,
    /// Foreground and keyboard input for the sender, and owed cuts.
    hints: [u64; 2],
    cuts: bool,
    error: Option<anyhow::Error>,
    pub spare: Tx,
}

impl Away {
    /// A new session: nothing of the last one's waits (the spare stays).
    pub fn reset(&mut self) {
        *self = Self { spare: std::mem::take(&mut self.spare), ..Self::default() };
    }
}

enum Held {
    Message(Message),
    Packet(Vec<u8>, u64),
}

impl Live {
    /// Host: poll the sender, with keys and clicks taken while it codes.
    pub(super) fn poll_beside(&mut self, t: u64, paced: bool, buf: &mut [u8]) -> laminar_laminar::api::Result<(u64, usize)> {
        if !(self.away.lane && self.away.beside) || self.link.is_none() {
            return self.tx.poll_desktop(t, paced, buf, &mut Costs::default());
        }
        let mut tx = std::mem::take(&mut self.away.spare);
        std::mem::swap(&mut tx, &mut self.tx);
        self.away.on = true;
        let polled = laminar_laminar::beside::lend(&mut || self.meanwhile(), || {
            tx.poll_desktop(t, paced, buf, &mut Costs::default())
        });
        std::mem::swap(&mut tx, &mut self.tx);
        self.away.spare = tx;
        self.away.on = false;
        polled
    }

    /// The session thread's turn while the encoder works.
    fn meanwhile(&mut self) {
        if self.away.error.is_some() {
            return;
        }
        if let Err(e) = self.read_datagrams() {
            self.away.error = Some(e);
            return;
        }
        self.inject_pads();
        self.inject_all();
    }

    /// Host: hand on every controller's newest state. Its loop calls this too.
    pub(super) fn inject_pads(&mut self) {
        let (Some(controller), true) = (self.adapter.controller, self.away.lane) else {
            return;
        };
        let mut pad = game::Pad::default();
        while game::live_pad(self, &mut pad) > 0 {
            controller(self.away.ctx as *mut std::ffi::c_void, pad);
        }
    }

    /// Host: inject every input that is due. Its loop calls this too.
    pub(super) fn inject_all(&mut self) {
        let (Some(inject), true) = (self.adapter.inject, self.away.lane) else {
            return;
        };
        let mut a = Action::default();
        while ffi::live_input(self, &mut a) > 0 {
            for a in self.away.presses.feed(a, clock()) {
                self.acknowledges(a);
                self.put(inject, a);
            }
        }
        for a in self.away.presses.due(clock()) {
            self.acknowledges(a);
            self.put(inject, a);
        }
    }
    /// Host: the session ended by itself. The last letters may still wait for a
    /// press before them, at most 0.1 s.
    pub(super) fn inject_rest(&mut self) {
        if let (Some(inject), true, None) = (self.adapter.inject, self.away.lane, self.ended) {
            for a in self.away.presses.rest(clock()) {
                self.acknowledges(a);
                self.put(inject, a);
            }
        }
    }
    pub(super) fn put(&mut self, inject: extern "C" fn(*mut std::ffi::c_void, Action) -> bool, a: Action) {
        let l = self;
        let ctx = l.away.ctx as *mut std::ffi::c_void;
        let (done, pointer) = ffi::pointing(|| inject(ctx, a));
        if let Some((x, y)) = pointer {
            l.pointer(x, y);
        }
        if done && a.kind != input::TYPED {
            ffi::live_injected(l);
            let ends = matches!((a.kind, a.key), (7, 0) | (4, 27) | (9, 53) | (11, 41)); // or Esc
            if (ends || (a.kind, a.key) == (6, 0))
                && let Some(clip) = l.clip.as_ref().filter(|_| l.negotiated.has(super::DragOut))
            {
                clip.button(!ends);
            }
            if matches!(a.kind, 1 | 8) {
                l.away.position = clock() + 50_000_000;
            }
        }
    }

    /// What waited comes out beside something else: only a move acknowledges, and
    /// only itself.
    fn acknowledges(&mut self, a: Action) {
        let moved = matches!(a.kind, 1 | 8) && a.input_seq > self.timing.input_ack;
        self.timing.pending_input = if moved { a.input_seq } else { 0 };
    }

    /// While away: handle `msg` now, or hold it and all after it.
    pub(super) fn hold(&mut self, msg: Message) -> Option<Message> {
        use Message as M;
        let now = !self.away.holding && matches!(msg, M::Boundary(..) | M::Ping(..) | M::Pong(..) | M::Receipt(..));
        if now {
            return Some(msg);
        }
        self.away.holding = true;
        self.away.held.push_back(Held::Message(msg));
        None
    }
    /// While away: a movement's packet goes in at once, as keys do. It never
    /// touches the sender, and its epoch keeps it behind the keys before it.
    /// Behind a message that waits, it waits too. A controller's state counts
    /// by itself: it waits only behind the end of the session. One that wasn't agreed on
    /// is any packet, which the sender gets (receive_packet).
    pub(super) fn goes_in(&self, b: &[u8]) -> bool {
        let pad = self.game.enabled && b.starts_with(game::TAG) || self.game.full && b.starts_with(game::FULL);
        use Message as M;
        // A viewer that leaves says so in packets too, and one of them may come first.
        let ends = |h: &Held| match h {
            Held::Message(m) => matches!(m, M::Leave | M::Away | M::Reconfigure),
            Held::Packet(b, _) => b.starts_with(session::LEAVE),
        };
        self.host && (pad || !self.away.holding && b.starts_with(motion::TAG)) && !self.away.held.iter().any(ends)
    }
    pub(super) fn hold_packet(&mut self, b: &[u8], now: u64) {
        self.away.held.push_back(Held::Packet(b.to_vec(), now));
    }
    /// What input tells the sender (foreground, keyboard), now or once back.
    pub(super) fn foreground_input(&mut self, t: u64) {
        if self.away.on {
            self.away.hints[0] = t;
        } else {
            self.tx.foreground_input(t);
        }
    }
    pub(super) fn keyboard_input(&mut self, t: u64) {
        if self.away.on {
            self.away.hints[1] = t;
        } else {
            self.tx.keyboard_input(t);
        }
    }
    /// A receipt's cuts, now or once back.
    pub(super) fn take_cuts(&mut self) {
        if self.away.on {
            self.away.cuts = true;
            return;
        }
        for c in self.tx.take_cuts() {
            self.reports.cut(&c);
        }
    }

    /// The sender is back: what waited, in the order it came.
    pub(super) fn settle(&mut self) -> Result<()> {
        if let Some(e) = self.away.error.take() {
            self.away.held.clear();
            self.away.holding = false;
            return Err(e);
        }
        // When packets really left, before the acknowledgements that answer
        // them: otherwise these meet the planned times.
        self.pacer_reports();
        let [foreground, keyboard] = std::mem::take(&mut self.away.hints);
        if foreground != 0 {
            self.tx.foreground_input(foreground);
        }
        if keyboard != 0 {
            self.tx.keyboard_input(keyboard);
        }
        if std::mem::take(&mut self.away.cuts) {
            self.take_cuts();
        }
        self.away.holding = false;
        while let Some(h) = self.away.held.pop_front() {
            match h {
                Held::Message(m) => self.handle(m)?,
                Held::Packet(b, now) => self.receive_packet(&b, now)?,
            }
        }
        Ok(())
    }
}
