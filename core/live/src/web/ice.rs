//! The page's connection picks its own path. Nothing here opens a socket.
use anyhow::Result;
use laminar_net::Route;
pub use std::net::UdpSocket;
use std::{
    io::{self, ErrorKind},
    net::SocketAddr,
};

pub const STRICT: &str = "can't reach: both networks are strict";
pub const UNREACHABLE: &str = "can't reach: no direct UDP path";
pub fn path(_: Route) -> &'static str {
    ""
}
pub fn interface(_: Route) -> String {
    "unknown".into()
}
#[derive(Default)]
pub struct Media {
    pub dropped: std::cell::Cell<u64>,
}
impl Media {
    pub fn select(&mut self, _: Route) {}
    pub fn receive_buffer(&self) {}
    pub fn start_reader(&mut self, _host: bool) -> io::Result<()> {
        Ok(())
    }
    pub fn sender(&self) -> io::Result<UdpSocket> {
        Err(ErrorKind::Unsupported.into())
    }
    pub fn send(&self, _: Route, _: &[u8]) -> Result<usize> {
        Ok(0)
    }
    pub fn receive(&mut self, _: &mut [u8]) -> io::Result<(u64, usize, SocketAddr, SocketAddr)> {
        Err(ErrorKind::WouldBlock.into())
    }
}
pub fn transient(_: &io::Error) -> bool {
    false
}
