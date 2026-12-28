// After a change here run `cargo test -p laminar-login` yourself: the merge check skips
// the test at the end, as it has a sandbox already and macOS starts none inside another.
//! The door gets only the two pipes. It can't open a connection or read the list.
use laminar_keeper::{PORT, pipes};
use laminar_locked::door::Pass;
use std::{
    io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};

pub struct Door {
    child: Child,
    pub out: SyncSender<Pass>,
    pub told: Receiver<Pass>,
}

impl Door {
    pub fn start(path: &Path) -> io::Result<Self> {
        let profile = format!(
            r#"(version 1)
(deny default)
(import "dyld-support.sb")
(allow process-exec file-read* file-map-executable (literal (param "DOOR")))
(allow file-read* file-map-executable (subpath "/usr/lib"))
; The Rust runtime asks the kernel for its stack and guard page.
(allow sysctl-read)
(allow network-bind network-inbound (local tcp "*:{PORT}"))"#
        );
        let mut command = Command::new("/usr/bin/sandbox-exec");
        command
            .env_clear()
            .current_dir("/")
            .args(["-D", &format!("DOOR={}", path.display()), "-p", &profile])
            .arg(path)
            .args(["0", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if cfg!(test) { Stdio::inherit() } else { Stdio::null() });
        // Safety: after fork use only system calls. Leave the command's own
        // error pipe open until exec, so a failed drop is reported.
        unsafe {
            // A descriptor may predate a lowered soft limit.
            let mut end = 0i32;
            let mut size = size_of_val(&end);
            let mut mib = [libc::CTL_KERN, libc::KERN_MAXFILESPERPROC];
            if libc::sysctl(mib.as_mut_ptr(), 2, (&raw mut end).cast(), &mut size, std::ptr::null_mut(), 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            let end = end.max(libc::getdtablesize());
            command.pre_exec(move || {
                for fd in 3..end {
                    if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                        let e = io::Error::last_os_error();
                        if e.raw_os_error() != Some(libc::EBADF) {
                            return Err(e);
                        }
                    }
                }
                let nobody = (-2i32) as u32;
                if (!cfg!(test) || libc::geteuid() == 0)
                    && (libc::setgroups(0, std::ptr::null()) != 0 || libc::setgid(nobody) != 0 || libc::setuid(nobody) != 0)
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let (out, told) = pipes::connect(child.stdout.take().unwrap(), child.stdin.take().unwrap());
        Ok(Self { child, out, told })
    }

    pub fn end(self) -> io::Result<std::process::ExitStatus> {
        let Door { mut child, out, told } = self;
        drop((out, told));
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = child.kill();
        child.wait()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laminar_locked::line::frame;
    use std::{
        io::{Read, Write},
        net::TcpStream,
    };

    #[test]
    fn sandboxed_door_passes_records_and_ends_with_its_pipes() {
        if std::env::var_os("LAMINAR_CAGE").is_some() {
            eprintln!("not run in the merge check: run it with cargo test -p laminar-login");
            return;
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target");

        assert!(
            Command::new(env!("CARGO"))
                .arg("build")
                .arg("--target-dir")
                .arg(&root)
                .args(["--locked", "-p", "laminar-keeper", "--bin", "laminar-door"])
                .status()
                .unwrap()
                .success()
        );
        let mut door = Door::start(&root.join("debug/laminar-door").canonicalize().unwrap()).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        let mut stream = loop {
            if let Some(status) = door.child.try_wait().unwrap() {
                panic!("door exited: {status}");
            }
            assert!(Instant::now() < until);
            if let Ok(stream) = TcpStream::connect(("127.0.0.1", PORT)) {
                break stream;
            }
            thread::sleep(Duration::from_millis(20));
        };
        let next = || door.told.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(next(), Pass::Opened(1));
        stream.write_all(&frame(&[1; 48])).unwrap();
        assert_eq!(next(), Pass::Record(1, vec![1; 48]));
        door.out.send(Pass::Record(1, vec![2; 60000])).unwrap();
        let mut got = vec![0; 60002];
        stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.read_exact(&mut got).unwrap();
        assert_eq!(got, frame(&[2; 60000]));
        stream.write_all(&600u16.to_be_bytes()).unwrap();
        assert_eq!(next(), Pass::Closed(1, true));
        assert!(door.end().unwrap().success());
    }
}
