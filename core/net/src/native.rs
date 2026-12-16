//! One clock per endpoint. The caller owns the UDP sockets. No timers or threads inside.
use anyhow::{Context, Result, ensure};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    time::{Duration, Instant},
};
pub use str0m::config::DtlsCert;
use str0m::config::DtlsVersion;

/// Which DTLS a session speaks (docs/post-quantum.md), from both sealed
/// hellos. The host, which answers, is made with it; the viewer, the DTLS
/// client, learns it from the host's sealed response and gives it to
/// `accept`, before its first DTLS packet. In 1.3 the only key exchange is
/// X25519MLKEM768.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keys {
    /// DTLS 1.2, classical ECDHE: a viewer or host from before.
    Classical,
    /// DTLS 1.3 with the post-quantum hybrid only.
    Hybrid,
}
impl Keys {
    fn version(self) -> DtlsVersion {
        match self {
            Keys::Classical => DtlsVersion::Dtls12,
            Keys::Hybrid => DtlsVersion::Dtls13,
        }
    }
}
use str0m::{
    Candidate, Event, Input, Output, Rtc, RtcConfig,
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    channel::ChannelId,
    format::Codec,
    media::{Direction, Frequency, MediaKind, Mid, Pt},
    net::{Protocol, Receive},
    rtp::RtpWrite,
};

pub fn identity() -> Result<DtlsCert> {
    str0m::crypto::from_feature_flags()
        .dtls_provider
        .generate_certificate()
        .context("identity")
}

pub type Route = (SocketAddr, SocketAddr); // local base and remote destination
#[derive(Default)]
pub struct Batch {
    /// Extended high water mark on the single canvas/video SSRC (starts at 1).
    pub media_sequence: u64,
    pub udp: Vec<(Route, Vec<u8>)>,
    /// The handshake again, for the other pairs that work.
    pub copies: Vec<(Route, Vec<u8>)>,
    /// Packets that also go over the pair ICE prefers, once.
    pub probes: Vec<(Route, Vec<u8>)>,
    pub packets: Vec<Vec<u8>>,
    pub control: Vec<Vec<u8>>,
    pub audio: Vec<(u32, Vec<u8>)>,
}
pub struct Peer {
    rtc: Rtc,
    // The pair in use, and the one ICE nominated.
    nominated: Option<Route>,
    ice: Option<Route>,
    rejected: u64,
    local: SocketAddr,
    mid: Option<Mid>,
    audio_mid: Option<Mid>,
    audio_seq: u64,
    // A browser accepts no private video formats. Its offer has a second
    // audio line instead, whose packets the page reads before any decoder,
    // and it answers on an unreliable channel. Opus has the page's number.
    browser: bool,
    opus: Pt,
    side: Option<ChannelId>,
    pending: Option<SdpPendingOffer>,
    control: Option<ChannelId>,
    seq: u64,
    pub due: Instant,
    // A tailnet base is advertised after any LAN host candidates, so the
    // plain LAN pair ranks first whenever both connect. str0m ranks host
    // candidates of one IP family by the order they are added.
    deferred: Option<(SocketAddr, Option<SocketAddr>)>,
    paths: Paths,
    // The keys both ends agreed in their sealed hellos: a handshake that
    // finishes with others ends the session before any data.
    need: Option<Keys>,
}
/// The pairs that answered a check, and what else arrived on them. A pair can
/// pass checks and lose the rest, or go silent right after the first one
/// (macOS holds back the LAN while its permission prompt is open), and ICE
/// would stay on it: so the handshake goes over every open pair, and the
/// session moves to one that delivers.
#[derive(Default)]
struct Paths {
    checks: VecDeque<([u8; 12], Route, Instant)>,
    // Pair, how many packets other than checks came, when the last did, and how
    // long the answer to the check took.
    // Anyone can forge a packet, so once keys exist only what they opened counts.
    open: Vec<(Route, u32, Option<Instant>, Duration)>,
    // The first and last bytes and the pair of packets not known to be genuine
    // yet, and those of the latest genuine ones: a copy that came second by
    // another pair is as good a sign that the pair delivers.
    unproven: VecDeque<(Mark, Route)>,
    genuine: VecDeque<(Mark, Route)>,
    // The pair media first came on. Only the handshake is copied, so the
    // other side has chosen this one.
    media: Option<Route>,
    // Taken instead of the pair ICE nominated, until that one is seen to
    // deliver both ways (see `way_back`).
    detour: Option<Route>,
    // When the detour began and its last copy went out, how many of the other
    // side's packets came over ICE's pair since, how often the session went
    // back, and when it last did.
    since: Option<Instant>,
    asked: Option<Instant>,
    answers: u32,
    returns: u32,
    back: Option<Instant>,
    // The other side was heard on this pair, not the one in use: it gets a
    // copy there.
    reply: Option<Route>,
    // Given up during the handshake. ICE gets it back once media flows: it may
    // only have opened late.
    late: Option<SocketAddr>,
    // Records that came on a pair before it answered a check: DTLS 1.3 can
    // finish on copies over a pair ICE hasn't confirmed yet.
    early: Vec<(Route, u32)>,
    ready: Option<Instant>,
    // The latest handshake packets, for a pair that opens after them.
    sent: VecDeque<Vec<u8>>,
    // Pairs that just opened.
    fresh: Vec<(Instant, Route)>,
    // This side offered, so it nominates; when it chose the present pair.
    offered: bool,
    chosen: Option<Instant>,
}
/// The other side sends elsewhere if the pair in use is silent for this long
/// while another one delivers.
const FOLLOW: Duration = Duration::from_millis(500);
/// The side that nominates gives a pair up if no handshake came over it for
/// this long, and for two round trips, while another pair answers checks.
const GIVE_UP: Duration = Duration::from_millis(750);
/// A pair that opened late gets the handshake so far after this long.
const CATCH_UP: Duration = Duration::from_millis(120);
/// How long, at least, the first packets still go over every open pair.
const SETTLE: Duration = Duration::from_secs(1);
/// A side that just went back to ICE's pair stays this long though the other
/// still sends on the old one: it follows with its first silence there.
const GRACE: Duration = Duration::from_secs(2);
type Mark = [u8; 28];
fn mark(data: &[u8]) -> Mark {
    let mut m = [0; 28];
    m[..12].copy_from_slice(&data[..12]);
    let end = &data[data.len().saturating_sub(16).max(12)..];
    m[12..12 + end.len()].copy_from_slice(end);
    m
}
impl Paths {
    fn check(&mut self, now: Instant, data: &[u8], route: Route) {
        if data.starts_with(&[0, 1]) && data.len() >= 20 {
            if self.checks.len() == 64 {
                self.checks.pop_front();
            }
            self.checks
                .push_back((data[8..20].try_into().unwrap(), route, now));
        }
    }
    fn answer(&mut self, now: Instant, data: &[u8], route: Route) -> bool {
        if !data.starts_with(&[1, 1]) || data.len() < 20 || self.is_open(route) {
            return false;
        }
        let check = self
            .checks
            .iter()
            .rfind(|(id, to, _)| *id == data[8..20] && *to == route);
        if let Some((_, _, sent)) = check {
            let rtt = now.saturating_duration_since(*sent);
            self.open.push((route, 0, None, rtt));
        }
        check.is_some()
    }
    /// The pair a decrypted packet came on.
    fn proven(&mut self, p: &str0m::rtp::RtpHeader) -> Option<Route> {
        let i = self.unproven.iter().position(|(b, _)| {
            b[2..4] == p.sequence_number.to_be_bytes()
                && b[4..8] == p.timestamp.to_be_bytes()
                && b[8..12] == p.ssrc.to_be_bytes()
        })?;
        let known = self.unproven.drain(..=i).next_back()?;
        if self.open.len() > 1 {
            if self.genuine.len() == 256 {
                self.genuine.pop_front();
            }
            self.genuine.push_back(known);
        }
        Some(known.1)
    }
    fn went(&mut self, now: Instant, detour: Option<Route>) {
        if self.detour != detour {
            (self.since, self.asked, self.answers) = (Some(now), None, 0);
        }
        self.detour = detour;
    }
    /// The pair ICE wants may start to deliver after the session took another
    /// (it opened late on one side, or was silent for a while). The side that
    /// offered sends a copy of a packet over it now and then, the other answers
    /// what it hears there with a copy of its own, and so the first knows that
    /// both ways work and goes back; the other follows. Both pairs carry the
    /// session until then, so nothing stops. Returns where the packet also goes.
    fn way_back(&mut self, now: Instant, ice: Option<Route>) -> Option<Route> {
        if !self.offered {
            return self.reply.take();
        }
        let to = ice.filter(|to| self.detour.is_some_and(|d| d != *to) && self.is_open(*to))?;
        let young = self.since.is_some_and(|t| now.saturating_duration_since(t) < SETTLE);
        let every = Duration::from_millis(if young { 20 } else { 500 });
        if self.asked.is_some_and(|t| now.saturating_duration_since(t) < every) {
            return None;
        }
        self.asked = Some(now);
        Some(to)
    }
    /// A message doesn't say which packet brought it. It is known if all that
    /// may have came on one pair.
    fn messenger(&self) -> Option<Route> {
        let mut routes = self
            .unproven
            .iter()
            .filter(|(b, _)| b[0] < 64)
            .map(|(_, route)| *route);
        let first = routes.next()?;
        routes.all(|route| route == first).then_some(first)
    }
    fn heard(&self, route: Option<Route>) -> u32 {
        self.open
            .iter()
            .find(|p| Some(p.0) == route)
            .map_or(0, |p| p.1)
    }
    fn is_open(&self, route: Route) -> bool {
        self.open.iter().any(|p| p.0 == route)
    }
}

