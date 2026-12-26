//! One list per Linux desktop, even with its window closed. The runtime
//! directory is private to this user. Flatpak shares only its app directory.
use super::streams::Launch;
use anyhow::Result;
use std::{
    env, fs::{self, File, TryLockError},
    io::{ErrorKind, Read, Write}, net::Shutdown, os::unix::net::{UnixListener, UnixStream},
    path::PathBuf, time::Duration,
};

pub struct Owner {
    listener: UnixListener,
    _lock: File,
}

impl Owner {
    // None means the running list accepted this launch. Wait for its answer:
    // the last stream might have just closed, or the first list still be starting.
    pub fn start(launch: &Launch) -> Result<Option<Self>> {
        let mut dir = match env::var_os("XDG_RUNTIME_DIR").filter(|s| !s.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => super::computers_path()?.parent().unwrap().to_owned(),
        };
        if env::var_os("FLATPAK_ID").is_some() || std::path::Path::new("/.flatpak-info").exists() {
            dir = dir.join("app").join(super::activation::ID);
        }
        Self::at(dir, launch)
    }

    fn at(dir: PathBuf, launch: &Launch) -> Result<Option<Self>> {
        let socket = dir.join("laminar-list.sock");
        let lock = File::options().write(true).create(true).truncate(false).open(socket.with_extension("lock"))?;
        for _ in 0..100 {
            match lock.try_lock() {
                Ok(()) => {
                    // Only the lock holder can replace a stale socket.
                    let _ = fs::remove_file(&socket);
                    let listener = UnixListener::bind(socket)?;
                    listener.set_nonblocking(true)?;
                    return Ok(Some(Self { _lock: lock, listener }));
                }
                Err(TryLockError::Error(e)) => return Err(e.into()),
                Err(TryLockError::WouldBlock) => {}
            }
            if let Ok(mut other) = UnixStream::connect(&socket) {
                other.set_read_timeout(Some(Duration::from_secs(10)))?;
                let bytes = serde_json::to_vec(launch)?;
                anyhow::ensure!(bytes.len() <= 65536, "launch request too long");
                match other.write_all(&bytes).and_then(|_| other.shutdown(Shutdown::Write))
                    .and_then(|_| other.read_exact(&mut [0]))
                {
                    Ok(()) => return Ok(None),
                    Err(e) if matches!(e.kind(), ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        anyhow::bail!("Laminar list did not answer")
    }

    pub fn next(&self) -> Option<Launch> {
        let (mut client, _) = self.listener.accept().ok()?;
        client.set_read_timeout(Some(Duration::from_millis(100))).ok()?;
        let mut bytes = Vec::new();
        (&client).take(65537).read_to_end(&mut bytes).ok()?;
        let request = serde_json::from_slice(&bytes).ok()?;
        client.write_all(&[1]).ok()?;
        Some(request)
    }
}

#[test]
fn second_start_reaches_the_first_and_a_stale_socket_is_replaced() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().to_owned();
    let owner = Owner::at(path.clone(), &Launch::new())?.unwrap();
    let other = path.clone();
    let second = std::thread::spawn(move || {
        let mut launch = Launch::new();
        launch.code = Some("1234".into());
        Owner::at(other, &launch).unwrap().is_none()
    });
    let start = std::time::Instant::now();
    let request = loop {
        if let Some(next) = owner.next() { break next; }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(request.code.as_deref(), Some("1234"));
    assert!(second.join().unwrap());
    drop(owner);
    assert!(Owner::at(path, &Launch::new())?.is_some());
    Ok(())
}
