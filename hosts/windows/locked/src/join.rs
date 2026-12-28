//! The administrator's exchange with one device. Only the window and the
//! way of keeping the new entry belong to a particular system.
use crate::{
    JOIN, PORT, listen, near,
    typed::{DECLINED, typed},
};
use laminar_locked::{
    allow::{Joined, List, Pc, RECORD, Request},
    line::{Key, frame, unframe},
};
use std::{
    io::{Read, Write},
    net::{IpAddr, TcpStream},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

pub type Done<T = ()> = Result<T, Box<dyn std::error::Error>>;
const WRONG: &str = "the code was wrong";

/// What the window shows. An empty button isn't there.
#[derive(Default)]
pub struct Page {
    pub head: String,
    pub note: String,
    pub digits: bool,
    pub from: String,
    pub no: &'static str,
    pub yes: &'static str,
}
/// One limit for the whole record, however slowly it comes.
fn take(stream: &mut TcpStream, got: &mut Vec<u8>, most: u64) -> Done<Vec<u8>> {
    let until = Instant::now() + Duration::from_secs(most);
    let mut buf = [0; 4096];
    loop {
        if let Some(record) = unframe(got, RECORD).map_err(|_| "Laminar couldn’t read the device’s request")? {
            return Ok(record);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("the device took too long to respond".into());
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut buf)? {
            0 => return Err("the device disconnected before setup finished".into()),
            n => got.extend(&buf[..n]),
        }
    }
}
/// What happens while a device is let in.
pub enum Now<'a> {
    Waits,
    Again(&'a str),
    Asks(&'a str, IpAddr),
    Agrees,
    In(&'a str),
}
fn way(from: IpAddr, here: &'static str) -> &'static str {
    match from {
        IpAddr::V4(ip) if ip.is_loopback() => here,
        IpAddr::V4(ip) if ip.octets()[0] == 100 => "Tailscale",
        _ => "Local network",
    }
}
pub fn add(list: &mut List, joined: &Joined, owner: &str) -> Done {
    list.add(joined, owner).map_err(|_| "the list of allowed devices is full, so remove one first")?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn another_device(peer: IpAddr, mut ours: impl Iterator<Item = IpAddr>) -> bool {
    let peer = peer.to_canonical();
    !peer.is_loopback() && !ours.any(|ip| ip.to_canonical() == peer)
}

/// Waits for a device, asks for its code, and writes it down.
/// `save` writes the entry and returns this computer's name.
pub fn wait(key: &Key, words: &Receiver<String>, tell: impl Fn(Now), save: impl Fn(&Joined) -> Done<String>) -> Done {
    let listener = listen(JOIN).map_err(|e| match e.raw_os_error() {
        Some(10048 | 10013) => format!("Laminar may already be open in another setup window, or another app is using port {JOIN}"),
        _ => format!("Couldn’t open port {JOIN} ({e})"),
    })?;
    let mut wrong = 0;
    tell(Now::Waits);
    loop {
        let (mut stream, from) = listener.accept()?;
        // Addresses can change while the window is open.
        #[cfg(target_os = "macos")]
        if !if_addrs::get_if_addrs().is_ok_and(|all| another_device(from.ip(), all.iter().map(|i| i.ip()))) {
            continue;
        }
        if !near(from.ip()) {
            continue;
        }
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let error = match one(&mut stream, from.ip().to_canonical(), key, words, &tell, &save) {
            Ok((kind, Ok(()))) => {
                drop(listener);
                tell(Now::In(kind));
                return Ok(());
            }
            // Windows checks the list again when its window closes. On Mac
            // never leave it looking as if nobody was let in.
            Ok((kind, Err(_))) if cfg!(target_os = "macos") => {
                return Err(format!("{kind} is on the list of allowed devices, but Laminar couldn’t let it know. Set it up again.").into());
            }
            Ok((_, Err(e))) => e.into(),
            Err(e) => e,
        };
        // Each try is one guess at the code, for somebody who isn't who they say.
        wrong += error.to_string().contains(WRONG) as u32;
        if wrong == 5 {
            return Err("The wrong code was typed five times. Start over to try again.".into());
        }
        tell(Now::Again(&error.to_string()));
    }
}
fn one(
    stream: &mut TcpStream,
    from: IpAddr,
    key: &Key,
    words: &Receiver<String>,
    tell: &impl Fn(Now),
    save: &impl Fn(&Joined) -> Done<String>,
) -> Done<(&'static str, std::io::Result<()>)> {
    let mut got = vec![];
    let asked = Request::read(&take(stream, &mut got, 5)?).map_err(|_| "Laminar couldn’t read the device’s request")?;
    // Its own words may be the digits it wants typed, so none of them is shown.
    let kind = laminar_code::kind(&asked.name);
    let code = typed(stream, words, || tell(Now::Asks(kind, from)))?;
    let (answered, half) = asked.typed(code.trim()).map_err(|_| "Laminar couldn’t use that code")?;
    stream.write_all(&frame(&half))?;
    // Its person has to agree there first.
    tell(Now::Agrees);
    let joined = answered.keys(&take(stream, &mut got, 90)?).map_err(|_| WRONG)?;
    let pc = Pc { key: key.public, name: save(&joined)?, port: PORT };
    let reply = joined.done(&pc).map_err(|_| "Laminar couldn’t respond to the device")?;
    Ok((kind, stream.write_all(&frame(&reply))))
}

impl Now<'_> {
    // The Windows window and the exchange run in separate processes.
    pub fn line(self, here: &'static str) -> String {
        match self {
            Now::Waits => "waits".into(),
            Now::Again(why) if why == DECLINED => "waits".into(),
            Now::Again(why) if why == WRONG => "again\tThat code didn’t match".into(),
            Now::Again(_) => "again\tSomething went wrong".into(),
            Now::Asks(kind, from) => format!("asks\t{kind}\t{from} · {}", way(from, here)),
            Now::Agrees => "agrees".into(),
            Now::In(kind) => format!("in\t{kind}"),
        }
    }
}

impl Page {
    pub fn read(line: &str) -> (&str, &str, &str) {
        let (what, more) = line.split_once('\t').unwrap_or((line, ""));
        let (more, from) = more.split_once('\t').unwrap_or((more, ""));
        (what, more, from)
    }

    /// `mac`: only its login window. A PC's other locked screens can be used too.
    pub fn show(what: &str, more: &str, from: &str, pc: &str, mac: bool) -> Done<Page> {
        let to = if mac { "sign in to this Mac" } else { "use this PC when it’s locked" };
        let row = if mac { format!("Sign in to {pc} remotely") } else { format!("Use {pc} when it’s locked") };
        Ok(match what {
            "waits" | "again" => Page {
                head: if more.is_empty() { "Waiting for the other device" } else { more }.into(),
                note: format!("Open Laminar on it and set up “{row}”."),
                no: "Cancel",
                ..Page::default()
            },
            "asks" => Page {
                head: format!("{more} wants to {to}"),
                note: "Type the 4-digit code shown on its screen.".into(),
                digits: true,
                from: from.into(),
                no: "Decline",
                yes: "Allow",
            },
            "agrees" => Page { head: "Confirm on the other device".into(), no: "Cancel", ..Page::default() },
            "in" => Page { head: format!("{more} can now {to}"), yes: "Done", ..Page::default() },
            _ => return Err(more.into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laminar_locked::{
        allow::Asking,
        person::{Kind, Person},
    };
    use p256::{
        ecdsa::{Signature, SigningKey, signature::Signer},
        pkcs8::EncodePublicKey,
    };
    use std::{cell::RefCell, net::TcpListener, sync::mpsc, thread};

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_cannot_join_itself() {
        let ours = ["192.168.1.4", "::ffff:100.64.1.2", "fe80::1"].map(|ip| ip.parse().unwrap());
        let allowed = |ip: &str| another_device(ip.parse().unwrap(), ours.into_iter());
        for ip in ["127.0.0.2", "::1", "::ffff:127.0.0.1", "192.168.1.4", "::ffff:192.168.1.4", "100.64.1.2", "fe80::1"] {
            assert!(!allowed(ip), "{ip}");
        }
        assert!(allowed("192.168.1.5"));
        assert!(allowed("::ffff:100.64.1.3"));
    }

    #[test]
    fn the_window_never_shows_the_devices_own_words() {
        let from = "127.0.0.1".parse().unwrap();
        let line = Now::Asks("An iPhone", from).line("This PC");
        assert_eq!(line, "asks\tAn iPhone\t127.0.0.1 · This PC");
        let (what, more, source) = Page::read(&line);
        let page = Page::show(what, more, source, "Desk", false).unwrap();
        assert_eq!(page.head, "An iPhone wants to use this PC when it’s locked");
        assert_eq!((page.digits, page.no, page.yes), (true, "Decline", "Allow"));
        assert_eq!(Now::Again(DECLINED).line("This PC"), "waits");
        assert_eq!(Now::Again(WRONG).line("This PC"), "again\tThat code didn’t match");
    }

    #[test]
    fn the_last_record_needs_a_saved_entry() {
        for full in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut device = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (mut stream, from) = listener.accept().unwrap();
            let viewer = thread::spawn(move || {
                let mut got = vec![];
                let (asking, first) = Asking::new("0482", "iPhone 1234").unwrap();
                device.write_all(&frame(&first)).unwrap();
                let typed = asking.typed(&take(&mut device, &mut got, 5).unwrap()).unwrap();
                let chip = SigningKey::from_slice(&[1; 32]).unwrap();
                let signature: Signature = chip.sign(&typed.to_sign());
                let person =
                    Person { kind: Kind::P256, public: chip.verifying_key().to_public_key_der().unwrap().as_bytes().to_vec() };
                let (waiting, record) = typed.keys(&Key::new(), person, signature.to_der().as_bytes().into()).unwrap();
                device.write_all(&frame(&record)).unwrap();
                let reply = take(&mut device, &mut got, 5).ok()?;
                Some(waiting.done(&reply).unwrap())
            });
            let key = Key::new();
            let (say, words) = mpsc::channel();
            let list = RefCell::new(List::default());
            let answer = |now: Now| {
                if let Now::Asks(kind, _) = now {
                    assert_eq!(kind, "An iPhone");
                    say.send("0482".into()).unwrap();
                }
            };
            let result = one(&mut stream, from.ip(), &key, &words, &answer, &|joined| {
                if full {
                    return Err("full".into());
                }
                add(&mut list.borrow_mut(), joined, "501")?;
                Ok("Desk".into())
            });
            drop(stream);
            let pc = viewer.join().unwrap();
            if full {
                assert_eq!(result.unwrap_err().to_string(), "full");
                assert_eq!(pc, None);
            } else {
                assert!(result.unwrap().1.is_ok());
                assert_eq!(list.borrow().devices()[0].owner, "501");
                assert_eq!(pc, Some(Pc { key: key.public, name: "Desk".into(), port: PORT }));
            }
        }
    }
}