fn tailnet(ip: std::net::IpAddr) -> bool {
    matches!(ip, std::net::IpAddr::V4(a) if a.octets()[0] == 100 && (64..128).contains(&a.octets()[1]))
}
const OPUS: u8 = 111;
/// PCMU, which carries a page's pictures.
const PAGE: u8 = 0;
const OPS: u8 = 98;
const VIDEO: u8 = 99;
// The SDP parser requires known video codec slots. No codec packetizer is
// invoked in RTP mode. Advertise the actual private formats on the wire.
fn advertise(s: String) -> String {
    s.replace("VP8/90000", "LM-CANVAS/90000")
        .replace("VP9/90000", "LM-VIDEO/90000")
}
fn parse(s: &str) -> String {
    s.replace("LM-CANVAS/90000", "VP8/90000")
        .replace("LM-VIDEO/90000", "VP9/90000")
}
impl Peer {
    pub fn new(
        now: Instant,
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        cert: DtlsCert,
    ) -> Result<Self> {
        Self::configured(now, local, mapped, cert, RtcConfig::new(), false)
    }
    /// Keep negotiation records below the queue of narrow uplinks.
    pub fn live(
        now: Instant,
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        cert: DtlsCert,
        keys: Keys,
    ) -> Result<Self> {
        Self::configured(
            now,
            local,
            mapped,
            cert,
            RtcConfig::new()
                .set_mtu(576..=1500)
                .set_snap_enabled(true)
                .set_dtls_version(keys.version()),
            false,
        )
    }
    /// The key exchange the finished handshake used, once there is one. In
    /// 1.3 only the hybrid is ever offered, so 1.3 means post-quantum.
    pub fn keys(&mut self) -> Option<Keys> {
        use str0m::crypto::dtls::ProtocolVersion;
        match self.rtc.direct_api().dtls_protocol_version()? {
            ProtocolVersion::DTLS1_3 => Some(Keys::Hybrid),
            _ => Some(Keys::Classical),
        }
    }
    /// Answer a page. A whole engine packet has to fit one SCTP chunk and
    /// one tunnel datagram.
    pub fn browser(
        now: Instant,
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        cert: DtlsCert,
    ) -> Result<Self> {
        let config = RtcConfig::new().set_mtu(1252..=1500).set_snap_enabled(true);
        Self::configured(now, local, mapped, cert, config, true)
    }
    pub fn is_browser(&self) -> bool {
        self.browser
    }
    fn configured(
        now: Instant,
        local: SocketAddr,
        mapped: Option<SocketAddr>,
        cert: DtlsCert,
        config: RtcConfig,
        browser: bool,
    ) -> Result<Self> {
        let mut config = config
            .set_rtp_mode(true)
            .enable_bwe(None)
            .set_dtls_cert(cert)
            .clear_codecs()
            .enable_opus(true, false)
            .enable_pcmu(browser, false)
            .set_extension_map(str0m::rtp::ExtensionMap::empty());
        for (pt, codec) in [(OPS, Codec::Vp8), (VIDEO, Codec::Vp9)] {
            config.codec_config().add_config(
                pt.into(),
                None,
                codec,
                Frequency::NINETY_KHZ,
                None,
                Default::default(),
            );
        }
        let rtc = config.build(now);
        let mut peer = Self {
            rtc,
            nominated: None,
            ice: None,
            rejected: 0,
            local,
            mid: None,
            audio_mid: None,
            audio_seq: 1,
            browser,
            opus: OPUS.into(),
            side: None,
            pending: None,
            control: None,
            seq: 1,
            due: now,
            deferred: Some((local, mapped)),
            paths: Paths::default(),
            need: None,
        };
        if !tailnet(local.ip()) {
            peer.advertise_base()?;
        }
        Ok(peer)
    }
    fn advertise_base(&mut self) -> Result<()> {
        if let Some((local, mapped)) = self.deferred.take() {
            self.rtc
                .add_local_candidate(Candidate::host(local, "udp")?)
                .context("host candidate")?;
            if let Some(addr) = mapped.filter(|a| *a != local) {
                self.rtc
                    .add_local_candidate(Candidate::server_reflexive(addr, local, "udp")?);
            }
        }
        Ok(())
    }
    pub fn add_host(&mut self, address: SocketAddr) -> Result<()> {
        self.rtc
            .add_local_candidate(Candidate::host(address, "udp")?)
            .context("host candidate")?;
        Ok(())
    }
    pub fn nominated(&self) -> Option<Route> {
        self.nominated
    }
    pub fn offer(&mut self) -> Result<String> {
        self.paths.offered = true;
        self.advertise_base()?;
        let mut api = self.rtc.sdp_api();
        self.mid = Some(api.add_media(MediaKind::Video, Direction::SendRecv, None, None, None));
        self.audio_mid =
            Some(api.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None));
        api.add_channel("control".into());
        let (offer, pending) = api.apply().context("offer")?;
        self.pending = Some(pending);
        Ok(advertise(offer.to_sdp_string()))
    }
    pub fn answer(&mut self, s: &str) -> Result<String> {
        self.advertise_base()?;
        if self.browser {
            // The page lists its preferred format first: Opus for sound,
            // then the one whose packets carry the picture.
            let mut formats = s
                .lines()
                .filter_map(|line| {
                    line.strip_prefix("m=audio ")?
                        .split(' ')
                        .nth(2)?
                        .parse()
                        .ok()
                })
                .map(|pt: u8| Pt::from(pt));
            self.opus = formats.next().context("no audio line")?;
            // The pacer and the packet log know pictures by this number.
            ensure!(
                *self.opus != PAGE && formats.next() == Some(PAGE.into()),
                "no picture line"
            );
        }
        Ok(advertise(
            self.rtc
                .sdp_api()
                .accept_offer(SdpOffer::from_sdp_string(&parse(s))?)?
                .to_sdp_string(),
        ))
    }
    /// Take the host's answer and start the handshake with these keys. DTLS
    /// begins inside this call, so the first hello already carries them, and
    /// a handshake that finishes with other keys ends the session.
    pub fn accept(&mut self, s: &str, keys: Keys) -> Result<()> {
        let (pending, answer) =
            (self.pending.take().context("no offer")?, SdpAnswer::from_sdp_string(&parse(s))?);
        self.need = Some(keys);
        str0m_rust_crypto::choose(keys.version(), || self.rtc.sdp_api().accept_answer(pending, answer))?;
        Ok(())
    }
    /// Install the pin from the authenticated signalling transcript before
    /// accepting any UDP. The observed certificate only exists after DTLS.
    pub fn pin(&mut self, sdp: &str) -> Result<String> {
        let mut attrs = sdp
            .lines()
            .filter_map(|line| line.strip_prefix("a=fingerprint:"));
        let text = attrs.next().context("missing fingerprint")?;
        ensure!(attrs.all(|other| other == text), "conflicting fingerprints");
        let pin = text
            .parse::<str0m::config::Fingerprint>()
            .map_err(|_| anyhow::anyhow!("invalid fingerprint"))?;
        ensure!(pin.hash_func.eq_ignore_ascii_case("sha-256") && pin.bytes.len() == 32);
        self.rtc.direct_api().set_remote_fingerprint(pin);
        Ok(text.to_owned())
    }
    /// ICE, verified DTLS and SRTP keys are sufficient for protected RTP.
    pub fn media_ready(&self) -> bool {
        self.rtc.is_connected()
    }
    pub fn ready(&self) -> bool {
        self.rtc.is_connected() && self.control.is_some()
    }
    pub fn receive(&mut self, now: Instant, from: SocketAddr, data: &[u8]) -> Result<()> {
        self.receive_on(now, self.local, from, data)
    }
    pub fn receive_on(
        &mut self,
        now: Instant,
        local: SocketAddr,
        from: SocketAddr,
        data: &[u8],
    ) -> Result<()> {
        // Allow ICE itself to validate alternate pairs. Media and DTLS
        // remain confined to pairs that answered a check.
        let route = (local, from);
        if matches!(data.first(), Some(0 | 1)) {
            if self.paths.answer(now, data, route) {
                self.paths.fresh.push((now, route));
            }
        } else if self.media_ready() && self.nominated != Some(route) && !self.paths.is_open(route) {
            return Ok(());
        } else if self.media_ready() {
            if data.len() >= 12 {
                let m = mark(data);
                // The same packet by another pair, already decrypted.
                if self.nominated != Some(route) && self.paths.genuine.iter().any(|(b, _)| *b == m) {
                    self.arrived(now, route, false);
                    return Ok(());
                }
                if self.paths.unproven.len() == 64 {
                    self.paths.unproven.pop_front();
                }
                self.paths.unproven.push_back((m, route));
            }
        } else if matches!(data.first(), Some(20..=63)) {
            self.arrived(now, route, false);
        }
        if let Ok(r) = Receive::new(Protocol::Udp, from, local, data)
            && let Err(e) = self.rtc.handle_input(Input::Receive(now, r))
        {
            self.rejected = self.rejected.saturating_add(1);
            if self.rejected.is_power_of_two() {
                eprintln!("Ignored UDP receive error #{}: {e}", self.rejected);
            }
        }
        Ok(())
    }
    /// Follow the other side to the pair it uses.
    fn arrived(&mut self, now: Instant, route: Route, media: bool) {
        if let Some(p) = self.paths.open.iter_mut().find(|p| p.0 == route) {
            p.1 += 1;
            p.2 = Some(now);
        } else if let Some(e) = self.paths.early.iter_mut().find(|e| e.0 == route) {
            e.1 += 1;
        } else if self.paths.early.len() < 8 {
            self.paths.early.push((route, 1));
        }
        if self.media_ready() && self.paths.is_open(route) && self.nominated != Some(route) {
            if !self.paths.offered {
                self.paths.reply = Some(route);
            } else if self.ice == Some(route) && self.paths.detour.is_some() {
                self.paths.answers += 1;
                // More of them after each return: a pair that comes and goes
                // isn't worth the change.
                if self.paths.answers >= 2 << self.paths.returns.min(8) {
                    self.paths.went(now, None);
                    self.paths.returns += 1;
                    self.paths.back = Some(now);
                    self.nominated = Some(route);
                    return;
                }
            }
        }
        let first = media && self.paths.media.is_none();
        if first {
            self.paths.media = Some(route);
        }
        let Some(used) = self
            .nominated
            .filter(|used| *used != route && self.media_ready())
        else {
            return;
        };
        let heard = self
            .paths
            .open
            .iter()
            .find(|p| p.0 == used)
            .and_then(|p| p.2);
        let since = heard.max(self.paths.ready).max(self.paths.back.map(|t| t + (GRACE - FOLLOW))).unwrap_or(now);
        if self.paths.is_open(route) && (first || now.saturating_duration_since(since) >= FOLLOW) {
            self.paths.went(now, Some(route).filter(|r| self.ice != Some(*r)));
            self.nominated = Some(route);
        }
    }
    pub fn rejected(&self) -> u64 {
        self.rejected
    }
    /// Optional control traffic yields to queued reliable writes.
    pub fn control_idle(&mut self) -> bool {
        self.control
            .and_then(|id| self.rtc.channel(id))
            .is_some_and(|mut c| c.buffered_amount() == 0)
    }
    /// Reliable bytes not yet confirmed by the peer.
    pub fn control_backlog(&mut self) -> usize {
        self.control.and_then(|id| self.rtc.channel(id)).map_or(0, |mut c| c.buffered_amount())
    }
    pub fn control(&mut self, data: &[u8]) -> Result<()> {
        let id = self.control.context("control closed")?;
        ensure!(
            self.rtc.channel(id).context("channel")?.write(true, data)?,
            "control congested"
        );
        Ok(())
    }
    /// Separate negotiated SSRC and sequence space. Never retransmit late audio.
    pub fn send_audio(
        &mut self,
        now: Instant,
        timestamp: u32,
        data: &[u8],
        start: bool,
    ) -> Result<()> {
        ensure!(self.ready() && (1..=1200).contains(&data.len()));
        let mut api = self.rtc.direct_api();
        let stream = api
            .stream_tx_by_mid(self.audio_mid.context("audio mid")?, None)
            .context("audio stream")?;
        stream.write_rtp(
            RtpWrite::new(self.opus, self.audio_seq.into(), timestamp, now, data)
                .nackable(false)
                .marker(start),
        );
        self.audio_seq += 1;
        Ok(())
    }
    pub fn send(&mut self, now: Instant, data: &[u8], timestamp: u32, video: bool) -> Result<()> {
        ensure!(data.len() <= 1200);
        let mut direct = self.rtc.direct_api();
        let stream = direct
            .stream_tx_by_mid(self.mid.context("mid")?, None)
            .context("stream")?;
        let pt = match (self.browser, video) {
            (true, _) => PAGE,
            (_, true) => VIDEO,
            _ => OPS,
        };
        stream.write_rtp(
            RtpWrite::new(pt.into(), self.seq.into(), timestamp, now, data)
                .nackable(false)
                .marker(data.get(12).is_some_and(|x| x & 1 != 0)),
        );
        self.seq += 1;
        Ok(())
    }
    /// Emit what was written by the next poll, not at the next timer: for a
    /// last packet before the session ends.
    pub fn send_now(&mut self, now: Instant) {
        self.due = self.due.min(now);
    }
    pub fn poll(&mut self, now: Instant) -> Result<Batch> {
        let mut out = Batch::default();
        self.give_up(now);
        if self.media_ready()
            && let Some(local) = self.paths.late.take()
        {
            self.rtc.add_local_candidate(Candidate::host(local, "udp")?);
        }
        // Not when the pair in use delivers by then: packets that come out of
        // turn cost the handshake time.
        let due = |t: Instant| now.saturating_duration_since(t) >= CATCH_UP;
        while let Some((_, route)) = self.paths.fresh.pop_if(|p| due(p.0)) {
            // In DTLS 1.3 the client's Finished is the last flight: this end
            // counts as connected before the other has it.
            if self.paths.heard(self.nominated) == 0 && !self.settled(now) {
                out.copies
                    .extend(self.paths.sent.iter().map(|b| (route, b.clone())));
            }
        }
        if now >= self.due {
            self.rtc.handle_input(Input::Timeout(now))?;
        }
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(due) => {
                    self.due = due;
                    break;
                }
                Output::Transmit(tx) => {
                    // ICE checks can target other candidates. Only DTLS/SRTP
                    // output uses the ICE agent's nominated send address.
                    let mut route = (tx.source, tx.destination);
                    let first = tx.contents.first().copied().unwrap_or(0);
                    if matches!(first, 20..=63 | 128..=191) {
                        if self.ice != Some(route) {
                            self.ice = Some(route);
                            // A session that runs keeps its pair until the
                            // new one is seen to deliver.
                            let runs = self.nominated.filter(|used| {
                                *used != route
                                    && self.media_ready()
                                    && self.paths.open.iter().any(|p| {
                                        p.0 == *used
                                            && p.2.is_some_and(|t| now.saturating_duration_since(t) < FOLLOW)
                                    })
                            });
                            self.paths.went(now, runs);
                            self.paths.chosen = Some(now);
                        }
                        route = self.paths.detour.unwrap_or(route);
                        self.nominated = Some(route);
                        if first >= 128
                            && self.media_ready()
                            && let Some(to) = self.paths.way_back(now, self.ice).filter(|to| *to != route)
                        {
                            out.probes.push((to, tx.contents.to_vec()));
                        }
                    } else {
                        self.paths.check(now, &tx.contents, route);
                    }
                    if matches!(first, 20..=63) && !self.settled(now) {
                        if self.paths.sent.len() == 16 {
                            self.paths.sent.pop_front();
                        }
                        self.paths.sent.push_back(tx.contents.to_vec());
                        out.copies.extend(
                            self.paths
                                .open
                                .iter()
                                .filter(|p| p.0 != route && Some(p.0) != self.ice)
                                .map(|p| (p.0, tx.contents.to_vec())),
                        );
                    }
                    out.udp.push((route, tx.contents.to_vec()))
                }
                Output::Event(ev) => match ev {
                    Event::Connected => {
                        if let Some(need) = self.need {
                            let used = self.keys();
                            ensure!(used == Some(need), "handshake used {used:?}, both ends agreed {need:?}");
                        }
                    }
                    Event::MediaAdded(m)
                        if m.kind == MediaKind::Audio
                            && (!self.browser || self.audio_mid.is_none()) =>
                    {
                        self.audio_mid = Some(m.mid)
                    }
                    Event::MediaAdded(m) => self.mid = Some(m.mid),
                    Event::ChannelOpen(id, label) if label == "control" => self.control = Some(id),
                    Event::ChannelOpen(id, label) if self.browser && label == "media" => {
                        self.side = Some(id)
                    }
                    Event::ChannelData(d) if Some(d.id) == self.control => {
                        if let Some(route) = self.paths.messenger() {
                            self.arrived(now, route, false);
                        }
                        out.control.push(d.data)
                    }
                    Event::ChannelData(d) if Some(d.id) == self.side => {
                        if let Some(route) = self.paths.messenger() {
                            self.arrived(now, route, false);
                        }
                        // A channel message can be far larger than a packet.
                        if d.data.len() <= 1200 {
                            out.packets.push(d.data)
                        }
                    }
                    Event::RtpPacket(p) => {
                        if let Some(route) = self.paths.proven(&p.header) {
                            self.arrived(now, route, true);
                        }
                        if p.header.payload_type == self.opus {
                            out.audio.push((p.header.timestamp, p.payload.to_vec()))
                        } else {
                            out.media_sequence = out.media_sequence.max(*p.seq_no);
                            out.packets.push(p.payload.to_vec());
                        }
                    }
                    _ => {}
                },
            }
        }
        // Both copies came before either was decrypted.
        let second = self.paths.unproven.iter().find_map(|(m, route)| {
            (self.nominated != Some(*route) && self.paths.genuine.iter().any(|(b, _)| b == m)).then_some(*route)
        });
        self.paths.unproven.clear();
        if let Some(route) = second {
            self.arrived(now, route, false);
        }
        ensure!(self.rtc.is_alive(), "transport closed");
        // The handshake came over another pair only: ICE chose one that
        // doesn't deliver. In DTLS 1.3 this end can be connected before the
        // other pair has answered a check, so look again until one has.
        if self.media_ready() && self.paths.ready.is_none() {
            self.paths.ready = Some(now);
        }
        if self.media_ready()
            && self.paths.detour.is_none()
            && self.paths.heard(self.nominated) == 0
            && self.paths.ready.is_some_and(|t| now.saturating_duration_since(t) < SETTLE)
        {
            let early = |r: Route| self.paths.early.iter().find(|e| e.0 == r).map_or(0, |e| e.1);
            let best = self
                .paths
                .open
                .iter()
                .map(|p| (p.0, p.1 + early(p.0)))
                .max_by_key(|p| p.1)
                .filter(|p| p.1 > 0);
            if let Some((to, _)) = best {
                self.paths.went(now, Some(to).filter(|r| self.ice != Some(*r)));
                self.nominated = Some(to);
            }
        }
        Ok(out)
    }
    /// Only the side that offered nominates, so the other has no pair to send
    /// on until this one lets go of a pair that went silent.
    fn give_up(&mut self, now: Instant) {
        let Some(ice) = self
            .ice
            .filter(|_| self.paths.offered && !self.settled(now))
        else {
            return;
        };
        let rtt = self.paths.open.iter().find(|p| p.0 == ice).map_or(Duration::ZERO, |p| p.3);
        if self.paths.heard(Some(ice)) == 0
            && self
                .paths
                .chosen
                .is_some_and(|t| now.saturating_duration_since(t) >= GIVE_UP.max(2 * rtt))
            && self.paths.open.iter().any(|p| p.0.0 != ice.0)
            && let Ok(local) = Candidate::host(ice.0, "udp")
        {
            self.paths.chosen = None;
            self.paths.open.retain(|p| p.0.0 != ice.0);
            self.rtc.direct_api().invalidate_candidate(&local);
            self.paths.late = Some(ice.0);
        }
    }
    /// The handshake is over on both sides, as far as this one can tell, and
    /// the pair in use still delivers.
    fn settled(&self, now: Instant) -> bool {
        let used = self
            .paths
            .open
            .iter()
            .find(|p| Some(p.0) == self.nominated)
            .and_then(|p| p.2);
        self.ready()
            && self.paths.ready.is_some_and(|t| {
                now.saturating_duration_since(t) >= SETTLE
                    && used.is_none_or(|last| last > t + FOLLOW)
            })
    }
}

