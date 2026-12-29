//! What the three programs share: where things are, and the pipe's ends.
//!
//! - `laminar-keeper`: the service. It starts the other two and itself once more,
//!   as the hand, which is the only part that sees and touches the screen.
//! - `laminar-door`: accepts on the keeper’s socket with limited rights. It links nothing of Windows'
//!   graphics or input.
//! - `laminar-allow`: an administrator lets a device in, or sets all this up.
use std::net::IpAddr;

/// Where the door listens. The viewer learns it when it is let in. Laminar itself has
/// 8789 and 8790, and 49790 on PCs from before: that was this one's number until it
/// met such a PC. Programs get theirs from Windows from 49152 on, so it isn't there.
pub const PORT: u16 = 8795;
/// Counts up with every change to these programs or to core/locked that PCs should
/// get: an app brings its own only where an older one is.
pub const VERSION: u32 = 4;
/// How the door ends when another program has its port.
pub const TAKEN: u32 = 3;
/// Where `laminar-allow` listens, and only while a device is being let in.
pub use laminar_locked::allow::JOIN;
pub const SERVICE: &str = "LaminarKeeper";
/// The list of allowed devices and the PC's key, in the folder of the programs,
/// which only administrators can change.
pub const LIST: &str = "allowed.json";
pub const KEY: &str = "locked.key";

/// The local network and Tailscale. Nobody else gets as far as a handshake.
pub fn near(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip.to_canonical() else { return false };
    ip.is_private() || ip.is_link_local() || ip.is_loopback() || (ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64)
}
/// Takes a port on every address of this PC: v4 is what the local network and
/// Tailscale have. Nothing else may have it on any of them. Windows would let
/// another program answer on one address while we have the rest, without a word.
#[cfg(windows)]
pub use win::listen;
/// For the door's test elsewhere.
#[cfg(not(windows))]
pub fn listen(port: u16) -> std::io::Result<std::net::TcpListener> {
    std::net::TcpListener::bind((std::net::Ipv4Addr::UNSPECIFIED, port))
}

#[cfg(any(windows, test))]
pub mod join;
pub mod parts;
pub mod pipes;
#[cfg(any(windows, test))]
pub mod typed;
#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod tests {
    #[test]
    fn only_from_near() {
        let near = |ip: &str| super::near(ip.parse().unwrap());
        assert!(["192.168.1.5", "10.0.0.1", "172.31.0.1", "100.64.0.1", "100.127.9.9", "127.0.0.1", "169.254.1.1"].map(near).iter().all(|x| *x));
        assert!(["8.8.8.8", "100.63.0.1", "100.128.0.1", "172.32.0.1", "2001:db8::1"].map(near).iter().all(|x| !*x));
    }
}

#[cfg(windows)]
pub mod paired;
