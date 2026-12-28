//! Noise KK between viewer and hand: both know each other's key beforehand.
//! The handshake is one message each way. The first can be repeated by anyone
//! who recorded it, so it carries nothing. Then every record is numbered and
//! sealed, and the first one that doesn't open ends the line.
use crate::{Bad, Result, sure};
use snow::{Builder, HandshakeState, TransportState, params::NoiseParams};
use zeroize::Zeroizing;

const PATTERN: &str = "Noise_KK_25519_ChaChaPoly_SHA256";
const PROLOGUE: &[u8] = b"laminar/locked/1";
/// Bytes in each of the two handshake messages: a key and a seal.
pub const SHAKE: usize = 48;
const TAG: usize = 16;
/// The most a sealed record can have, so that two bytes say its length.
pub const MOST: usize = 65535;

pub type Public = [u8; 32];
/// Reject low-order points before storing an X25519 public key.
pub fn sound(public: &Public) -> bool {
    use snow::{params::DHChoice, resolvers::{CryptoResolver, DefaultResolver}};
    let Some(mut dh) = DefaultResolver.resolve_dh(&DHChoice::Curve25519) else { return false };
    let mut out = [0; 32];
    dh.set(&[1; 32]);
    dh.dh(public, &mut out).is_ok() && out != [0; 32]
}

/// A key pair for this and nothing else.
#[derive(Clone)]
pub struct Key {
    pub public: Public,
    /// Wiped when it is dropped.
    secret: Zeroizing<[u8; 32]>,
}
impl Key {
    pub fn new() -> Key {
        let pair = Builder::new(params()).generate_keypair().expect("the system has random numbers");
        let mut secret = Zeroizing::new([0; 32]);
        secret.copy_from_slice(&Zeroizing::new(pair.private));
        Key { public: pair.public.try_into().expect("32"), secret }
    }
    /// From where it was kept: public, then secret.
    pub fn load(bytes: &[u8]) -> Result<Key> {
        sure(bytes.len() == 64)?;
        let mut secret = Zeroizing::new([0; 32]);
        secret.copy_from_slice(&bytes[32..]);
        Ok(Key { public: bytes[..32].try_into().expect("32"), secret })
    }
    pub fn save(&self) -> Zeroizing<[u8; 64]> {
        let mut all = Zeroizing::new([0; 64]);
        all[..32].copy_from_slice(&self.public);
        all[32..].copy_from_slice(&*self.secret);
        all
    }
}
impl Default for Key {
    fn default() -> Self {
        Self::new()
    }
}
fn params() -> NoiseParams {
    PATTERN.parse().expect("a pattern snow has")
}
fn start(mine: &Key, theirs: &Public, first: bool) -> Result<HandshakeState> {
    let b = Builder::new(params())
        .prologue(PROLOGUE)
        .and_then(|b| b.local_private_key(&*mine.secret))
        .and_then(|b| b.remote_public_key(theirs))
        .map_err(|_| Bad)?;
    if first { b.build_initiator() } else { b.build_responder() }.map_err(|_| Bad)
}

/// What names one handshake and no other: both sides have it, and nobody can
/// make a second one with the same.
pub type Mark = [u8; 32];

/// The viewer, between its first message and the answer.
pub struct Dial(HandshakeState);
impl Dial {
    pub fn new(mine: &Key, pc: &Public) -> Result<(Dial, [u8; SHAKE])> {
        let mut state = start(mine, pc, true)?;
        let mut out = [0; SHAKE];
        let n = state.write_message(&[], &mut out).map_err(|_| Bad)?;
        sure(n == SHAKE)?;
        Ok((Dial(state), out))
    }
    pub fn finish(mut self, answer: &[u8]) -> Result<(Line, Mark)> {
        sure(answer.len() == SHAKE)?;
        self.0.read_message(answer, &mut [0; SHAKE]).map_err(|_| Bad)?;
        done(self.0)
    }
}

/// The hand: which of these devices sent this first message? Then the answer.
/// Repeating an old first message gets an answer too, but only the device
/// itself can say anything after that.
pub fn answer(first: &[u8], mine: &Key, devices: &[Public]) -> Result<(usize, [u8; SHAKE], Line, Mark)> {
    sure(first.len() == SHAKE)?;
    for (i, device) in devices.iter().enumerate() {
        let Ok(mut state) = start(mine, device, false) else { continue };
        if state.read_message(first, &mut [0; SHAKE]).is_err() {
            continue;
        }
        let mut out = [0; SHAKE];
        let n = state.write_message(&[], &mut out).map_err(|_| Bad)?;
        sure(n == SHAKE)?;
        let (line, mark) = done(state)?;
        return Ok((i, out, line, mark));
    }
    Err(Bad)
}
fn done(state: HandshakeState) -> Result<(Line, Mark)> {
    let mark = state.get_handshake_hash().try_into().map_err(|_| Bad)?;
    Ok((Line(Some(state.into_transport_mode().map_err(|_| Bad)?)), mark))
}

/// The sealed line, both ways. Broken for good after the first bad record.
pub struct Line(Option<TransportState>);
impl Line {
    pub fn seal(&mut self, plain: &[u8]) -> Result<Vec<u8>> {
        sure(plain.len() + TAG <= MOST)?;
        let mut out = vec![0; plain.len() + TAG];
        let n = self.0.as_mut().ok_or(Bad)?.write_message(plain, &mut out).map_err(|_| Bad)?;
        sure(n == out.len())?;
        Ok(out)
    }
    pub fn open(&mut self, sealed: &[u8]) -> Result<Vec<u8>> {
        let mut state = self.0.take().ok_or(Bad)?;
        sure((TAG..=MOST).contains(&sealed.len()))?;
        let mut out = vec![0; sealed.len() - TAG];
        let n = state.read_message(sealed, &mut out).map_err(|_| Bad)?;
        sure(n == out.len())?;
        self.0 = Some(state);
        Ok(out)
    }
}