/// Establish before the workload clock starts, including DTLS and SCTP.
pub fn connected() -> Result<([Peer; 2], Instant)> {
    let mut now = Instant::now();
    let addrs = ["10.0.0.1:4000".parse()?, "10.0.0.2:4000".parse()?];
    let mut peers = [
        Peer::new(now, addrs[0], None, identity()?)?,
        Peer::new(now, addrs[1], None, identity()?)?,
    ];
    let offer = peers[0].offer()?;
    let answer = peers[1].answer(&offer)?;
    peers[0].accept(&answer, Keys::Classical)?;
    for _ in 0..3000 {
        for i in 0..2 {
            for (_, data) in peers[i].poll(now)?.udp {
                peers[1 - i].receive(now, addrs[i], &data)?;
            }
        }
        now += Duration::from_millis(1);
        if peers.iter().all(Peer::ready) {
            return Ok((peers, now));
        }
    }
    anyhow::bail!("connection timeout")
}
impl Peer {
    pub fn address(&self) -> SocketAddr {
        self.local
    }
}

#[test]
fn duplex() -> Result<()> {
    let ([mut a, mut b], mut now) = connected()?;
    for video in [true, false] {
        a.send(now, &[7; 1200], 123, video)?;
        let mut received = vec![];
        for _ in 0..100 {
            for (_, data) in a.poll(now)?.udp {
                b.receive(now, a.local, &data)?;
            }
            let batch = b.poll(now)?;
            received.extend(batch.packets);
            for (_, data) in batch.udp {
                a.receive(now, b.local, &data)?;
            }
            now += Duration::from_millis(1);
        }
        assert_eq!(received, vec![vec![7; 1200]]);
        std::mem::swap(&mut a, &mut b);
    }
    Ok(())
}

