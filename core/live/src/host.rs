use super::*;
impl Live {
    pub(super) fn retry_edit(&mut self, t: u64) -> Result<()> {
        // A wireless burst can erase the stamp, tile and independent
        // edit together. Give only the latest unconfirmed edit one
        // time-separated retry, before processing any queued repairs.
        if self.timing.retry_edit.as_ref().is_some_and(|r| t >= r.due) {
            let r = self.timing.retry_edit.take().unwrap();
            if self.tx.acknowledged() <= r.before {
                self.reports.frame(clock(), r.capture, r.generation, "edit-retry", &self.tx);
                self.send_edit(r.capture, &r.packet)?;
            }
        }
        Ok(())
    }
    pub(super) fn send_edit(&mut self, capture: u64, packet: &[u8]) -> Result<()> {
        self.send_packet(packet, capture, false)?;
        self.flush()
    }
    pub(super) fn report_input(&mut self, capture: u64) {
        if self.input_time != 0 && capture >= self.input_time {
            let line = format!("input,{},{}", self.input_time, capture);
            laminar_laminar::diag::ledger(&line);
            self.reports.event(&line);
            self.input_time = 0;
        }
    }
    pub(super) fn frame(
        &mut self,
        pixels: &[u8],
        stride: usize,
        capture: u64,
        scene: u32,
        map: Option<(u64, &[u32])>,
    ) -> Result<()> {
        let (width, height) = (self.w, self.h);
        let first = self.latest.id == 0;
        if first {
            laminar_laminar::diag::line(&format!("first capture {}", capture));
            if self.tx.start_capture(self.negotiated.has(NativeVideo)) {
                // Send the IDR immediately. Keep the tiny preview only
                // as a fallback if the first ACK stalls.
                self.timing.preview_at = clock() + 800_000_000;
            }
        }
        let dirty = map
            .filter(|_| !first)
            .and_then(|(since, map)| self.tx.mapped_damage(width, height, since, map))
            .inspect(|found| {
                debug_assert_eq!(*found, self.tx.desktop_damage(width, height, pixels, stride, false));
            })
            .unwrap_or_else(|| self.tx.desktop_damage(width, height, pixels, stride, first));
        let resumed = std::mem::take(&mut self.waiting_capture);
        if dirty.is_empty() && !resumed {
            return Ok(());
        }
        // Send the edit before entering the paced, ordered queue. Sparse
        // edits also cover local keyboards without an input side channel.
        let keyboard = clock().saturating_sub(self.timing.keyboard_at) < 250_000_000
            && self.timing.keyboard_at != 0;
        let interval = capture.saturating_sub(self.latest.capture);
        if !first
            && !resumed
            && (1..=4).contains(&dirty.len())
            && (keyboard || (50_000_000..350_000_000).contains(&interval))
        {
            // Never peel a subset out of a repaint. The absolute edit
            // must cover every change and fit a single datagram.
            let stamp = Stamp { id: self.latest.id + 1, capture, scene, ..Default::default() };
            if let Some(packet) = edit::Edit::encode(
                self.tx.source_pixels(),
                pixels,
                stride,
                width as usize,
                &dirty,
                stamp,
            )? {
                let generation = 0x8000_0000 | stamp.id as u32;
                self.reports.frame(clock(), capture, generation, "edit-sparse", &self.tx);
                self.send_edit(capture, &packet)?;
                self.timing.retry_edit = Some(edit::Retry {
                    generation,
                    before: self.tx.generation(),
                    due: clock() + (self.timing.rtt + 8_000_000).clamp(30_000_000, 80_000_000),
                    capture,
                    packet,
                });
            }
        }
        let info = Frame {
            width,
            height,
            stride,
            format: 1,
            colour: 1,
            cursor: Default::default(),
            capture_ns: capture,
        };
        engine(self.tx.frame(
            clock(),
            Capture { info: &info, pixels, dirty: &dirty },
            &mut Costs::default(),
        ))?;
        if let Some(tap) = &self.tap {
            tap.push(capture, 0, scene, self.tx.source_pixels(), &[])?;
        }
        let crc = self.tx.source_sum(capture);
        self.report_input(capture);
        #[cfg(target_os = "macos")]
        if let Some(rec) = &self.recorder {
            rec.push(capture, self.tx.source_pixels())?;
        }
        let anchor = self.timing.focus.or(self.timing.pointer);
        let r = reading::Reading::at(anchor.unwrap_or((0.5, 0.5)), width, height);
        let text = self.latest.x_height > 0.;
        self.tx.reading_region(
            (text
                || (anchor.is_some()
                    && capture.saturating_sub(self.timing.input_at) < 1_500_000_000))
                .then(|| r.region(width, height)),
        );
        self.latest = Stamp {
            cursor: None,
            reading: if text {
                r.measure(width, height, self.tx.source_pixels(), None)
            } else {
                None
            },
            x_height: self.latest.x_height,
            id: self.latest.id + 1,
            capture,
            crc,
            scene,
        };
        self.timing.submitted = clock();
        if self.timing.controlling {
            self.launch.start();
        }
        Ok(())
    }
}

