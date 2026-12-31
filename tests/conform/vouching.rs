// A paired phone lets a new device in. Loopback only.
use super::*;
use crate::{Live, Settings, ffi::*, tests::settings};
use std::{
    cell::RefCell,
    ffi::{CStr, CString, c_char},
    sync::{Mutex, MutexGuard},
    thread,
};

const CODE: &str = "12345678";
/// The host saves on a thread of its own, so a test's file is not its thread's.
struct Shared<T>(Mutex<T>);
impl<T> Shared<T> {
    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}
/// The host's file: what its prompt loads, adds to and saves.
static FILE: Shared<Option<Box<Settings>>> = Shared(Mutex::new(None));
static ADDED: Shared<Vec<String>> = Shared(Mutex::new(vec![]));
/// One test at a time has them, until its thread ends.
static TURN: Mutex<()> = Mutex::new(());
thread_local! {
    static MINE: RefCell<Option<MutexGuard<'static, ()>>> = const { RefCell::new(None) };
}
extern "C" fn prompt(event: i32, text: *const c_char, _: u32) -> i32 {
    if event != 6 {
        return 1;
    }
    FILE.with(|file| {
        let Some(file) = file else { return 0 };
        ADDED.with(|a| a.push(unsafe { CStr::from_ptr(text) }.to_str().unwrap().into()));
        i32::from(unsafe { live_add_viewer(file, text) } == 1)
    })
}
fn boxed(s: &Settings) -> Box<Settings> {
    let mut b = Box::new(settings(320, 240));
    b.store(s.credentials().unwrap()).unwrap();
    b
}
fn list(s: &Settings) -> String {
    serde_json::from_slice::<Vault>(s.credentials().unwrap()).unwrap().list()
}
/// A host that knows a phone, and where it listens.
fn paired() -> (Live, Box<Settings>, Box<Settings>, String) {
    let mut host = Live::new(true);
    live_pairing(&mut host, Some(prompt), 1);
    assert_eq!(unsafe { live_set_computer(&mut host, c"studio".as_ptr()) }, 1);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    host.listener.set(listener);
    let mut hs = Box::new(settings(320, 240));
    let phone = thread::spawn({
        let addr = addr.clone();
        move || {
            let mut s = Box::new(settings(320, 240));
            let mut live = Live::new(false);
            assert_eq!(unsafe { live_set_computer(&mut live, c"Duo".as_ptr()) }, 1);
            live.connect(&addr, CODE, "", "", &mut s).unwrap();
            s
        }
    });
    host.connect(&addr, CODE, "", "", &mut hs).unwrap();
    live_close(&mut host);
    let phone = phone.join().unwrap();
    MINE.set(Some(TURN.lock().unwrap_or_else(|e| e.into_inner())));
    FILE.with(|f| *f = Some(boxed(&hs)));
    ADDED.with(Vec::clear);
    (host, hs, phone, addr)
}
fn invite() -> Invite {
    Invite::at("Sam's TV", vec![Ipv4Addr::LOCALHOST]).unwrap()
}
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(8), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}
/// The settings the new device keeps for its only computer.
fn kept(text: &str) -> (serde_json::Value, Box<Settings>) {
    use base64ct::{Base64, Encoding};
    let all: serde_json::Value = serde_json::from_str(text).unwrap();
    let mut s = Box::new(settings(320, 240));
    s.store(&Base64::decode_vec(all["added"][0]["saved"].as_str().unwrap()).unwrap()).unwrap();
    (all, s)
}
fn connects(host: &mut Live, hs: &mut Settings, mut s: Box<Settings>, addr: &str) -> bool {
    let at = addr.to_owned();
    let viewer = thread::spawn(move || Live::new(false).connect(&at, "", "", "", &mut s).is_ok());
    let hosts = host.connect(addr, "", "", "", hs).is_ok();
    live_close(host);
    assert_eq!(viewer.join().unwrap(), hosts);
    hosts
}

