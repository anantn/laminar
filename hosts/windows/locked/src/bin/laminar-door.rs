//! The door: takes connections and passes sealed records to the hand. It has no
//! key, so it can't read them. It ends as soon as the pipe to the hand does.
#![windows_subsystem = "windows"]
use laminar_keeper::near;
#[cfg(not(windows))]
use laminar_keeper::{PORT, TAKEN, listen};
use laminar_locked::{
    door::{Callers, Pass},
    hand::{CROWD, Conn, RECORD},
    line::{MOST, frame, unframe},
};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Write},
    net::{IpAddr, Shutdown, TcpStream},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

struct Door {
    start: Instant,
    hand: Mutex<File>,
    callers: Mutex<Callers>,
    open: Mutex<HashMap<Conn, (TcpStream, IpAddr)>>,
}
impl Door {
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn say(&self, pass: Pass) {
        if self.hand.lock().unwrap().write_all(&pass.write()).is_err() {
            std::process::exit(1);
        }
    }
    /// True once for each connection, whoever ends it first.
    fn close(&self, conn: Conn, blame: bool) -> bool {
        let Some((stream, from)) = self.open.lock().unwrap().remove(&conn) else { return false };
        let _ = stream.shutdown(Shutdown::Both);
        self.callers.lock().unwrap().left(from, blame, self.now());
        true
    }
    /// What this one sends, until it stops or sends something too long.
    fn listen(&self, conn: Conn, mut stream: TcpStream) {
        let (mut got, mut buf) = (Vec::new(), [0; 4096]);
        let blame = 'all: loop {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break false,
                Ok(n) => got.extend(&buf[..n]),
            }
            loop {
                match unframe(&mut got, RECORD) {
                    Ok(Some(record)) => self.say(Pass::Record(conn, record)),
                    Ok(None) => break,
                    Err(_) => break 'all true,
                }
            }
        };
        if self.close(conn, blame) {
            self.say(Pass::Closed(conn, blame));
        }
    }
}

/// Ten seconds for one record, however little the other side takes at a time.
fn send(stream: &mut TcpStream, mut what: &[u8]) -> std::io::Result<()> {
    let until = Instant::now() + Duration::from_secs(10);
    while !what.is_empty() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        stream.set_write_timeout(Some(left))?;
        match stream.write(what)? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => what = &what[n..],
        }
    }
    Ok(())
}

fn main() {
    let ends: Vec<File> = std::env::args().skip(1).take(2).filter_map(|a| pipe(&a)).collect();
    let Ok([mut from, to]) = <[File; 2]>::try_from(ends) else { std::process::exit(2) };
    #[cfg(windows)]
    let listener = {
        use std::os::windows::io::FromRawSocket;
        use windows::Win32::Networking::WinSock::{WSAStartup, WSADATA};
        let Some(socket) = std::env::args().nth(3).and_then(|v| v.parse().ok()) else { std::process::exit(2) };
        // Only the socket and two pipes came from the keeper.
        if unsafe { WSAStartup(0x202, &mut WSADATA::default()) } != 0 { std::process::exit(2); }
        unsafe { std::net::TcpListener::from_raw_socket(socket) }
    };
    #[cfg(not(windows))]
    let Ok(listener) = listen(PORT) else { std::process::exit(TAKEN as i32) };
    let door = Arc::new(Door {
        start: Instant::now(),
        hand: Mutex::new(to),
        callers: Mutex::default(),
        open: Mutex::default(),
    });
    let it = door.clone();
    std::thread::spawn(move || {
        let (mut got, mut buf) = (Vec::new(), vec![0; 1 << 16]);
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => std::process::exit(0),
                Ok(n) => got.extend(&buf[..n]),
            }
            loop {
                match Pass::read(&mut got, MOST) {
                    Ok(Some(Pass::Record(conn, record))) => {
                        let stream = it.open.lock().unwrap().get(&conn).and_then(|(s, _)| s.try_clone().ok());
                        // This thread never writes to the hand, or both could wait for each
                        // other. The one that listens to this connection says that it ended.
                        if let Some(mut s) = stream
                            && send(&mut s, &frame(&record)).is_err()
                        {
                            let _ = s.shutdown(Shutdown::Both);
                        }
                    }
                    Ok(Some(Pass::Closed(conn, blame))) => drop(it.close(conn, blame)),
                    Ok(None) => break,
                    Ok(Some(Pass::Opened(_))) | Err(_) => std::process::exit(4),
                }
            }
        }
    });
    let mut conn = 0;
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let Ok(from) = stream.peer_addr().map(|a| a.ip()) else { continue };
        if !near(from) || door.open.lock().unwrap().len() >= CROWD || !door.callers.lock().unwrap().knock(from, door.now()) {
            continue;
        }
        conn += 1;
        let _ = stream.set_nodelay(true);
        let Ok(mine) = stream.try_clone() else {
            door.callers.lock().unwrap().left(from, false, door.now());
            continue;
        };
        door.open.lock().unwrap().insert(conn, (stream, from));
        door.say(Pass::Opened(conn));
        let it = door.clone();
        std::thread::spawn(move || it.listen(conn, mine));
    }
}

/// A pipe's end that the keeper gave to this process and to no other.
#[cfg(windows)]
fn pipe(handle: &str) -> Option<File> {
    use std::os::windows::io::FromRawHandle;
    // Safety: the keeper put this handle into this process for it alone.
    handle.parse::<usize>().ok().map(|h| unsafe { File::from_raw_handle(h as _) })
}
/// For its test elsewhere: a file's number.
#[cfg(unix)]
fn pipe(handle: &str) -> Option<File> {
    use std::os::fd::FromRawFd;
    // Safety: the test made it for this process.
    handle.parse().ok().map(|h| unsafe { File::from_raw_fd(h) })
}
