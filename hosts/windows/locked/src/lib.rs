//! What the three programs share: where things are, and the pipe's ends.
//!
//! - `laminar-keeper`: the service. It starts the other two and itself once more,
//!   as the hand on Winlogon and, on request, the arm on Default.
//! - `laminar-door`: accepts on the keeper’s socket with limited rights. It links nothing of Windows'
//!   graphics or input.
//! - `laminar-allow`: an administrator manages remote sign-in and prompt approvals.
use std::net::IpAddr;

/// Where the door listens. The viewer learns it at pairing. Laminar itself has
/// 8789 and 8790, and 49790 on PCs from before: that was this one's number until it
/// met such a PC. Programs get theirs from Windows from 49152 on, so it isn't there.
pub const PORT: u16 = 8795;
/// Counts up with every change to these programs or to core/locked that PCs should
/// get: an app brings its own only where an older one is.
pub const VERSION: u32 = 6;
/// How the door ends when another program has its port.
pub const TAKEN: u32 = 3;
pub const SERVICE: &str = "LaminarKeeper";
pub type Done<T = ()> = Result<T, Box<dyn std::error::Error>>;
/// Used only to remove the previous service's files.
#[cfg(any(windows, target_os = "macos", test))]
pub const OLD_LIST: &str = "allowed.json";

pub fn remove_file(path: &std::path::Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(any(windows, test))]
pub fn grants(folder: &std::path::Path) -> Done<laminar_locked::allow::Grants> {
    use laminar_locked::allow::{Grants, PROMPTS};
    Grants::read(&std::fs::read(folder.join(PROMPTS))?).map_err(|_| "Can't read prompt approvals".into())
}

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

pub mod door;
pub mod parts;
pub mod pipes;
#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_list_never_grants_access() -> Done {
        use laminar_locked::{
            allow::{Grants, PROMPTS, login::{Change, Pairing}},
            hand::{Do, Hand, PairedDevice},
            line::{Dial, Key},
            person::Offer,
        };
        let folder = std::env::current_dir()?.join(format!("test-old-{}", std::process::id()));
        std::fs::create_dir(&folder)?;
        let (pc, viewer) = (Key::new(), Key::new());
        let (_, first) = Dial::new(&viewer, &pc.public).unwrap();
        let mut list = Grants::default();
        list.update(Change::On("A"), |_| Some(vec![Pairing {
            key: viewer.public, name: "Phone".into(), person: Offer::Bare,
        }])).unwrap();
        let old = folder.join(OLD_LIST);
        // Even a valid prompt snapshot at the old path is never trusted.
        std::fs::write(&old, list.write())?;
        let mut hand = Hand::new(pc);
        assert!(grants(&folder).is_err());
        std::fs::write(folder.join(PROMPTS), Grants::default().write())?;
        let current = grants(&folder)?;
        assert!(current.prompts().is_empty());
        hand.windows(&current, Some("A"), vec![]);
        hand.opened(1, 0);
        assert_eq!(hand.came(1, &first, 0), [Do::Close { conn: 1, blame: true }]);
        let rsa = include_bytes!("../../../../core/locked/tests/rsa.der");
        let legacy = format!(
            r#"{{"next":1,"devices":[{{"id":0,"name":"Phone","key":{:?},"person":{{"kind":"Rsa","public":{rsa:?}}},"owner":"A"}}]}}"#,
            viewer.public,
        );
        let mixed = String::from_utf8(list.write())?.replacen('{', r#"{"devices":[],"#, 1);
        assert!(Grants::read(mixed.as_bytes()).is_err());
        std::fs::write(folder.join(PROMPTS), list.write())?;
        for bytes in [mixed.as_bytes(), &[0xff], legacy.as_bytes()] {
            std::fs::write(&old, bytes)?;
            assert!(Grants::read(bytes).is_err());
            assert_eq!(grants(&folder)?, list);
        }
        // Even with the old list still there, an approval cannot put the removed key back.
        hand.windows(&grants(&folder)?, Some("A"), vec![]);
        hand.opened(2, 0);
        assert_eq!(hand.came(2, &first, 0), [Do::Close { conn: 2, blame: true }]);
        hand.windows(&list, Some("A"), vec![PairedDevice { key: viewer.public }]);
        hand.opened(3, 0);
        assert!(matches!(&hand.came(3, &first, 0)[..], [Do::Send(3, _)]));
        std::fs::remove_dir_all(folder)?;
        Ok(())
    }

    #[test]
    fn only_from_near() {
        let near = |ip: &str| super::near(ip.parse().unwrap());
        assert!(["192.168.1.5", "10.0.0.1", "172.31.0.1", "100.64.0.1", "100.127.9.9", "127.0.0.1", "169.254.1.1"].map(near).iter().all(|x| *x));
        assert!(["8.8.8.8", "100.63.0.1", "100.128.0.1", "172.32.0.1", "2001:db8::1"].map(near).iter().all(|x| !*x));
    }
}

#[cfg(windows)]
pub mod paired;
pub mod desk;