#[test]
fn a_phone_lets_a_device_into_an_idle_host() {
    let (mut host, mut hs, phone, addr) = paired();
    let tv = invite();
    assert_eq!(tv.poll().0, WAITING);
    let text = tv.text();
    let at = addr.clone();
    // The phone, then the TV with what it was given, while the host waits
    // in one single open.
    let run = thread::spawn(move || {
        let vouch = Vouch::open(&text, "Duo").unwrap();
        assert_eq!(vouch.name, "Sams TV");
        until("the TV sees the phone", || tv.poll() == (LOOKING, "Duo".into()));
        vouch.add(phone.credentials().unwrap(), &at, "studio").unwrap();
        assert_eq!(vouch.add(phone.credentials().unwrap(), "8.8.8.8:1", "nix").unwrap_err().to_string(), "Can’t reach this computer.");
        assert!(vouch.finish());
        until("the TV has its pairings", || tv.poll().0 == DONE);
        let (all, mut s) = kept(&tv.poll().1);
        assert_eq!((&all["by"], &all["added"][0]["name"], &all["failed"][0]["name"]), (&"Duo".into(), &"studio".into(), &"nix".into()));
        assert_eq!(all["added"][0]["addresses"], serde_json::json!([at]));
        let again = boxed(&s);
        Live::new(false).connect(&at, "", "", "", &mut s).unwrap();
        again
    });
    host.connect(&addr, "", "", "", &mut hs).unwrap();
    live_close(&mut host);
    let tv = run.join().unwrap();
    let names = list(&hs);
    assert!(names.contains("Sams TV (added by Duo)\n") && names.lines().count() == 2, "{names}");
    assert_eq!(FILE.with(|f| list(f.as_ref().unwrap()).lines().count()), 2, "saved at once");
    let news = host.gate.ledger.news();
    assert_eq!((news.len(), &news[0].name[..], &news[0].by[..]), (1, "Sams TV", "Duo"));
    // Its first connection already checks both fingerprints: the secret
    // alone opens nothing.
    let mut stolen: Vault = serde_json::from_slice(tv.credentials().unwrap()).unwrap();
    let other = laminar_net::identity().unwrap();
    (stolen.cert, stolen.key) = (other.certificate, other.private_key);
    let mut s = Box::new(settings(320, 240));
    s.store(&serde_json::to_vec(&stolen).unwrap()).unwrap();
    assert!(!connects(&mut host, &mut hs, s, &addr));
    let mut false_host: Vault = serde_json::from_slice(tv.credentials().unwrap()).unwrap();
    false_host.current.pin = own_pin(b"another");
    let mut s = Box::new(settings(320, 240));
    s.store(&serde_json::to_vec(&false_host).unwrap()).unwrap();
    let at = addr.clone();
    let viewer = thread::spawn(move || Live::new(false).connect(&at, "", "", "", &mut s).is_ok());
    let _ = host.connect(&addr, "", "", "", &mut hs);
    live_close(&mut host);
    assert!(!viewer.join().unwrap());
    assert!(connects(&mut host, &mut hs, tv, &addr));
}

#[test]
fn a_phone_lets_a_device_in_during_its_session() {
    let (mut host, mut hs, phone, addr) = paired();
    let at = addr.clone();
    let mut mine = boxed(&phone);
    let viewer = thread::spawn(move || {
        let mut live = Live::new(false);
        live.connect(&at, "", "", "", &mut mine).unwrap();
        let tv = invite();
        let vouch = Vouch::open(&tv.text(), "Duo").unwrap();
        let grant = thread::spawn(move || {
            // Twice, as after a lost answer: the same device, listed once.
            vouch.add(phone.credentials().unwrap(), &at, "studio").unwrap();
            vouch.add(phone.credentials().unwrap(), &at, "studio").unwrap();
        });
        while !grant.is_finished() {
            live.step().unwrap();
            thread::sleep(Duration::from_millis(1));
        }
        grant.join().unwrap();
    });
    host.connect(&addr, "", "", "", &mut hs).unwrap();
    let session = host.session;
    until("the grant", || {
        host.step().unwrap();
        viewer.is_finished()
    });
    viewer.join().unwrap();
    let saved = host.pairings.clone().unwrap();
    let now: Vault = serde_json::from_slice(&saved).unwrap();
    assert_eq!((host.session, now.contacts().count()), (session, 2));
    assert_eq!(FILE.with(|f| list(f.as_ref().unwrap())), now.list());
}

