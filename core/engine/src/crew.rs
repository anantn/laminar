//! A few threads that share out the rows of a picture. Woken for each one, but
//! nobody waits for them: on a busy machine a thread can wake long after the
//! others have done all the rows.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
use std::{cell::UnsafeCell, thread};

/// With the caller.
const SIZE: usize = 4;
type Job = dyn Fn(usize) + Sync;

#[derive(Default)]
struct Shared {
    /// What to do with each row, and who waits for the last one.
    job: UnsafeCell<Option<(*const Job, thread::Thread)>>,
    /// Rows still to take, below 1 when none.
    rows: AtomicIsize,
    left: AtomicIsize,
    stop: AtomicBool,
}
// SAFETY: only who took a row reads `job`, and `run` writes it only when no row
// is taken or left to take.
unsafe impl Sync for Shared {}
unsafe impl Send for Shared {}

/// A panic with rows out on other threads can't be unwound.
struct Abort;
impl Drop for Abort {
    fn drop(&mut self) {
        std::process::abort();
    }
}
impl Shared {
    /// Does what nobody has taken, and waits for the others.
    fn finish(&self) {
        self.work();
        while self.left.load(SeqCst) > 0 {
            thread::park();
        }
    }
    fn work(&self) {
        loop {
            let i = self.rows.fetch_sub(1, SeqCst) - 1;
            if i < 0 {
                return;
            }
            let guard = Abort;
            // SAFETY: `run` set the job before the rows, and stays until this one is done.
            let (job, caller) = unsafe { (*self.job.get()).as_ref().unwrap() };
            let caller = caller.clone();
            unsafe { (**job)(i as usize) };
            if self.left.fetch_sub(1, SeqCst) == 1 {
                caller.unpark();
            }
            std::mem::forget(guard);
        }
    }
}

#[derive(Default)]
pub struct Crew {
    shared: Arc<Shared>,
    threads: Vec<thread::JoinHandle<()>>,
}
impl Crew {
    /// Calls f(0) to f(n - 1), each once, and returns when all are done.
    pub fn run(&mut self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        // Not worth waking anyone for.
        if n <= SIZE {
            return (0..n).for_each(f);
        }
        self.share(n, f)
    }
    /// The same for few but long ones.
    pub fn share(&mut self, n: usize, f: &(dyn Fn(usize) + Sync)) {
        if n == 1 {
            return f(0);
        }
        self.start(SIZE - 1, n, f);
        self.shared.finish();
    }
    /// Calls `other` on a thread that's always the same, and `here` on this one, which
    /// can wait for it. If that thread doesn't wake in time, `other` runs here then.
    /// A new thread for each picture took twice as long on Linux: all of its memory is
    /// new too. `other` may not panic.
    pub fn beside<T>(&mut self, other: impl FnOnce() + Send, here: impl FnOnce(&dyn Fn()) -> T) -> T {
        struct Wait<'a>(&'a Shared);
        impl Drop for Wait<'_> {
            fn drop(&mut self) {
                self.0.finish();
            }
        }
        let other = std::sync::Mutex::new(Some(other));
        let job = |_| {
            let other = other.lock().unwrap().take();
            other.into_iter().for_each(|f| f());
        };
        self.start(1, 1, &job);
        // Also if `here` panics: `other` still uses what it borrowed.
        let wait = Wait(&self.shared);
        here(&|| wait.0.finish())
    }
    /// Whoever calls it calls `finish` before `f` is gone.
    fn start(&mut self, helpers: usize, n: usize, f: &(dyn Fn(usize) + Sync)) {
        while self.threads.len() < helpers {
            let s = self.shared.clone();
            let work = move || {
                while !s.stop.load(SeqCst) {
                    s.work();
                    thread::park();
                }
            };
            match thread::Builder::new().name("rows".into()).spawn(work) {
                Ok(t) => self.threads.push(t),
                Err(_) => break,
            }
        }
        let s = &self.shared;
        // SAFETY: no row is taken, and the job is not used after `finish` returns.
        let job =
            unsafe { std::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), *const Job>(f) };
        unsafe { *s.job.get() = Some((job, thread::current())) };
        s.left.store(n as isize, SeqCst);
        s.rows.store(n as isize, SeqCst);
        self.threads.iter().for_each(|t| t.thread().unpark());
    }
}
/// Calls `f` for each part of `out` of `size` bytes, with its number.
pub fn parts(crew: &mut Crew, out: &mut [u8], size: usize, f: &(dyn Fn(usize, &mut [u8]) + Sync)) {
    let parts: Vec<_> = out.chunks_mut(size).map(std::sync::Mutex::new).collect();
    crew.run(parts.len(), &|n| f(n, &mut parts[n].lock().unwrap()));
}
impl Drop for Crew {
    fn drop(&mut self) {
        self.shared.stop.store(true, SeqCst);
        for t in self.threads.drain(..) {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn each_row_once_whoever_wakes_late() {
        let mut crew = Crew::default();
        for round in 0..20_000 {
            let done: Vec<_> = (0..round % 23).map(|_| AtomicUsize::new(0)).collect();
            crew.run(done.len(), &|i| {
                if (round + i) % 97 == 0 {
                    thread::yield_now();
                }
                done[i].fetch_add(1, SeqCst);
            });
            assert!(done.iter().all(|n| n.load(SeqCst) == 1), "round {round}");
        }
    }

    #[test]
    fn the_other_work_is_done_once_and_before_it_is_waited_for() {
        let mut crew = Crew::default();
        for round in 0..20_000 {
            let (mut n, last) = (0, AtomicUsize::new(0));
            let other = || {
                n += 1;
                last.store(round, SeqCst);
            };
            crew.beside(other, |wait| {
                if round % 3 == 0 {
                    wait();
                    assert_eq!(last.load(SeqCst), round);
                }
                if round % 7 == 0 {
                    thread::yield_now();
                }
            });
            assert_eq!(n, 1);
        }
        assert_eq!(crew.threads.len(), 1);
        // On the other thread, if it's given the time: nobody waits for it here.
        let there = AtomicUsize::new(0);
        crew.beside(|| there.store(1 + usize::from(thread::current().name() == Some("rows")), SeqCst), |_| {
            let start = std::time::Instant::now();
            while there.load(SeqCst) == 0 && start.elapsed().as_secs() < 20 {
                thread::yield_now();
            }
        });
        assert_eq!(there.load(SeqCst), 2);
        // What was lent comes back first.
        let mut n = 0;
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crew.beside(|| n += 1, |_| panic!("on purpose"))));
        assert!(r.is_err() && n == 1);
    }
}