/// The offer shape a page makes: two audio lines and no video line.
#[test]
fn browser_gets_pictures_on_an_audio_line_and_answers_on_a_channel() -> Result<()> {
    use str0m::channel::{ChannelConfig, Reliability};
    let mut now = Instant::now();
    let addrs: [SocketAddr; 2] = ["10.0.0.1:4000".parse()?, "10.0.0.2:4000".parse()?];
    let mut host = Peer::browser(now, addrs[0], None, identity()?)?;
    let mut page = RtcConfig::new()
        .set_rtp_mode(true)
        .clear_codecs()
        .enable_opus(true, false)
        .enable_pcmu(true, false)
        .build(now);
    page.add_local_candidate(Candidate::host(addrs[1], "udp")?);
    let mut api = page.sdp_api();
    for _ in 0..2 {
        api.add_media(MediaKind::Audio, Direction::RecvOnly, None, None, None);
    }
    api.add_channel("control".into());
    let media = api.add_channel_with_config(ChannelConfig {
        label: "media".into(),
        ordered: false,
        reliability: Reliability::MaxRetransmits { retransmits: 0 },
        ..Default::default()
    });
    let (offer, pending) = api.apply().context("offer")?;
    // The page prefers PCMU on the second line.
    let offer = offer.to_sdp_string();
    let second = offer.rfind("m=audio").unwrap();
    let end = second + offer[second..].find("\r\n").unwrap();
    let text = format!(
        "{}m=audio 9 UDP/TLS/RTP/SAVPF 0 111{}",
        &offer[..second],
        &offer[end..]
    );
    // Neither line may take the other's number.
    for (line, other) in [("SAVPF 0 111", "SAVPF 111 0"), ("SAVPF 111", "SAVPF 0 111")] {
        assert!(text.contains(line));
        let mut host = Peer::browser(now, addrs[0], None, identity()?)?;
        assert!(host.answer(&text.replace(line, other)).is_err());
    }
    let answer = host.answer(&text)?;
    page.sdp_api()
        .accept_answer(pending, SdpAnswer::from_sdp_string(&answer)?)?;
    let (mut packets, mut feedback, mut open, mut sent) = (vec![], vec![], false, false);
    for _ in 0..3000 {
        let batch = host.poll(now)?;
        for (_, data) in &batch.udp {
            let r = Receive::new(Protocol::Udp, addrs[0], addrs[1], data)?;
            page.handle_input(Input::Receive(now, r))?;
        }
        feedback.extend(batch.packets);
        if !feedback.is_empty() && !packets.is_empty() {
            assert_eq!(feedback, [b"feedback".to_vec()]);
            assert_eq!(packets, [(0, vec![7; 1140])]);
            return Ok(());
        }
        page.handle_input(Input::Timeout(now))?;
        loop {
            match page.poll_output()? {
                Output::Timeout(_) => break,
                Output::Transmit(t) => host.receive(now, addrs[1], &t.contents)?,
                Output::Event(Event::RtpPacket(p)) => {
                    packets.push((*p.header.payload_type, p.payload.to_vec()))
                }
                Output::Event(Event::ChannelOpen(id, _)) => open |= id == media,
                _ => {}
            }
        }
        if host.ready() && open && !sent {
            sent = true;
            host.send(now, &[7; 1140], 123, true)?;
            let mut media = page.channel(media).context("media")?;
            media.write(true, &[1; 1201])?;
            media.write(true, b"feedback")?;
        }
        now += Duration::from_millis(1);
    }
    anyhow::bail!("no exchange")
}

