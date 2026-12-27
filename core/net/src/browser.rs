//! The browser owns ICE, DTLS, SRTP and SCTP. This queue replaces str0m
//! behind the same calls, so the session code above it stays shared.
use anyhow::{Result, ensure};
use std::{net::SocketAddr, time::Instant};

pub type Route = (SocketAddr, SocketAddr);
/// The page keeps its certificate as a non-extractable key. Never filled in.
#[derive(Clone)]
pub struct DtlsCert {
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
}
#[derive(Default)]
pub struct Batch {
    pub media_sequence: u64,
    pub udp: Vec<(Route, Vec<u8>)>,
    pub copies: Vec<(Route, Vec<u8>)>,
    pub probes: Vec<(Route, Vec<u8>)>,
    pub packets: Vec<Vec<u8>>,
    pub control: Vec<Vec<u8>>,
    pub audio: Vec<(u32, Vec<u8>)>,
}
#[derive(Default)]
pub struct Peer {
    open: bool,
    highest: u64,
    /// Bytes the page reports as waiting in the reliable channel.
    pub buffered: usize,
    inbound: Batch,
    /// (reliable, message)
    pub outbound: Vec<(bool, Vec<u8>)>,
}
impl Peer {
    /// The page saw the connection and both channels open.
    pub fn open(&mut self) {
        self.open = true;
    }
    /// One message from the page. Pictures carry their packet's 16-bit RTP
    /// number, from which this keeps the extended high water mark.
    pub fn arrived(&mut self, reliable: bool, sequence: u16, data: Vec<u8>) {
        if reliable {
            return self.inbound.control.push(data);
        }
        let ahead = sequence.wrapping_sub(self.highest as u16) as i16;
        self.highest = self.highest.saturating_add_signed(ahead.max(0).into());
        self.inbound.media_sequence = self.highest;
        self.inbound.packets.push(data);
    }
    pub fn media_ready(&self) -> bool {
        self.open
    }
    pub fn ready(&self) -> bool {
        self.open
    }
    pub fn nominated(&self) -> Option<Route> {
        None
    }
    pub fn receive_on(&mut self, _: Instant, _: SocketAddr, _: SocketAddr, _: &[u8]) -> Result<()> {
        Ok(())
    }
    pub fn control_idle(&mut self) -> bool {
        self.buffered == 0
    }
    pub fn control(&mut self, data: &[u8]) -> Result<()> {
        ensure!(self.open, "control closed");
        ensure!(self.buffered < 1 << 20, crate::ControlFull);
        self.outbound.push((true, data.to_vec()));
        Ok(())
    }
    pub fn send(&mut self, _: Instant, data: &[u8], _: u32, _: bool) -> Result<()> {
        ensure!(data.len() <= 1200);
        self.outbound.push((false, data.to_vec()));
        Ok(())
    }
    /// Voice leaves through the page's own audio track.
    pub fn send_audio(&mut self, _: Instant, _: u32, _: &[u8], _: bool) -> Result<()> {
        Ok(())
    }
    pub fn control_backlog(&mut self) -> usize {
        self.buffered
    }
    pub fn send_now(&mut self, _: Instant) {}
    pub fn poll(&mut self, _: Instant) -> Result<Batch> {
        Ok(std::mem::take(&mut self.inbound))
    }
}
