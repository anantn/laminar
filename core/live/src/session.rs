use super::*;

/// Viewer to host on plain packets: Leave, repeated until confirmed.
pub(super) const LEAVE: &[u8] = b"LMV1";
/// Host to viewer: Leave heard.
const LEFT: &[u8] = b"LML1";
const MS: u64 = 1_000_000;
/// Host step: handle what the viewer pressed and step again, with no capture
/// between. One that takes long would bring a new capture, and with a moving
/// mouse no picture would ever be coded.
pub(crate) const KEYS_FIRST: i32 = 3;
/// Bumped by live_hurry: a close waiting for confirmation stops.
pub(crate) static HURRY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
impl Timing {
    pub(super) fn position(&self) -> Option<Position> {
        let (x, y) = self.pointer?;
        Some((self.pointer_seq, self.input_ack, x, y))
    }
    /// Host, while the connection isn't up: whether it goes on listening. Counts
    /// the time spent listening: a host busy with its displays hears nobody. A
    /// connection that was up can go down in a pause, and then has KEEP_MS.
    pub(super) fn awaits(&mut self, now: u64) -> bool {
        let (last, waited) = self.unmet;
        let past = if last == 0 { 0 } else { now.saturating_sub(last).min(250 * MS) };
        self.unmet = (now, waited + past);
        self.met || waited < crate::MEET_MS * MS
    }
    pub(super) fn take_host_move(&mut self, t: u64) -> Option<Position> {
        if !self.host_move || t < self.cursor_due {
            return None;
        }
        let p = self.position()?;
        self.cursor_due = t + 50_000_000;
        self.host_move = false;
        Some(p)
    }
    pub(super) fn correct(&mut self, (seq, ack, x, y): Position) {
        if seq > self.pointer_seq
            && ack >= self.input_ack.max(self.pending_input)
            && ((x == -1. && y == -1.) || ((0.0..=1.).contains(&x) && (0.0..=1.).contains(&y)))
        {
            self.input_ack = ack;
            self.pointer_seq = seq;
            self.pointer = Some((x, y));
        }
    }
    // DTLS records by their first byte. 1.2: 20 cipher change, 22 handshake,
    // 23 application data. 1.3 keeps 22 for the hellos and encrypts the rest
    // with a short header 001xxxEE, EE the low bits of the epoch: 2 for the
    // rest of the handshake, 3 for application data (RFC 9147 §4).
    // Queue a bounded number of identical records, once per flight. Leave
    // room between copies for burst loss and the peer's narrow uplink.
    pub(super) fn setup_packet(
        &mut self,
        now: u64,
        to: laminar_net::Route,
        b: &[u8],
        host: bool,
    ) -> Result<()> {
        let gap = if host { 11_000_000 } else { 23_000_000 };
        let first = now.max(self.setup_at);
        self.setup_at = first + gap;
        // Both ends give directly routable private addresses a head start,
        // even when the ICE stack sorts global IPv6 before IPv4.
        let first = if b.first() == Some(&0) && ice::path(to) == "internet, direct" {
            first.max(self.public_at)
        } else {
            first
        };
        let offsets: &[u64] = match b.first() {
            Some(0) => &[0, 44],
            Some(&t) if handshake(t) && host => &[0, 83, 207],
            Some(&t) if handshake(t) => &[0, 141, 357],
            _ => &[0],
        };
        ensure!(self.setup.len() + offsets.len() <= 128, "setup backlog");
        for dt in offsets {
            let at = first + dt * 1_000_000;
            let slot = self.setup.partition_point(|p| p.0 <= at);
            self.setup.insert(slot, (at, to, b.to_vec()));
        }
        Ok(())
    }

    // The first records after the handshake open the control channel, and
    // the channel repeats a lost one only after 3 s. Send each twice more:
    // the peer discards a record it already has. The same for a handshake
    // record sent after this end is connected.
    pub(super) fn repeat_first(&mut self, now: u64, to: laminar_net::Route, b: &[u8]) {
        // In 1.3 the client's Finished is the last flight and goes out once its
        // end counts as connected: a lost one cost the host's 1 s resend. It
        // has no answer to resend it but that whole flight, so more copies.
        let Some(&t) = b.first() else { return };
        let after: &[u64] = if handshake(t) && self.late_handshake < 4 {
            self.late_handshake += 1;
            &[40, 110, 230, 450]
        } else if application(t) && self.first_records < 8 {
            self.first_records += 1;
            &[60, 180]
        } else {
            return;
        };
        self.queue(now, after, to, b);
    }
    // The handshake over the other pairs that work, each packet three times.
    // `setup_packet` keeps at least half the queue.
    pub(super) fn copy_setup(&mut self, now: u64, copies: Vec<(laminar_net::Route, Vec<u8>)>) {
        for (to, b) in copies {
            // The first data after the handshake opens the control channel,
            // and a lost one waits 3 s for its retry: it gets copies even
            // when resent handshake packets have filled the queue.
            let data = b.first().is_some_and(|&t| application(t)) && self.copied_data < 8;
            if data {
                self.copied_data += 1;
            }
            if data || self.setup.len() <= 61 {
                self.queue(now, &[12, 95, 220], to, &b);
            }
        }
    }
    fn queue(&mut self, now: u64, after_ms: &[u64], to: laminar_net::Route, b: &[u8]) {
        for dt in after_ms {
            let at = now + dt * 1_000_000;
            let slot = self.setup.partition_point(|p| p.0 <= at);
            self.setup.insert(slot, (at, to, b.to_vec()));
        }
    }

    // Only a fresh reply from the pinned peer can renew consent.
    // The media fallback never contributes to the clock offset.
    pub(super) fn accept_echo(&mut self, echo: u64, now: u64) -> bool {
        if self.challenge == Some(echo) && now >= echo && now - echo < 5_000_000_000 {
            self.challenge = None;
            return true;
        }
        false
    }
    pub(super) fn accepts(&self, a: u64, now: u64) -> bool {
        a == self.ping && a > self.pong && now >= a && now - a < 5_000_000_000
    }
    pub(super) fn upload_ready(&self, now: u64) -> bool {
        self.rtt < 120_000_000
            && self.loss < 300
            && self.pong != 0
            && now.saturating_sub(self.pong) < 1_500_000_000
    }
    pub(super) fn update(&mut self, a: u64, b: u64, c: u64, d: u64) {
        self.pong = self.pong.max(a);
        self.rtt = d.saturating_sub(a).saturating_sub(c.saturating_sub(b));
        // The fastest round trip tells the clocks' difference best. But they
        // drift apart, by up to 20 us a second, so it loses to newer ones in time.
        let (best, at) = self.best;
        if best == 0 || self.rtt < best + d.saturating_sub(at) / 25_000 {
            self.best = (self.rtt, d);
            self.offset = ((b as i128 - a as i128 + c as i128 - d as i128) / 2) as i64;
        }
        // Clocks that are being set drift far faster: on the Deck and its host by 118 ms
        // in 110 s, and every age shown was off by as much. A packet can't arrive before
        // it was sent, so each round trip tells between what the difference lies.
        let (least, most) = (c as i64 - d as i64, b as i64 - a as i64);
        if least <= most && !(least..=most).contains(&self.offset) {
            self.best = (self.rtt, d);
            self.offset = self.offset.clamp(least, most);
        }
    }
}

#[test]
fn only_missing_hevc_hardware_ends_the_session() {
    let mut viewer = Live::new(false);
    for error in [-1, -4] {
        assert!(viewer.received(Err(error)).is_err());
        assert_eq!(ffi::live_end(&mut viewer, -1), 0);
    }
    assert!(viewer.received(Err(laminar_laminar::api::NO_HEVC)).is_err());
    assert_eq!(ffi::live_end(&mut viewer, -1), 6);
    assert!(serde_json::to_string(&Ended::NoHevc).is_err());
}