#[test]
fn candidate_and_pin_validation() -> Result<()> {
    let mut a = Peer::new(
        Instant::now(),
        "10.1.2.3:5100".parse()?,
        Some("192.0.2.3:4100".parse()?),
        identity()?,
    )?;
    let offer = a.offer()?;
    assert!(offer.contains("typ srflx") && offer.contains("typ host"));
    assert!(offer.contains("LM-CANVAS") && offer.contains("LM-VIDEO"));
    assert!(a.pin("v=0").is_err());
    assert!(a.pin(&(offer + "a=fingerprint:sha-256 00\r\n")).is_err());
    Ok(())
}

#[test]
fn audio_is_a_separate_duplex_stream() -> Result<()> {
    let ([mut a, mut b], mut now) = connected()?;
    for _ in 0..2 {
        a.send_audio(now, 960, &[5; 60], true)?;
        a.send(now, &[7; 10], 0, true)?;
        let mut streams = std::collections::HashMap::new();
        let mut audio = vec![];
        let mut video = vec![];
        for _ in 0..50 {
            let mut inbound = std::collections::VecDeque::from(a.poll(now)?.udp);
            loop {
                if let Some((_, data)) = inbound.pop_front() {
                    if data.len() >= 12 && data[0] >> 6 == 2 {
                        streams.insert(data[1] & 127, data[8..12].to_vec());
                    }
                    b.receive(now, a.local, &data)?;
                }
                let batch = b.poll(now)?;
                audio.extend(batch.audio);
                video.extend(batch.packets);
                for (_, data) in batch.udp {
                    a.receive(now, b.local, &data)?;
                }
                if inbound.is_empty() {
                    break;
                }
            }
            now += Duration::from_millis(1);
        }
        assert_ne!(streams[&OPUS], streams[&VIDEO]);
        assert_eq!(audio, vec![(960, vec![5; 60])]);
        assert_eq!(video, vec![vec![7; 10]]);
        std::mem::swap(&mut a, &mut b);
    }
    Ok(())
}

