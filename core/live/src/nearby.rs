//! Linux desktop DNS-SD browser. Keep fragments only on the link and from
//! the responder that sent them. Only a pairing can prove who answered.
use super::*;
use crate::viewer::Nearby;
use std::collections::HashMap;

const LIMIT: usize = 64;

fn query() -> Vec<u8> {
    let mut out = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    put(&mut out, &name(SERVICE));
    out.extend([0, PTR as u8, 0, 1]);
    out
}

fn id(mut txt: &[u8]) -> Option<String> {
    let mut found = None;
    while let Some((&len, rest)) = txt.split_first() {
        let (item, more) = rest.split_at_checked(len.into())?;
        if let Some(value) = item.strip_prefix(b"id=") {
            if found.is_some() || value.len() != 32 || !value.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            found = Some(std::str::from_utf8(value).ok()?.to_owned());
        }
        txt = more;
    }
    found
}

fn lower(mut n: Name) -> Name {
    for label in &mut n { label.make_ascii_lowercase(); }
    n
}

enum Data {
    Instance(String, Instant),
    Service(u16, Name),
    Id(String),
    Address(Ipv4Addr),
}

type Key = (Ipv4Addr, Name, u16);
#[derive(Default)]
struct Cache(HashMap<Key, (Instant, Data)>);

impl Cache {
    fn hear(&mut self, packet: &[u8], from: Ipv4Addr, ip: Ipv4Addr, mask: Ipv4Addr, now: Instant) -> Option<()> {
        let local = |a: Ipv4Addr| {
            a.is_private() && !mask.is_unspecified() && a & mask == ip & mask
                && (mask.to_bits().count_ones() >= 31 || (a != ip & mask && a != ip | !mask))
        };
        if !local(from) || packet.len() > 9000 || word(packet, 2)? & 0xf80f != 0x8000 { return None; }
        let questions = word(packet, 4)? as usize;
        let count = word(packet, 6)? as usize + word(packet, 8)? as usize + word(packet, 10)? as usize;
        if questions + count > 128 { return None; }
        let mut at = 12;
        for _ in 0..questions {
            read(packet, &mut at)?;
            at += 4;
        }
        let service = name(SERVICE);
        let instance = |n: &Name| n.len() == 4 && same(&n[1..], &service);
        // Validate the whole packet before changing anything, including goodbyes.
        let mut records = Vec::new();
        for _ in 0..count {
            let mut owner = read(packet, &mut at)?;
            let kind = word(packet, at)?;
            let class = word(packet, at + 2)? & !ONLY;
            let ttl = u32::from_be_bytes(packet.get(at + 4..at + 8)?.try_into().ok()?);
            let size = word(packet, at + 8)? as usize;
            at += 10;
            let mut pos = at;
            let data = packet.get(at..at + size)?;
            at += size;
            if class != 1 { continue; }
            let value = match kind {
                PTR if same(&owner, &service) => {
                    owner = read(packet, &mut pos)?;
                    if pos != at || !instance(&owner) { return None; }
                    let mut label = std::str::from_utf8(&owner[0]).ok()?.to_owned();
                    label.retain(|c| !c.is_control());
                    if label.trim().is_empty() { continue; }
                    Data::Instance(label, now)
                }
                TXT if instance(&owner) => Data::Id(id(data)?),
                SRV if instance(&owner) => {
                    let port = word(data, 4)?;
                    pos += 6;
                    let target = read(packet, &mut pos)?;
                    if pos != at || port == 0 || target.is_empty() { return None; }
                    Data::Service(port, lower(target))
                }
                A => {
                    let address = Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?);
                    if !local(address) { continue; }
                    Data::Address(address)
                }
                _ => continue,
            };
            records.push(((from, lower(owner), kind), ttl, value));
        }
        if at != packet.len() { return None; }
        for (key, ttl, value) in records {
            if ttl == 0 {
                self.0.remove(&key);
            // One sender can't take everyone's room. A computer has four, and a few names at most.
            } else if self.0.contains_key(&key) || self.0.len() < LIMIT * 8 && self.0.keys().filter(|k| k.0 == from).count() < 32 {
                self.0.insert(key, (now + Duration::from_secs(ttl.min(LIFE).into()), value));
            }
        }
        Some(())
    }

    fn rows(&mut self, now: Instant, own: &[Ipv4Addr], here: &mut Vec<String>, rows: &mut Vec<(Instant, Nearby)>) {
        self.0.retain(|_, (until, _)| *until > now);
        for ((from, instance, _), (_, value)) in &self.0 {
            let Data::Instance(name, heard) = value else { continue };
            let get = |n: &Name, kind| self.0.get(&(*from, n.clone(), kind)).map(|(_, v)| v);
            let Some(Data::Id(id)) = get(instance, TXT) else { continue };
            // Our own announcer's multicast comes back on the same socket.
            if own.contains(from) {
                here.push(id.clone());
                continue;
            }
            let Some(Data::Service(port, target)) = get(instance, SRV) else { continue };
            let Some(Data::Address(ip)) = get(target, A) else { continue };
            if !own.contains(ip) {
                rows.push((*heard, Nearby { id: id.clone(), name: name.clone(), address: format!("{ip}:{port}") }));
            }
        }
    }
}

