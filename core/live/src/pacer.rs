//! Deadlines are in the same uptime domain as capture. The session owner
//! seals SRTP and reserves a short flight. Only this thread waits for its
//! deadlines, independent of blocking hardware encodes and UI dispatch.
use super::clock;
use anyhow::Result;
use std::{
    net::{SocketAddr, UdpSocket},
    sync::mpsc::{self, Receiver, SyncSender},
    thread::{self, JoinHandle},
    time::Duration,
};

/// 12 ms at 800 Mb/s.
pub const QUEUE: usize = 1024;

struct Packet {
    due: u64,
    /// When the session gave it to this thread.
    handed: u64,
    to: SocketAddr,
    bytes: Vec<u8>,
    sequence: Option<u32>,
}
/// When a packet was due, when it left, its size, IPv6, its sequence, and when the
/// session handed it over.
pub type Sent = (u64, u64, usize, bool, Option<u32>, u64);

pub struct Pacer {
    queue: Option<SyncSender<Packet>>,
    pub sent: Receiver<Sent>,
    worker: Option<JoinHandle<()>>,
}
impl Pacer {
    pub fn start(socket: UdpSocket) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Packet>(QUEUE);
        let (report, sent) = mpsc::channel();
        let worker = thread::Builder::new().name("laminar-pacer".into()).spawn(move || {
            // Only this worker waits on packet deadlines. Never raise the
            // process priority or compete with real-time audio threads.
            #[cfg(target_os = "macos")]
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INITIATED, 0);
            }
            #[cfg(windows)]
            unsafe {
                #[link(name = "kernel32")]
                unsafe extern "system" {
                    fn GetCurrentThread() -> *mut std::ffi::c_void;
                    fn SetThreadPriority(thread: *mut std::ffi::c_void, level: i32) -> i32;
                }
                SetThreadPriority(GetCurrentThread(), 1); // THREAD_PRIORITY_ABOVE_NORMAL
            }
            for p in rx {
                loop {
                    let left = p.due.saturating_sub(clock());
                    if left == 0 {
                        break;
                    }
                    thread::sleep(Duration::from_nanos(left));
                }
                #[cfg(test)]
                let sent = if crate::nat::dropped(socket.local_addr().ok(), p.to, p.bytes.len()) {
                    Ok(p.bytes.len())
                } else {
                    socket.send_to(&p.bytes, p.to)
                };
                #[cfg(not(test))]
                let sent = socket.send_to(&p.bytes, p.to);
                match sent {
                    Ok(n) => {
                        if report.send((p.due, clock(), n, p.to.is_ipv6(), p.sequence, p.handed)).is_err() {
                            break;
                        }
                    }
                    Err(e) if crate::ice::transient(&e) => {}
                    Err(e) => {
                        eprintln!("media send: {e}");
                        break;
                    }
                }
            }
        })?;
        Ok(Self { queue: Some(tx), sent, worker: Some(worker) })
    }
    pub fn schedule(
        &self,
        due: u64,
        to: SocketAddr,
        bytes: Vec<u8>,
        sequence: Option<u32>,
    ) -> Result<()> {
        self.queue
            .as_ref()
            .unwrap()
            .send(Packet { due, handed: clock(), to, bytes, sequence })
            .map_err(|_| anyhow::anyhow!("media pacer stopped"))
    }
}
impl Drop for Pacer {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[test]
fn release_does_not_require_session_pump() -> Result<()> {
    let sink = UdpSocket::bind("127.0.0.1:0")?;
    let pacer = Pacer::start(UdpSocket::bind("127.0.0.1:0")?)?;
    let due = clock() + 5_000_000;
    pacer.schedule(due, sink.local_addr()?, vec![7], None)?;
    thread::sleep(Duration::from_millis(30));
    let (_, at, n, ..) = pacer.sent.recv_timeout(Duration::from_secs(1))?;
    assert!(at >= due);
    assert_eq!(n, 1);
    Ok(())
}