#[test]
fn garbage_dtls_cannot_end_session() -> Result<()> {
    let ([mut a, mut b], mut now) = connected()?;
    assert_eq!(a.nominated, Some((a.local, b.local)));
    let other = "10.0.0.3:4000".parse()?;
    for source in [other, b.local] {
        for typ in 20..=63 {
            for size in [1, 12, 13, 18, 512] {
                let mut garbage = vec![0; size];
                garbage[0] = typ;
                if size >= 13 {
                    garbage[1..3].copy_from_slice(&[254, 253]);
                    garbage[12] = 5;
                }
                a.receive(now, source, &garbage)?;
                a.poll(now)?;
                now += Duration::from_micros(50);
            }
        }
        if source == other {
            assert_eq!(a.rejected(), 0);
        }
    }
    b.control(b"still alive")?;
    for _ in 0..200 {
        for (_, p) in b.poll(now)?.udp {
            a.receive(now, other, &p)?;
            assert!(a.poll(now)?.control.is_empty());
            a.receive(now, b.local, &p)?;
            if a.poll(now)?.control == [b"still alive".to_vec()] {
                return Ok(());
            }
        }
        now += Duration::from_millis(1);
    }
    anyhow::bail!("lost control channel")
}

#[test]
fn tunnel_packet_sizes() -> Result<()> {
    let mut now = Instant::now();
    let addrs = ["10.0.0.1:4000".parse()?, "10.0.0.2:4000".parse()?];
    let mut peers = [
        Peer::live(now, addrs[0], None, identity()?, Keys::Hybrid)?,
        Peer::live(now, addrs[1], None, identity()?, Keys::Hybrid)?,
    ];
    let offer = peers[0].offer()?;
    let answer = peers[1].answer(&offer)?;
    peers[0].accept(&answer, Keys::Hybrid)?;
    for phase in 0..4 {
        match phase {
            1 => peers[0].send(now, &[7; 1200], 123, true)?,
            2 => peers[0].send(now, &[7; 1200], 124, false)?,
            3 => peers[0].control(&[1; 8000])?,
            _ => (),
        }
        let mut largest = 0;
        for _ in 0..500 {
            for i in 0..2 {
                for (_, data) in peers[i].poll(now)?.udp {
                    largest = largest.max(data.len());
                    peers[1 - i].receive(now, addrs[i], &data)?;
                }
            }
            now += Duration::from_millis(1);
        }
        eprintln!("phase {phase} max UDP payload {largest}");
        assert!(largest > 0 && largest + 48 <= 1280);
    }
    Ok(())
}