struct Link {
    ip: Ipv4Addr,
    mask: Ipv4Addr,
    socket: UdpSocket,
    cache: Cache,
    next: Instant,
    sent: usize,
}

impl Link {
    fn tick(&mut self, now: Instant, query: &[u8]) {
        if now >= self.next {
            let _ = self.socket.send_to(query, (GROUP, PORT));
            self.next = now + Duration::from_secs([1, 2, 60][self.sent]);
            self.sent = (self.sent + 1).min(2);
        }
        let mut packet = [0; 9001];
        for _ in 0..32 {
            let Ok((n, SocketAddr::V4(from))) = self.socket.recv_from(&mut packet) else { break };
            if from.port() == PORT {
                self.cache.hear(&packet[..n], *from.ip(), self.ip, self.mask, now);
            }
        }
    }
}

fn snapshot<'a>(caches: impl Iterator<Item = &'a mut Cache>, own: &[Ipv4Addr], now: Instant) -> Vec<Nearby> {
    let (mut here, mut rows) = (vec![], vec![]);
    for cache in caches { cache.rows(now, own, &mut here, &mut rows); }
    // A new lease can arrive before the old address expires.
    rows.retain(|(_, r)| !here.contains(&r.id));
    rows.sort_by(|(t, a), (u, b)| a.id.cmp(&b.id).then(u.cmp(t)).then(a.address.cmp(&b.address)));
    rows.dedup_by(|a, b| a.1.id == b.1.id);
    rows.into_iter().take(LIMIT).map(|(_, r)| r).collect()
}

/// Owned by the open list. The worker holds no reference while asleep.
pub struct Search(Arc<Mutex<Vec<Nearby>>>);
impl Search {
    pub fn start() -> io::Result<Self> {
        let search = Self(Arc::default());
        let weak = Arc::downgrade(&search.0);
        std::thread::Builder::new().name("nearby".into()).spawn(move || {
            let mut links: Vec<Link> = vec![];
            let mut own = vec![];
            let mut check = Instant::now();
            let query = query();
            while let Some(out) = weak.upgrade() {
                let now = Instant::now();
                if now >= check {
                    check = now + CHECK;
                    let all = if_addrs::get_if_addrs().unwrap_or_default();
                    own = all.iter().filter_map(|i| match i.ip() {
                        IpAddr::V4(ip) => Some(ip),
                        _ => None,
                    }).collect();
                    let mut keep = vec![];
                    for i in all.iter().filter(|i| crate::listen::lan_interface(i)) {
                        let if_addrs::IfAddr::V4(v) = &i.addr else { continue };
                        if !v.ip.is_private() { continue; }
                        keep.push((v.ip, v.netmask));
                        if !links.iter().any(|l| l.ip == v.ip && l.mask == v.netmask)
                            && let Ok(socket) = socket(v.ip)
                        {
                            links.push(Link { ip: v.ip, mask: v.netmask, socket, cache: Cache::default(), next: now, sent: 0 });
                        }
                    }
                    links.retain(|l| keep.contains(&(l.ip, l.mask)));
                }
                for link in &mut links { link.tick(now, &query); }
                let rows = snapshot(links.iter_mut().map(|l| &mut l.cache), &own, now);
                if let Ok(mut list) = out.lock() { *list = rows; }
                drop(out);
                std::thread::sleep(Duration::from_millis(100));
            }
        })?;
        Ok(search)
    }

