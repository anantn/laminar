//! Exercise the live parsers, including the paths past the checksum.
use super::*;
use laminar_laminar::api::{BGRA8, MAX, SRGB};
use proptest::{collection::vec, prelude::*};

const STREAM: Stream = Stream { width: 16, height: 16, surface_id: 1 };
const FULL: Rect = Rect { x: 0, y: 0, width: 16, height: 16 };

proptest! {
    #[test]
    fn pairing_round_trip(
        session in any::<u64>(), sdp in ".{0,128}", inventory in vec(any::<u8>(), 0..512),
        mirror in proptest::option::of(any::<[u32; 2]>()),
    ) {
        let hello = Hello {
            revision: Hello::REVISION, width: 1920, height: 1080, session, sdp, inventory, mirror,
            ..Default::default()
        };
        let wire = serde_json::to_vec(&hello).unwrap();
        let decoded: Hello = serde_json::from_slice(&wire).unwrap();
        prop_assert_eq!(wire, serde_json::to_vec(&decoded).unwrap());
    }

    #[test]
    fn frame_round_trip(rgb in vec(any::<[u8; 3]>(), 256), capture_ns in any::<u64>()) {
        let pixels: Vec<_> = rgb.into_iter().flat_map(|[r, g, b]| [b, g, r, 255]).collect();
        let info = Frame {
            width: 16, height: 16, stride: 64, format: BGRA8, colour: SRGB, capture_ns,
            cursor: Default::default(),
        };
        let c = &mut Costs::default();
        let mut tx = Tx::create(&[], c).unwrap();
        let mut rx = Rx::create(STREAM, c).unwrap();
        tx.frame(0, Capture { info: &info, pixels: &pixels, dirty: &[FULL] }, c).unwrap();
        let mut packet = [0; MAX];
        for t in [0, 1_000_000, 2_000_000] {
            let n = tx.poll(t, &mut packet, c).unwrap();
            if n > 0 {
                rx.packet(t, &packet[..n], 0, c).unwrap();
            }
        }
        let mut shown = vec![0; pixels.len()];
        prop_assert_eq!(rx.present(3_000_000, &mut shown, 64, c), Ok(Some(SRGB)));
        prop_assert_eq!(pixels, shown);
    }

    #[test]
    fn arbitrary_messages_do_not_panic(body in vec(any::<u8>(), 0..=MAX), flags in any::<u8>()) {
        let _ = serde_json::from_slice::<Hello>(&body);
        let _ = serde_json::from_slice::<pair::Vault>(&body);
        let _ = serde_json::from_slice::<Message>(&body);
        let _ = Preview::read(&body);
        let _ = edit::Edit::read(&body, 16, 16);
        let _ = motion::Motion::decode(&body);
        let c = &mut Costs::default();
        let _ = Rx::create(STREAM, c).unwrap().packet(0, &body, 0, c);
        // Use sequence and cut zero. Also force END so a random flag cannot defer every frame.
        for tag in [flags, 1] {
            let mut packet = vec![0; 12];
            packet.push(tag);
            packet.extend(&body);
            let mut crc = crc32fast::Hasher::new();
            crc.update(&0u64.to_le_bytes());
            crc.update(&packet[4..]);
            packet[..4].copy_from_slice(&crc.finalize().to_le_bytes());
            let _ = Rx::create(STREAM, c).unwrap().packet(0, &packet, 0, c);
            let _ = Tx::default().packet(0, &packet, 0, c);
        }
    }
}