/// A viewer that offers and a host that answers, with the keys each speaks,
/// through to a finished handshake: the viewer's chosen at `accept`. None if
/// it never finishes. Also the host's DTLS packets.
#[cfg(test)]
fn handshake(viewer: Keys, host: Keys) -> Result<Option<([Peer; 2], Vec<Vec<u8>>)>> {
    handshake_with(Start::Chosen(viewer), host)
}
/// How the viewer starts its handshake in a test.
#[cfg(test)]
enum Start {
    Chosen(Keys),
    // Without `accept`'s choice, as str0m alone would: the version the
    // viewer was made with, or this one through `choose`.
    Unchosen,
    Through(DtlsVersion),
}
#[cfg(test)]
fn handshake_with(viewer: Start, host: Keys) -> Result<Option<([Peer; 2], Vec<Vec<u8>>)>> {
    let mut now = Instant::now();
    let addrs = ["10.0.0.1:4000".parse()?, "10.0.0.2:4000".parse()?];
    let mut peers = [
        Peer::live(now, addrs[0], None, identity()?, Keys::Classical)?,
        Peer::live(now, addrs[1], None, identity()?, host)?,
    ];
    let offer = peers[0].offer()?;
    let answer = peers[1].answer(&offer)?;
    let (pending, sdp) = (peers[0].pending.take(), SdpAnswer::from_sdp_string(&parse(&answer))?);
    match viewer {
        Start::Chosen(keys) => {
            peers[0].pending = pending;
            peers[0].accept(&answer, keys)?;
        }
        Start::Unchosen => {
            peers[0].rtc.sdp_api().accept_answer(pending.context("no offer")?, sdp)?;
        }
        Start::Through(version) => {
            let (pending, api) = (pending.context("no offer")?, peers[0].rtc.sdp_api());
            str0m_rust_crypto::choose(version, || api.accept_answer(pending, sdp))?;
        }
    }
    let mut from_host = vec![];
    for _ in 0..5000 {
        for i in 0..2 {
            let Ok(batch) = peers[i].poll(now) else { return Ok(None) };
            for (_, data) in batch.udp {
                if i == 1 && matches!(data.first(), Some(20..=63)) {
                    from_host.push(data.clone());
                }
                if peers[1 - i].receive(now, addrs[i], &data).is_err() {
                    return Ok(None);
                }
            }
        }
        now += Duration::from_millis(1);
        if peers.iter().all(Peer::ready) {
            return Ok(Some((peers, from_host)));
        }
    }
    Ok(None)
}

