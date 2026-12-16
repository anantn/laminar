//! Work for the caller while the hardware encoder codes a picture.
//!
//! A host's session thread encodes inside the loop that reads the network and
//! injects input. A picture of 3456x2168 can take 30 ms, and a key that comes
//! in meanwhile waited for all of it. The caller lends a task (`lend`) around
//! the call that may encode; the encoder call (`encode`) then runs on a thread
//! of its own and the task runs here on the session thread, again and again,
//! until the picture is done. Without a lent task the encoder runs here as
//! before (viewers, tests, replays).
//!
//! The task must not touch what the encoder uses: the caller moves its sender
//! out of reach for the time it is lent (live's `away`).
use std::{cell::Cell, ptr::NonNull, sync::mpsc, thread, time::Duration};

/// How often the task runs while nothing wakes it sooner: a key waits at most
/// this long behind an encode, not the whole encode. Windows sleeps at least
/// one tick of its timer, 1 ms while the host has asked for that
/// (timeBeginPeriod), so there a key waits up to about 1 ms.
const STEP: Duration = Duration::from_micros(250);

thread_local! {
    static TASK: Cell<Option<NonNull<dyn FnMut() + 'static>>> = const { Cell::new(None) };
    static CODING: Cell<bool> = const { Cell::new(false) };
}

/// Whether the lent task is running now because a picture is being coded.
pub fn coding() -> bool {
    CODING.get()
}

/// Run `body` with `task` lent to any encode it makes on this thread.
pub fn lend<R>(task: &mut dyn FnMut(), body: impl FnOnce() -> R) -> R {
    struct Restore(Option<NonNull<dyn FnMut() + 'static>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TASK.set(self.0);
        }
    }
    // Only this frame's body can reach the pointer, and the guard takes it
    // back before `task`'s borrow ends, even on a panic.
    let erased: NonNull<dyn FnMut() + '_> = NonNull::from(task);
    let erased: NonNull<dyn FnMut() + 'static> = unsafe { std::mem::transmute(erased) };
    let _restore = Restore(TASK.replace(Some(erased)));
    body()
}

/// The encoder for one picture, Send for as long as `encode` holds it. Its
/// owner blocks in `encode` until the picture is done and touches neither the
/// encoder nor its pixels meanwhile: one thread uses it at a time, as before.
struct Lent<T>(T);
unsafe impl<T> Send for Lent<T> {}

/// One picture's job for the coder thread, its borrows erased: `encode` waits
/// for it to finish before they end, even when the task panics.
type Job = Box<dyn FnOnce() + Send + 'static>;

/// The session thread's own coder thread. Starting one for every picture costs
/// a Windows PC about 0.12 ms (p95 0.22), so it stays until the session thread
/// ends (dropping the sender ends it).
struct Coder {
    jobs: mpsc::Sender<(Job, thread::Thread, priority::Priority)>,
    done: mpsc::Receiver<thread::Result<()>>,
}
impl Coder {
    fn start() -> Coder {
        let (jobs, take) = mpsc::channel::<(Job, thread::Thread, priority::Priority)>();
        let (tell, done) = mpsc::channel();
        thread::Builder::new()
            .name("laminar-coder".into())
            .spawn(move || {
                let mut current = None;
                while let Ok((job, owner, p)) = take.recv() {
                    // As urgent as the session thread (a Windows host raises
                    // it while games run, a Mac's is interactive).
                    if current != Some(p) {
                        priority::set(p);
                        current = Some(p);
                    }
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    let _ = tell.send(r);
                    owner.unpark();
                }
            })
            .expect("coder thread");
        Coder { jobs, done }
    }
}

thread_local! {
    static CODER: std::cell::RefCell<Option<Coder>> = const { std::cell::RefCell::new(None) };
}

/// Code a picture. With a task lent, on another thread while the task runs here.
pub fn encode<T>(job: impl FnOnce() -> T) -> T {
    let Some(mut task) = TASK.take() else {
        return job();
    };
    // Not again inside the task: the slot stays empty until we return.
    struct Restore(Option<NonNull<dyn FnMut() + 'static>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TASK.set(self.0);
        }
    }
    let _restore = Restore(Some(task));
    let mut out: Option<T> = None;
    let slot = Lent(&raw mut out);
    let job = Lent(job);
    let job: Box<dyn FnOnce() + Send + '_> = Box::new(move || {
        let (job, slot) = (job, slot);
        unsafe { *slot.0 = Some((job.0)()) };
    });
    let job: Job = unsafe { std::mem::transmute(job) };
    // Taken out for the picture: an encode inside the task (none is lent
    // there) never reaches it.
    let coder = CODER.take().unwrap_or_else(Coder::start);
    coder.jobs.send((job, thread::current(), priority::get())).expect("coder thread");
    /// Waits for the picture however `encode` is left: the job borrows `out`
    /// and the encoder from this frame.
    struct Wait(Option<Coder>, Option<thread::Result<()>>, bool);
    impl Wait {
        fn ready(&mut self) -> bool {
            if !self.2 {
                self.1 = match self.0.as_ref().unwrap().done.try_recv() {
                    Ok(r) => Some(r),
                    Err(mpsc::TryRecvError::Empty) => None,
                    // It catches the encoder's panics: gone means it can't answer.
                    Err(mpsc::TryRecvError::Disconnected) => panic!("coder thread gone"),
                };
                self.2 = self.1.is_some();
            }
            self.2
        }
    }
    impl Drop for Wait {
        fn drop(&mut self) {
            let coder = self.0.take().unwrap();
            if !self.2 {
                // Only on a panic from the task: the coder still holds borrows.
                let _ = coder.done.recv();
            }
            CODER.set(Some(coder));
        }
    }
    let mut wait = Wait(Some(coder), None, false);
    struct Coding;
    impl Drop for Coding {
        fn drop(&mut self) {
            CODING.set(false);
        }
    }
    loop {
        // The lender's borrow outlives this call (lend's frame is below us).
        let coding = Coding;
        CODING.set(true);
        unsafe { task.as_mut()() };
        drop(coding);
        if wait.ready() {
            break;
        }
        thread::park_timeout(STEP);
    }
    let r = wait.1.take().unwrap();
    drop(wait);
    match r {
        Ok(()) => out.unwrap(),
        Err(e) => std::panic::resume_unwind(e),
    }
}

