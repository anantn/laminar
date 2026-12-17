//! Convert NVIDIA elementary streams to the existing sample-description
//! prefix and access unit used by the viewer.
fn length(out: &mut Vec<u8>, n: usize) -> Option<()> {
    out.extend(u16::try_from(n).ok()?.to_be_bytes());
    Some(())
}

fn prefix(tag: u8, config: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![tag];
    length(&mut out, config.len())?;
    out.extend(config);
    Some(out)
}

pub fn av1(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![0];
    let mut rest = bytes;
    while !rest.is_empty() {
        let start = rest;
        let (&head, tail) = rest.split_first()?;
        if head & 0x83 != 2 {
            return None;
        }
        rest = tail.get(usize::from(head & 4 != 0)..)?;
        let mut size = 0usize;
        for shift in (0..56).step_by(7) {
            let (&b, tail) = rest.split_first()?;
            rest = tail;
            size |= usize::from(b & 127) << shift;
            if b < 128 {
                break;
            }
            if shift == 49 {
                return None;
            }
        }
        let body = rest.get(..size)?;
        rest = rest.get(size..)?;
        if (head >> 3) & 15 == 1 {
            // Main, 8 bit, 4:2:0. No timing info or initial display delay,
            // one operating point. The first level starts at bit 24.
            let [flags, count, _, level, ..] = body else {
                return None;
            };
            if *flags != 0 || count & 0xf0 != 0 {
                return None;
            }
            let tier = if level >> 3 > 7 { (level & 4) << 5 } else { 0 };
            let mut config = vec![0x81, level >> 3, 0x0c | tier, 0];
            config.extend(&start[..start.len() - rest.len()]);
            out = prefix(3, &config)?;
        }
    }
    out.extend(bytes);
    Some(out)
}

/// H.264 or HEVC. HEVC's first byte is even in layer 0. The unit an H.264
/// picture begins with is odd, but for a note about it (6), which in HEVC
/// would be a kind of picture that no encoder here makes.
pub fn nal(bytes: &[u8]) -> Option<Vec<u8>> {
    let start = bytes.windows(3).position(|w| w == [0, 0, 1])? + 3;
    let head = *bytes.get(start)?;
    if head % 2 == 1 || head == 6 { h264(bytes) } else { hevc(bytes) }
}

/// The units of a picture, without their start codes.
fn split(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut starts = bytes.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i);
    let mut pos = starts.next()? + 3;
    for end in starts.chain([bytes.len()]) {
        let mut nal = bytes.get(pos..end)?;
        if end != bytes.len() && nal.last() == Some(&0) {
            nal = &nal[..nal.len() - 1];
        }
        out.push(nal);
        pos = end + 3;
    }
    Some(out)
}

fn h264(bytes: &[u8]) -> Option<Vec<u8>> {
    let (mut sps, mut pps, mut payload) = (None, None, Vec::new());
    for nal in split(bytes)? {
        match nal.first()? & 31 {
            7 => sps = Some(nal),
            8 => pps = Some(nal),
            1 | 5 => {
                payload.extend(u32::try_from(nal.len()).ok()?.to_be_bytes());
                payload.extend(nal);
            }
            _ => {} // marks and notes between pictures
        }
    }
    let mut out = vec![0];
    if let Some(sps) = sps {
        // avcC: profile, limits and level, then four-byte lengths and one of each set.
        let mut config = vec![1];
        config.extend(sps.get(1..4)?);
        for (head, nal) in [(&[0xff, 0xe1][..], sps), (&[1], pps?)] {
            config.extend(head);
            length(&mut config, nal.len())?;
            config.extend(nal);
        }
        if sps[1] == 100 {
            config.extend([0xfd, 0xf8, 0xf8, 0]); // High: 4:2:0, 8 bit
        }
        out = prefix(1, &config)?;
    }
    out.extend(payload);
    Some(out)
}

fn hevc(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut params = [None; 3];
    let mut payload = Vec::new();
    for nal in split(bytes)? {
        let kind = (nal.first()? >> 1) & 63;
        if (32..=34).contains(&kind) {
            params[(kind - 32) as usize] = Some(nal);
        } else {
            payload.extend(u32::try_from(nal.len()).ok()?.to_be_bytes());
            payload.extend(nal);
        }
    }
    let mut out = vec![0];
    if let Some(sps) = params[1] {
        // hvcC profile_tier_level comes from the unescaped SPS. One
        // temporal layer, 8-bit Main 4:2:0, four-byte NAL lengths.
        let mut config = vec![1];
        let mut zeros = 0;
        for &v in sps.get(3..)? {
            if zeros == 2 && v == 3 {
                zeros = 0;
                continue;
            }
            config.push(v);
            if config.len() == 13 {
                break;
            }
            zeros = if v == 0 { zeros + 1 } else { 0 };
        }
        if config.len() != 13 {
            return None;
        }
        config.extend([0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
        for (i, nal) in params.into_iter().enumerate() {
            let nal = nal?;
            config.extend([0xa0 + i as u8, 0, 1]);
            length(&mut config, nal.len())?;
            config.extend(nal);
        }
        out = prefix(2, &config)?;
    }
    out.extend(payload);
    Some(out)
}

#[test]
fn av1_sequence_and_inter() {
    let key = [0x12, 0, 0x0a, 0x84, 0, 0, 0, 0, 0x48, 0x32, 1, 5];
    let out = av1(&key).unwrap();
    assert_eq!(&out[..7], &[3, 0, 11, 129, 9, 12, 0]);
    assert_eq!(&out[14..], &key);
    assert_eq!(av1(&key[9..]).unwrap(), [0, 0x32, 1, 5]);
    assert!(av1(&key[..11]).is_none());
}

#[test]
fn hevc_annex_b_and_parameter_sets() {
    let mut b = vec![0, 0, 0, 1, 64, 1, 0, 0, 1, 66, 1, 1];
    b.extend([1, 2, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0, 0, 3, 0, 90]);
    b.extend([0, 0, 0, 1, 68, 1, 0, 0, 1, 38, 1, 2]);
    let out = nal(&b).unwrap();
    assert_eq!(out[0], 2);
    assert_eq!(out[15], 90);
    assert_eq!(&out[out.len() - 7..], &[0, 0, 0, 3, 38, 1, 2]);
    assert!(nal(&b[..15]).is_none());
}

#[test]
fn h264_annex_b_and_parameter_sets() {
    let b = [0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1, 0x67, 100, 0, 42, 9, 0, 0, 0, 1, 0x68, 5, 0, 0, 1, 0x65, 0x88, 7, 0, 0, 1, 0x65, 1, 8];
    let sets = [1, 100, 0, 42, 0xff, 0xe1, 0, 5, 0x67, 100, 0, 42, 9, 1, 0, 2, 0x68, 5, 0xfd, 0xf8, 0xf8, 0];
    let out = nal(&b).unwrap();
    assert_eq!(&out[..3], &[1, 0, sets.len() as u8]);
    assert_eq!(&out[3..][..sets.len()], &sets);
    assert_eq!(&out[3 + sets.len()..], &[0, 0, 0, 3, 0x65, 0x88, 7, 0, 0, 0, 3, 0x65, 1, 8]);
    assert_eq!(nal(&[0, 0, 0, 1, 0x61, 0x9a, 3]).unwrap(), [0, 0, 0, 0, 3, 0x61, 0x9a, 3]);
}
