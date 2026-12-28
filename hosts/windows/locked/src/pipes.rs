//! No viewer can keep the hand waiting for space in a pipe.
use laminar_locked::{
    door::Pass,
    hand::{Do, Hand, RECORD},
};
use std::{
    io::{Read, Write},
    sync::mpsc,
};

pub fn connect(
    mut from: impl Read + Send + 'static,
    mut to: impl Write + Send + 'static,
) -> (mpsc::SyncSender<Pass>, mpsc::Receiver<Pass>) {
    // What goes out has a thread of its own, so a viewer that takes nothing
    // can't stop the looking. It waits for a few pictures at most, see `pass`.
    let (out, going) = mpsc::sync_channel::<Pass>(1024);
    std::thread::spawn(move || {
        for pass in going {
            // The door has gone: the reading side ends this process.
            let _ = to.write_all(&pass.write());
        }
    });
    let (tell, told) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let (mut got, mut buf) = (Vec::new(), [0; 4096]);
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => got.extend(&buf[..n]),
            }
            loop {
                match Pass::read(&mut got, RECORD) {
                    Ok(Some(pass)) => {
                        if tell.send(pass).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
        }
    });
    (out, told)
}

pub fn hear(hand: &mut Hand, pass: Pass, now: u64) -> Vec<Do> {
    match pass {
        Pass::Opened(conn) => hand.opened(conn, now),
        Pass::Record(conn, record) => hand.came(conn, &record, now),
        Pass::Closed(conn, _) => hand.closed(conn),
    }
}