/// Keys go up after this long without any packet from the viewer.
const SILENT_KEYS: u64 = 3_000_000_000;
impl Live {
    pub(super) fn new(host: bool) -> Self {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| eprintln!("{}", laminar_laminar::SOURCE));
        let live = Self { host, session: rand::random(), consent: clock(), ..Self::default() };
        if host {
            live.launch.look();
        }
        live
    }
    #[cfg(not(target_family = "wasm"))]
    // Only this boundary releases credentials to platform storage.
    pub(super) fn connect(
        &mut self,
        addr: &str,
        code: &str,
        stun: &str,
        rendezvous: &str,
        settings: &mut Settings,
    ) -> Result<()> {
        if !self.host {
            self.ended = None;
            self.timing.hurry = HURRY.load(std::sync::atomic::Ordering::Relaxed);
        }
        self.adopted = false;
        self.fresh.clear();
        self.path = "";
        ensure!(rendezvous.len() <= 512);
        if self.host {
            // A device paired while busy: into these Settings, so it can
            // connect now, and saved by the host after this open
            // (live_new_pairing).
            // Kept until an open succeeds: a failed one (a refused dial while
            // waiting) must not use it up.
            if let Some((pending, ids)) = &self.busy_paired {
                match pair::Vault::adopt(settings.credentials()?, pending, ids) {
                    Ok(saved) => {
                        settings.store(&saved)?;
                        self.adopted = true;
                        self.fresh.clone_from(ids);
                    }
                    // It can never be added (the list is full, say): drop it,
                    // or every later live_pairings fails with it.
                    Err(e) => {
                        eprintln!("pairing made while busy dropped: {e:#}");
                        self.busy_paired = None;
                    }
                }
            }
            // live_open's Settings carry the current pairings.
            self.pairings = None;
            self.timing.pairings_vault = None;
            self.timing.viewer_removed = false;
            self.gate.typed_wrong(); // A pairing in flight when the previous session ended.
            self.timing.dials = Dials::default();
        }
        let began = Instant::now();
        // Already paired, such as a reconnect: there is nothing to type.
        let code = if code == NEW_CODE && settings.length > 0 { "" } else { code };
        let opened = if !self.host && code == NEW_CODE {
            self.connect_showing(addr, stun, settings)
        } else {
            self.connect_once(addr, code, stun, rendezvous, settings)
        };
        self.silent = opened.as_ref().is_err_and(|e| crate::wake::silent(&format!("{e:#}")));
        self.attempted(&opened, began, settings, code);
        opened
    }
    /// Viewer: show a code of our own until a person typed it on the host. Each
    /// code meets one answer; a new one follows a wrong one, a few times.
    #[cfg(not(target_family = "wasm"))]
    fn connect_showing(&mut self, addr: &str, stun: &str, settings: &mut Settings) -> Result<()> {
        self.gate.asks.stops = pair::STOPS.load(std::sync::atomic::Ordering::SeqCst);
        let mut opened = Err(anyhow!(pair::ASK_WRONG));
        for _ in 0..pair::ASK_TRIES {
            let code = crate::ask::code();
            self.gate.ui.show(5, &code, crate::ask::LIFE.as_secs() as u32)?;
            opened = self.connect_once(addr, &code, stun, "", settings);
            if !opened.as_ref().is_err_and(|e| e.downcast_ref::<pair::Mistyped>().is_some()) {
                break;
            }
        }
        self.gate.ui.hide();
        if let Err(e) = &opened {
            let said = e.to_string();
            let known = [pair::ASK_OLD, pair::ASK_OFF, pair::ASK_LATE, pair::ASK_DECLINED, pair::ASK_STOPPED];
            self.path = if e.downcast_ref::<pair::Mistyped>().is_some() {
                pair::ASK_WRONG
            } else {
                known.into_iter().find(|k| *k == said).unwrap_or(self.path)
            };
        }
        opened
    }
    /// A paired device asks to let another in. The host saves it (event 6) or
    /// says no, and only then does the phone hear. The new pairings, if any.
    #[cfg(not(target_family = "wasm"))]
    fn let_in(
        &mut self,
        mut asks: pair::vouch::Vouched,
        current: &[u8],
        // Keeps them here too: tried first, so a yes can't be lost afterwards.
        mut keep: impl FnMut(&[u8]) -> Result<()>,
    ) -> Option<Vec<u8>> {
        let (saved, why) = match asks.admit(current) {
            Ok((saved, _)) if keep(&saved).is_err() => (None, pair::ASK_UNSAVED.to_string()),
            Ok((saved, added)) => match self.gate.ui.told(6, &serde_json::to_string(&added).unwrap_or_default()) {
                1 => {
                    eprintln!("a paired device let a new one in"); // no names in a log
                    self.gate.let_in(&added.name, &added.by);
                    (Some(saved), String::new())
                }
                no => {
                    let _ = keep(current);
                    (None, if no < 0 { pair::ASK_UNSAVED } else { pair::ASK_OFF }.to_string())
                }
            },
            Err(e) => (None, e.to_string()),
        };
        let name = self.computer.to_string_lossy().into_owned();
        if let Err(e) = asks.answer(&why, &name, crate::reach::addresses(&self.listener)) {
            eprintln!("answer to a device that asked: {e:#}");
        }
        saved
    }
    #[cfg(not(target_family = "wasm"))]
    /// One line for attempts.events: how this connection went. Ids only.
    fn attempted(&self, opened: &Result<()>, began: Instant, settings: &Settings, code: &str) {
        // A fresh-only dial is a probe, sent every second while a host is
        // quiet: only one that finds a restarted host is worth a line.
        if self.fresh_only && opened.is_err() {
            return;
        }
        let pairing = self.link.as_ref().map_or(!code.is_empty() && self.host, |l| l.pairing);
        let id = if self.host {
            "none".to_owned()
        } else {
            settings
                .credentials()
                .ok()
                .and_then(|saved| crate::viewer::peer(saved).ok())
                .map_or("none".to_owned(), |p| format!("{p:016x}"))
        };
        let reason = match opened {
            Ok(()) => "ok".to_owned(),
            Err(e) => attempt_reason(self.host, code, self.path, e),
        };
        crate::logs::attempt(&crate::logs::Attempt {
            kind: if pairing { "pairing" } else if self.host || self.takeover { "person" } else { "automatic" },
            pairing: &id,
            result: if opened.is_ok() { "session" } else if reason == "busy" { "refused" } else { "failed" },
            reason: &reason,
            ms: began.elapsed().as_millis() as u64,
        });
    }
    #[cfg(not(target_family = "wasm"))]
    fn connect_once(
        &mut self,
        addr: &str,
        code: &str,
        stun: &str,
        rendezvous: &str,
        settings: &mut Settings,
    ) -> Result<()> {
        // A takeover dial ends the host's session, then the host asks us to
        // dial again. Its listener keeps the second dial until it is free.
        let mut opened = self.open(addr, code, stun, rendezvous, settings);
        // A host from before takeover closes a 'T' dial unanswered. Dial
        // once more the ordinary way; any other failure stays a failure.
        if !self.host
            && self.takeover
            && settings.length > 0
            && opened.as_ref().is_err_and(|e| unanswered(e))
        {
            self.takeover = false;
            opened = self.open(addr, code, stun, rendezvous, settings);
            self.takeover = true;
        }
        // The host was busy but stored the pairing: keep it, and dial again
        // as a person's connect, taking over as one would.
        if !self.host
            && let Err(e) = &opened
            && let Some(paired) = e.downcast_ref::<pair::PairedWhileBusy>()
        {
            settings.store(&paired.0)?;
            self.adopted = true;
            let takeover = std::mem::replace(&mut self.takeover, true);
            opened = self.open(addr, "", stun, rendezvous, settings);
            self.takeover = takeover;
        }
        for _ in 0..3 {
            match &opened {
                Err(e) if !self.host && e.to_string() == pair::RETRY => {
                    std::thread::sleep(Duration::from_millis(50));
                    opened = self.open(addr, code, stun, rendezvous, settings);
                }
                _ => break,
            }
        }
        if let Err(e) = opened {
            if self.host {
                self.gate.typed_wrong();
            } else {
                match e.to_string().as_str() {
                    pair::BUSY => self.path = pair::BUSY,
                    pair::FULL => self.path = pair::FULL,
                    pair::FORGOTTEN => self.path = pair::FORGOTTEN,
                    _ => {}
                }
            }
            return Err(e);
        }
        // A correct code alone is not a pairing. Wait for both ends to confirm.
        let typed = self.host && self.gate.trying_code();
        let result = self.finish_open(settings, !rendezvous.is_empty());
        if typed {
            match &result {
                Ok(()) => self.gate.typed_right(self.link.as_ref().unwrap().viewer),
                Err(_) => self.gate.typed_wrong(),
            }
        }
        result
    }

    #[cfg(not(target_family = "wasm"))]
    fn finish_open(&mut self, settings: &mut Settings, internet: bool) -> Result<()> {
        let first = self.link.as_ref().unwrap().pairing;
        if (first || internet)
            && let Err(e) = self.confirm_transport(first, internet)
        {
            live_close(self);
            if !matches!(self.path, ice::STRICT | ice::UNREACHABLE) {
                self.path = "";
            }
            return Err(e);
        }
        self.identity = None;
        // A redial must not open it again. The host sees to that as well.
        self.start_in.clear();
        self.store_open(settings)
    }

    #[cfg(not(target_family = "wasm"))]
    pub(super) fn store_open(&mut self, settings: &mut Settings) -> Result<()> {
        let link = self.link.as_ref().unwrap();
        settings.store(&link.saved)?;
        // A login key changes the saved bytes without adding a device.
        if link.pairing && self.host {
            self.fresh.push(serde_json::from_slice::<pair::Vault>(settings.credentials()?)?.viewer_id());
        }
        // These Settings now hold it, and live_new_pairing has the host
        // save them.
        if self.adopted && self.host {
            self.busy_paired = None;
        }
        Ok(())
    }
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn confirm_transport(&mut self, first: bool, internet: bool) -> Result<()> {
        loop {
            ensure!(
                clock().saturating_sub(self.consent) < 25_000_000_000,
                "pairing transport timeout"
            );
            let link = self.link.as_ref().unwrap();
            if internet
                && !link.peer.media_ready()
                && clock().saturating_sub(self.consent) >= 6_000_000_000
            {
                self.path = if link.strict { ice::STRICT } else { ice::UNREACHABLE };
                return Err(anyhow!(self.path));
            }
            let step = self.transport();
            // The host may confirm and leave at once. Both have the pairing.
            if first && self.timing.confirmed && self.timing.paired {
                return Ok(());
            }
            step?;
            if self.ready() {
                if !first || !self.timing.confirmed {
                    // Which key exchange this session really used (docs/post-quantum.md).
                    let keys = self.link.as_mut().and_then(|l| l.peer.keys());
                    let keys = match keys {
                        Some(laminar_net::Keys::Hybrid) => "post-quantum (DTLS 1.3, X25519MLKEM768)",
                        Some(_) => "classical (DTLS 1.2)",
                        None => "unknown",
                    };
                    laminar_laminar::diag::line(&format!("keys {keys}"));
                    eprintln!("keys {keys}");
                }
                if !first {
                    return Ok(());
                }
                if !self.timing.confirmed {
                    self.control(Message::Paired)?;
                    self.flush()?;
                    self.timing.confirmed = true;
                }
                if self.timing.paired {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[cfg(not(target_family = "wasm"))]
    pub(super) fn open(
        &mut self,
        addr: &str,
        code: &str,
        stun: &str,
        rendezvous: &str,
        settings: &mut Settings,
    ) -> Result<()> {
        laminar_laminar::diag::line(&format!("opening {}", clock()));
        self.link = None;
        self.abandon = false;
        self.recovered = 0;
        self.last_control = 0;
        let internet = !rendezvous.is_empty();
        let mut saved = settings.credentials()?.to_vec();
        // The list was read a while ago, and one removed since then is still on it. Every
        // pairing has an id of its own, so those removed long before do no harm.
        let mut removed = 0;
        if self.host {
            let gone = pair::GONE.lock().unwrap().clone();
            removed = gone.len();
            if let Some(now) = pair::Vault::without(&saved, &gone)? {
                settings.store(&now)?;
                saved = now;
            }
        }
        let mut full = self.host && pair::Vault::full(&saved)?;
        let mut route = None;
        // A device that showed a code of its own, and the code typed for it.
        let mut asked = None;
        if self.host {
            self.gate.expire(Instant::now());
        }
        let address = if internet {
            ensure!(settings.relay == 0, "test relay incompatible with rendezvous");
            ensure!(
                !self.host || (!self.gate.ui.automatic && code.is_empty()),
                "rendezvous needs local approval"
            );
            let id = pair::route_id(self.host, &saved, &mut self.identity, addr)?;
            if self.host && self.gate.requested {
                self.gate.ui.show(4, &id, 0)?;
            }
            route = Some(id);
            rendezvous_addr(rendezvous)?
        } else {
            addr.to_socket_addrs()?
                .find(|a| pair::allowed(a.ip()))
                .context("private address required")?
        };
        if self.host {
            ensure!(code.is_empty() || address.ip().is_loopback());
            if std::mem::take(&mut self.gate.requested) || !code.is_empty() {
                if full {
                    eprintln!("{}", pair::FULL);
                } else {
                    self.gate.open(Instant::now(), code)?;
                }
            }
        }
        let tcp = if let Some(id) = &route {
            self.listener.clear();
            laminar_rendezvous::connect(address, self.host, id, self.gate.deadline()).inspect_err(
                |_| {
                    if !self.host {
                        self.path = pair::UNAVAILABLE;
                    }
                },
            )?
        } else if self.host {
            // Keep the backlog across rejected attempts. Each accepted socket
            // belongs to exactly one exchange.
            // Beside another host it takes any free port, and keeps it.
            if !(self.gate.alone && self.listener.is_some()) {
                self.listener.bind(address)?;
            }
            if self.gate.alone {
                full = true;
                crate::beside::listens(self.listener.local_addr().context("no port")?.port());
            }
            let began = Instant::now();
            // Connections wait here, unblocked, until their first byte: a
            // silent one (a slow FIN over a cellular tunnel, or a stranger on
            // the local network) is dropped after IDLE and never holds up
            // the next. At most WAITING wait; ACCEPTS are taken per pass.
            loop {
                // One that closes its window asks for a new host when it opens it again.
                if self.gate.alone && (self.left == 1 || began.elapsed() > crate::beside::WAIT) {
                    self.listener.clear();
                    return Err(anyhow!("nobody came"));
                }
                self.gate.expire(Instant::now());
                self.listener.refresh(Instant::now());
                self.listener.set_nonblocking(true)?;
                let now = Instant::now();
                for _ in 0..Dials::ACCEPTS {
                    match self.listener.accept() {
                        Ok((s, _)) => {
                            let (Ok(peer), Ok(local)) = (s.peer_addr(), s.local_addr()) else {
                                continue;
                            };
                            if s.set_nonblocking(true).is_err() {
                                continue;
                            }
                            let kind = crate::gate::Opener::of(peer.ip(), local.ip());
                            let pending = &mut self.listener.pending;
                            if pending.len() >= Dials::WAITING {
                                // Full: the oldest of the same kind gives way, so
                                // silent sockets can't lock viewers out, and the
                                // local network can't push out Tailscale. With
                                // none of its kind waiting, the oldest of all.
                                let waiting: Vec<_> =
                                    pending.iter().map(|(_, t, k, ip)| (*k, *ip, *t)).collect();
                                if let Some(i) = crate::listen::evict(&waiting, kind, peer.ip()) {
                                    drop(pending.remove(i));
                                }
                            }
                            pending.push((s, now, kind, peer.ip()));
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        // One listener's error (a reset before accept, a full
                        // descriptor table) mustn't stop the others.
                        Err(e) => {
                            eprintln!("Accept: {e}");
                            break;
                        }
                    }
                }
                // A paired device let another in: this wait goes on with it.
                while let Some(asks) = self.gate.vouches.next() {
                    if let Some(now) = self.let_in(asks, &saved, |s| settings.store(s)) {
                        full = pair::Vault::full(&now)?;
                        saved = now;
                    }
                }
                // One removed since then leaves this list too, and makes room.
                let gone = pair::GONE.lock().unwrap()[removed..].to_vec();
                removed += gone.len();
                if !gone.is_empty() && let Some(now) = pair::Vault::without(&saved, &gone)? {
                    settings.store(&now)?;
                    full = self.gate.alone || pair::Vault::full(&now)?;
                    saved = now;
                }
                if let Some((ask, code)) = self.gate.typed(now) {
                    let stream = ask.stream;
                    asked = Some((ask.asked, code));
                    break stream;
                }
                let mut chosen = None;
                let mut i = 0;
                while i < self.listener.pending.len() {
                    // Out of the waiting room only with its whole first
                    // message, so a byte at a time can't hold the host:
                    // P + SPAKE (34), V, T, L or G + viewer id + SPAKE (42), or
                    // the original viewer's bare SPAKE (33). A knock is "?".
                    // R is a device that shows a code: SPAKE and its name.
                    // P, and A where nobody is paired, want a code of this
                    // host's own. Only a test has one; the rest are closed
                    // here, and the wait goes on.
                    let mut first = [0; crate::ask::HEAD + crate::ask::NAME];
                    let (s, since, kind, from) = &self.listener.pending[i];
                    let (kind, from, waited) = (*kind, *from, now - *since);
                    let seen = s.peek(&mut first);
                    let there = seen.as_ref().map_or(0, |n| *n);
                    let open = !code.is_empty() || self.gate.expires.is_some();
                    let need = |tag: u8| match tag {
                        _ if self.gate.alone && !matches!(tag, b'V' | b'T') => None,
                        b'?' => Some(1),
                        b'P' | b'A' if !open && (tag == b'P' || saved.is_empty()) => None,
                        b'P' => Some(34),
                        b'V' | b'T' | b'L' | b'G' => Some(42),
                        b'A' => Some(33),
                        b'R' => Some(crate::ask::whole(&first[..there])),
                        _ => None,
                    };
                    match seen {
                        // A reachability check: no exchange, no password
                        // guess and no lockout.
                        Ok(n) if n >= 1 && first[0] == b'?' && !self.gate.alone => {
                            use std::io::{Read, Write};
                            let (mut s, _, _, _) = self.listener.pending.remove(i);
                            let _ = s.read(&mut [0]);
                            if !full {
                                self.gate.refresh(Instant::now(), code)?;
                            }
                            let _ = s.set_nonblocking(false);
                            let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                            let _ = s.write(if full {
                                b"#"
                            } else if self.gate.code.is_empty() {
                                b"-"
                            } else {
                                b"+"
                            });
                        }
                        Ok(n) if first[0] == b'R' && need(b'R').is_some_and(|need| n >= need) => {
                            let s = self.listener.pending.remove(i).0;
                            self.gate.ask(s, from, kind, full, now);
                        }
                        Ok(n) if n >= 42 && first[0] == b'G' && !saved.is_empty() && !self.gate.alone => {
                            let s = self.listener.pending.remove(i).0;
                            self.gate.vouches.begin(s, &saved);
                        }
                        // What this computer can start in: no session either.
                        Ok(n) if n >= 42 && first[0] == b'L' && !self.gate.alone => {
                            let s = self.listener.pending.remove(i).0;
                            self.launch.answer(s, &saved, self.adapter.inject.is_some());
                        }
                        Ok(n) if n >= 1 && need(first[0]).is_some_and(|need| n >= need) => {
                            chosen = Some(self.listener.pending.remove(i).0);
                            break;
                        }
                        // Part of a first message, or none yet: wait, up to IDLE.
                        Ok(n) if n >= 1 && need(first[0]).is_some() && waited < Dials::IDLE => {
                            i += 1;
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock && waited < Dials::IDLE => {
                            i += 1;
                        }
                        // Closed, reset, an unknown first byte, or too slow.
                        _ => {
                            self.listener.pending.remove(i);
                        }
                    }
                }
                if let Some(s) = chosen {
                    s.set_nonblocking(false)?;
                    s.set_read_timeout(Some(Duration::from_secs(3)))?;
                    break s;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        } else {
            // Retry only connection establishment. Never retry a rejected
            // password exchange or fingerprint against a new listener.
            #[cfg(test)]
            let (slow, first) = (dial_tests::slow(address), std::sync::atomic::AtomicBool::new(true));
            dial(Duration::from_secs(5), move || {
                // Tests: a slow link where the first dial takes a while.
                #[cfg(test)]
                if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(slow);
                }
                // Tests: an outage, where a dial gets no answer.
                #[cfg(test)]
                if crate::nat::is_cut(address.port()) {
                    std::thread::sleep(Duration::from_secs(2));
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
                TcpStream::connect_timeout(&address, Duration::from_secs(2))
            })?
        };
        let source = tcp.peer_addr()?.ip();
        // A host with --lan may have accepted on a LAN address, not --bind.
        let reached = if self.host { tcp.local_addr()?.ip() } else { address.ip() };
        let pairing = asked.is_some()
            || self.host
                && match pair::request(&tcp)? {
                    b'P' => true,
                    b'A' => saved.is_empty(),
                    // One that was paired hears that it no longer is.
                    _ => false,
                };
        if pairing && asked.is_none() {
            if full {
                use std::io::Write;
                let _ = (&tcp).write(&[b'#'; 33]);
                return Err(anyhow!(pair::FULL));
            }
            self.gate.refresh(Instant::now(), code)?;
            ensure!(self.gate.allowed(source, Instant::now()), "pairing backoff");
            ensure!(!self.gate.code.is_empty(), "no code open");
        }
        // A folder holding `logs-off` keeps that app's logs off, for hosts
        // without a settings screen.
        let logs = crate::logs()
            && !self.reports.dir.as_ref().is_some_and(|d| d.join("logs-off").exists());
        let reports = match (logs && (self.reports.desktop || self.reports.dir.is_some()), self.host) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_micros() as u64,
        };
        #[cfg(target_vendor = "apple")]
        let hevc = self.host || laminar_laminar::hevc_supported();
        #[cfg(not(target_vendor = "apple"))]
        let hevc = true;
        let av1 = !self.host && hevc && laminar_laminar::av1_supported();
        #[cfg(not(target_vendor = "apple"))]
        let av1 = av1 || self.decoder_av1 || self.decoder.as_ref().is_some_and(|d| d.av1());
        let caps = self.offers(reports != 0, av1, hevc);
        let hello = self.hello(settings, reports, caps)?;
        let typed = asked.as_ref().map(|a| a.1.as_str());
        let result = Pair::open(
            pair::Signal {
                stream: tcp,
                id: route,
                identity: self.identity.clone(),
                asked: asked.as_ref().map(|a| a.0.clone()),
                name: hello.computer.clone(),
                stops: self.gate.asks.stops,
            },
            self.host,
            &saved,
            typed.unwrap_or(if pairing { &self.gate.code } else { code }),
            stun,
            hello,
            (
                self.gate.ui,
                if typed.is_some() {
                    Some(Instant::now() + Duration::from_secs(30))
                } else if pairing {
                    self.gate.expires
                } else {
                    None
                },
            ),
        );
        if typed.is_none() && pairing && result.is_err() {
            self.gate.failed(source, Instant::now());
        }
        let (link, remote) = result?;
        if self.host {
            self.gate.clear();
            self.session = link.local_session;
        }
        self.configure(settings, link.local_session, caps, &remote)?;
        // New viewers opt in when their output opens. Legacy viewers
        // cannot signal playback changes and keep the old default.
        let mut audio = sound::Duplex::new(self.host)?;
        audio.transmit(!self.host || !self.negotiated.has(AudioRoute));
        self.audio = Some(audio);
        self.reports.quiet_until = clock() + 1_000_000_000;
        if let Some(dir) = self.reports.dir.clone() {
            if self.host {
                if remote.reports != 0 && reports != 0 {
                    match upload::Inbox::open(&dir, reports) {
                        Ok(inbox) => {
                            self.reports.inbox = Some(inbox);
                            self.log_frames(&dir, reports);
                        }
                        Err(e) => eprintln!("report directory: {e:#}"),
                    }
                }
            } else if reports != 0 && !cfg!(all(target_os = "ios", not(target_abi = "sim"))) {
                // Device flight records are local. Keep negotiating receipts
                // so the host can retain its independent transport logs.
                let vault: pair::Vault = serde_json::from_slice(&link.saved)?;
                match self.reports.open_outbox(&dir, vault.current.pin, remote.reports, self.fresh_only) {
                    Ok(outbox) => {
                        self.reports.outbox = Some(outbox);
                    }
                    Err(e) => eprintln!("report outbox: {e:#}"),
                }
            }
        }
        if self.host {
            crate::beside::here(serde_json::from_slice::<pair::Vault>(&link.saved)?.viewer_id());
        } else if let Some(clip) = &self.clip {
            clip.paired(&serde_json::from_slice::<pair::Vault>(&link.saved)?.current.pin);
        }
        self.link = Some(link);
        // A new session, not one back from an outage (heard() would take the
        // gap since the last session for one).
        self.consent = clock();
        if internet {
            self.timing.public_at = clock() + 200_000_000;
        }
        self.timing.tailnet = matches!(reached,std::net::IpAddr::V4(a) if a.octets()[0]==100);
        Ok(())
    }
    /// A sign of life from the other side. After an outage of HOST_SILENT_MS
    /// or more the session is only half back (its ICE, DTLS and SCTP state
    /// may still fail), so for RECOVERING after it the host takes the
    /// viewer's new dial as over a silent session, and the viewer keeps
    /// dialing (viewer::Redial): it moves to a fresh session, the display
    /// kept.
    pub(super) fn heard(&mut self) {
        let now = clock();
        if self.consent != 0 && now.saturating_sub(self.consent) >= u64::from(crate::HOST_SILENT_MS) * 1_000_000 {
            self.recovered = now;
        }
        self.consent = now;
    }
    /// Back from an outage of HOST_SILENT_MS or more within RECOVERING_MS,
    /// or no control since datagrams resumed CONTROL_STALL_MS ago: a fresh
    /// session is better than this one.
    pub(super) fn recovering(&self) -> bool {
        let now = clock();
        let back = self.recovered != 0 && now.saturating_sub(self.recovered) < u64::from(crate::RECOVERING_MS) * 1_000_000;
        let stall = u64::from(crate::CONTROL_STALL_MS) * 1_000_000;
        let stuck = self.ready()
            && self.last_control != 0
            && now.saturating_sub(self.last_datagram) < 1_500_000_000
            && self.last_control < self.datagram_since
            && now.saturating_sub(self.datagram_since) >= stall;
        back || stuck
    }
    #[cfg(test)]
    fn simulated(&self) -> bool {
        self.link.is_none() && SIM_TIME.get() != 0
    }
    pub(super) fn ready(&self) -> bool {
        #[cfg(test)]
        if self.simulated() {
            return true;
        }
        self.link.as_ref().is_some_and(|l| l.peer.ready())
    }
    pub(super) fn control(&mut self, msg: Message) -> Result<()> {
        // Viewer: dictation messages counted, so repeated input can wait
        // behind the words spoken before it (motion::Unconfirmed).
        if !self.host && matches!(msg, Message::Dictate(..) | Message::Speech(..)) {
            self.timing.said += 1;
        }
        #[cfg(test)]
        if self.simulated() {
            ensure!(!self.timing.simulated_full, laminar_net::ControlFull);
            self.timing.pending.push_back(msg);
            return Ok(());
        }
        let peer = &mut self.link.as_mut().context("closed")?.peer;
        if !peer.ready() {
            ensure!(self.timing.pending.len() < 128, "control backlog");
            self.timing.pending.push_back(msg);
            return Ok(());
        }
        peer.control(&serde_json::to_vec(&msg)?)
    }
    pub(super) fn control_backlog(&mut self) -> usize {
        #[cfg(test)]
        if self.simulated() {
            return self.timing.simulated_backlog;
        }
        self.link.as_mut().map_or(0, |l| l.peer.control_backlog())
    }
    pub(super) fn pong(&mut self, a: u64, t: u64) -> Result<()> {
        let n = self.timing.sent;
        self.control(match self.timing.position() {
            Some(p) if self.host => Message::Correction(a, t, clock(), n, p),
            _ => Message::Pong(a, t, clock(), n),
        })
    }
    pub(super) fn enqueue_input(&mut self, a: Action) -> Result<()> {
        ensure!(a.valid(), "invalid input");
        if matches!(a.kind, 11 | 12) {
            ensure!(self.negotiated.has(PhysicalKeys), "unnegotiated key");
        }
        if self.hold_for_words(a) {
            return Ok(());
        }
        self.queue_input(a)
    }
    pub(super) fn queue_input(&mut self, a: Action) -> Result<()> {
        let t = clock();
        // Never coalesce across button, wheel or key transitions.
        if a.kind == 8 && self.inputs.back().is_some_and(|old| old.kind == 8) {
            self.inputs.pop_back();
        }
        // A host that stood still for a second has 250 moves of a game's mouse waiting. They
        // must not fill the queue, which ends the session. Together they go as far.
        if self.inputs.len() >= 128
            && let Some(one) = self.inputs.back().and_then(|old| old.with(a))
        {
            *self.inputs.back_mut().unwrap() = one;
            return Ok(());
        }
        if self.inputs.len() >= 256 {
            // Preserve a release even in a burst. Otherwise continued
            // motion could keep a dropped mouse-up alive indefinitely.
            // Closing releases all held keys. Never silently lose a release.
            ensure!(!self.negotiated.has(PhysicalKeys), "desktop input backlog");
            if a.kind != 7 {
                return Ok(());
            }
            self.inputs.pop_back();
        }
        match a.kind {
            6 => self.timing.buttons |= 1 << a.key,
            7 => self.timing.buttons &= !(1 << a.key),
            11 if !self.down.contains(&a.key) => self.down.push(a.key),
            12 => self.down.retain(|&k| k != a.key),
            _ => {}
        }
        if self.timing.buttons != 0 || matches!(a.kind, 3 | 4 | 7 | 9 | 11) {
            self.foreground_input(t);
        }
        if !a.continuous() {
            self.pipe.typed(t);
        }
        // One of no distance only says that a button is still held.
        if a.kind == 1 && (a.x, a.y) != (0, 0) {
            self.timing.mouse_taken_at = t;
        }
        if matches!(a.kind, 2 | 5 | 7) {
            self.timing.clicked_at = t;
        }
        if matches!(a.kind, 4 | 9 | 11) {
            self.timing.keyboard_at = t;
            self.keyboard_input(t);
        }
        if !matches!(a.kind, 1 | 8) && self.timing.key_arrival == 0 {
            self.timing.key_arrival = self.timing.read_at.max(1);
        }
        self.inputs.push_back(a);
        Ok(())
    }
    /// Host: a viewer that froze or lost its link can't say that a key went up,
    /// so all that are down go up, for the host as if the viewer had said it. A
    /// viewer pings every 1.5 s at least. One that comes back presses a key
    /// again with its next repeat. Buttons: live_drag_expired.
    pub(super) fn lift_keys(&mut self, now: u64) -> Result<()> {
        let heard = self.last_heard.max(self.last_datagram);
        if !self.host || self.down.is_empty() || now.saturating_sub(heard) < SILENT_KEYS {
            return Ok(());
        }
        for key in std::mem::take(&mut self.down) {
            self.queue_input(Action { kind: 12, key, ..Default::default() })?;
        }
        Ok(())
    }
    pub(super) fn handle(&mut self, msg: Message) -> Result<()> {
        let t = clock();
        self.last_control = t;
        match msg {
            Message::Paired => self.timing.paired = true,
            Message::Reconfigure if self.host && self.timing.phone_session => {
                self.timing.reconfigure = true;
                anyhow::bail!("viewer resizing")
            }
            Message::Leave if self.host => self.host_leave(false)?,
            Message::Leave => {
                // A viewer whose host ended first has nobody to confirm to.
                self.timing.left = true;
                anyhow::bail!(pair::PEER_ENDED)
            }
            Message::Away if self.host => anyhow::bail!("viewer away"),
            Message::Ended(why) if !self.host => {
                self.timing.left = true;
                // Apple viewers read the reason from live_path or live_end.
                self.ended = Some(why);
                self.path = why.text();
                anyhow::bail!(why.text())
            }
            Message::TakenOver if !self.host => {
                self.timing.left = true; // nobody to confirm a Leave
                // Apple viewers read the reason from live_path.
                self.path = pair::TAKEN_OVER;
                anyhow::bail!(pair::TAKEN_OVER)
            }
            Message::Listen(on) if self.host && self.negotiated.has(AudioRoute) => {
                self.audio.as_mut().context("closed")?.transmit(on);
            }
            Message::Rumble(i, v, d) if !self.host && self.game.enabled => {
                self.game.rumble(i, v, d)
            }
            Message::Feel(i, kind, bytes) if !self.host && self.game.full => {
                self.game.feel(game::Feel::new(i, kind, &bytes)?)
            }
            Message::Controlling(on) if !self.host => self.timing.controlling = on,
            Message::Locked(on) if !self.host => self.timing.locked = on,
            Message::AdminFront(on) if !self.host && self.negotiated.has(caps::Capability::AdminFront) => {
                self.timing.admin_front = Some(on);
            }
            Message::Asking(on) if !self.host => self.timing.asking = on,
            Message::Playing(on) if !self.host => self.timing.pad_idle = !on,
            Message::Listening(on) if !self.host && self.negotiated.has(MicOnUse) => {
                self.listening(on)
            }
            Message::MicSwitch(on) if self.host && self.negotiated.has(MicSwitch) => {
                self.timing.mic_switch = on
            }
            Message::About(line) if !self.host => self.frames.host_line(&line),
            Message::Load(a, m, g) if !self.host => self.frames.host_load(clock(), [a, m, g]),
            Message::Focus(x, y) if !self.host => self.timing.focus = Some((x, y)),
            Message::Shape(s, encoded) if !self.host => {
                let len = s.length(self.sprite_limit())?;
                let bytes = sprite::decode(&encoded, self.negotiated.has(BigCursor))?;
                let raw = zstd::bulk::decompress(&bytes, len)?;
                ensure!(raw.len() == len);
                self.timing.desktop_size = Some((s.desktop_w, s.desktop_h));
                self.timing.game_holds_mouse = s.width == 1 && s.height == 1 && raw == [0; 4];
                self.timing.sprite = Some((s, raw));
            }
            Message::Correction(a, b, c, n, p) if !self.host => {
                self.timing.correct(p);
                return self.handle(Message::Pong(a, b, c, n));
            }
            Message::Dictate(..) | Message::Speech(..) | Message::Heard(..) => {
                if self.host && !matches!(msg, Message::Heard(..)) {
                    self.timing.said += 1;
                }
                self.handle_dictation(msg)?
            }
            Message::Boundary(m, a) if self.host => {
                self.receive_motion(m, Some(a))?;
            }
            Message::Receipt(a, high, received) if self.host && self.timing.receipts => {
                self.reports.receipt(t, high, received);
                self.take_cuts();
                self.pong(a, t)?;
            }
            Message::Paste(id) if self.host && self.negotiated.has(super::Clipboard) => {
                if let Some(clip) = &self.clip {
                    clip.press(id);
                }
            }
            Message::Ping(a) => self.pong(a, t)?,
            Message::Pong(a, b, c, n) if self.timing.accepts(a, t) => {
                self.heard();
                self.timing.challenge = None;
                self.timing.update(a, b, c, t);
                self.timing.loss = (u128::from(n.saturating_sub(self.timing.received)) * 10000
                    / u128::from(n.max(1))) as u32;
            }
            _ => {}
        }
        Ok(())
    }
    fn received(&mut self, result: laminar_laminar::api::Result<usize>) -> Result<usize> {
        if result == Err(laminar_laminar::api::NO_HEVC) {
            self.ended = Some(Ended::NoHevc);
            self.path = Ended::NoHevc.text();
            anyhow::bail!(self.path);
        }
        engine(result)
    }
    pub(super) fn endpoint(&mut self, data: Option<&[u8]>, buf: &mut [u8]) -> Result<usize> {
        fn run(
            e: &mut impl Endpoint,
            t: u64,
            data: Option<&[u8]>,
            buf: &mut [u8],
        ) -> laminar_laminar::api::Result<usize> {
            let c = &mut Costs::default();
            if let Some(b) = data {
                e.packet(t, b, 0, c)?;
                return Ok(0);
            }
            if e.next_wakeup(c) > t {
                return Ok(0);
            }
            e.poll(t, buf, c)
        }
        let t = clock();
        if self.host {
            assert!(!cfg!(test) || !self.away.on, "the encoder has the sender (away.rs)");
            if let Some(bytes) = data {
                engine(self.timing.delivery.feedback(
                    &mut self.tx,
                    t,
                    bytes,
                    &mut Costs::default(),
                ))?;
                return Ok(0);
            }
            let before = self.tx.generation();
            if self.latest.crc == 0 && self.latest.id != 0 {
                self.latest.crc = self.tx.source_sum(t);
            }
            self.tx.frame_header =
                Some(Stamp { cursor: self.timing.position(), ..self.latest }.header(before + 1));
            let polled = self.poll_beside(t, self.timing.pacer.is_some(), buf);
            self.settle()?;
            if polled.is_err() {
                // No encoder for a second. The viewer dials again at once and
                // gets a new session, rather than a picture that stands still.
                self.ended.get_or_insert(Ended::Restarting);
            }
            let (release, n) = engine(polled)?;
            if n != 0 {
                self.timing.release = release;
                self.timing.sequence = laminar_laminar::sequence(&buf[..n]).map(|s| s.0);
            }
            let g = self.tx.generation();
            if g != before {
                self.frames.encoded(frames::Encoded {
                    generation: g,
                    id: self.latest.id,
                    capture: self.latest.capture,
                    submitted: self.timing.submitted,
                    start: t,
                    end: clock(),
                    first: self.tx.next_sequence(),
                    reason: self.tx.frame_reason(),
                    moving: self.tx.frame_moving(),
                    picture: self.tx.picture(),
                    telemetry: {
                        let mut row = Vec::with_capacity(128);
                        let video = self.tx.frame_reason().starts_with("video-");
                        let _ = self.tx.telemetry(video, &mut row);
                        String::from_utf8_lossy(&row).into_owned()
                    },
                });
                self.timing.host_move = false;
                if std::env::var_os("LAMINAR_LEDGER").is_some() {
                    laminar_laminar::diag::ledger(&format!(
                        "prepared,{g},{},{},{t},{}",
                        self.latest.scene,
                        self.latest.capture,
                        clock()
                    ));
                }
                for c in self.tx.take_cuts() {
                    self.reports.cut(&c);
                }
                let replaced = self.latest.id.saturating_sub(self.encoded + 1);
                self.encoded = self.latest.id;
                if replaced > 0 {
                    self.reports.replaced(clock(), replaced, self.latest.capture, g);
                }
                self.reports.frame(
                    clock(),
                    self.latest.capture,
                    g,
                    self.tx.frame_reason(),
                    &self.tx,
                );
            }
            Ok(n)
        } else {
            let g = self.rx.generation();
            // Packets carry the time their datagram was read, not the
            // time a decode let this loop reach them.
            let at =
                if data.is_some() && self.timing.read_at != 0 { self.timing.read_at } else { t };
            let result = run(&mut self.rx, at, data, buf);
            let n = self.received(result)?;
            if let Some(header) = self.rx.frame_header.take() {
                let (g, stamp) = Stamp::parse(header);
                if let Some(p) = stamp.cursor {
                    self.timing.correct(p);
                }
                self.timing.stamps.insert(g, stamp);
                if self.timing.stamps.len() > 256 {
                    self.timing.stamps.pop_first();
                }
            }
            if self.rx.generation() != g {
                self.timing.arrival = self.timing.packet_time;
                self.timing.decoded = clock();
                let g = self.rx.generation();
                let stamp = self.timing.stamps.get(&g).copied().unwrap_or_default();
                self.frames.decoded(frames::Decoded {
                    generation: g,
                    id: stamp.id,
                    capture: stamp.capture,
                    start: t,
                    end: self.timing.decoded,
                    offset: self.timing.offset,
                    rtt: self.timing.rtt,
                    size: (self.w, self.h),
                });
            }
            Ok(n)
        }
    }
    pub(super) fn send_packet(&mut self, data: &[u8], time: u64, video: bool) -> Result<()> {
        #[cfg(test)]
        if self.simulated() {
            self.timing.datagrams.push(data.to_vec());
            return Ok(());
        }
        let peer = &mut self.link.as_mut().context("closed")?.peer;
        peer.send(Instant::now(), data, (time / 100_000 * 9) as u32, video)?;
        self.timing.sent += 1;
        Ok(())
    }
    pub(super) fn probe(&mut self, kind: &[u8], stamp: u64) -> Result<()> {
        let mut packet = kind.to_vec();
        packet.extend(stamp.to_le_bytes());
        self.send_packet(&packet, clock(), false)
    }
    pub(super) fn flush(&mut self) -> Result<()> {
        #[cfg(test)]
        if self.simulated() {
            return Ok(());
        }
        let link = self.link.as_mut().context("closed")?;
        let batch = link.peer.poll(Instant::now())?;
        let now = clock();
        // A new route tells the sender: not while the encoder has it (away.rs).
        if link.peer.media_ready()
            && !self.away.on
            && let Some(route) = link.peer.nominated()
            && self.timing.selected != Some(route)
        {
            self.timing.selected = Some(route);
            link.media.select(route);
            self.pipe.moved();
            if !self.host {
                link.media.receive_buffer();
            }
            // A host's too: keys come in while a picture is coded (reader.rs).
            if !cfg!(test) {
                link.media.start_reader(self.host)?;
            }
            if self.host && !cfg!(test) {
                self.timing.pacer = Some(pacer::Pacer::start(link.media.sender()?)?);
            }
            self.path = ice::path(route);
            self.timing.tailnet = self.path == "tailnet";
            if self.host {
                // Only the nominated media route identifies the path. The
                // signalling connection may have gone through rendezvous.
                let vault: pair::Vault = serde_json::from_slice(&link.saved)?;
                self.timing.interface = ice::interface(route);
                let rtt = self.timing.ice_rtt.get(&route).copied().unwrap_or_default();
                self.tx.path_changed(vault.current.rates.lookup(
                    &self.timing.interface,
                    self.timing.relay,
                    rtt,
                    pair::unix_time(),
                ));
                self.timing.rate_pin = Some(vault.current.pin);
            }
            self.reports.path(now, self.path);
            self.frames
                .event(now, &format!("path,{}", self.path.replace(", ", "-").replace(' ', "-")));
            laminar_laminar::diag::line(&format!("Path {}", self.path));
        }
        let selected = link.peer.nominated().filter(|_| link.peer.media_ready());
        // Not while the encoder has the sender: settle reads them (away.rs).
        if let Some(pacer) = self.timing.pacer.as_ref().filter(|_| !self.away.on) {
            while let Ok((due, at, n, v6, sequence, handed)) = pacer.sent.try_recv() {
                self.tx.released(due, at);
                if let Some(s) = sequence {
                    self.frames.sent(s, at, n, (due, handed));
                }
                self.reports.datagram(at, "out", n, v6);
                self.timing.outbound += n as u64 + 28;
            }
        }
        self.timing.copy_setup(now, batch.copies);
        // A packet that also goes over the pair ICE prefers (Paths::way_back).
        for (to, b) in batch.probes {
            link.media.send(to, &b)?;
        }
        let mut outgoing = batch.udp.into_iter();
        loop {
            let (to, b) = if let Some((to, b)) = outgoing.next() {
                if !link.peer.media_ready() && matches!(b.first(), Some(0 | 20..=63)) {
                    self.timing.setup_packet(now, to, &b, self.host)?;
                    continue;
                }
                if link.peer.media_ready() {
                    self.timing.repeat_first(now, to, &b);
                }
                (to, b)
            } else if self.timing.setup.front().is_some_and(|q| q.0 <= now) {
                let (_, to, b) = self.timing.setup.pop_front().unwrap();
                (to, b)
            } else {
                break;
            };
            // Checks and the handshake also go over the other pairs.
            if selected.is_none_or(|route| route == to) || matches!(b.first(), Some(0 | 1 | 20..=63))
            {
                // Leave voice, RTCP and reliable control independent of the
                // video queue. Only engine media reserves a pacing slot.
                if self.timing.release != 0
                    && b.len() >= 12
                    && b[0] >> 6 == 2
                    && matches!(b[1] & 127, 0 | 98 | 99)
                    && let Some(pacer) = &self.timing.pacer
                {
                    pacer.schedule(
                        std::mem::take(&mut self.timing.release),
                        to.1,
                        b,
                        self.timing.sequence.take(),
                    )?;
                    continue;
                }
                // Time the actual ICE binding exchange on each candidate.
                // The signaling connection may use a completely different path.
                if self.host
                    && selected.is_none()
                    && b.starts_with(&[0, 1])
                    && b.len() >= 20
                    && self.timing.checks.len() < 128
                {
                    self.timing.checks.entry((b[8..20].try_into()?, to)).or_insert(now);
                }
                let n = link.media.send(to, &b)?;
                if n > 0 {
                    let media = b.len() >= 12 && b[0] >> 6 == 2 && matches!(b[1] & 127, 0 | 98 | 99);
                    if media && let Some(s) = self.timing.sequence.take() {
                        let at = clock();
                        self.frames.sent(s, at, n, (at, at));
                    }
                    self.reports.datagram(clock(), "out", n, to.0.is_ipv6());
                    self.timing.outbound += n as u64 + 28;
                    // The engine counted its own.
                    if self.host && self.timing.pacer.is_some() {
                        self.tx.sent_beside(now, n as u64 + 28);
                    }
                }
            }
        }
        for (timestamp, packet) in batch.audio {
            if let Some(rx) = self.audio.as_mut().and_then(|a| a.rx.as_mut()) {
                rx.receive(clock(), timestamp, &packet);
            }
        }
        for data in batch.control {
            if data.first().is_some_and(|b| *b < 32) {
                match self.reports.handle(&data, now) {
                    Ok(Some(ack)) => {
                        if let Err(e) = self.link.as_mut().unwrap().peer.control(&ack) {
                            eprintln!("report receipt: {e}")
                        }
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("report: {e:#}"),
                }
            } else {
                let msg = serde_json::from_slice(&data)?;
                if let Some(msg) = if self.away.on { self.hold(msg) } else { Some(msg) } {
                    self.handle(msg)?;
                }
            }
        }
        self.timing.media_sequence = self.timing.media_sequence.max(batch.media_sequence);
        for b in batch.packets {
            if self.away.on && !self.goes_in(&b) {
                self.hold_packet(&b, now);
            } else {
                self.receive_packet(&b, now)?;
            }
        }
        self.frames.packets(clock(), self.timing.media_sequence, self.timing.received);
        Ok(())
    }
    /// Host: when the pacer really sent each packet, for the sender.
    pub(super) fn pacer_reports(&mut self) {
        if let Some(pacer) = &self.timing.pacer {
            while let Ok((due, at, n, v6, sequence, handed)) = pacer.sent.try_recv() {
                self.tx.released(due, at);
                if let Some(s) = sequence {
                    self.frames.sent(s, at, n, (due, handed));
                }
                self.reports.datagram(at, "out", n, v6);
                self.timing.outbound += n as u64 + 28;
            }
        }
    }
    /// Host: the viewer said Leave, on the control channel or (`plain`) as a
    /// repeated packet. The plain one can overtake the last dictated sound,
    /// still on its way over the control channel ahead of the ordinary
    /// Leave: wait for that up to 1 s. Once heard, confirm (and again for
    /// each repeat), then end, unless the last words are still being typed
    /// (last_words; step ends the session after them).
    pub(super) fn host_leave(&mut self, plain: bool) -> Result<()> {
        if !self.timing.heard_leave {
            let now = clock();
            if plain {
                let first = *self.timing.plain_leave.get_or_insert(now);
                if now - first < 1000 * MS {
                    return Ok(());
                }
            }
            self.timing.heard_leave = true;
        }
        self.confirm_leave();
        ensure!(self.last_words(), pair::PEER_ENDED);
        Ok(())
    }
    /// Host: confirm a Leave twice on plain packets (the viewer repeats Leave
    /// until one arrives).
    pub(super) fn confirm_leave(&mut self) {
        if self.host && self.negotiated.has(super::caps::Capability::ConfirmedEnd) {
            for _ in 0..2 {
                let _ = self.send_packet(LEFT, clock(), false);
            }
            // The link ends now: out with them before the next timer.
            if let Some(link) = self.link.as_mut() {
                link.peer.send_now(Instant::now());
            }
            let _ = self.flush();
        }
    }
    /// Viewer, closing: after Leave on the control channel, keep the link
    /// alive and repeat Leave on plain packets until the host confirms, so a
    /// lost segment or a link just back from a gap never leaves the host
    /// holding the session (display, mute) for its 30 s keep. Up to `wait`.
    pub(super) fn await_leave(&mut self, wait: u64) {
        // Only for a session that still works: not after an error, a
        // takeover or the host's own end, nor when a redial is due (the
        // host silent, as after a change of network: a new session
        // replaces this one).
        if self.host
            || self.timing.failed
            || self.timing.left
            || super::ffi::live_redial_due(self) == 1
            || !self.negotiated.has(super::caps::Capability::ConfirmedEnd)
        {
            return;
        }
        let (start, mut next) = (clock(), 0);
        // A new connect started since this session's (live_hurry, from
        // this window or another): repeat for 100 ms only, a few tries.
        let mine = self.timing.hurry;
        let hurried = || HURRY.load(std::sync::atomic::Ordering::Relaxed) != mine;
        while !self.timing.left
            && clock() - start < wait
            && !(hurried() && clock() - start >= 100 * MS)
        {
            if clock() >= next {
                let _ = self.probe(LEAVE, self.timing.said);
                if let Some(link) = self.link.as_mut() {
                    link.peer.send_now(Instant::now());
                }
                next = clock() + self.timing.rtt.clamp(20 * MS, 200 * MS);
            }
            if self.transport().is_err() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    pub(super) fn receive_packet(&mut self, b: &[u8], now: u64) -> Result<()> {
        let at = clock();
        if at.saturating_sub(self.last_datagram) > 1_500_000_000 {
            self.datagram_since = at;
        }
        // Back after a gap: boundaries still unconfirmed go again now.
        if !self.host && at.saturating_sub(self.last_datagram) > 150_000_000 {
            self.timing.unconfirmed.resume(at);
        }
        self.last_datagram = at;
        self.timing.received += 1;
        self.timing.packet_time = clock();
        if self.host
            && let Some(bytes) = b.strip_prefix(motion::TAG)
        {
            let m = motion::Motion::decode(bytes)?;
            self.receive_motion(m, None)?;
        } else if self.host
            && let Some(bytes) = b.strip_prefix(motion::BATCH)
        {
            self.receive_batch(bytes)?;
        } else if self.host && b.starts_with(LEAVE) {
            let said = b.get(4..12).map_or(0, |n| u64::from_le_bytes(n.try_into().unwrap()));
            self.host_leave(self.timing.said < said)?;
        } else if !self.host && b.starts_with(LEFT) {
            self.timing.left = true;
        } else if !self.host
            && let Some(bytes) = b.strip_prefix(motion::CONFIRM)
        {
            self.timing.unconfirmed.confirm(u64::from_le_bytes(bytes.try_into()?));
        } else if self.host
            && let Some(bytes) = b.strip_prefix(motion::KEY)
        {
            let (epoch, key) = serde_json::from_slice(bytes)?;
            self.receive_key_copy(epoch, key)?;
        } else if self.host
            && self.game.enabled
            && let Some(bytes) = b.strip_prefix(game::TAG)
        {
            self.game.receive(bytes, false, self.timing.packet_time)?;
        } else if self.host
            && self.game.full
            && let Some(bytes) = b.strip_prefix(game::FULL)
        {
            self.game.receive(bytes, true, self.timing.packet_time)?;
        } else if b.starts_with(pipe::DATA) || b.starts_with(pipe::SEEN) {
            self.clip_packet(b, self.timing.packet_time);
        } else if let Some(bytes) = b.strip_prefix(PROBE) {
            self.probe(ECHO, u64::from_le_bytes(bytes.try_into()?))?;
        } else if let Some(bytes) = b.strip_prefix(ECHO) {
            if self.timing.accept_echo(u64::from_le_bytes(bytes.try_into()?), now) {
                self.heard();
            }
        } else if !self.host
            && let Some(bytes) = b.strip_prefix(b"LMP1")
        {
            self.timing.correct(serde_json::from_slice(bytes)?);
        } else if !self.host
            && let Some(e) = edit::Edit::read(b, self.w, self.h)?
        {
            if e.stamp.id > self.timing.presented
                && self.timing.edits.len() < 128
                && self.timing.edits.back().is_none_or(|old| e.stamp.id > old.stamp.id)
            {
                self.timing.edits.extend(e.split());
                self.timing.arrival = self.timing.packet_time;
                self.timing.decoded = clock();
            }
        } else if !self.host
            && let Some(p) = Preview::read(b)?
        {
            if self.timing.presented == 0 && p.stamp.id > self.timing.last_preview {
                self.timing.last_preview = p.stamp.id;
                self.timing.preview = Some(p);
                self.timing.arrival = self.timing.packet_time;
                self.timing.decoded = clock();
            }
        } else {
            if !self.host {
                let at = if self.timing.read_at != 0 { self.timing.read_at } else { now };
                self.frames.read(at, b);
            }
            self.endpoint(Some(b), &mut [])?;
        }
        Ok(())
    }
    pub(super) fn transport(&mut self) -> Result<()> {
        self.read_datagrams()?;
        self.after_datagrams()
    }
    /// Read and handle what came in. Also while a picture is coded (away.rs).
    pub(super) fn read_datagrams(&mut self) -> Result<()> {
        let mut buf = [0; 2048];
        self.link.as_ref().context("closed")?;
        let round = clock();
        // Drain the sockets before any processing, stamping each datagram
        // as it is read. Decoding between reads would otherwise stretch a
        // burst's arrival times and look like a slower link.
        let mut queued = Vec::new();
        {
            let link = self.link.as_mut().unwrap();
            for _ in 0..crate::ROUND {
                match link.media.receive(&mut buf) {
                    Ok((at, n, local, source)) => {
                        queued.push((at, buf[..n].to_vec(), local, source))
                    }
                    Err(_) => break, // UDP errors cannot revoke authenticated consent
                }
            }
        }
        for (read_at, datagram, local, source) in queued {
            let n = datagram.len();
            buf[..n].copy_from_slice(&datagram);
            self.timing.read_at = read_at;
            let link = self.link.as_mut().unwrap();
            match Ok::<_, std::io::Error>((n, local, source)) {
                Ok((n, local, source)) => {
                    self.reports.datagram(clock(), "in", n, local.is_ipv6());
                    self.last_heard = clock();
                    self.timing.bytes += n as u64 + 28;
                    if self.host
                        && n >= 20
                        && buf.starts_with(&[1, 1])
                        && let Some(at) =
                            self.timing.checks.remove(&(buf[8..20].try_into()?, (local, source)))
                    {
                        let rtt = clock().saturating_sub(at);
                        self.timing
                            .ice_rtt
                            .entry((local, source))
                            .and_modify(|v| *v = (*v).min(rtt))
                            .or_insert(rtt);
                    }
                    link.peer.receive_on(Instant::now(), local, source, &buf[..n])?;
                    self.flush()?;
                }
                Err(_) => break,
            }
        }
        self.timing.read_at = 0;
        self.timing.round = round;
        self.flush()
    }
    fn after_datagrams(&mut self) -> Result<()> {
        // Process Leave/Reconfigure before refusing another dial. The
        // next connection may already be queued during a display resize.
        // A viewer that vanished without Leave holds the slot until consent
        // expires; a paired viewer's dial replaces a silent one. A person's
        // own connect on a paired viewer takes the session from a live one.
        // Either way the dial is authenticated first, off this thread, so an
        // unpaired device can never end the session. Automatic reconnects
        // ('V') to a live session are refused as busy, unauthenticated.
        if self.host && self.timing.viewer_removed {
            let _ = self.control(Message::Ended(Ended::Removed));
            let _ = self.flush();
            anyhow::bail!("viewer removed");
        }
        let quiet = self.host && clock().saturating_sub(self.consent) >= 3_000_000_000;
        if let Some(dial) = self.timing.dials.finished() {
            // Just back from a long outage counts as silent only for this
            // session's own viewer: another paired viewer never takes it so.
            let own = self.link.as_ref().is_some_and(|l| l.viewer == dial.id);
            // A fresh-only dial never takes a session, however silent.
            let silent = !dial.fresh && (quiet || (self.host && own && self.recovering()));
            // Decide now, not when the dial arrived: the session may have
            // recovered, or the viewer been removed, while it was checked.
            let paired = match &self.timing.pairings_vault {
                Some(v) => v.has(dial.id),
                None => true,
            };
            // A session still starting could not hear TakenOver (it waits
            // for the control channel), and its viewer would sit frozen: the
            // newcomer hears busy and its retry takes over once it can.
            let starting = !silent && !self.ready();
            if !paired {
                eprintln!("dial refused: viewer removed");
            } else if dial.fresh && !dial.requested {
                eprintln!("dial refused: busy, fresh only");
            } else if !(dial.requested || silent) {
                eprintln!("dial refused: busy, known viewer");
            } else if starting {
                eprintln!("dial refused: busy, session still starting");
            }
            if paired && (dial.requested || silent) && !starting {
                if !silent {
                    let _ = self.control(Message::TakenOver);
                    let _ = self.flush();
                }
                // Nothing accepts until this session ends: the viewer's
                // next dial waits in the listener's backlog.
                if let Err(e) = dial.release() {
                    eprintln!("takeover release: {e:#}");
                }
                anyhow::bail!(if silent {
                    "silent peer replaced by a new dial"
                } else {
                    "another device took over"
                });
            }
        }
        // Pairings made while busy: a wrong code counts as at the door; a
        // right one is stored (the host app saves it, live_new_pairing) and
        // doesn't touch this session. The new device takes over by dialling.
        for (result, source, _, code) in self.timing.dials.take_paired() {
            // The code it used must still be open: not closed, used by
            // another device or locked while this check ran. One typed here
            // was this device's alone.
            let typed = code.len() == crate::ask::DIGITS;
            let open = typed || self.gate.expires.is_some_and(|t| Instant::now() < t) && self.gate.code == code;
            match result {
                Ok(_) if !open => eprintln!("pairing refused: its code closed meanwhile"),
                Ok(done) => {
                    let (saved, id) = (done.saved.clone(), done.id);
                    eprintln!("paired a new device while busy");
                    self.gate.clear();
                    // The next open adds it to the host's Settings; until
                    // then live_pairings keeps it, and it may take over.
                    // Into the current pairings, not the copy the exchange
                    // started from: a removal meanwhile stays removed.
                    let current = match &self.pairings {
                        Some(p) => p.clone(),
                        None => self.link.as_ref().map(|l| l.saved.clone()).unwrap_or_default(),
                    };
                    let Ok(saved) = pair::Vault::adopt(&current, &saved, &[id]) else {
                        if typed { self.gate.typed_wrong(); }
                        eprintln!("pairing made while busy dropped");
                        continue;
                    };
                    // Saved at once, or the device would have to pair again if the
                    // host stopped before its next session. Else that one saves it.
                    #[cfg(not(target_family = "wasm"))]
                    let kept = pair::vouch::Added::coded(&saved, id)
                        .and_then(|a| Ok(self.gate.ui.told(6, &serde_json::to_string(&a)?) == 1))
                        .unwrap_or(false);
                    #[cfg(target_family = "wasm")]
                    let kept = false;
                    if let Ok(v) = serde_json::from_slice(&saved) {
                        self.timing.pairings_vault = Some(v);
                    }
                    self.pairings = Some(saved.clone());
                    if !kept {
                        let mut ids = self.busy_paired.take().map(|(_, ids)| ids).unwrap_or_default();
                        ids.push(id);
                        self.busy_paired = Some((saved, ids));
                    }
                    // Only now: its next dial finds the pairing.
                    match done.answer() {
                        Ok(()) if typed => self.gate.typed_right(id),
                        Ok(()) => {}
                        Err(e) => {
                            if typed { self.gate.typed_wrong(); }
                            eprintln!("pairing answer: {e:#}");
                        }
                    }
                }
                // A right code from a viewer too old to pair here heard busy.
                Err(e) if e.to_string() == pair::BUSY => { if typed { self.gate.typed_wrong(); } }
                Err(e) if typed => {
                    self.gate.typed_wrong();
                    eprintln!("pairing with a typed code: {e:#}");
                }
                Err(_) => {
                    self.gate.failed(source, Instant::now());
                }
            }
        }
        #[cfg(not(target_family = "wasm"))]
        while let Some(asks) = self.gate.vouches.next() {
            let current = match &self.pairings {
                Some(p) => p.clone(),
                None => self.link.as_ref().map(|l| l.saved.clone()).unwrap_or_default(),
            };
            if let Some(saved) = self.let_in(asks, &current, |_| Ok(())) {
                self.timing.pairings_vault = serde_json::from_slice(&saved).ok();
                self.pairings = Some(saved);
            }
        }
        self.listener.refresh(Instant::now());
        if self.listener.is_some() {
            let listener = &self.listener;
            if !self.host {
                if let Ok((s, _)) = listener.accept() {
                    refuse(s);
                }
            } else {
                let vault = match &self.pairings {
                    Some(p) => p.clone(),
                    None => self.link.as_ref().map(|l| l.saved.clone()).unwrap_or_default(),
                };
                // A test's code opened during a session (live_show_code). Only
                // while one is open does a pairing ('P') reach the exchange.
                let now = Instant::now();
                // Read only when a device asks: this runs every step.
                let full = || pair::Vault::full(&vault).unwrap_or(true);
                self.gate.expire(now);
                if std::mem::take(&mut self.gate.requested) && !full() && let Err(e) = self.gate.open(now, "") {
                    eprintln!("pairing code: {e:#}");
                }
                // A recovering session hears automatic dials too; only its own
                // viewer's replaces it (above).
                let hear = quiet || self.recovering();
                let open = self.adapter.inject.is_some();
                let tell = |s| self.launch.answer(s, &vault, open);
                self.timing.dials.serve(listener, hear, &vault, &mut self.gate, full, tell);
            }
        }
        Ok(())
    }
    /// A person's limit is for all that this viewer gets from here: each of its streams
    /// has a part (parts.rs).
    fn share_limit(&mut self, now: u64) {
        if !self.host || self.asked == 0 {
            return;
        }
        let (part, had) = (crate::beside::part(self.asked), self.part.now);
        if let Some(uses) = self.part.uses(now, self.asked, self.tx.stats(&mut Costs::default()).payload() as u64) {
            crate::beside::uses(self.asked, uses);
        }
        if part != had {
            self.part.now = part;
            self.pipe.limit(part);
            self.tx.set_max_bps(part);
            self.frames.event(now, &format!("cap,{part}"));
        }
    }
    pub(super) fn step(&mut self) -> Result<i32> {
        #[cfg(not(target_family = "wasm"))]
        if self.locked.is_some() { self.route(None)?; }
        let now = clock();
        if let Some(a) = &self.audio {
            let totals = if self.host {
                [a.sent, a.dropped, 0, 0]
            } else {
                a.rx.as_ref().map_or([0; 4], |r| [r.stats.decoded, r.stats.concealed, r.stats.late, r.stats.underruns])
            };
            let (missed, ahead) = (a.ahead.missed, if self.host { 0 } else { a.ahead.ms() });
            self.frames.sound(now, totals, missed, ahead);
        }
        self.frames.tick(now);
        self.share_limit(now);
        if self.host && self.negotiated.has(HostInfo) {
            let tx = &self.tx;
            for tell in self.share.due(clock(), (self.w, self.h), || tx.picture().codec) {
                let _ = self.control(match tell {
                    seconds::Tell::Line(l) => Message::About(l),
                    seconds::Tell::Load([a, m, g]) => Message::Load(a, m, g),
                });
            }
        }
        // Both sides wait KEEP_MS from the other's last sign of life. From
        // HOST_SILENT_MS a viewer also dials again alongside (viewer::Redial):
        // the host takes that dial only over a session silent for 3 s.
        let lease = crate::KEEP_MS as u64 * 1_000_000;
        ensure!(self.leaving.is_none() || self.last_words(), pair::PEER_ENDED);
        // The viewer may be gone before it could repeat its Leave again.
        if !self.timing.heard_leave && self.timing.plain_leave.is_some_and(|t| clock() - t >= 1000 * MS) {
            self.host_leave(true)?;
        }
        ensure!(clock().saturating_sub(self.consent) < lease, "UDP consent expired");
        // P0 voice precedes feedback and the receive burst. On the host,
        // service incoming voice before sending any stereo or screen data.
        if !self.host {
            self.send_audio()?;
        }
        self.transport()?;
        if !self.link.as_ref().unwrap().peer.media_ready() {
            ensure!(!self.host || self.timing.awaits(clock()), "viewer never arrived");
            return Ok(0);
        }
        self.timing.met = true;
        let t = clock();
        // A congested reverse path can hold ordered control behind one
        // lost message for the entire lease. Keep the KEEP_MS deadline, and
        // permit only a single outstanding, time-limited challenge.
        // Also probe while control is quiet past its usual 2 s: on a still
        // screen the echoes are then the datagrams that tell a stuck control
        // channel (see recovering) from a session that is only quiet.
        let quiet = self.last_control != 0 && t.saturating_sub(self.last_control) >= 2_500_000_000;
        if (t.saturating_sub(self.consent) >= 4_000_000_000 || quiet)
            && self.timing.challenge.is_none_or(|a| t.saturating_sub(a) >= 1_000_000_000)
        {
            self.probe(PROBE, t)?;
            self.timing.challenge = Some(t);
        }
        let ready = self.ready();
        if ready {
            while let Some(msg) = self.timing.pending.pop_front() {
                self.control(msg)?;
            }
        }
        // Once the viewer stops presenting, stop producing feedback too.
        // Leave room for queued control before submitting the final batches.
        if self.reports.inbox.as_ref().is_some_and(|q| q.draining) {
            // Words said just before End are still typed.
            if ready && self.host {
                self.type_words()?;
            }
            return Ok(i32::from(!self.inputs.is_empty()));
        }
        if self.reports.outbox.as_ref().is_some_and(|q| q.draining) {
            self.upload(t, ready);
            return Ok(0);
        }
        // Host-only motion cannot rely on a new video generation or
        // the next consent ping. Coalesce samples until the next slot.
        if ready
            && self.host
            && let Some(position) = self.timing.take_host_move(t)
        {
            let mut data = b"LMP1".to_vec();
            data.extend(serde_json::to_vec(&position)?);
            self.send_packet(&data, t, false)?;
        }
        self.lift_keys(t)?;
        if ready && !self.host {
            self.send_motion(t)?;
            self.send_speech(false)?;
        } else if ready {
            self.type_words()?;
            self.send_sprite()?;
        }
        if ready && let Err(e) = self.clip_step(t) {
            self.clip_failed(&e);
        }
        if ready
            && t > self.timing.ping
                + if self.host {
                    2_000_000_000
                } else if self.timing.pong < self.timing.ping
                    || t.saturating_sub(self.timing.arrival) > 1_000_000_000
                {
                    1_500_000_000
                } else {
                    300_000_000
                }
        {
            self.timing.ping = t;
            if !self.host && self.timing.receipts {
                self.timing.receipt_at = t;
            }
            self.control(if !self.host && self.timing.receipts {
                Message::Receipt(t, self.timing.media_sequence, self.timing.received)
            } else {
                Message::Ping(t)
            })?;
        }
        if self.host {
            self.send_audio()?;
        }
        // Resume repairs can be ready before capture starts. Never
        // stamp an inventory repair with the previous session's scene.
        if self.waiting_capture {
            return Ok(1);
        }
        self.retry_edit(t)?;
        if self.host
            && self.latest.id != 0
            && t >= self.timing.preview_at
            && self.tx.acknowledged() == 0
        {
            self.reports.frame(
                t,
                self.latest.capture,
                u32::MAX.wrapping_sub(self.latest.id as u32),
                "preview-start",
                &self.tx,
            );
            let data = Preview::encode(
                self.tx.source_pixels(),
                self.w as usize,
                self.h as usize,
                self.latest,
            )?;
            self.send_packet(&data, self.latest.capture, false)?;
            // Leave a complete serialization interval for the first
            // progressive paint before a newer preview supersedes it.
            self.timing.preview_at = t + 800_000_000;
            self.flush()?;
            return Ok(1);
        }
        // An encode holds up the loop for its whole length. Let a key that has
        // just come in reach the computer first, once for each capture.
        if self.host
            && ready
            && !self.inputs.is_empty()
            && ![self.encoded, self.keys_first].contains(&self.latest.id)
        {
            self.keys_first = self.latest.id;
            return Ok(KEYS_FIRST);
        }
        let before = self.tx.stats(&mut Costs::default()).video;
        let mut buf = [0; laminar_laminar::MAX];
        let n = self.endpoint(None, &mut buf)?;
        if n != 0 {
            let sent = self.tx.stats(&mut Costs::default());
            self.send_packet(&buf[..n], self.latest.capture, sent.video > before)?;
            if self.host {
                self.pipe.picture(t, &sent, self.tx.estimate_bps());
            }
        }
        // The socket-driven viewer may sleep until its next deadline.
        // Flush coalesced motion and clock probes even on a quiet frame
        // with no engine feedback to carry them out of the peer.
        if n != 0 || !self.host {
            self.flush()?;
        }
        if self.timing.receipt_at != 0 {
            let now = clock();
            self.frames.receipt_hold(now, now - std::mem::take(&mut self.timing.receipt_at));
        }
        // Only after input, audio, normal control and engine feedback.
        if !self.host && n == 0 && t >= self.reports.quiet_until && self.timing.upload_ready(t) {
            self.upload(t, ready);
        }
        Ok(if self.host && self.tx.next_wakeup(&mut Costs::default()) < clock() + 120_000 {
            2
        } else {
            1
        })
    }
    pub(super) fn upload(&mut self, t: u64, ready: bool) {
        if ready
            && let Some(q) = &mut self.reports.outbox
            && let Err(e) = q.send(t, self.timing.bytes, |p| {
                let peer = &mut self.link.as_mut().unwrap().peer;
                peer.control_idle() && peer.control(p).is_ok()
            })
        {
            eprintln!("report upload: {e:#}");
            self.reports.outbox = None;
        }
    }
}

/// The path goes through a simulated link (tests/harness/examples/relay.rs).
/// Pairing refuses that anywhere but on one computer.
fn relayed(settings: &Settings) -> bool {
    settings.relay == 1 || std::env::var_os("LAMINAR_RELAY").is_some_and(|v| v == "1")
}

impl Live {
    pub(super) fn hello(
        &self,
        settings: &Settings,
        reports: u64,
        caps: caps::Caps,
    ) -> Result<Hello> {
        let mut hello = Hello {
            revision: Hello::REVISION,
            reports,
            caps,
            game_hz: if self.host { 0 } else { self.game.hz },
            max_bps: self.max_bps,
            host_speakers: !self.host && self.host_speakers,
            takeover: !self.host && self.takeover,
            fresh: !self.host && self.fresh_only,
            session: self.session,
            scale: settings.scale,
            relay: relayed(settings),
            windows: self.host && cfg!(windows),
            mac: self.host && cfg!(target_os = "macos"),
            screens: self.host.then(|| match (self.screens, settings.phone_session != 0) {
                (0, false) => 0b010,
                (0, true) => 0b111,
                (n, _) => n,
            }),
            ..Default::default()
        };
        if self.host {
            hello.computer = self.computer.to_str()?.to_owned();
            hello.monitors = crate::monitors::offer();
            // The Linux hosts list the main monitor first. Its mode may
            // have changed while we waited for this viewer.
            let mut size = [settings.width, settings.height];
            if cfg!(target_os = "linux") && settings.mirror != 0
                && let Some(main) = hello.monitors.first()
            {
                size = [main.width, main.height];
            }
            hello.primary_size = (settings.phone_session != 0).then_some(size);
            hello.mirror = (settings.mirror != 0).then_some(size);
            hello.wake = crate::wake::cards();
            hello.further = crate::beside::can();
            // A host that takes no input opens nothing either.
            if self.adapter.inject.is_some() && !self.gate.alone {
                hello.launchers = self.launch.offer();
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                { hello.login = crate::login::offer(); }
                #[cfg(windows)]
                if let Some((offer, desk)) = crate::login::offer() {
                    hello.login = Some(offer);
                    hello.desk = desk.then(|| true.into());
                }
            }
            hello.width = self.w;
            hello.height = self.h;
            hello.inventory = self.tx.inventory();
        } else {
            #[cfg(unix)]
            {
                let mut name = [0; 256];
                if unsafe { libc::gethostname(name.as_mut_ptr(), name.len()) } == 0 {
                    name[255] = 0;
                    hello.computer =
                        unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned();
                }
            }
            #[cfg(windows)]
            {
                hello.computer = std::env::var("COMPUTERNAME").unwrap_or_default();
            }
            // The app knows a better one: phones and TVs are all "localhost".
            if !self.gate.asks.name.is_empty() {
                hello.computer.clone_from(&self.gate.asks.name);
            }
            #[cfg(not(target_family = "wasm"))]
            {
                use laminar_locked::person::Offer;
                let person = match &self.person_key {
                    Some(key) if key.is_empty() => Offer::Bare,
                    Some(key) => Offer::P256(key.clone()),
                    None if cfg!(any(target_os = "android", target_os = "macos", target_os = "ios")) => Offer::Pending,
                    None => Offer::Bare,
                };
                hello.person_key = Some(serde_json::to_value(person)?);
            }
            hello.pc_screen = settings.pc_screen == 1;
            if hello.pc_screen {
                hello.monitor = self.monitor.clone();
            }
            if self.takeover {
                hello.launch = self.start_in.clone();
            }
            hello.only_phone = settings.pc_screen == 2;
            hello.width = settings.width;
            hello.height = settings.height;
            if self.desktop_scale > 1 {
                hello.prefer_scale = self.desktop_scale;
            }
            if self.rx.generation() > 0 {
                hello.inventory = self.rx.inventory();
            } else {
                hello.session = 0;
            }
        }
        Ok(hello)
    }
    /// One timing row per picture, beside the other session logs.
    pub(super) fn log_frames(&mut self, dir: &std::path::Path, id: u64) {
        if !crate::logs() || dir.join("logs-off").exists() {
            return;
        }
        let role = if self.host { "host" } else { "viewer" };
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let id = if id == 0 { wall / 1000 } else { id };
        let about = format!(
            "session={id} width={} height={} clock={} wall={wall} build={}",
            self.w,
            self.h,
            clock(),
            crate::build()
        );
        match frames::Frames::open(&dir.join(format!("{id}.{role}")), self.host, &about) {
            Ok(mut log) => {
                log.size(self.w, self.h);
                log.hardware(self.w, self.h);
                if !self.host {
                    #[cfg(target_vendor = "apple")]
                    let decoder = "decoder=videotoolbox,hardware=1".to_owned();
                    #[cfg(target_family = "wasm")]
                    let decoder = "decoder=webcodecs,hardware=1".to_owned();
                    #[cfg(not(any(target_vendor = "apple", target_family = "wasm")))]
                    let decoder = match &self.decoder {
                        Some(d) => format!("decoder={},hardware={}", if d.gpu() { "gpu" } else { "cpu" }, u8::from(d.gpu())),
                        None => "decoder=unknown".to_owned(),
                    };
                    log.viewer_codec(&format!("{decoder},av1={}", u8::from(self.offered_av1)));
                }
                if !self.host
                    && let Some(peer) =
                        self.link.as_ref().and_then(|l| pair::peer(&l.saved).ok())
                {
                    log.peer(peer);
                }
                if self.host {
                    self.reports.log = log.decisions();
                }
                self.frames.hand_over(&mut log);
                self.frames = log
            }
            Err(e) => eprintln!("timing log: {e}"),
        }
    }
    pub(super) fn configure(
        &mut self,
        settings: &mut Settings,
        local_session: u64,
        caps: caps::Caps,
        remote: &Hello,
    ) -> Result<()> {
        self.negotiated = caps.common(remote.caps);
        self.offered_av1 = !self.host && caps.has(Av1);
        self.reports.host_id = remote.reports;
        if !self.host {
            ensure!(remote.computer.len() <= 255);
            self.computer = std::ffi::CString::new(remote.computer.as_str())?;
        }
        let mut costs = Costs::default();
        let resume = local_session != 0 && remote.session == local_session;
        let both = self.negotiated.has(caps::Capability::ScaledDesktop);
        if self.host {
            let (width, height, scale) = remote.scaled(both);
            settings.width = width;
            settings.height = height;
            settings.scale = scale;
            if resume && (self.w, self.h) != (width, height) {
                let count = engine(self.tx.reshape(
                    &remote.inventory,
                    width as usize,
                    height as usize,
                ))?;
                laminar_laminar::diag::line(&format!("retained {count} tiles"));
                self.latest = Stamp::default();
            } else if resume {
                engine(self.tx.resume(&remote.inventory))?;
            } else {
                self.tx = engine(Tx::create(b"", &mut costs))?;
                self.latest = Stamp::default();
            }
        } else {
            let asked = Hello {
                width: settings.width,
                height: settings.height,
                scale: settings.scale,
                prefer_scale: self.desktop_scale,
                ..Default::default()
            };
            let (width, height, scale) = asked.scaled(both);
            let mut display = Hello { width, height, scale, ..Default::default() };
            display.select_display(remote.mirror)?;
            self.display_scale = display.scale;
            settings.width = display.width;
            settings.height = display.height;
            settings.mirror = u32::from(remote.mirror.is_some());
            self.session = remote.session;
            if resume && (self.w, self.h) != (settings.width, settings.height) {
                ensure!((remote.width, remote.height) == (self.w, self.h));
                let count = engine(self.rx.reshape(
                    &remote.inventory,
                    settings.width as usize,
                    settings.height as usize,
                ))?;
                laminar_laminar::diag::line(&format!("retained {count} tiles"));
            } else if !resume {
                self.rx = engine(Rx::create(
                    Stream { width: settings.width, height: settings.height, surface_id: 1 },
                    &mut costs,
                ))?;
            }
        }
        self.w = settings.width;
        self.h = settings.height;
        if self.host {
            if !remote.native_motion() {
                self.negotiated.remove(NativeVideo)
            }
            self.tx.start_stream(
                self.w,
                self.h,
                self.negotiated.has(Regions),
                self.negotiated.has(TileBatch),
                self.negotiated.has(NativeVideo),
            );
            self.tx.planar_batches(self.negotiated.has(PlanarBatch));
            self.tx.two_parts(self.negotiated.has(TwoParts));
            self.tx.spare_packets(self.negotiated.has(SparePackets));
            self.tx.h264(self.negotiated.has(H264) || processor());
            self.tx.moved_text(self.negotiated.has(MovedText));
            self.tx.atomic_refinements(self.negotiated.has(AtomicRefine));
            self.tx.glyphs(self.negotiated.has(Glyphs));
            self.tx.av1_capabilities(remote.caps.has(Av1));
            laminar_laminar::diag::line(&format!(
                "client regions={} av1={}",
                remote.caps.has(Regions),
                remote.caps.has(Av1)
            ));
        } else {
            if !remote.caps.has(NativeVideo) && !remote.caps.has(TileBatch) {
                self.rx.legacy_video();
            }
            #[cfg(not(target_vendor = "apple"))]
            if let Some(decoder) = self.decoder.take() {
                self.rx.set_decoder(decoder);
            }
            self.rx.direct_video();
            self.rx.glyphs(self.negotiated.has(Glyphs));
        }
        self.game = Default::default();
        self.game.enabled = self.negotiated.has(Gamepad);
        self.game.full = self.game.enabled && self.negotiated.has(Controllers);
        if self.negotiated.has(GameMode) && matches!(remote.game_hz, 60 | 120) {
            self.game.hz = remote.game_hz;
            laminar_laminar::diag::line(&format!("display refresh {} Hz", remote.game_hz));
        }
        self.waiting_capture = self.host && resume;
        self.encoded = self.latest.id;
        self.inputs.clear();
        self.with = 0;
        self.timing.key_arrival = 0;
        self.away.reset();
        self.dictation.reset();
        self.input_time = 0;
        // The count from the start of this connect, not from an older session.
        self.timing = Timing { hurry: self.timing.hurry, ..Default::default() };
        self.timing.phone_session = remote.phone_session && (self.host || remote.windows);
        self.timing.own_size = remote.phone_session;
        settings.phone_session = if self.timing.phone_session && remote.only_phone {
            2
        } else {
            u32::from(self.timing.phone_session)
        };
        (self.asked, self.part) = (if self.host { remote.max_bps } else { self.max_bps }, Default::default());
        self.pipe.limit(self.asked);
        self.showing.clone_from(&remote.monitor);
        self.remote_windows = remote.windows;
        self.remote_mac = remote.mac;
        if !self.host {
            self.launchers = crate::launch::accept(&remote.launchers);
            self.monitors = crate::monitors::named(remote.monitors.clone());
            self.further = crate::monitors::further(remote, &self.monitors);
            self.screens = remote.screens.unwrap_or(0);
            self.screen_failed =
                settings.pc_screen != 1 && self.screens & 1 != 0 && remote.mirror.is_some();
        }
        if self.host {
            // This viewer has heard nothing yet, whatever the last one was told.
            self.share = Default::default();
            self.timing.relay = relayed(settings);
            self.tx.set_max_bps(remote.max_bps);
            self.frames.event(clock(), &format!("cap,{}", remote.max_bps));
            self.host_speakers = remote.host_speakers;
            // Every connect a person makes has `takeover`, not only one that
            // replaces another viewer. One that does opens its launcher too:
            // the person picked it there, and a running game keeps it away.
            let person = remote.takeover && self.adapter.inject.is_some();
            if !self.gate.alone {
                self.launch.asked(person, remote.session, local_session, &remote.launch);
                self.launch.look(); // for the next viewer
            }
        }
        self.timing.receipts = self.negotiated.has(Receipts);
        laminar_laminar::diag::line(&format!("negotiated {}x{} resume={resume}", self.w, self.h));
        if self.host {
            eprintln!("viewer connected, {}x{}", self.w, self.h);
        }
        Ok(())
    }
}


/// Why a connect failed, in a word for attempts.events. Never an address.
fn attempt_reason(host: bool, code: &str, path: &str, e: &anyhow::Error) -> String {
    let text = e.to_string();
    // The viewer only hears the host close: with a code typed,
    // that is a wrong code.
    if e.downcast_ref::<pair::WrongCode>().is_some()
        || e.downcast_ref::<pair::Mistyped>().is_some()
        || (!host && !code.is_empty() && text == "pair rejected")
    {
        "wrong-code".into()
    } else if text == pair::BUSY || text == pair::UNAVAILABLE {
        "busy".into()
    } else if text == pair::FULL {
        "full".into()
    } else if text.contains("backoff") {
        "backoff".into()
    } else if text.contains("timed out") || text.contains("timeout") {
        "timeout".into()
    } else if matches!(path, ice::STRICT | ice::UNREACHABLE) {
        "no-route".into()
    } else {
        match super::ffi::end_reason(e) {
            why if why == "other" => pair::because(e).0.into(),
            why => why,
        }
    }
}

#[test]
fn both_sides_call_a_wrong_code_a_wrong_code() {
    let rejected = anyhow::anyhow!("closed").context("pair rejected");
    assert_eq!(attempt_reason(false, "12345678", "", &rejected), "wrong-code");
    assert_ne!(attempt_reason(false, "", "", &rejected), "wrong-code", "no code typed");
    assert_eq!(attempt_reason(true, "", "", &anyhow::Error::new(pair::WrongCode)), "wrong-code");
    assert_eq!(attempt_reason(false, "", "", &anyhow::anyhow!(pair::BUSY)), "busy");
}

/// Answer a dial the running session will not serve: busy.
fn refuse(mut s: std::net::TcpStream) {
    use std::io::{Read, Write};
    if s.set_nonblocking(true).is_ok() {
        let _ = s.read(&mut [0; 64]);
        let _ = s.write(&[b'!'; 33]);
        let _ = s.shutdown(std::net::Shutdown::Write);
    }
}

/// The host closed the dial before answering the exchange at all.
fn unanswered(e: &anyhow::Error) -> bool {
    e.to_string() == "pairing EOF"
        || e.downcast_ref::<std::io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::UnexpectedEof
            )
        })
}

/// Dials that reach a host during a session. Each socket waits here,
/// non-blocking, until its first message is complete; only then may a
/// check thread run the exchange, and only a few at once. A socket that
/// sends nothing never holds a check.
#[derive(Default)]
pub(crate) struct Dials {
    waiting: Vec<(std::net::TcpStream, Instant, crate::gate::Opener, std::net::IpAddr)>,
    /// The address of each check running off this thread.
    running: Vec<std::net::IpAddr>,
    // Refusals since `logged`, written once a second: a flood of dials must
    // not become a flood of log lines on the network thread.
    refused: [u32; 3],
    logged: Option<Instant>,
    results: Option<(std::sync::mpsc::Sender<Done>, std::sync::mpsc::Receiver<Done>)>,
    /// Pairings made while busy (pair::pair_busy), finished and not yet taken.
    /// A pairing check is running (pair::pair_busy).
    pairing: bool,
    paired: Vec<(Result<pair::BusyPaired>, std::net::IpAddr, crate::gate::Opener, String)>,
}
/// A check that ran off the session thread.
pub(crate) enum Done {
    Takeover(Option<pair::Takeover>, std::net::IpAddr),
    Paired(Result<pair::BusyPaired>, std::net::IpAddr, crate::gate::Opener, String),
}
impl Dials {
    const WAITING: usize = 16;
    const CHECKS: usize = 8;
    /// Checks from one address at once: one that knows a paired viewer's
    /// id can't hold every check and make a real takeover hear "busy".
    const PER_ADDRESS: usize = 2;
    const IDLE: Duration = Duration::from_secs(3);
    /// New connections taken per step; the rest wait in the backlog, so a
    /// flood costs each step a bounded amount of work.
    const ACCEPTS: usize = 8;
    const REASONS: [&str; 3] =
        ["busy, automatic reconnect", "busy, checks full", "unpaired or failed check"];
    #[cfg(test)]
    pub(crate) fn refusals(&self) -> u32 {
        self.refused.iter().sum()
    }
    fn refused(&mut self, reason: usize) {
        self.refused[reason] += 1;
        let now = Instant::now();
        if self.logged.is_some_and(|t| now - t < Duration::from_secs(1)) {
            return;
        }
        // Metadata only: never the address or id.
        let counts: Vec<String> = (0..3)
            .filter(|&i| self.refused[i] > 0)
            .map(|i| format!("{} {}", Self::REASONS[i], self.refused[i]))
            .collect();
        laminar_laminar::diag::line(&format!("dials refused: {}", counts.join(", ")));
        (self.refused, self.logged) = ([0; 3], Some(now));
    }
    #[cfg(test)]
    pub fn checks(&self) -> usize {
        self.running.len()
    }
    /// Whether another check may start for `from`.
    fn room(&self, from: std::net::IpAddr) -> bool {
        self.running.len() < Self::CHECKS
            && self.running.iter().filter(|a| **a == from).count() < Self::PER_ADDRESS
    }
    /// A finished check that proved a paired viewer, if any.
    fn finished(&mut self) -> Option<pair::Takeover> {
        loop {
            let (_, rx) = self.results.as_ref()?;
            let Ok(done) = rx.try_recv() else { return None };
            let from = match &done {
                Done::Takeover(_, from) | Done::Paired(_, from, _, _) => *from,
            };
            if let Some(i) = self.running.iter().position(|a| *a == from) {
                self.running.swap_remove(i);
            }
            match done {
                Done::Takeover(Some(t), _) => return Some(t),
                Done::Takeover(None, _) => self.refused(2),
                Done::Paired(result, source, kind, code) => {
                    self.pairing = false;
                    self.paired.push((result, source, kind, code))
                }
            }
        }
    }
    /// Pairings that finished while busy, to count or store.
    fn take_paired(
        &mut self,
    ) -> Vec<(Result<pair::BusyPaired>, std::net::IpAddr, crate::gate::Opener, String)> {
        std::mem::take(&mut self.paired)
    }
    /// A knock ('?') is answered as when idle. Only
    /// while a code is open is a pairing ('P') taken during a session,
    /// within the gate's guess limits for that address and network.
    /// `full`: the host's viewer list is full, so no code opens.
    fn serve(
        &mut self,
        listener: &crate::listen::Listeners,
        silent: bool,
        vault: &[u8],
        gate: &mut crate::gate::Gate,
        full: impl Fn() -> bool,
        tell: impl Fn(std::net::TcpStream),
    ) {
        for _ in 0..Self::ACCEPTS {
            let Ok((s, from)) = listener.accept() else { break };
            let Ok(local) = s.local_addr() else { continue };
            if s.set_nonblocking(true).is_err() {
                refuse(s);
                continue;
            }
            // Every waiting dial is still short of a whole first message (a
            // complete one leaves below). When full, the oldest of the same
            // kind gives way, so idle sockets renewed faster than they
            // expire cannot lock a real viewer out (its first message
            // arrives with its connect), and the local network can't push
            // out Tailscale.
            let kind = crate::gate::Opener::of(from.ip(), local.ip());
            if self.waiting.len() >= Self::WAITING
                && let Some(i) = crate::listen::evict(
                    &self.waiting.iter().map(|(_, t, k, ip)| (*k, *ip, *t)).collect::<Vec<_>>(),
                    kind,
                    from.ip(),
                )
            {
                self.waiting.swap_remove(i);
            }
            self.waiting.push((s, Instant::now(), kind, from.ip()));
        }
        // A code typed here for a device that waits (ask.rs). Not while
        // another pairing check runs: it is taken when that one is done.
        if !self.pairing && !gate.trying_code()
            && let Some((ask, code)) = gate.typed(Instant::now())
        {
            let (tx, _) = self.results.get_or_insert_with(std::sync::mpsc::channel);
            let (done, vault) = (tx.clone(), vault.to_vec());
            self.running.push(ask.from);
            self.pairing = true;
            std::thread::spawn(move || {
                let until = Instant::now() + Duration::from_secs(30);
                let result = pair::pair_busy(ask.stream, &code, Some(&ask.asked), &vault, until);
                let _ = done.send(Done::Paired(result, ask.from, ask.kind, code));
            });
        }
        let mut i = 0;
        while i < self.waiting.len() {
            let mut first = [0; crate::ask::HEAD + crate::ask::NAME];
            let ready = match self.waiting[i].0.peek(&mut first) {
                Ok(0) => {
                    self.waiting.swap_remove(i);
                    continue;
                }
                Ok(n) => Some((first[0], n)),
                Err(e) if e.kind() == ErrorKind::WouldBlock => None,
                Err(_) => {
                    self.waiting.swap_remove(i);
                    continue;
                }
            };
            let now = Instant::now();
            let open = gate.expires.is_some_and(|t| now < t) && gate.code.len() == 8;
            let wanted = |tag: u8| {
                tag == b'T'
                    || (silent && matches!(tag, b'V' | b'A'))
                    || !gate.alone && (tag == b'P' && open || matches!(tag, b'?' | b'L' | b'R' | b'G'))
            };
            // The whole first message: P + SPAKE, the original viewer's bare
            // SPAKE, or V, T, L or G + viewer id + SPAKE.
            let whole = |tag: u8| match tag {
                b'P' => 34,
                b'A' => 33,
                b'R' => crate::ask::whole(&first[..ready.map_or(0, |r| r.1)]),
                _ => 42,
            };
            match ready {
                Some((tag, _)) if !wanted(tag) => {
                    self.refused(0);
                    refuse(self.waiting.swap_remove(i).0)
                }
                Some((b'R', n)) if n >= whole(b'R') => {
                    let (s, _, kind, from) = self.waiting.swap_remove(i);
                    gate.ask(s, from, kind, full(), now);
                }
                #[cfg(not(target_family = "wasm"))]
                Some((b'G', n)) if n >= whole(b'G') => {
                    let s = self.waiting.swap_remove(i).0;
                    gate.vouches.begin(s, vault);
                }
                Some((b'?', _)) => {
                    use std::io::{Read, Write};
                    let mut s = self.waiting.swap_remove(i).0;
                    let _ = s.read(&mut [0]);
                    let _ = s.set_nonblocking(false);
                    let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = s.write(if full() {
                        b"#"
                    } else if gate.code.is_empty() {
                        b"-"
                    } else {
                        b"+"
                    });
                }
                Some((tag, n)) if tag == b'P' && open && n >= whole(tag) => {
                    let (s, _, kind, peer) = self.waiting.swap_remove(i);
                    // One pairing check at a time, as when idle: the guess
                    // limits only know about finished ones.
                    if self.pairing || !self.room(peer) || !gate.allowed(peer, now) {
                        self.refused(1);
                        refuse(s);
                        continue;
                    }
                    let (Some(expires), code) = (gate.expires, gate.code.clone()) else { continue };
                    let (tx, _) = self.results.get_or_insert_with(std::sync::mpsc::channel);
                    let (done, vault) = (tx.clone(), vault.to_vec());
                    self.running.push(peer);
                    self.pairing = true;
                    std::thread::spawn(move || {
                        let _ = s.set_nonblocking(false);
                        let result = pair::pair_busy(s, &code, None, &vault, expires);
                        let _ = done.send(Done::Paired(result, peer, kind, code));
                    });
                }
                // Only what this computer can start in: no check for the session.
                Some((b'L', n)) if n >= whole(b'L') => tell(self.waiting.swap_remove(i).0),
                Some((tag, n)) if n >= whole(tag) => {
                    let (s, _, _, peer) = self.waiting.swap_remove(i);
                    if !self.room(peer) {
                        self.refused(1);
                        refuse(s);
                        continue;
                    }
                    let (tx, _) = self.results.get_or_insert_with(std::sync::mpsc::channel);
                    let (done, vault) = (tx.clone(), vault.to_vec());
                    self.running.push(peer);
                    std::thread::spawn(move || {
                        let _ = s.set_nonblocking(false);
                        let _ = done.send(Done::Takeover(pair::Takeover::verify(s, &vault), peer));
                    });
                }
                _ if self.waiting[i].1.elapsed() >= Self::IDLE => {
                    self.waiting.swap_remove(i);
                }
                _ => i += 1,
            }
        }
    }
}

#[cfg(test)]
mod check_tests {
    // One address holds at most two takeover checks of the eight, so a
    // sniffed viewer id from a few addresses can't make a real takeover
    // hear "busy".
    #[test]
    fn one_address_cannot_hold_every_check() {
        let ip = |n: u8| std::net::IpAddr::from([10, 0, 0, n]);
        let (a, b, c) = (ip(1), ip(2), ip(3));
        let mut d = super::Dials::default();
        d.running.push(a);
        assert!(d.room(a));
        d.running.push(a);
        assert!(!d.room(a));
        assert!(d.room(b));
        d.running.extend([b, b, c, c]);
        assert!(d.room(ip(4)));
        d.running.extend([ip(4); 2]);
        assert!(!d.room(ip(5)), "eight in all");
    }
}

/// A viewer's TCP dial: a second one goes out after DIAL_AGAIN while the
/// first is still open (a lost SYN waits 1 s on a Mac, 3 s on Windows,
/// and a host just back from a session may miss the first), and the first
/// to connect wins; the others close before sending a byte, so the host's
/// limits and takeover rules see one dial. A refusal, or the last open dial
/// failing, tries again after 120 ms. Errors other than refused or timed out end it at once.
pub(crate) const DIAL_AGAIN: Duration = Duration::from_secs(1);
pub(crate) fn dial<S: Send + 'static>(
    budget: Duration,
    attempt: impl Fn() -> std::io::Result<S> + Send + Sync + 'static,
) -> std::io::Result<S> {
    let attempt = std::sync::Arc::new(attempt);
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    let (mut open, mut next) = (0usize, start);
    let mut last = None;
    loop {
        if Instant::now() >= next && start.elapsed() < budget && open < 4 {
            let (attempt, tx) = (attempt.clone(), tx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(attempt());
            });
            open += 1;
            next = Instant::now() + DIAL_AGAIN;
        }
        if open == 0 && start.elapsed() >= budget {
            return Err(last.unwrap_or_else(|| ErrorKind::TimedOut.into()));
        }
        let wait = next.saturating_duration_since(Instant::now()).max(Duration::from_millis(5));
        match rx.recv_timeout(wait) {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => {
                open -= 1;
                if !matches!(
                    e.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) {
                    return Err(e);
                }
                // Nothing left open: dial again soon, as before.
                if e.kind() == ErrorKind::ConnectionRefused || open == 0 {
                    next = next.min(Instant::now() + Duration::from_millis(120));
                }
                last = Some(e);
                if start.elapsed() >= budget && open == 0 {
                    return Err(last.take().unwrap());
                }
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod dial_tests {
    use super::*;
    /// How long the first dial to an address takes, for tests of a slow link.
    pub(crate) static SLOW: std::sync::Mutex<Vec<(std::net::SocketAddr, Duration)>> =
        std::sync::Mutex::new(Vec::new());
    pub(crate) fn slow(to: std::net::SocketAddr) -> Duration {
        SLOW.lock().unwrap().iter().find(|s| s.0 == to).map_or(Duration::ZERO, |s| s.1)
    }
    // A first dial the host never answers: the second, a second later,
    // connects, well under 2 s.
    #[test]
    fn a_missed_first_dial_is_overtaken_by_a_second() {
        let n = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = n.clone();
        let start = Instant::now();
        let won = dial(Duration::from_secs(5), move || {
            let i = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if i == 0 {
                std::thread::sleep(Duration::from_secs(2));
                Err(ErrorKind::TimedOut.into())
            } else {
                Ok(i)
            }
        })
        .unwrap();
        let took = start.elapsed();
        assert_eq!(won, 1);
        assert!(took >= DIAL_AGAIN && took < Duration::from_millis(1500), "{took:?}");
    }
    // A host that refuses until it is listening again: tries every 120 ms,
    // and connects within 200 ms of listening.
    #[test]
    fn a_refusing_host_is_reached_soon_after_it_listens() {
        let start = Instant::now();
        let ready = start + Duration::from_millis(700);
        let at = dial(Duration::from_secs(5), move || {
            if Instant::now() < ready { Err(ErrorKind::ConnectionRefused.into()) } else { Ok(Instant::now()) }
        })
        .unwrap();
        assert!(at.duration_since(ready) < Duration::from_millis(200), "{:?}", at.duration_since(ready));
    }
    // With the real listener: a host whose first accept is lost to a
    // stalled connect still gets a connected socket from the second dial.
    #[test]
    fn a_real_listener_takes_the_second_dial() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let tries = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = tries.clone();
        let start = Instant::now();
        let s = dial(Duration::from_secs(5), move || {
            if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                // A SYN lost on the way: never connects.
                std::thread::sleep(Duration::from_secs(3));
                return Err(ErrorKind::TimedOut.into());
            }
            TcpStream::connect_timeout(&address, Duration::from_secs(2))
        })
        .unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(s.peer_addr().unwrap(), address);
        assert_eq!(tries.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
    // Every dial failing ends within the budget plus one dial.
    #[test]
    fn dials_end_with_the_budget() {
        let start = Instant::now();
        let r: std::io::Result<()> = dial(Duration::from_millis(500), || {
            std::thread::sleep(Duration::from_millis(300));
            Err(ErrorKind::TimedOut.into())
        });
        assert!(r.is_err());
        assert!(start.elapsed() < Duration::from_millis(1000), "{:?}", start.elapsed());
    }
}

/// A DTLS handshake record, 1.2 or 1.3 (see `Timing::setup_packet`). 1.3
/// shows only two bits of the epoch, so after a key update a data record can
/// look like a handshake one: that costs a few copies, nothing more.
fn handshake(first: u8) -> bool {
    matches!(first, 20 | 22) || (first & 0xE0 == 0x20 && first & 3 == 2)
}
/// A DTLS application data record, 1.2 or 1.3.
fn application(first: u8) -> bool {
    first == 23 || (first & 0xE0 == 0x20 && first & 3 == 3)
}
