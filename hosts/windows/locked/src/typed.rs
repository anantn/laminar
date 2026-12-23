//! What a person types for the device that asks now.
use std::{
    io::ErrorKind,
    net::TcpStream,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::Duration,
};

pub const DECLINED: &str = "declined";
const GONE: &str = "the device went away";

/// Asks for the digits and waits for them, unless the device goes away first.
/// What was typed before is for nobody: it may have been meant for another device.
pub fn typed(stream: &mut TcpStream, words: &Receiver<String>, ask: impl FnOnce()) -> Result<String, &'static str> {
    stream.set_read_timeout(Some(Duration::from_millis(100))).map_err(|_| GONE)?;
    while words.try_recv().is_ok() {}
    ask();
    loop {
        match words.recv_timeout(Duration::from_millis(100)) {
            Ok(word) if word == "no" => return Err(DECLINED),
            Ok(word) => return Ok(word),
            Err(RecvTimeoutError::Disconnected) => return Err("no code"),
            Err(RecvTimeoutError::Timeout) => {}
        }
        match stream.peek(&mut [0]) {
            Ok(0) => return Err(GONE),
            Err(e) if !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => return Err(GONE),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::mpsc::channel};

    fn pair() -> (TcpStream, TcpStream) {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let device = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        (device, door.accept().unwrap().0)
    }
    #[test]
    fn a_word_from_before_the_question_is_no_answer() {
        let (_device, mut here) = pair();
        for old in ["1234", "no"] {
            let (say, words) = channel();
            say.send(old.into()).unwrap();
            say.send(old.into()).unwrap();
            assert_eq!(typed(&mut here, &words, || say.send("5678".into()).unwrap()), Ok("5678".into()));
        }
    }
    #[test]
    fn it_ends_with_the_device_and_with_no() {
        let (device, mut here) = pair();
        let (say, words) = channel();
        assert_eq!(typed(&mut here, &words, || say.send("no".into()).unwrap()), Err(DECLINED));
        drop(device);
        assert_eq!(typed(&mut here, &words, || {}), Err(GONE));
    }
}