/// What a connection really used, read from the finished DTLS on both ends.
#[test]
fn post_quantum_keys_are_the_ones_used() -> Result<()> {
    use Keys::*;
    for keys in [Hybrid, Classical] {
        let (mut peers, _) = handshake(keys, keys)?.context("no handshake")?;
        for p in &mut peers {
            assert_eq!(p.keys(), Some(keys));
        }
    }
    // When the viewer's choice and the host's keys differ there is no
    // connection at all, never one with the older keys.
    assert!(handshake(Classical, Hybrid)?.is_none());
    assert!(handshake(Hybrid, Classical)?.is_none());
    Ok(())
}

/// The viewer chooses before its first packet, so the first hello to a host
/// it has never met already carries the hybrid share: no HelloRetryRequest.
#[test]
fn the_first_hello_already_carries_the_post_quantum_keys() -> Result<()> {
    // RFC 8446 4.1.3: a HelloRetryRequest is a ServerHello with this random.
    const RETRY: [u8; 8] = [0xCF, 0x21, 0xAD, 0x74, 0xE5, 0x9A, 0x61, 0x11];
    let retried = |sent: &[Vec<u8>]| sent.iter().any(|d| d.windows(8).any(|w| w == RETRY));
    let (_, sent) = handshake(Keys::Hybrid, Keys::Hybrid)?.context("no handshake")?;
    assert!(!retried(&sent), "the host asked again");
    // dimpl's auto mode offers a classical share first, and the host asks
    // again: what choosing at `accept` avoids.
    let (_, sent) = handshake_with(Start::Through(DtlsVersion::Auto), Keys::Hybrid)?.context("no handshake")?;
    assert!(retried(&sent));
    Ok(())
}

/// A choice holds for the one call it was made for: the next peer on the
/// same thread that starts without one is untouched by it.
#[test]
fn a_choice_is_only_for_its_own_call() -> Result<()> {
    let (mut peers, _) = handshake(Keys::Hybrid, Keys::Hybrid)?.context("no handshake")?;
    assert_eq!(peers[0].keys(), Some(Keys::Hybrid));
    // A failed call clears it too.
    let _ = std::panic::catch_unwind(|| {
        str0m_rust_crypto::choose(DtlsVersion::Dtls13, || panic!("accept failed"))
    });
    // Unchosen, the viewer is still the 1.2 peer it was made as.
    let (mut peers, _) = handshake_with(Start::Unchosen, Keys::Classical)?.context("no handshake")?;
    assert_eq!(peers[0].keys(), Some(Keys::Classical));
    Ok(())
}

/// vendor/ holds dimpl 0.10 (as 0.9.100) and str0m's wrapper offering only
/// the hybrid in 1.3. When str0m moves past 0.26 this fails: check whether it
/// brings dimpl 0.10 itself, and drop the copies if it does.
#[test]
fn vendored_dtls_still_needed() {
    let lock = include_str!("../../../Cargo.lock");
    assert!(lock.contains("name = \"str0m\"\nversion = \"0.26.0\""), "str0m moved: see vendor/");
    assert!(lock.contains("name = \"dimpl\"\nversion = \"0.9.100\""), "vendored dimpl not in use");
}

/// Time to a finished handshake on a lossy link with 80 ms round trips, for
/// the classical and hybrid keys: `cargo test --release -p laminar-net
/// connect_times -- --ignored --nocapture`.
#[test]
#[ignore]
fn connect_times() -> Result<()> {
    use Keys::*;
    for loss in [0u64, 3, 5] {
        for keys in [Classical, Hybrid] {
            let mut times = vec![];
            let mut sizes = (0usize, 0usize);
            for seed in 1..=200u64 {
                let start = Instant::now();
                let mut now = start;
                let addrs = ["10.0.0.1:4000".parse()?, "10.0.0.2:4000".parse()?];
                let mut peers = [
                    Peer::live(now, addrs[0], None, identity()?, keys)?,
                    Peer::live(now, addrs[1], None, identity()?, keys)?,
                ];
                let offer = peers[0].offer()?;
                let answer = peers[1].answer(&offer)?;
                peers[0].accept(&answer, keys)?;
                let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
                let mut wire: Vec<(Instant, usize, Vec<u8>)> = vec![];
                let mut done = None;
                for _ in 0..20_000 {
                    for i in 0..2 {
                        for (_, data) in peers[i].poll(now)?.udp {
                            if done.is_none() {
                                sizes.0 += data.len();
                                sizes.1 += 1;
                            }
                            rng ^= rng << 13;
                            rng ^= rng >> 7;
                            rng ^= rng << 17;
                            if rng % 100 >= loss {
                                wire.push((now + Duration::from_millis(40), 1 - i, data));
                            }
                        }
                    }
                    let (due, later): (Vec<_>, Vec<_>) = wire.drain(..).partition(|w| w.0 <= now);
                    wire = later;
                    for (_, to, data) in due {
                        let _ = peers[to].receive(now, addrs[1 - to], &data);
                    }
                    now += Duration::from_millis(1);
                    if peers.iter().all(Peer::ready) {
                        done = Some(now - start);
                        break;
                    }
                }
                times.push(done.map_or(20_000, |d| d.as_millis() as u64));
            }
            times.sort();
            let pick = |q: usize| times[(times.len() - 1) * q / 100];
            println!(
                "loss {loss}% {keys:?}: median {} ms, p90 {} ms, p99 {} ms, worst {} ms; {} B in {} packets per handshake",
                pick(50), pick(90), pick(99), times[times.len() - 1], sizes.0 / 200, sizes.1 / 200
            );
        }
    }
    Ok(())
}