// No Live reference spans a call out to native code. A shim can synchronously
// submit a frame or report the applied cursor on this same serial owner.
use std::ffi::c_void;
type Ready = extern "C" fn(*mut c_void) -> bool;
type Service = extern "C" fn(*mut c_void, u64, u64) -> i32;
/// Borrow the context until disconnect. Service returns the idle wait in
/// microseconds (zero yields, negative stops). Ready returns control consent.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn live_host_run(
    l: *mut Live,
    ctx: *mut c_void,
    running: Ready,
    ready: Ready,
    service: Service,
) {
    let hooks = unsafe { (*l).adapter };
    // An end the host chose (running() false) leaves this at 0.
    unsafe { (*l).left = 0 };
    let (mut start, mut cursor, mut lock) = (0, 0, 0);
    // Not before this session's controlling starts (away.rs).
    unsafe { (*l).away.lane = false };
    while running(ctx) {
        let mut rc = live_step(unsafe { &mut *l });
        // The next picture is encoded on this thread. Hand the pacer all it may
        // hold of this one first (12 ms, see release_time), so that the rest
        // leaves during that encode. One packet at a time, the next encode
        // could only begin once the last packet had left.
        for _ in 0..pacer::QUEUE {
            let live = unsafe { &mut *l };
            if rc <= 0
                || rc == session::KEYS_FIRST
                || live.timing.pacer.is_none()
                || !live.tx.can_drain(clock())
            {
                break;
            }
            rc = live_step(live);
        }
        if rc < 0 {
            unsafe { &mut *l }.inject_rest();
            break;
        }
        let mut wait = 500;
        if rc > 0 {
            if start == 0 {
                if ready(ctx) && live_controlling(unsafe { &mut *l }, 1) < 0 {
                    break;
                }
                start = clock();
                let live = unsafe { &mut *l };
                live.away.ctx = ctx as usize;
                // LAMINAR_ENCODE_INLINE: the encoder on this thread, as before
                // (to compare).
                live.away.lane = true;
                live.away.beside = std::env::var_os("LAMINAR_ENCODE_INLINE").is_none();
            }
            let now = clock();
            if let Some(probe) = hooks.locked
                && now >= lock
            {
                lock = now + 500_000_000;
                // Asked before, a prompt that closes in between is no lock, and
                // after it once more, one that opens in between isn't either.
                let mut asking = hooks.asking.map(|probe| probe());
                let locked = probe();
                if locked && asking == Some(false) {
                    asking = hooks.asking.map(|probe| probe());
                }
                if live_locked(unsafe { &mut *l }, locked, asking) < 0 {
                    break;
                }
            }
            if let Some(probe) = hooks.playing
                && live_playing(unsafe { &mut *l }, probe()) < 0
            {
                break;
            }
            unsafe { &mut *l }.inject_pads();
            unsafe { &mut *l }.inject_all();
            if rc == session::KEYS_FIRST {
                continue;
            }
            if let Some(report) = hooks.cursor
                && now >= cursor
            {
                cursor = now + 33_333_333;
                report(ctx, now >= unsafe { (*l).away.position });
            }
            // Submit new captures immediately. Sleeping here adds an idle
            // poll interval to the first packet of every isolated key echo.
            let previous = unsafe { (*l).latest.id };
            wait = service(ctx, now, now - start);
            if wait < 0 {
                break;
            }
            if unsafe { (*l).latest.id } != previous {
                continue;
            }
        }
        if rc != 2 {
            if wait == 0 {
                std::thread::yield_now()
            } else {
                std::thread::sleep(Duration::from_micros(wait as u64))
            }
        }
    }
    unsafe { (*l).away.lane = false };
}
