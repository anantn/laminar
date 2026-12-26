//! Only the host thread touches the session bus. It lends us a turn to
//! issue calls, and gives us the descriptors when the replies arrive.
use super::*;
use std::{
    ffi::{CStr, CString, c_char},
    os::fd::FromRawFd,
};

pub struct PortalClip {
    share: Share,
    reading: Option<mpsc::Sender<OwnedFd>>,
}

/// One RemoteDesktop session. Null without permission or in a trial.
#[unsafe(no_mangle)]
extern "C" fn live_clip_portal(l: &mut crate::Live, enabled: bool) -> *mut PortalClip {
    l.clip = None;
    if enabled
        && !cfg!(test)
        && std::env::var_os("LAMINAR_TRIAL").is_none()
        && let Ok(share) = Share::new(Clip::default(), true, true)
    {
        l.clip = Some(share.clip.clone());
        return Box::into_raw(Box::new(PortalClip { share, reading: None }));
    }
    std::ptr::null_mut()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn live_clip_free(p: *mut PortalClip) {
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p) })
    }
}
/// A selection owned by another program. The strings are borrowed for this call.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_clip_owner(p: &mut PortalClip, kinds: *const *const c_char, n: usize) {
    let kinds = (0..n)
        .map(|i| unsafe { CStr::from_ptr(*kinds.add(i)) }.to_string_lossy().into_owned())
        .collect();
    p.reading = None;
    p.share.given = None;
    p.share.selected(kinds);
}
/// A reply to read (kind null) or a transfer. Takes the fd, -1 on error.
#[unsafe(no_mangle)]
unsafe extern "C" fn live_clip_fd(
    p: &mut PortalClip,
    change: u64,
    kind: *const c_char,
    serial: u32,
    fd: i32,
) {
    let fd = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
    let s = &p.share;
    if kind.is_null() {
        if change == s.change
            && let Some(tx) = p.reading.take()
            && let Some(fd) = fd
        {
            let _ = tx.send(fd);
        }
    } else if change == s.change
        && let (Some(g), Some(fd)) = (&s.given, fd)
        && s.session() == Some(g.theirs.session)
    {
        let post = s.post.clone();
        g.paste(unsafe { CStr::from_ptr(kind) }.to_string_lossy().into_owned(), fd, move |ok| {
            post.post(Job::Done(serial, ok));
        });
    } else {
        s.post.post(Job::Done(serial, false));
    }
}
/// Start calls on the portal's connection. Pass change back with their replies.
#[unsafe(no_mangle)]
extern "C" fn live_clip_turn(
    p: &mut PortalClip,
    ctx: *mut c_void,
    set: extern "C" fn(*mut c_void, u64, *const *const c_char, usize),
    read: extern "C" fn(*mut c_void, u64, *const c_char),
    done: extern "C" fn(*mut c_void, u32, bool),
) {
    let s = &mut p.share;
    while let Ok(job) = s.jobs.try_recv() {
        match job {
            Job::Read(change, session, kind, tx)
                if change == s.change && s.session() == session =>
            {
                p.reading = Some(tx);
                read(ctx, change, CString::new(kind).unwrap().as_ptr());
            }
            Job::Read(..) => {}
            Job::Copied(change, session, c, hash) => {
                s.copied(change, session, c, hash);
            }
            Job::News(News::Wanted(t)) => s.wanted(t),
            Job::News(News::Copied(t)) if s.session() == Some(t.session) => {
                p.reading = None;
                let g = s.give(t);
                let names: Vec<_> =
                    g.kinds().into_iter().map(|k| CString::new(k).unwrap()).collect();
                let kinds: Vec<_> = names.iter().map(|k| k.as_ptr()).collect();
                set(ctx, s.change, kinds.as_ptr(), kinds.len());
                s.clip.given(&g.theirs);
            }
            Job::News(_) => s.given = None,
            Job::Done(serial, ok) => done(ctx, serial, ok),
        }
    }
}

#[test]
fn late_transfer_in_another_session() {
    use std::os::fd::IntoRawFd;
    let clip = Clip::default();
    clip.open(1, true, true);
    let mut share = Share::new(clip.clone(), true, true).unwrap();
    share.give(Theirs {
        id: 1,
        text: Some("before".into()),
        image: None,
        files: vec![],
        count: 0,
        session: share.session().unwrap(),
    });
    let change = share.change;
    let mut p = PortalClip { share, reading: None };
    clip.open(2, true, true);
    let (mut from, to) = std::io::pipe().unwrap();
    unsafe { live_clip_fd(&mut p, change, c"text/plain".as_ptr(), 7, to.into_raw_fd()) };
    assert!(matches!(p.share.jobs.recv_timeout(PATIENCE), Ok(Job::Done(7, false))));
    assert_eq!(from.read(&mut [0]).unwrap(), 0);
}