#[test]
fn a_host_that_takes_no_devices_refuses_and_an_old_one_is_named() {
    let (mut host, mut hs, phone, addr) = paired();
    let before = hs.credentials().unwrap().to_vec();
    FILE.with(|f| *f = None);
    let old = TcpListener::bind("127.0.0.1:0").unwrap();
    let old_at = old.local_addr().unwrap().to_string();
    let closes = thread::spawn(move || drop(old.accept()));
    let mine = boxed(&phone);
    let run = thread::spawn({
        let addr = addr.clone();
        move || {
            let tv = invite();
            let vouch = Vouch::open(&tv.text(), "Duo").unwrap();
            let why = |at: &str| vouch.add(phone.credentials().unwrap(), at, "x").unwrap_err().to_string();
            assert_eq!(why(&addr), ASK_OFF);
            assert_eq!(why(&old_at), OLD_HOST);
            // Ends the host's wait.
            Live::new(false).connect(&addr, "", "", "", &mut boxed(&mine)).unwrap();
        }
    });
    host.connect(&addr, "", "", "", &mut hs).unwrap();
    run.join().unwrap();
    closes.join().unwrap();
    assert_eq!(hs.credentials().unwrap(), before);
    assert!(host.gate.ledger.news().is_empty());
}

/// What verify says to a phone that sends this.
fn checked(change: impl FnOnce(&mut Voucher, [&[u8]; 2], &Vault)) -> Result<Vouched> {
    let host_id = laminar_net::identity().unwrap();
    let phone_id = laminar_net::identity().unwrap();
    let host_pin = own_pin(&host_id.certificate);
    let contact = |pin: String| Contact { pin, secret: vec![5; 32], id: 7, name: "Duo".into(), ..Default::default() };
    let host = Vault { cert: host_id.certificate, key: host_id.private_key, current: contact(own_pin(&phone_id.certificate)), others: vec![], wake: vec![] };
    let phone = Vault { cert: phone_id.certificate, key: phone_id.private_key, current: contact(host_pin), others: vec![], wake: vec![] };
    let saved = serde_json::to_vec(&host).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let check = thread::spawn(move || verify(listener.accept().unwrap().0, &saved));
    let (state, mine) = laminar_code::begin(&[5; 32], false, GRANT.0, GRANT.1);
    tcp.write_all(&[b"G", &7u64.to_be_bytes()[..], &mine].concat()).unwrap();
    let mut theirs = [0; 33];
    tcp.read_exact(&mut theirs).unwrap();
    let mut channel = Channel::new(tcp, &state.finish(&theirs).unwrap(), false).unwrap();
    let mut v = Voucher { cert: phone.cert.clone(), sig: vec![], pin: own_pin(b"the new device"), name: "TV".into() };
    sign(&mut v, [&mine, &theirs], &phone, &phone.current.pin);
    change(&mut v, [&mine, &theirs], &phone);
    channel.send(&v).unwrap();
    check.join().unwrap()
}
fn sign(v: &mut Voucher, halves: [&[u8]; 2], phone: &Vault, host_pin: &str) {
    let key = SigningKey::from_pkcs8_der(&phone.key).unwrap();
    let sig: Signature = key.sign(&statement(halves, host_pin, 7, &v.pin, &v.name));
    v.sig = sig.to_bytes().to_vec();
}

#[test]
fn only_the_phones_own_signature_for_this_exchange_counts() {
    assert!(checked(|_, _, _| {}).is_ok());
    let fails = |why: &str, change: &dyn Fn(&mut Voucher, [&[u8]; 2], &Vault)| {
        let e = checked(|v, h, p| change(v, h, p)).err().unwrap_or_else(|| panic!("{why} passed"));
        eprintln!("{why}: {e:#}");
    };
    fails("no signature", &|v, _, _| v.sig.clear());
    fails("another device", &|v, _, _| v.pin = own_pin(b"a stranger's"));
    fails("another name", &|v, _, _| v.name = "Duo".into());
    fails("for another exchange", &|v, h, p| sign(v, [h[0], &[0; 33]], p, &p.current.pin));
    fails("for another computer", &|v, h, p| sign(v, h, p, &own_pin(b"nix")));
    fails("the phone itself", &|v, h, p| {
        v.pin = own_pin(&p.cert);
        sign(v, h, p, &p.current.pin)
    });
    fails("no fingerprint", &|v, h, p| {
        v.pin = "sha-256 00".into();
        sign(v, h, p, &p.current.pin)
    });
    // The secret alone, with a certificate of the thief's own.
    fails("another certificate", &|v, h, p| {
        let id = laminar_net::identity().unwrap();
        let thief = Vault { cert: id.certificate, key: id.private_key, current: Contact::default(), others: vec![], wake: vec![] };
        v.cert = thief.cert.clone();
        sign(v, h, &thief, &p.current.pin)
    });
}

