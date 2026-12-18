//! Fixed little-endian extension on the first paced fragment. Retransmissions
//! carry the original capture and cursor, even after a new frame arrives.
use super::{Stamp, reading::Reading};
use laminar_laminar::FrameHeader;

impl Stamp {
    pub fn header(self, generation: u32) -> FrameHeader {
        let (seq, ack, x, y) = self.cursor.unwrap_or_default();
        let r = self.reading.unwrap_or(Reading { x: 0, y: 0, crc: 0 });
        let words = [
            generation,
            self.id as u32,
            (self.id >> 32) as u32,
            self.capture as u32,
            (self.capture >> 32) as u32,
            self.scene,
            self.x_height.to_bits(),
            self.crc,
            if self.reading.is_some() { r.x } else { u32::MAX },
            r.y,
            r.crc,
            seq as u32,
            (seq >> 32) as u32,
            ack as u32,
            (ack >> 32) as u32,
            x.to_bits(),
            y.to_bits(),
        ];
        let mut data = [0; 68];
        for (dst, n) in data.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *dst = n.to_le_bytes();
        }
        data
    }
    pub fn parse(data: FrameHeader) -> (u32, Self) {
        let w: [u32; 17] = std::array::from_fn(|i| u32::from_le_bytes(data.as_chunks::<4>().0[i]));
        let wide = |i: usize| w[i] as u64 | (w[i + 1] as u64) << 32;
        (
            w[0],
            Self {
                id: wide(1),
                capture: wide(3),
                scene: w[5],
                x_height: f32::from_bits(w[6]),
                crc: w[7],
                reading: (w[8] != u32::MAX).then_some(Reading { x: w[8], y: w[9], crc: w[10] }),
                cursor: (wide(11) != 0).then_some((
                    wide(11),
                    wide(13),
                    f32::from_bits(w[15]),
                    f32::from_bits(w[16]),
                )),
            },
        )
    }
}

#[test]
fn round_trip() {
    for s in [
        Stamp::default(),
        Stamp {
            capture: 1 << 57,
            id: u64::MAX,
            scene: 4,
            x_height: 9.5,
            crc: 13,
            reading: Some(Reading { x: 72, y: 53, crc: 9 }),
            cursor: Some((1 << 55, 1 << 53, 0.2, 0.5)),
        },
    ] {
        let (g, t) = Stamp::parse(s.header(81));
        assert_eq!(g, 81);
        assert_eq!(s, t);
    }
}
