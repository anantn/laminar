//! Timing-bound: its own test binary, so it never shares the machine with
//! the parallel unit tests (cargo runs test binaries one at a time).
use laminar_live::{clock, reader::Reader};
use std::{io, net::UdpSocket, thread, time::Duration};

#[test]
fn arrivals_are_stamped_while_the_session_is_busy() -> io::Result<()> {
    stamped(false)
}
/// A host's reader, beside an encode, leaves the socket non-blocking for the
/// pacer that sends on it.
#[test]
fn a_hosts_arrivals_are_stamped_while_it_encodes() -> io::Result<()> {
    stamped(true)
}
fn stamped(host: bool) -> io::Result<()> {
    let socket = UdpSocket::bind("127.0.0.1:0")?;
    let to = socket.local_addr()?;
    let pacer = socket.try_clone()?;
    let reader = Reader::start(socket, host)?;
    if host {
        let mut b = [0; 8];
        let e = pacer.recv_from(&mut b).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::WouldBlock, "the socket stays non-blocking");
    }
    let sender = UdpSocket::bind("127.0.0.1:0")?;
    let mut sent = vec![];
    for i in 0..10u8 {
        sent.push(clock());
        sender.send_to(&[i], to)?;
        thread::sleep(Duration::from_millis(5));
    }
    // A decode holds the session thread past the whole burst.
    thread::sleep(Duration::from_millis(60));
    #[cfg(unix)]
    assert!(reader.raised());
    let got: Vec<_> = std::iter::from_fn(|| reader.next()).collect();
    assert_eq!(got.iter().map(|d| d.bytes[0]).collect::<Vec<_>>(), (0..10).collect::<Vec<_>>());
    for (d, sent) in got.iter().zip(&sent) {
        assert!(d.at >= *sent && d.at - sent < 4_000_000, "{} late", d.at - sent);
    }
    #[cfg(unix)]
    assert!(!reader.raised());
    Ok(())
}