#[test]
fn a_qr_code_holds_only_addresses_a_phone_may_dial() {
    let card = |at: &[[u8; 4]]| Card { key: [1; 16], pin: [2; 32], port: 5000, at: at.iter().map(|a| Ipv4Addr::from(*a)).collect() };
    for n in 1..=8 {
        let ok = card(&vec![[192, 168, 1, n as u8]; n]);
        assert_eq!(Card::parse(&ok.text()), Some(ok.clone()));
        assert!(ok.text().bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b':'));
    }
    assert!(Card::parse(&card(&[[8, 8, 8, 8]]).text()).is_none());
    assert!(Card::parse(&card(&[[192, 168, 1, 2], [1, 1, 1, 1]]).text()).is_none());
    assert!(Card::parse(&card(&[]).text()).is_none());
    assert!(Card::parse(&card(&[[10, 0, 0, 1]; 9]).text()).is_none());
    for text in ["", "LAMINAR:", "https://example.com", "LAMINAR:A", "LAMINAR:aaaa", &"LAMINAR:".repeat(40)] {
        assert_eq!(Vouch::open(text, "Duo").err().unwrap().to_string(), NOT_QR);
    }
    let tv = invite();
    let (n, dark) = tv.squares().unwrap();
    assert!(n * n == dark.len() && (21..=41).contains(&n) && dark[0], "{n}");
}

#[test]
fn a_qr_code_is_for_one_phone_that_read_it() {
    let tv = invite();
    // Someone who only knows the address and port learns nothing.
    let guess = Card { key: [0; 16], ..tv.card.clone() };
    assert_eq!(Vouch::open(&guess.text(), "X").err().unwrap().to_string(), GONE);
    assert_eq!(tv.poll().0, WAITING);
    // A phone that leaves without Allow frees the code for the next try.
    let first = Vouch::open(&tv.text(), "Duo").unwrap();
    until("the first phone", || tv.poll().0 == LOOKING);
    let second = Vouch::open(&tv.text(), "Other").unwrap();
    assert!(!second.finish());
    drop(first);
    until("the seat is free", || tv.poll().0 == WAITING);
    let third = Vouch::open(&tv.text(), "Duo").unwrap();
    assert!(third.finish());
    until("done", || tv.poll().0 == DONE);
    // Used up.
    assert_eq!(Vouch::open(&tv.text(), "Duo").err().unwrap().to_string(), NO_DEVICE);
    // Closing the page ends it for a phone that looks at it.
    let tv = invite();
    let phone = Vouch::open(&tv.text(), "Duo").unwrap();
    drop(tv);
    assert!(!phone.finish());
}

#[test]
fn a_removed_device_takes_those_it_let_in_along() {
    let contact = |id: u64, by: u64| Contact { pin: format!("{id}"), secret: vec![0; 32], id, by, name: format!("d{id}"), ..Default::default() };
    let vault = || Vault { cert: vec![], key: vec![], current: contact(1, 0), others: vec![contact(2, 1), contact(3, 2), contact(4, 0)], wake: vec![] };
    let mut s = Box::new(settings(320, 240));
    let mut fresh = || {
        s.store(&serde_json::to_vec(&vault()).unwrap()).unwrap();
        boxed(&s)
    };
    let id = CString::new(format!("{:016x}", 1)).unwrap();
    let mut names = [0; 8192];
    let mut both = fresh();
    assert_eq!(unsafe { live_viewer_added(&both, id.as_ptr(), names.as_mut_ptr()) }, 1);
    assert_eq!(unsafe { CStr::from_ptr(names.as_ptr()) }, c"d2\nd3\n");
    assert_eq!(unsafe { live_remove_viewer(&mut both, id.as_ptr()) }, 1);
    assert_eq!(list(&both), "0000000000000004  d4\n");
    let mut only = fresh();
    assert_eq!(unsafe { live_remove_viewer_only(&mut only, id.as_ptr()) }, 1);
    assert_eq!(list(&only).lines().count(), 3);
    assert!(list(&only).contains("d3 (added by d2)\n") && list(&only).contains("d2\n"));
}

