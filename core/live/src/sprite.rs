use super::*;
use base64ct::{Base64, Encoding};

const PACKED: usize = 32 * 1024;

pub(super) fn decode(encoded: &str, big: bool) -> Result<Vec<u8>> {
    // Older hosts used the same base64, without a limit on the packed length.
    if big {
        let padding = usize::from(encoded.ends_with('=')) + usize::from(encoded.ends_with("=="));
        ensure!(encoded.len().is_multiple_of(4) && encoded.len() / 4 * 3 <= PACKED + padding);
    }
    Ok(Base64::decode_vec(encoded)?)
}

impl Live {
    pub(super) fn send_sprite(&mut self) -> Result<()> {
        // Stay out of the pre-connect queue and leave room for pongs and corrections.
        if self.timing.waiting_sprite.is_none()
            || (self.link.is_some() && !self.ready())
            || self.control_backlog() > 1000
        {
            return Ok(());
        }
        let (s, raw) = self.timing.waiting_sprite.take().unwrap();
        match self.control(s.message(&raw, self.sprite_limit())?) {
            Ok(()) => {
                self.timing.sprite = Some((s, raw));
                self.flush()
            }
            Err(e) if e.is::<laminar_net::ControlFull>() => {
                self.timing.waiting_sprite = Some((s, raw));
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn sprite_limit(&self) -> u32 {
        if self.negotiated.has(BigCursor) { SPRITE_SIDE } else { 96 }
    }
}

impl Sprite {
    pub(super) fn message(self, raw: &[u8], mut limit: u32) -> Result<Message> {
        let side = self.width.max(self.height);
        loop {
            let (shape, bytes) = if side <= limit {
                (self, zstd::bulk::compress(raw, 1)?)
            } else {
                let axis = |n: u32| ((n * limit + side / 2) / side).max(1);
                let (w, h) = (axis(self.width), axis(self.height));
                let small = Self {
                    width: w,
                    height: h,
                    hot_x: (2 * self.hot_x + 1) * w / (2 * self.width),
                    hot_y: (2 * self.hot_y + 1) * h / (2 * self.height),
                    ..self
                };
                (small, zstd::bulk::compress(&self.fit(raw, w, h), 1)?)
            };
            if bytes.len() <= PACKED {
                return Ok(Message::Shape(shape, Base64::encode_string(&bytes)));
            }
            limit = shape.width.max(shape.height) * 3 / 4;
        }
    }

    fn fit(self, raw: &[u8], w: u32, h: u32) -> Vec<u8> {
        // Overlap with each source pixel, in units of 1/to of a pixel.
        fn weights(i: u32, from: u32, to: u32) -> impl Iterator<Item = (u32, u32)> {
            let (a, b) = (i * from, (i + 1) * from);
            (a / to..b.div_ceil(to)).map(move |j| (j, b.min((j + 1) * to) - a.max(j * to)))
        }
        let src = raw.as_chunks::<4>().0;
        let area = self.width * self.height;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0u32; 4];
                for (j, dy) in weights(y, self.height, h) {
                    for (i, dx) in weights(x, self.width, w) {
                        let p = src[(j * self.width + i) as usize];
                        for c in 0..4 {
                            sum[c] += u32::from(p[c]) * dx * dy;
                        }
                    }
                }
                let mut p = sum.map(|n| ((n + area / 2) / area) as u8);
                // Even a hairline must stay distinct from a hidden cursor.
                if sum[3] != 0 && p[3] == 0 {
                    p = sum.map(|n| u8::from(n * 2 >= sum[3]));
                }
                out.extend(p);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(width: u32, height: u32) -> Sprite {
        Sprite {
            width,
            height,
            hot_x: width / 4,
            hot_y: height / 2,
            desktop_w: 1920,
            desktop_h: 1080,
        }
    }

    fn noise(side: usize) -> Vec<u8> {
        let mut n = 1u32;
        (0..side * side * 4)
            .map(|i| {
                n ^= n << 13;
                n ^= n >> 17;
                n ^= n << 5;
                if i % 4 == 3 { 255 } else { n as u8 }
            })
            .collect()
    }

    fn give(host: &mut Live, side: u32, shade: u8) -> i32 {
        let mut s = shape(side, side);
        let mut pixels = vec![shade; s.length(SPRITE_SOURCE).unwrap()];
        unsafe { live_sprite(host, &mut s, pixels.as_mut_ptr()) }
    }

    #[test]
    fn only_the_newest_shape_follows_a_backlog() -> Result<()> {
        SIM_TIME.set(1);
        for big in [false, true] {
            let (mut host, mut viewer) = (Live::new(true), Live::new(false));
            if big {
                host.negotiated.insert(BigCursor);
                viewer.negotiated.insert(BigCursor);
            }
            host.timing.simulated_backlog = 1001;
            for shade in 1..=4 {
                assert_eq!(give(&mut host, 128, shade), 1);
                host.send_sprite()?;
            }
            assert_eq!(give(&mut host, 128, 4), 0);
            assert!(host.timing.pending.is_empty());
            host.timing.simulated_backlog = 1000;
            host.send_sprite()?;
            host.send_sprite()?;
            assert_eq!(host.timing.pending.len(), 1);
            viewer.handle(host.timing.pending.pop_front().unwrap())?;
            let side = if big { 128 } else { 96 };
            let (s, raw) = viewer.timing.sprite.unwrap();
            assert!(s == shape(side, side));
            assert_eq!(raw, vec![4; s.length(SPRITE_SIDE)?]);
        }
        SIM_TIME.set(0);
        Ok(())
    }

    #[test]
    fn held_and_hidden_shapes_survive_a_backlog() -> Result<()> {
        SIM_TIME.set(1);
        let (mut host, mut viewer) = (Live::new(true), Live::new(false));
        for side in [1, 2] {
            host.timing.simulated_backlog = 2000;
            assert_eq!(give(&mut host, 32, 255), 1);
            assert_eq!(give(&mut host, side, 0), 1);
            assert!(host.pointer(-1., -1.));
            host.pong(1, 2)?;
            assert!(matches!(host.timing.pending.pop_front(), Some(Message::Correction(..))));
            assert!(host.timing.pending.is_empty());
            host.pointer(0., 0.);
            host.timing.simulated_backlog = 0;
            host.send_sprite()?;
            viewer.handle(host.timing.pending.pop_front().unwrap())?;
            let s = shape(side, side);
            assert!(viewer.timing.sprite.take() == Some((s, vec![0; s.length(96)?])));
        }
        SIM_TIME.set(0);
        Ok(())
    }

    #[test]
    fn returning_to_the_sent_shape_cancels_the_waiting_one() -> Result<()> {
        SIM_TIME.set(1);
        let (mut host, mut viewer) = (Live::new(true), Live::new(false));
        assert_eq!(give(&mut host, 16, 1), 1);
        viewer.handle(host.timing.pending.pop_front().unwrap())?;
        host.timing.simulated_backlog = 2000;
        assert_eq!(give(&mut host, 16, 2), 1);
        assert_eq!(give(&mut host, 16, 1), 1);
        assert_eq!(give(&mut host, 16, 1), 0);
        host.timing.simulated_backlog = 0;
        host.send_sprite()?;
        assert!(host.timing.pending.is_empty());
        assert!(viewer.timing.sprite == Some((shape(16, 16), vec![1; 16 * 16 * 4])));
        SIM_TIME.set(0);
        Ok(())
    }

    #[test]
    fn a_full_channel_retries_but_a_closed_one_fails() -> Result<()> {
        SIM_TIME.set(1);
        let mut host = Live::new(true);
        host.timing.simulated_full = true;
        assert_eq!(give(&mut host, 16, 1), 1);
        host.timing.simulated_full = false;
        host.send_sprite()?;
        assert!(matches!(host.timing.pending.pop_front(), Some(Message::Shape(..))));
        host.timing.simulated_backlog = 2000;
        assert_eq!(give(&mut host, 16, 2), 1);
        host.abandon = true;
        live_close(&mut host);
        SIM_TIME.set(0);
        host.send_sprite()?;
        assert_eq!(give(&mut host, 16, 1), -1);
        assert_eq!(give(&mut host, 16, 1), -1);
        Ok(())
    }

    #[test]
    fn a_pong_waits_for_at_most_one_animated_shape() -> Result<()> {
        let ([mut a, mut b], mut now) = laminar_net::connected()?;
        let mut host = Live::new(true);
        host.negotiated.insert(BigCursor);
        let mut pixels = noise(68);
        let mut wire = VecDeque::new();
        let mut free = now;
        let (mut shapes, mut answers) = (0, 0);
        for ms in 0..1500 {
            SIM_TIME.set(1 + ms * 1_000_000);
            host.timing.simulated_backlog = a.control_backlog();
            if ms < 1000 && ms * 30 % 1000 < 30 {
                pixels[0] = ms as u8;
                assert_eq!(
                    unsafe { live_sprite(&mut host, &mut shape(68, 68), pixels.as_mut_ptr()) },
                    1
                );
            }
            if ms < 1000 && ms % 50 == 7 {
                host.pong(shapes, clock())?;
            }
            host.send_sprite()?;
            while let Some(msg) = host.timing.pending.pop_front() {
                a.control(&serde_json::to_vec(&msg)?)?;
            }
            // 2 Mb/s and 3 ms on the way out. A shape takes several animation frames.
            for (_, data) in a.poll(now)?.udp {
                free = free.max(now) + Duration::from_micros(4 * data.len() as u64);
                wire.push_back((free + Duration::from_millis(3), data));
            }
            while wire.front().is_some_and(|(due, _)| *due <= now) {
                b.receive(now, a.address(), &wire.pop_front().unwrap().1)?;
            }
            let batch = b.poll(now)?;
            for msg in batch.control {
                match serde_json::from_slice(&msg)? {
                    Message::Shape(..) => shapes += 1,
                    Message::Pong(before, ..) => {
                        assert!(shapes <= before + 1, "waited behind {} shapes", shapes - before);
                        answers += 1;
                    }
                    _ => unreachable!(),
                }
            }
            for (_, data) in batch.udp {
                a.receive(now, b.address(), &data)?;
            }
            now += Duration::from_millis(1);
        }
        assert!(shapes > 1);
        assert_eq!(answers, 20);
        SIM_TIME.set(0);
        Ok(())
    }

    #[test]
    fn old_and_new_peers_exchange_shapes() -> Result<()> {
        #[derive(Serialize, Deserialize)]
        enum Old {
            Shape(Sprite, #[serde(with = "pair::inventory")] Vec<u8>),
        }
        extern "C" fn cursor(_: *mut std::ffi::c_void, _: bool) {}
        SIM_TIME.set(1);
        for (old_host, old_viewer) in [(false, false), (false, true), (true, false)] {
            let mut host = Live::new(true);
            host.gate.alone = true;
            host.adapter.cursor = Some(cursor);
            let mut viewer = Live::new(false);
            let hello = |l: &Live, old| -> Result<Hello> {
                let mut caps = l.capabilities(false, false);
                if old {
                    caps.remove(BigCursor);
                }
                let h = Hello { width: 320, height: 240, caps, ..Default::default() };
                Ok(serde_json::from_slice(&serde_json::to_vec(&h)?)?)
            };
            let (a, b) = (hello(&host, old_host)?, hello(&viewer, old_viewer)?);
            host.configure(&mut crate::tests::settings(320, 240), 0, a.caps, &b)?;
            viewer.configure(&mut crate::tests::settings(320, 240), 0, b.caps, &a)?;
            let mut source = shape(128, 128);
            let mut pixels = [64, 128, 192, 192, 0, 0, 0, 0].repeat(128 * 64);
            let wire = if old_host {
                source = shape(96, 96);
                use rand::{Rng, SeedableRng};
                pixels.resize(source.length(96)?, 0);
                rand::rngs::StdRng::seed_from_u64(1).fill(&mut pixels[..]);
                let bytes = zstd::bulk::compress(&pixels, 1)?;
                assert!(bytes.len() > PACKED);
                serde_json::to_vec(&Old::Shape(source, bytes))?
            } else {
                for expected in [1, 0] {
                    assert_eq!(
                        unsafe { live_sprite(&mut host, &mut source, pixels.as_mut_ptr()) },
                        expected
                    );
                }
                serde_json::to_vec(&host.timing.pending.pop_front().unwrap())?
            };
            assert!(host.timing.pending.is_empty());
            let old: Old = serde_json::from_slice(&wire)?;
            assert_eq!(serde_json::to_vec(&old)?, wire);
            viewer.handle(serde_json::from_slice(&wire)?)?;
            let mut got = shape(1, 1);
            let mut out = vec![0; (SPRITE_SIDE * SPRITE_SIDE * 4) as usize];
            assert_eq!(unsafe { live_sprite(&mut viewer, &mut got, out.as_mut_ptr()) }, 1);
            out.truncate(got.length(SPRITE_SIDE)?);
            if old_viewer {
                assert!(got == shape(96, 96));
                assert_eq!(out, [48, 96, 144, 144, 32, 64, 96, 96, 16, 32, 48, 48].repeat(32 * 96));
            } else {
                assert!(got == source);
                assert_eq!(out, pixels);
            }
            viewer.handle(Message::Controlling(true))?;
            assert!(viewer.timing.controlling);
        }
        SIM_TIME.set(0);
        Ok(())
    }

    #[test]
    fn box_fit_keeps_the_hot_spot_and_clear_states() -> Result<()> {
        let mut viewer = Live::new(false);
        for side in [1, 2] {
            let s = shape(side, side);
            let clear = vec![0; s.length(96)?];
            viewer.handle(s.message(&clear, 96)?)?;
            assert!(viewer.timing.sprite.take() == Some((s, clear)));
        }
        viewer.handle(shape(128, 32).message(&vec![255; 128 * 32 * 4], 96)?)?;
        assert!(viewer.timing.sprite.take().unwrap().0 == shape(96, 24));
        viewer.negotiated.insert(BigCursor);
        let mut faint = vec![0; 1024 * 4];
        faint[4092..].copy_from_slice(&[1, 0, 1, 1]);
        let s = Sprite { hot_x: 1023, ..shape(1024, 1) };
        viewer.handle(s.message(&faint, SPRITE_SIDE)?)?;
        let (m, raw) = viewer.timing.sprite.take().unwrap();
        assert!(m == Sprite { hot_x: 255, ..shape(256, 1) });
        assert_eq!(&raw[raw.len() - 4..], &[1, 0, 1, 1]);
        Ok(())
    }

    #[test]
    fn noise_fits_and_bad_shapes_are_refused() -> Result<()> {
        let mut viewer = Live::new(false);
        let msg = shape(200, 200).message(&noise(200), SPRITE_SIDE)?;
        let Message::Shape(s, encoded) = &msg else { unreachable!() };
        assert!((84..=112).contains(&s.width) && decode(encoded, true)?.len() <= PACKED);
        viewer.negotiated.insert(BigCursor);
        viewer.handle(msg)?;
        let packed = Base64::encode_string(&zstd::bulk::compress(&[0; 4], 1)?);
        for s in
            [shape(0, 1), shape(257, 1), shape(1, u32::MAX), Sprite { hot_y: 1, ..shape(1, 1) }]
        {
            assert!(viewer.handle(Message::Shape(s, packed.clone())).is_err());
        }
        let too_long = zstd::bulk::compress(&vec![0; 256 * 256 * 4 + 1], 1)?;
        assert!(
            viewer
                .handle(Message::Shape(shape(256, 256), Base64::encode_string(&too_long)))
                .is_err()
        );
        let large = Base64::encode_string(&zstd::bulk::compress(&noise(128), 1)?);
        assert!(viewer.handle(Message::Shape(shape(128, 128), large)).is_err());
        Ok(())
    }

    #[test]
    fn packed_length_counts_padding_and_rejects_bad_base64() -> Result<()> {
        for n in PACKED - 2..=PACKED + 2 {
            let text = Base64::encode_string(&vec![0; n]);
            assert_eq!(decode(&text, true).is_ok(), n <= PACKED);
        }
        let mut viewer = Live::new(false);
        viewer.negotiated.insert(BigCursor);
        for bad in ["", "a", "====", "AB=C", "💥"] {
            assert!(viewer.handle(Message::Shape(shape(1, 1), bad.into())).is_err());
        }
        let numbers = serde_json::json!({"Shape": [shape(1, 1), [1, 2, 3]]});
        assert!(serde_json::from_value::<Message>(numbers).is_err());
        Ok(())
    }
}
