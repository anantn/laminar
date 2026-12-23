//! The door and the hand, over a pipe between them.
//!
//! The door has the socket and may be taken over by whoever breaks it. So the
//! hand reads the door's words as strictly as a stranger's, and nothing here
//! says more than which connection a sealed record belongs to. The door's own
//! limits, by address, keep strangers from costing anything.
use crate::{Bad, Result, hand::Conn, line::MOST, sure};
use std::{collections::HashMap, net::IpAddr};

/// Both ways. The door tells of an opening, the hand never does.
#[derive(Clone, PartialEq, Debug)]
pub enum Pass {
    Opened(Conn),
    Record(Conn, Vec<u8>),
    /// From the hand: close it. `true`: and hold it against that address.
    Closed(Conn, bool),
}
const HEAD: usize = 7;
impl Pass {
    pub fn write(&self) -> Vec<u8> {
        let (kind, conn, record) = match self {
            Pass::Opened(conn) => (1, conn, &[][..]),
            Pass::Record(conn, record) => (2, conn, &record[..]),
            Pass::Closed(conn, blame) => (3 + *blame as u8, conn, &[][..]),
        };
        let len = u16::try_from(record.len()).expect("a sealed record");
        [&[kind][..], &conn.to_be_bytes(), &len.to_be_bytes(), record].concat()
    }
    /// The next one, once all of it has arrived. No record may be longer than
    /// `most`: the hand takes only what a viewer can say.
    pub fn read(got: &mut Vec<u8>, most: usize) -> Result<Option<Pass>> {
        let Some(head) = got.first_chunk::<HEAD>() else { return Ok(None) };
        let conn = u32::from_be_bytes(head[1..5].try_into().expect("4"));
        let len = u16::from_be_bytes(head[5..7].try_into().expect("2")) as usize;
        let pass = match head[0] {
            2 => {
                sure(len <= most.min(MOST))?;
                if got.len() < HEAD + len {
                    return Ok(None);
                }
                Pass::Record(conn, got[HEAD..HEAD + len].to_vec())
            }
            kind => {
                sure(len == 0)?;
                match kind {
                    1 => Pass::Opened(conn),
                    3 => Pass::Closed(conn, false),
                    4 => Pass::Closed(conn, true),
                    _ => return Err(Bad),
                }
            }
        };
        got.drain(..HEAD + len);
        Ok(Some(pass))
    }
}

/// Connections from one address at once.
const EACH: usize = 3;
/// Blames that are free, and the first pause after them. It doubles to [LONGEST].
const FREE: u32 = 3;
const FIRST: u64 = 10_000;
const LONGEST: u64 = 600_000;
/// Addresses remembered. More strangers than that push out the oldest.
const KNOWN: usize = 256;

#[derive(Default)]
struct Caller {
    open: usize,
    blames: u32,
    /// No new connection before this.
    until: u64,
    seen: u64,
}
/// Who may knock now. A pause is for one address, so nobody can shut out
/// somebody else by misbehaving.
#[derive(Default)]
pub struct Callers(HashMap<IpAddr, Caller>);
impl Callers {
    pub fn knock(&mut self, from: IpAddr, now: u64) -> bool {
        if !self.0.contains_key(&from) && self.0.len() >= KNOWN {
            let oldest = self.0.iter().filter(|(_, c)| c.open == 0).min_by_key(|(_, c)| c.seen).map(|(ip, _)| *ip);
            let Some(oldest) = oldest else { return false };
            self.0.remove(&oldest);
        }
        let caller = self.0.entry(from).or_default();
        // An hour of quiet, and all is forgotten.
        if now.saturating_sub(caller.seen) > 3_600_000 {
            caller.blames = 0;
        }
        caller.seen = now;
        if now < caller.until || caller.open >= EACH {
            return false;
        }
        caller.open += 1;
        true
    }
    pub fn left(&mut self, from: IpAddr, blame: bool, now: u64) {
        let Some(caller) = self.0.get_mut(&from) else { return };
        caller.open = caller.open.saturating_sub(1);
        if blame {
            caller.blames = caller.blames.saturating_add(1);
            if let Some(over) = caller.blames.checked_sub(FREE + 1) {
                caller.until = now + (FIRST << over.min(16)).min(LONGEST);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn passes() -> Vec<Pass> {
        vec![
            Pass::Opened(7),
            Pass::Record(u32::MAX, vec![1; 528]),
            Pass::Record(0, vec![]),
            Pass::Closed(7, true),
            Pass::Closed(7, false),
        ]
    }

    #[test]
    fn what_is_passed_arrives_in_any_pieces() {
        let all: Vec<u8> = passes().iter().flat_map(Pass::write).collect();
        for step in [1, 6, 7, 100, all.len()] {
            let (mut got, mut out) = (vec![], vec![]);
            for piece in all.chunks(step) {
                got.extend(piece);
                while let Some(pass) = Pass::read(&mut got, 528).unwrap() {
                    out.push(pass);
                }
            }
            assert_eq!((out, got.len()), (passes(), 0));
        }
        assert!(Pass::read(&mut Pass::Record(1, vec![0; 529]).write(), 528).is_err());
        assert!(Pass::read(&mut vec![5, 0, 0, 0, 1, 0, 0], 528).is_err());
        assert!(Pass::read(&mut vec![1, 0, 0, 0, 1, 0, 1], 528).is_err());
    }

    #[test]
    fn a_stranger_waits_and_others_do_not() {
        let (bad, good) = ("192.168.1.66".parse().unwrap(), "192.168.1.5".parse().unwrap());
        let mut callers = Callers::default();
        for _ in 0..=FREE {
            assert!(callers.knock(bad, 0));
            callers.left(bad, true, 0);
        }
        assert!(!callers.knock(bad, FIRST - 1) && callers.knock(good, 0));
        assert!(callers.knock(bad, FIRST));
        callers.left(bad, true, FIRST);
        assert!(!callers.knock(bad, 3 * FIRST - 1) && callers.knock(bad, 3 * FIRST));
        for _ in 0..40 {
            callers.left(bad, true, 3 * FIRST);
        }
        assert!(callers.knock(bad, 3 * FIRST + LONGEST));
        // Going away without blame costs nothing.
        for now in 0..50 {
            callers.left(good, false, now);
            assert!(callers.knock(good, now));
        }
    }

    #[test]
    fn a_few_at_a_time_and_a_bounded_memory() {
        let mut callers = Callers::default();
        let ip = |n: u32| IpAddr::from(n.to_be_bytes());
        assert!((0..EACH).all(|_| callers.knock(ip(1), 0)) && !callers.knock(ip(1), 0));
        for n in 2..2000 {
            callers.knock(ip(n), n as u64);
            callers.left(ip(n), true, n as u64);
        }
        assert!(callers.0.len() <= KNOWN && callers.0[&ip(1)].open == EACH);
    }
}