/// The calling thread's scheduling priority, to give the encoder's thread.
mod priority {
    #[cfg(windows)]
    mod os {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThread() -> *mut std::ffi::c_void;
            fn GetThreadPriority(thread: *mut std::ffi::c_void) -> i32;
            fn SetThreadPriority(thread: *mut std::ffi::c_void, level: i32) -> i32;
        }
        pub type Priority = i32;
        pub fn get() -> Priority {
            unsafe { GetThreadPriority(GetCurrentThread()) }
        }
        pub fn set(p: Priority) {
            // THREAD_PRIORITY_ERROR_RETURN: nothing to copy.
            if p != i32::MAX {
                unsafe { SetThreadPriority(GetCurrentThread(), p) };
            }
        }
    }
    #[cfg(target_vendor = "apple")]
    mod os {
        unsafe extern "C" {
            fn pthread_self() -> usize;
            fn pthread_get_qos_class_np(thread: usize, qos: *mut u32, relative: *mut i32) -> i32;
            fn pthread_set_qos_class_self_np(qos: u32, relative: i32) -> i32;
        }
        pub type Priority = Option<(u32, i32)>;
        pub fn get() -> Priority {
            let (mut qos, mut relative) = (0, 0);
            (unsafe { pthread_get_qos_class_np(pthread_self(), &mut qos, &mut relative) } == 0)
                .then_some((qos, relative))
        }
        pub fn set(p: Priority) {
            // QOS_CLASS_UNSPECIFIED (0) leaves the default.
            if let Some((qos, relative)) = p.filter(|&(q, _)| q != 0) {
                unsafe { pthread_set_qos_class_self_np(qos, relative) };
            }
        }
    }
    // Linux hosts leave the session thread's priority as it was started.
    #[cfg(not(any(windows, target_vendor = "apple")))]
    mod os {
        pub type Priority = ();
        pub fn get() {}
        pub fn set(_: ()) {}
    }
    pub use os::*;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn without_a_task_the_encoder_runs_here() {
        let here = thread::current().id();
        assert_eq!(encode(|| thread::current().id()), here);
    }

    #[test]
    fn a_lent_task_runs_while_the_encoder_works() {
        let here = thread::current().id();
        let mut runs = 0;
        let mut task = || {
            assert_eq!(thread::current().id(), here);
            runs += 1;
        };
        let (coder, took) = lend(&mut task, || {
            let start = Instant::now();
            let coder = encode(|| {
                thread::sleep(Duration::from_millis(20));
                thread::current().id()
            });
            (coder, start.elapsed())
        });
        assert_ne!(coder, here);
        assert!(took >= Duration::from_millis(20));
        assert!(runs >= 5, "the task ran {runs} times in 20 ms");
        // Lent only for the body.
        assert_eq!(encode(|| thread::current().id()), here);
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn the_encoder_keeps_the_callers_priority() {
        thread::spawn(|| {
            let interactive = Some((0x21, 0)); // QOS_CLASS_USER_INTERACTIVE
            priority::set(interactive);
            assert_eq!(priority::get(), interactive);
            let mut task = || {};
            assert_eq!(lend(&mut task, || encode(priority::get)), interactive);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn one_coder_thread_codes_every_picture() {
        let mut task = || {};
        let here = thread::current().id();
        let ids: Vec<_> =
            (0..3).map(|_| lend(&mut task, || encode(|| thread::current().id()))).collect();
        assert!(ids[0] != here && ids.iter().all(|&id| id == ids[0]), "{ids:?}");
    }

    #[test]
    fn a_panicking_encoder_reaches_the_caller_and_the_next_picture_codes() {
        let mut task = || {};
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lend(&mut task, || encode(|| panic!("encoder")))
        }));
        assert!(r.is_err());
        assert_eq!(lend(&mut task, || encode(|| 7)), 7);
    }

    #[test]
    fn a_panicking_task_leaves_nothing_marked() {
        let mut task = || panic!("task");
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lend(&mut task, || encode(|| thread::sleep(Duration::from_millis(2))))
        }));
        assert!(r.is_err() && !coding());
        assert_eq!(encode(|| thread::current().id()), thread::current().id(), "nothing lent");
    }

    #[test]
    fn the_task_is_not_lent_to_an_encode_inside_itself() {
        let here = thread::current().id();
        let mut inner = Vec::new();
        let mut task = || inner.push(encode(|| thread::current().id()));
        lend(&mut task, || encode(|| thread::sleep(Duration::from_millis(2))));
        assert!(!inner.is_empty() && inner.iter().all(|&id| id == here));
    }
}
