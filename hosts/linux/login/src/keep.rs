// No child is trusted to notice its own death or the change of seat.
use crate::{Done, current, files, paired::Paired};
use std::{
    ffi::{CStr, CString},
    fs::{File, OpenOptions},
    io::{self, Seek, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

unsafe extern "C" {
    fn watch_seat() -> i32;
    fn wait_seat(ms: u32) -> i32;
    fn drop_rights(uid: u32, gid: u32, fetch: bool) -> i32;
}

fn session() -> Option<CString> {
    let mut path = [0; 256];
    if !unsafe { current(c"".as_ptr(), path.as_mut_ptr()) } {
        return None;
    }
    Some(unsafe { CStr::from_ptr(path.as_ptr()) }.to_owned())
}

fn open_card() -> Done<File> {
    let card = OpenOptions::new().read(true).write(true).open(files::card()?)?;
    // Opening first makes us master. Don't keep the greeter waiting for the fetcher.
    const DRM_IOCTL_DROP_MASTER: libc::Ioctl = libc::_IO(b'd' as u32, 0x1f);
    if unsafe { libc::ioctl(card.as_raw_fd(), DRM_IOCTL_DROP_MASTER, 0) } < 0 {
        let e = io::Error::last_os_error();
        // EINVAL means the card was already someone else's.
        if e.raw_os_error() != Some(libc::EINVAL) {
            return Err(e.into());
        }
    }
    Ok(card)
}

struct Group {
    seat: CString,
    children: Vec<(Child, OwnedFd)>,
    began: Instant,
}

impl Drop for Group {
    fn drop(&mut self) {
        // Signal all three before waiting for any. Also kill any descendants
        // left in the process group if a child died during startup.
        unsafe {
            for (_, pid) in &self.children {
                libc::syscall(libc::SYS_pidfd_send_signal, pid.as_raw_fd(), libc::SIGKILL, 0usize, 0);
            }
            if let Some((first, _)) = self.children.first() {
                libc::kill(-(first.id() as i32), libc::SIGKILL);
            }
        }
        for (child, _) in &mut self.children {
            let _ = child.wait();
        }
    }
}

impl Group {
    fn spawn(&mut self, part: &str, user: &CStr, input: Stdio, output: Stdio, pass: &[(&str, i32)]) -> Done {
        let pw = unsafe { libc::getpwnam(user.as_ptr()).as_ref() }.ok_or("Missing service account")?;
        let (uid, gid) = (pw.pw_uid, pw.pw_gid);
        if uid == 0 || gid == 0 {
            return Err("Invalid service account".into());
        }
        let fetch = part == "fetch";
        let mut cmd =
            Command::new(if fetch { "/usr/libexec/laminar/laminar-fetch" } else { "/usr/libexec/laminar/laminar-login" });
        cmd.env_clear()
            .current_dir("/")
            .stdin(input)
            .stdout(output)
            .stderr(Stdio::null())
            .process_group(self.children.first().map_or(0, |(child, _)| child.id() as i32));
        if part != "door" {
            cmd.env("SESSION_PATH", self.seat.to_str()?);
        }
        if fetch {
            cmd.arg(pass[0].1.to_string());
        } else {
            cmd.arg(part);
        }
        let mut inherit = vec![];
        for &(name, fd) in pass {
            if !name.is_empty() {
                cmd.env(name, fd.to_string());
            }
            inherit.push(fd);
        }
        // Mark even unexpected descriptors close-on-exec, then opt in by number.
        unsafe {
            cmd.pre_exec(move || {
                if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, libc::CLOSE_RANGE_CLOEXEC) != 0
                    || drop_rights(uid, gid, fetch) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                for &fd in &inherit {
                    if fd < 3 || libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn()?;
        let pid = unsafe { libc::syscall(libc::SYS_pidfd_open, child.id(), 0) };
        if pid < 0 {
            let e = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.into());
        }
        self.children.push((child, unsafe { OwnedFd::from_raw_fd(pid as i32) }));
        Ok(())
    }

    fn failed(&self) -> bool {
        self.children.iter().any(|(_, pid)| {
            let mut p = libc::pollfd { fd: pid.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut p, 1, 0) != 0 }
        })
    }

    fn start(seat: CString, paired: &Paired) -> Done<Self> {
        let mut group = Self { seat, children: vec![], began: Instant::now() };
        let fd = unsafe { libc::memfd_create(c"login".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut snapshot = unsafe { File::from_raw_fd(fd) };
        snapshot.write_all(&files::key()?.save()[..])?;
        for device in paired.devices() {
            snapshot.write_all(&device.key)?;
        }
        snapshot.rewind()?;

        let mut pair = [-1; 2];
        if unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, pair.as_mut_ptr()) }
            != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let [grab, paint] = pair.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
        let (from_door, to_hand) = io::pipe()?;
        let (from_hand, to_door) = io::pipe()?;
        let ui = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open("/dev/uinput");
        // A blocked card still lets an authenticated device hear Unseen.
        let card = open_card().or_else(|_| File::open("/dev/null"))?;
        if session().as_ref() != Some(&group.seat) {
            return Err("Greeter changed".into());
        }
        group.spawn(
            "fetch",
            c"laminar-fetch",
            Stdio::null(),
            Stdio::null(),
            &[("", grab.as_raw_fd()), ("CARD_FD", card.as_raw_fd())],
        )?;
        drop(card);
        let ui = ui.or_else(|_| File::open("/dev/null"))?;
        group.spawn(
            "hand",
            c"laminar-hand",
            from_door.into(),
            to_door.into(),
            &[("SNAPSHOT", fd), ("KEYBOARD", ui.as_raw_fd()), ("PICTURE", paint.as_raw_fd())],
        )?;
        if session().as_ref() != Some(&group.seat) {
            return Err("Greeter changed".into());
        }
        let listener = laminar_keeper::listen(laminar_keeper::PORT)?;
        group.spawn("door", c"nobody", from_hand.into(), to_hand.into(), &[("LISTENER", listener.as_raw_fd())])?;
        Ok(group)
    }
}

pub fn run() -> Done {
    files::check()?;
    if unsafe { watch_seat() } < 0 {
        return Err("Cannot watch seat0".into());
    }
    let accounts = files::folder().join("Paired");
    let mut paired = Paired::default();
    let mut group: Option<Group> = None;
    let mut pause = 0;
    let mut next = Instant::now();
    let mut scan = next;
    loop {
        let seat = session();
        if group.as_ref().is_some_and(|g| Some(&g.seat) != seat.as_ref()) {
            group = None;
            pause = 0;
            next = Instant::now();
        }
        if Instant::now() >= scan {
            files::check()?;
            if paired.scan(&accounts, 0, files::enabled, crate::note) || files::manager().is_err() {
                group = None;
            }
            scan = Instant::now() + Duration::from_secs(1);
        }
        let mut failed = false;
        if let Some(g) = &group {
            if g.began.elapsed().as_secs() >= 60 {
                pause = 0;
            }
            failed = g.failed();
        } else if let Some(path) = seat
            && paired.any()
            && Instant::now() >= next
            && files::manager().is_ok()
        {
            match Group::start(path, &paired) {
                Ok(g) => group = Some(g),
                Err(e) => {
                    eprintln!("{e}");
                    failed = true;
                }
            }
        }
        if failed {
            group = None;
            pause = (pause * 2).clamp(1, 60);
            next = Instant::now() + Duration::from_secs(pause);
            eprintln!("Remote sign-in stopped. Retrying in {pause} s.");
        }
        match unsafe { wait_seat(if group.is_some() { 100 } else { 1000 }) } {
            -1 => return Err("Lost logind".into()),
            1 => {
                group = None;
                pause = 0;
                next = Instant::now();
            }
            _ => {}
        }
    }
}