/// Records on a stream: two bytes of length, then the record.
pub fn frame(record: &[u8]) -> Vec<u8> {
    assert!(record.len() <= MOST);
    [&(record.len() as u16).to_be_bytes()[..], record].concat()
}
/// Takes whole records out of what has arrived. No record may be longer than
/// `most`, and nothing is kept beyond that.
pub fn unframe(got: &mut Vec<u8>, most: usize) -> Result<Option<Vec<u8>>> {
    let Some(head) = got.first_chunk::<2>() else { return Ok(None) };
    let n = u16::from_be_bytes(*head) as usize;
    sure(n <= most)?;
    if got.len() < 2 + n {
        return Ok(None);
    }
    let record = got[2..2 + n].to_vec();
    got.drain(..2 + n);
    Ok(Some(record))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn joined() -> (Line, Line) {
        let (viewer, pc) = (Key::new(), Key::new());
        let (dial, first) = Dial::new(&viewer, &pc.public).unwrap();
        let (_, back, hand, there) = answer(&first, &pc, &[viewer.public]).unwrap();
        let (line, here) = dial.finish(&back).unwrap();
        assert_eq!(here, there);
        (line, hand)
    }

    #[test]
    fn only_the_two_that_know_each_other() {
        let (viewer, other, pc, false_pc) = (Key::new(), Key::new(), Key::new(), Key::new());
        let (dial, first) = Dial::new(&viewer, &pc.public).unwrap();
        // Found among others, wherever it stands.
        let (i, back, ..) = answer(&first, &pc, &[other.public, viewer.public]).unwrap();
        assert_eq!(i, 1);
        dial.finish(&back).unwrap();
        // A device that isn't on the list, or a PC with another key.
        assert!(answer(&first, &pc, &[other.public]).is_err());
        assert!(answer(&first, &pc, &[]).is_err());
        assert!(answer(&first, &false_pc, &[viewer.public]).is_err());
        // Someone who knows both public keys still can't answer for the PC.
        let (dial, _) = Dial::new(&viewer, &pc.public).unwrap();
        let (_, theirs) = Dial::new(&other, &viewer.public).unwrap();
        assert!(dial.finish(&theirs).is_err());
    }

    #[test]
    fn a_repeated_first_message_leads_nowhere() {
        let (viewer, pc) = (Key::new(), Key::new());
        let (dial, first) = Dial::new(&viewer, &pc.public).unwrap();
        let (_, back, mut hand, mark) = answer(&first, &pc, &[viewer.public]).unwrap();
        let (mut line, _) = dial.finish(&back).unwrap();
        let sealed = line.seal(b"yes").unwrap();
        // The same bytes again: another handshake, and the old records don't open.
        let (_, _, mut again, other) = answer(&first, &pc, &[viewer.public]).unwrap();
        assert_ne!(mark, other);
        assert!(again.open(&sealed).is_err());
        assert_eq!(hand.open(&sealed).unwrap(), b"yes");
    }

    #[test]
    fn changed_repeated_and_missing_records_end_it() {
        type Spoil = fn(Vec<Vec<u8>>) -> Vec<Vec<u8>>;
        let spoils: [Spoil; 5] = [
            |mut r| { r[1][0] ^= 1; r },
            |r| vec![r[0].clone(), r[0].clone(), r[2].clone()],
            |r| vec![r[0].clone(), r[2].clone(), r[1].clone()],
            |mut r| { r[1].pop(); r },
            |mut r| { r[1].clear(); r },
        ];
        for spoil in spoils {
            let (mut line, mut hand) = joined();
            let records = spoil((0..3).map(|i| line.seal(&[i; 9]).unwrap()).collect());
            assert_eq!(hand.open(&records[0]).unwrap(), [0; 9]);
            assert!(hand.open(&records[1]).is_err());
            // Not even a good one after it, and nothing goes out any more.
            assert!(hand.open(&records[2]).is_err());
            assert!(hand.seal(b"x").is_err());
        }
    }

    #[test]
    fn a_record_is_not_its_own_answer() {
        let (mut line, _hand) = joined();
        let sealed = line.seal(b"x").unwrap();
        assert!(line.open(&sealed).is_err());
    }

    #[test]
    fn frames_come_out_whole() {
        let mut got = [frame(b"one"), frame(b""), frame(b"three")].concat();
        let rest = got.split_off(8);
        assert_eq!(unframe(&mut got, 9), Ok(Some(b"one".to_vec())));
        assert_eq!(unframe(&mut got, 9), Ok(Some(vec![])));
        assert_eq!(unframe(&mut got, 9), Ok(None));
        got.extend(rest);
        assert_eq!(unframe(&mut got, 9), Ok(Some(b"three".to_vec())));
        assert_eq!(unframe(&mut frame(&[0; 10]), 9), Err(Bad));
    }

    #[test]
    fn a_key_survives_being_kept() {
        let key = Key::new();
        assert_eq!(Key::load(&*key.save()).unwrap().save(), key.save());
        assert!(Key::load(&[0; 63]).is_err());
    }
}