/// A computer full of containers still says where a phone can reach it.
#[test]
fn a_qr_code_has_room_for_the_addresses_that_count() {
    let ip = |a: &str| a.parse::<Ipv4Addr>().unwrap();
    let mut all: Vec<_> = (17..32).map(|n| (false, Ipv4Addr::new(172, n, 0, 1))).collect();
    all.extend([(false, ip("100.64.0.12")), (false, ip("127.0.0.1")), (false, ip("8.8.8.8")), (true, ip("192.168.1.20")), (false, ip("10.0.3.1"))]);
    let at = best(all.into_iter());
    assert_eq!(at[..4], [ip("192.168.1.20"), ip("100.64.0.12"), ip("10.0.3.1"), ip("172.17.0.1")]);
    assert_eq!(at.len(), ADDRESSES);
    // The home network can be in that range too.
    let at = best([(false, ip("10.0.0.2")), (true, ip("172.20.1.5"))].into_iter());
    assert_eq!(at, [ip("172.20.1.5"), ip("10.0.0.2")]);
}

/// A phone removed at the host lets nobody in, even if the engine still
/// waits with the pairings from before.
#[test]
fn a_removed_phone_lets_nobody_in() {
    let contact = Contact { pin: own_pin(b"tv"), secret: vec![0; 32], id: 9, by: 7, ..Default::default() };
    let file = Vault { cert: vec![], key: vec![], current: Contact { id: 8, pin: "x".into(), ..Default::default() }, others: vec![], wake: vec![] };
    let added = Added { name: "TV".into(), by: "Duo".into(), contact, again: false };
    assert_eq!(added.store(&serde_json::to_vec(&file).unwrap()).unwrap_err().to_string(), FORGOTTEN);
}

/// The phone leaves before it hears yes. Asking again replaces what it never
/// got, in the engine and in the host's file.
#[test]
fn a_lost_answer_leaves_one_pairing() {
    let (mut host, mut hs, phone, addr) = paired();
    let run = thread::spawn(move || {
        let vault: Vault = serde_json::from_slice(phone.credentials().unwrap()).unwrap();
        let mut tcp = TcpStream::connect(&addr).unwrap();
        let (state, mine) = laminar_code::begin(&vault.current.secret, false, GRANT.0, GRANT.1);
        let by = vault.current.id;
        tcp.write_all(&[b"G", &by.to_be_bytes()[..], &mine].concat()).unwrap();
        let mut theirs = [0; 33];
        tcp.read_exact(&mut theirs).unwrap();
        let mut channel = Channel::new(tcp, &state.finish(&theirs).unwrap(), false).unwrap();
        let tv = invite();
        let vouch = Vouch::open(&tv.text(), "Duo").unwrap();
        let said = statement([&mine, &theirs], &vault.current.pin, by, &vouch.pin, &vouch.name);
        let sig: Signature = SigningKey::from_pkcs8_der(&vault.key).unwrap().sign(&said);
        let v = Voucher { cert: vault.cert.clone(), sig: sig.to_bytes().to_vec(), pin: vouch.pin.clone(), name: vouch.name.clone() };
        channel.send(&v).unwrap();
        drop(channel);
        thread::sleep(Duration::from_millis(300));
        vouch.add(phone.credentials().unwrap(), &addr, "studio").unwrap();
        assert!(vouch.finish());
        until("the TV has its pairings", || tv.poll().0 == DONE);
        let (_, mut s) = kept(&tv.poll().1);
        Live::new(false).connect(&addr, "", "", "", &mut s).unwrap();
        addr
    });
    let at = host.listener.local_addr().unwrap().to_string();
    host.connect(&at, "", "", "", &mut hs).unwrap();
    live_close(&mut host);
    run.join().unwrap();
    assert_eq!(list(&hs).lines().count(), 2, "{}", list(&hs));
    assert_eq!(FILE.with(|f| list(f.as_ref().unwrap())).lines().count(), 2);
    assert_eq!(ADDED.with(|a| a.len()), 2, "both asks reached the host");
}