    pub fn snapshot(&self) -> Vec<Nearby> {
        self.0.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LOCAL: Ipv4Addr = Ipv4Addr::new(192, 168, 8, 1);
    const MASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
    const REMOTE: Ipv4Addr = Ipv4Addr::new(192, 168, 8, 7);
    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn answer() -> Vec<u8> {
        let e = Entry::new("Bü\nro", ID.into(), 8789);
        assert!(e.asked(&questions(&query()).unwrap()[0]));
        e.answer(REMOTE, None)
    }

    fn rows(cache: &mut Cache, now: Instant) -> Vec<Nearby> {
        snapshot(std::iter::once(cache), &[LOCAL], now)
    }

    #[test]
    fn announce_and_goodbye() {
        let now = Instant::now();
        let mut cache = Cache::default();
        let mut packet = answer();
        let ttl = packet.len() - 10;
        packet[ttl..ttl + 4].fill(255);
        cache.hear(&packet, REMOTE, LOCAL, MASK, now).unwrap();
        assert_eq!(rows(&mut cache, now), [Nearby { id: ID.into(), name: "Büro".into(), address: format!("{REMOTE}:8789") }]);
        let later = now + Duration::from_secs(121);
        assert!(rows(&mut cache, later).is_empty() && cache.0.is_empty());
        cache.hear(&answer(), REMOTE, LOCAL, MASK, now).unwrap();
        packet[ttl..ttl + 4].fill(0);
        cache.hear(&packet, REMOTE, LOCAL, MASK, now).unwrap();
        assert!(rows(&mut cache, now).is_empty());
        cache.hear(&answer(), REMOTE, LOCAL, MASK, now).unwrap();
        assert!(rows(&mut cache, now + Duration::from_secs(120)).is_empty());
    }

    #[test]
    fn a_new_lease_wins_even_before_goodbye() {
        let now = Instant::now();
        let mut cache = Cache::default();
        cache.hear(&answer(), REMOTE, LOCAL, MASK, now).unwrap();
        let next = Ipv4Addr::new(192, 168, 8, 8);
        let packet = Entry::new("Desk", ID.into(), 9876).answer(next, None);
        cache.hear(&packet, next, LOCAL, MASK, now + CHECK).unwrap();
        let seen = rows(&mut cache, now + CHECK);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].address, format!("{next}:9876"));
    }

    #[test]
    fn split_reversed_compressed_and_independent_lifetimes() {
        let now = Instant::now();
        let mut cache = Cache::default();
        let mut a = answer();
        let mut pos = 12;
        for _ in 0..3 {
            read(&a, &mut pos).unwrap();
            pos += 10 + word(&a, pos + 8).unwrap() as usize;
        }
        a.drain(12..pos);
        a[7] = 1;
        // A first, then SRV and TXT in additional records, PTR last.
        let mut other = vec![0,0,0x84,0,0,0,0,0,0,0,0,2];
        let e = Entry::new("Büro", ID.into(), 8789);
        put(&mut other, &e.instance);
        let mut target = vec![];
        put(&mut target, &e.target);
        other.extend([0,33,128,1,0,0,0,9,0,6 + target.len() as u8,0,0,0,0,0x22,0x55]);
        other.extend(target);
        other.extend([192,12,0,16,128,1,0,0,0,7,0,36,35]);
        other.extend(format!("id={ID}").bytes());
        let mut ptr = vec![0,0,0x84,0,0,0,0,1,0,0,0,0];
        put(&mut ptr, &e.service);
        ptr.extend([0,12,0,1,0,0,0,8,0,8,5,b'B',0xc3,0xbc,b'r',b'o',192,12]);
        for p in [&a, &other, &ptr] {
            cache.hear(p, REMOTE, LOCAL, MASK, now).unwrap();
        }
        assert_eq!(rows(&mut cache, now)[0].address, format!("{REMOTE}:8789"));
        assert!(rows(&mut cache, now + Duration::from_secs(7)).is_empty());
        assert_eq!(cache.0.len(), 3);
    }

    #[test]
    fn foreign_broken_and_self() {
        let now = Instant::now();
        let mut cache = Cache::default();
        let p = answer();
        for n in 0..p.len() {
            assert!(cache.hear(&p[..n], REMOTE, LOCAL, MASK, now).is_none());
        }
        assert!(cache.0.is_empty());
        for from in [Ipv4Addr::new(192,168,9,7), Ipv4Addr::new(8,8,8,8)] {
            cache.hear(&p, from, LOCAL, MASK, now);
            cache.hear(&Entry::new("A", ID.into(), 1).answer(from, None), REMOTE, LOCAL, MASK, now);
        }
        for (id, port) in [(ID.into(), 0), (ID.to_uppercase(), 1), ("0".repeat(31), 1), ("g".repeat(32), 1)] {
            cache.hear(&Entry::new("A", id, port).answer(REMOTE, None), REMOTE, LOCAL, MASK, now);
        }
        let mut foreign = answer();
        foreign[13] = b'x';
        cache.hear(&foreign, REMOTE, LOCAL, MASK, now);
        cache.hear(&Entry::new("A", ID.into(), 1).answer(LOCAL, None), REMOTE, LOCAL, MASK, now);
        assert!(rows(&mut cache, now).is_empty());
        cache.hear(&p, REMOTE, LOCAL, MASK, now);
        cache.hear(&p, LOCAL, LOCAL, MASK, now);
        assert!(rows(&mut cache, now).is_empty());
        for i in 0..p.len() {
            for byte in [0, 63, 64, 192, 255] {
                let mut bad = p.clone();
                bad[i] = byte;
                cache.hear(&bad, REMOTE, LOCAL, MASK, now);
            }
        }
    }

    #[test]
    fn bounds() {
        let now = Instant::now();
        let mut cache = Cache::default();
        for i in 0..1000 {
            let e = Entry::new(&format!("{i}{}", "ü".repeat(40)), format!("{i:016x}{i:016x}"), 1);
            cache.hear(&e.answer(REMOTE, None), REMOTE, LOCAL, MASK, now);
        }
        assert_eq!(cache.0.len(), 32);
        for i in 0..1000 {
            let from = Ipv4Addr::new(192, 168, 8, 2 + (i % 250) as u8);
            let e = Entry::new(&format!("{i}{}", "ü".repeat(40)), format!("{i:016x}{i:016x}"), 1);
            cache.hear(&e.answer(from, None), from, LOCAL, MASK, now);
        }
        assert!(cache.0.len() <= LIMIT * 8);
        let seen = rows(&mut cache, now);
        assert!(!seen.is_empty() && seen.len() <= LIMIT);
        assert!(seen.iter().all(|r| r.name.len() <= 63));
    }
}
