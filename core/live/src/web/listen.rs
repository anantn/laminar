//! A page listens on nothing.
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    time::Instant,
};

pub type Allow = extern "C" fn(index: u32) -> i32;
#[derive(Default)]
pub struct Listeners {
    pub lan: bool,
    pub tailnet: bool,
    pub kept: Option<Ipv4Addr>,
    pub allow: Option<Allow>,
    pub pending: Vec<(TcpStream, Instant, crate::gate::Opener, IpAddr)>,
}
impl Listeners {
    pub fn is_some(&self) -> bool {
        false
    }
    pub fn clear(&mut self) {}
    pub fn bind(&mut self, _: SocketAddr) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub fn refresh(&mut self, _: Instant) {}
    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        Err(io::ErrorKind::WouldBlock.into())
    }
}
pub fn evict<T>(_: &[(crate::gate::Opener, IpAddr, T)], _: crate::gate::Opener, _: IpAddr) -> Option<usize> {
    None
}
pub fn lan_addresses(_: Option<Allow>) -> Vec<Ipv4Addr> {
    vec![]
}