/// A host whose save fails says so, and keeps what it had.
#[test]
fn a_failed_save_lets_nobody_in() {
    extern "C" fn unsaved(event: i32, _: *const c_char, _: u32) -> i32 {
        if event == 6 { -1 } else { 1 }
    }
    let (mut host, mut hs, phone, addr) = paired();
    live_pairing(&mut host, Some(unsaved), 1);
    let before = hs.credentials().unwrap().to_vec();
    let at = addr.clone();
    let run = thread::spawn(move || {
        let tv = invite();
        let vouch = Vouch::open(&tv.text(), "Duo").unwrap();
        let why = vouch.add(phone.credentials().unwrap(), &at, "x").unwrap_err().to_string();
        Live::new(false).connect(&at, "", "", "", &mut boxed(&phone)).unwrap();
        why
    });
    host.connect(&addr, "", "", "", &mut hs).unwrap();
    live_close(&mut host);
    assert_eq!(run.join().unwrap(), ASK_UNSAVED);
    assert_eq!(hs.credentials().unwrap(), before);
    assert!(host.gate.ledger.news().is_empty());
}

#[test]
fn a_crowded_host_says_so() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut checks = Checks::default();
    let dial = || {
        let mut tcp = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        tcp.write_all(&[b'G'; 42]).unwrap();
        let s = listener.accept().unwrap().0;
        s.peek(&mut [0; 42]).unwrap();
        (tcp, s)
    };
    let (id, vault) = (laminar_net::identity().unwrap(), Contact { id: u64::from_be_bytes([b'G'; 8]), secret: vec![5; 32], ..Default::default() });
    let saved = serde_json::to_vec(&Vault { cert: id.certificate, key: id.private_key, current: vault, others: vec![], wake: vec![] }).unwrap();
    let mut open = vec![];
    for _ in 0..PER_ADDRESS {
        let (tcp, s) = dial();
        checks.begin(s, &saved);
        open.push(tcp);
    }
    let (mut tcp, s) = dial();
    checks.begin(s, &saved);
    let mut said = [0; 33];
    tcp.read_exact(&mut said).unwrap();
    assert_eq!(said, LATER);
}

/// A viewer without a name still isn't a code typed on the host.
#[test]
fn only_a_typed_code_counts_as_one() {
    let added = |by: u64| {
        let contact = serde_json::json!({"pin": "", "id": 7, "name": "TV", "by": by, "secret": []});
        CString::new(serde_json::json!({"name": "TV", "by": "", "contact": contact}).to_string()).unwrap()
    };
    let by_code = |a: &CStr| unsafe { crate::ffi::live_added_by_code(a.as_ptr()) };
    assert!(by_code(&added(0)) && !by_code(&added(5)) && !by_code(c"no"));
}

/// A phone asks again for a device whose first answer it never got. Removed meanwhile, that
/// one isn't let in again. And one that is on file stays, although who let it in is gone.
#[test]
fn a_removed_device_is_not_let_in_again() {
    let at = |id, by, pin: &str| Contact { id, by, pin: pin.into(), secret: vec![0; 32], ..Default::default() };
    let vault = |others| serde_json::to_vec(&Vault { cert: vec![], key: vec![], current: at(7, 0, "phone"), others, wake: vec![] }).unwrap();
    let tv = |again| Added { name: "TV".into(), by: "Duo".into(), contact: at(9, 7, "tv"), again };
    assert!(tv(true).store(&vault(vec![at(9, 7, "tv")])).is_ok() && tv(false).store(&vault(vec![])).is_ok());
    assert_eq!(tv(true).store(&vault(vec![])).unwrap_err().to_string(), GONE);
    let without = serde_json::to_vec(&Vault { cert: vec![], key: vec![], current: at(8, 0, "x"), others: vec![], wake: vec![] }).unwrap();
    assert!(tv(false).store(&without).is_err());
    assert!(serde_json::from_slice::<Vault>(&tv(false).put(&without).unwrap()).unwrap().has(9));
}

/// The same request, but the device is removed while it waits behind another's save.
#[test]
fn an_old_request_brings_no_removed_device_back() {
    let (mut host, mut hs, phone, addr) = paired();
    let tv = invite();
    let id = std::cell::Cell::new(0);
    // Once, so that it is there.
    let ask = |phone: &Settings, tv: &Invite| {
        let (saved, text, addr) = (phone.credentials().unwrap().to_vec(), tv.text(), addr.clone());
        thread::spawn(move || {
            let vouch = Vouch::open(&text, "Duo").unwrap();
            vouch.add(&saved, &addr, "studio").map(|_| vouch.finish()).map_err(|e| e.to_string())
        })
    };
    let current = hs.credentials().unwrap().to_vec();
    let checked = |host: &mut Live, saved: &[u8]| {
        let (tcp, _) = loop {
            if let Ok(s) = host.listener.accept() { break s }
            thread::sleep(Duration::from_millis(2));
        };
        thread::sleep(Duration::from_millis(100));
        host.gate.vouches.begin(tcp, saved);
        loop {
            if let Some(v) = host.gate.vouches.next() { break v }
            thread::sleep(Duration::from_millis(2));
        }
    };
    let first = ask(&phone, &tv);
    let mut v = checked(&mut host, &current);
    let (with, added) = v.admit(&current).unwrap();
    id.set(added.id());
    drop(v);
    let _ = first.join().unwrap();
    let again = ask(&phone, &tv);
    let mut v = checked(&mut host, &with);
    assert_eq!(v.admit(&current).err().unwrap().to_string(), GONE, "removed while it waited");
    let (_, added) = v.admit(&with).unwrap();
    assert!(added.again && added.id() == id.get());
    drop(v);
    let _ = again.join().unwrap();
    // A request from before the first save: its check knew of no such device either.
    let early = ask(&phone, &tv);
    let mut v = checked(&mut host, &current);
    v.lets_in();
    assert_eq!(v.admit(&current).err().unwrap().to_string(), GONE, "let in, and removed again");
    assert!(v.admit(&with).is_ok(), "still there: its answer got lost");
    v.let_nobody_in();
    assert!(v.admit(&current).is_ok(), "the save failed");
    v.lets_in();
    drop(v);
    let _ = early.join().unwrap();
    // A repeated request whose save failed because the device was removed in the meantime.
    let repeated = ask(&phone, &tv);
    let mut v = checked(&mut host, &with);
    v.lets_in();
    v.let_nobody_in();
    assert_eq!(v.admit(&current).err().unwrap().to_string(), GONE, "an earlier one was saved");
    drop(v);
    let _ = repeated.join().unwrap();
    // The next request comes afterwards, and knows of nothing.
    let late = ask(&phone, &tv);
    assert_eq!(checked(&mut host, &current).admit(&current).err().unwrap().to_string(), GONE);
    let _ = late.join().unwrap();
    hs.length = 0;
}

/// A wrong code is over at once, also while the save of another device hangs.
#[test]
fn a_hanging_save_holds_up_no_wrong_code() {
    extern "C" fn hangs(event: i32, _: *const c_char, _: u32) -> i32 {
        if event == 6 { thread::sleep(Duration::from_secs(3)); }
        1
    }
    let (mut host, hs, phone, addr) = paired();
    let (tv, current) = (invite(), hs.credentials().unwrap().to_vec());
    live_pairing(&mut host, Some(hangs), 1);
    let (saved, text) = (phone.credentials().unwrap().to_vec(), tv.text());
    let asks = thread::spawn(move || Vouch::open(&text, "Duo").unwrap().add(&saved, &addr, "studio").map_err(|e| e.to_string()));
    let (tcp, _) = loop {
        if let Ok(s) = host.listener.accept() { break s }
        thread::sleep(Duration::from_millis(2));
    };
    thread::sleep(Duration::from_millis(100));
    host.gate.vouches.begin(tcp, &current);
    let mut step = |host: &mut Live| while let Some(next) = host.saves() {
        host.saving(next, &current, |_| Ok(()));
    };
    until("the save", || { step(&mut host); host.saving.device().is_some() });
    host.saving.check("1234".into(), Ipv4Addr::LOCALHOST.into(), crate::gate::Opener::of(Ipv4Addr::LOCALHOST.into(), Ipv4Addr::LOCALHOST.into()), |_| Err(anyhow::anyhow!("wrong")));
    assert!(host.saving.coded());
    until("the wrong code", || { step(&mut host); !host.saving.coded() });
    assert!(host.saving.device().is_some(), "the save still hangs");
    until("the save's end", || { step(&mut host); host.saving.device().is_none() });
    assert_eq!(asks.join().unwrap(), Ok(()));
}
