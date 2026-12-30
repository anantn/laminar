//! The ordinary host reads only the public half in the installed service folder.
use super::*;
use crate::share::Login;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
#[cfg(windows)]
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

#[cfg(windows)]
fn sid() -> Option<String> {
    let (mut token, mut text) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut user, mut size) = ([0u64; 32], 0);
    // The SID belongs to user. Convert it before that buffer goes away.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let ok = GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut size);
        CloseHandle(token);
        if ok == 0 || ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text) == 0 {
            return None;
        }
        let sid = windows::core::PWSTR(text).to_string().ok();
        LocalFree(text.cast());
        sid
    }
}

#[cfg(windows)]
fn folder() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
        let value = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(value?).join("Laminar"))
    }
}

#[cfg(windows)]
pub(super) fn account() -> Result<PathBuf> {
    let home = folder()?;
    let root = home.join("Paired");
    let dir = root.join(sid().ok_or_else(|| anyhow::anyhow!("no user"))?);
    for path in [&home, &root, &dir] {
        let m = path.symlink_metadata()?;
        ensure!(m.is_dir() && m.file_attributes() & 0x400 == 0, "unsafe login directory");
    }
    // Closed when the switch went off while a program had a file in it open.
    fs::read_dir(&dir)?;
    Ok(dir)
}

#[cfg(windows)]
pub(crate) fn offer() -> Option<(Value, bool)> {
    if !CONTROL.load(Ordering::Acquire) {
        return None;
    }
    let dir = account().ok()?;
    let path = dir.parent()?.parent()?.join("pc.json");
    let m = path.symlink_metadata().ok()?;
    if !m.is_file() || m.file_attributes() & 0x400 != 0 || m.len() > 1024 {
        return None;
    }
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(1025).read_to_end(&mut bytes).ok()?;
    read_pc(&bytes)
}

fn read_pc(bytes: &[u8]) -> Option<(Value, bool)> {
    let mut value: Value = serde_json::from_slice(bytes).ok()?;
    let version = value.as_object_mut()?.remove("version");
    locked::LoginOffer::checked(&value)?;
    Some((value, version.and_then(|v| v.as_u64()).is_some_and(|v| v >= 6)))
}

// An indication for the UI and the sealed Hello. Only the hand grants access.
#[cfg(windows)]
fn grants() -> Option<(allow::Grants, String)> {
    let dir = account().ok()?;
    let owner = dir.file_name()?.to_str()?.to_owned();
    let bytes = fs::read(dir.parent()?.parent()?.join(allow::PROMPTS)).ok()?;
    Some((allow::Grants::read(&bytes).ok()?, owner))
}

fn right(list: &allow::Grants, sid: &str, device: &crate::pair::Contact) -> locked::Prompts {
    use locked::Prompts;
    let Some(key) = locked::public(&device.login_key) else { return Prompts::Off };
    let Some(d) = list.prompts().iter().find(|d| d.owner == sid && d.key == key) else { return Prompts::Off };
    // An entry never changes: one without a key stays so, also when the device has got a screen lock since.
    if d.person == laminar_locked::person::Offer::Bare { return Prompts::Bare; }
    if d.person == device.person { Prompts::Sign } else { Prompts::Changed }
}

#[cfg(windows)]
pub(crate) fn prompts(device: &crate::pair::Contact, on: bool) -> locked::Prompts {
    if on && let Some((list, sid)) = grants() { return right(&list, &sid, device); }
    locked::Prompts::Off
}

#[cfg(windows)]
pub(super) fn status(vault: &Vault) -> Login {
    let Some((list, sid)) = grants() else { return Login::default() };
    let mut status = devices(vault, &list, &sid);
    if !status.approved.is_empty() && offer().is_none() {
        status.approved.clear();
    }
    status
}

fn devices(vault: &Vault, list: &allow::Grants, sid: &str) -> Login {
    let mut status = Login::default();
    for d in vault.contacts() {
        let id = format!("{:016x}", d.id);
        if locked::public(&d.login_key).is_none() {
            if d.needs_login() { status.pending.push(id); }
            continue;
        }
        match right(list, sid, d) {
            locked::Prompts::Sign | locked::Prompts::Bare if !d.legacy() && !d.person.pending() => {
                if vault.contacts().filter(|other| other.id == d.id).count() == 1 {
                    status.approved.push(id);
                }
            }
            locked::Prompts::Off if d.person.pending() => status.pending.push(id),
            locked::Prompts::Off => { status.keys.insert(id, d.login_key.clone()); }
            _ => {}
        }
    }
    status
}

#[test]
fn administrator_access_on_and_update_cover_ready_devices_and_keep_approvals() {
    use allow::login::{Change, Pairing, encode};
    use base64ct::{Base64, Encoding};
    use laminar_locked::{line::Key, person::Offer};

    let [a, b, c, d] = std::array::from_fn(|_| Key::new().public);
    let chip = Offer::Rsa(Base64::encode_string(include_bytes!("../../../locked/tests/rsa.der")));
    let vault: Vault = serde_json::from_value(json!({
        "key":[], "cert":[], "pin":"a", "secret":[], "id":1, "name":"Phone",
        "login_key":encode(&a), "person":"Bare", "others":[
            {"pin":"b","secret":[],"id":2,"name":"Phone","login_key":encode(&b),"person":chip},
            {"pin":"c","secret":[],"id":3,"name":"Phone","login_key":encode(&c)},
            {"pin":"d","secret":[],"id":4,"name":"Browser","login_key":encode(&d),"person":"Bare"},
            {"pin":"page","secret":[],"id":5,"name":"Phone"},
            {"pin":"vouched","secret":[],"id":6,"by":1,"name":"Phone"}
        ]
    })).unwrap();
    let paired = |key, person| Pairing { key, person, name: "Phone".into() };
    let mut list = allow::Grants::default();
    list.update(Change::On("A"), |_| Some(vec![paired(a, Offer::Bare)])).unwrap();
    let first = list.prompts()[0].clone();
    let status = || json!({"pending":["0000000000000003","0000000000000006"], "keys":{}});
    let mut before = status();
    before["approved"] = json!(["0000000000000001"]);
    before["keys"] = json!({"0000000000000002":encode(&b), "0000000000000004":encode(&d)});
    assert_eq!(json!(devices(&vault, &list, "A")), before);
    let mut reads = 0;
    list.update(Change::On("A"), |_| {
        reads += 1;
        Some(vec![paired(a, Offer::Pending), paired(b, chip.clone()), paired(c, Offer::Pending), paired(d, Offer::Bare)])
    }).unwrap();
    assert_eq!(reads, 1);
    assert_eq!(list.prompts()[0], first);
    assert_eq!(list.prompts().iter().map(|p| p.key).collect::<Vec<_>>(), [a, b, d]);
    let mut after = status();
    after["approved"] = json!(["0000000000000001", "0000000000000002", "0000000000000004"]);
    assert_eq!(json!(devices(&vault, &list, "A")), after);
    list.update(Change::Clean, |_| Some(vec![paired(a, Offer::Bare), paired(c, Offer::Pending), paired(d, Offer::Bare)])).unwrap();
    assert_eq!(list.prompts().iter().map(|p| p.key).collect::<Vec<_>>(), [a, d]);
}

#[cfg(test)]
mod update {
    use super::*;
    use crate::share::Status;
    use allow::login::{Change, Pairing, encode};
    use base64ct::{Base64, Encoding};
    use laminar_locked::{line::Key, person::Offer};

    // Same display names, different pairings. Pass through both JSON boundaries.
    fn sharing(live: &[u64], control: bool, changed: bool) -> bool {
        let [a, b, c] = std::array::from_fn(|_| Key::new().public);
        let chip = Offer::Rsa(Base64::encode_string(include_bytes!("../../../locked/tests/rsa.der")));
        let person = if changed { Offer::Bare } else { chip.clone() };
        let vault: Vault = serde_json::from_value(json!({
            "key":[], "cert":[], "pin":"a", "secret":[], "id":1, "name":"Phone",
            "login_key":encode(&a), "person":"Bare", "others":[
                {"pin":"b","secret":[],"id":2,"name":"Phone","login_key":encode(&b),"person":person},
                {"pin":"c","secret":[],"id":3,"name":"Phone","login_key":encode(&c),"person":"Bare"}
            ]
        })).unwrap();
        let mut list = allow::Grants::default();
        list.update(Change::On("A"), |_| Some(vec![
            Pairing { key: a, person: Offer::Bare, name: "Phone".into() },
            Pairing { key: b, person: chip.clone(), name: "Phone".into() },
        ])).unwrap();
        let rows: Vec<_> = vault.contacts().map(|d| json!({
            "id":format!("{:016x}", d.id), "name":d.name, "live":live.contains(&d.id)
        })).collect();
        let mut host = json!({
            "state":"streaming", "viewer":"Phone", "controlling":control, "login_possible":true,
            "login_status":devices(&vault, &list, "A"), "devices":rows,
        });
        let status = Status::from_host(&host.to_string()).unwrap();
        assert!(json!(status)["login_status"].get("approved").is_none());
        host["viewer"] = Value::Null;
        assert!(!Status::from_host(&host.to_string()).unwrap().can_answer);
        json!(status)["can_answer"].as_bool().unwrap_or(false)
    }

    #[test]
    fn approved_viewer() {
        assert!(sharing(&[1], true, false));
        assert!(sharing(&[2], true, false));
        assert!(!sharing(&[2], false, false));
    }
    #[test]
    fn paired_only() {
        assert!(sharing(&[1], true, false));
        assert!(!sharing(&[3], true, false));
    }
    #[test]
    fn changed_person_key() {
        assert!(sharing(&[2], true, false));
        assert!(!sharing(&[2], true, true));
    }
    #[test]
    fn no_viewer() {
        assert!(sharing(&[1], true, false));
        assert!(!sharing(&[], true, false));
    }
    #[test]
    fn two_viewers() {
        assert!(sharing(&[1, 2], true, false));
        assert!(!sharing(&[1, 3], true, false));
    }
}

#[test]
fn version_5_login_files() {
    let pc: Value = serde_json::from_slice(include_bytes!("../../../locked/tests/v5/pc.json")).unwrap();
    for (version, desk) in [(None, false), (Some(5), false), (Some(6), true), (Some(7), true)] {
        let mut offer = pc.clone();
        if let Some(n) = version { offer["version"] = json!(n); }
        assert_eq!(read_pc(&serde_json::to_vec(&offer).unwrap()), Some((pc.clone(), desk)));
    }
    assert!(read_pc(br#"{"version":6,"port":8795}"#).is_none());
    assert!(locked::LoginOffer::checked(&pc).is_some());
    let grants = allow::Grants::read(include_bytes!("../../../locked/tests/v5/prompts.json")).unwrap();
    let old = include_bytes!("../../../locked/tests/v5/paired.json");
    let devices = allow::login::windows(old).unwrap();
    let mut records = vec![];
    for (i, d) in devices.iter().enumerate() {
        let mut contact = crate::pair::Contact::default();
        contact.name = d.name.clone();
        contact.login_key = allow::login::encode(&d.key);
        contact.person = d.person.clone();
        assert_eq!(right(&grants, "S-1-5-21-7", &contact),
            if i == 0 { locked::Prompts::Bare } else { locked::Prompts::Sign });
        assert_eq!(right(&grants, "S-1-5-21-8", &contact), locked::Prompts::Off);
        records.push(pairing(&contact, &contact.name, true).unwrap());
    }
    assert_eq!(paired(&records).unwrap(), old);
}

// The main Windows host serves one viewer at a time. The authenticated
// contact stays fixed even when a pairing made meanwhile heads the vault.
fn controlling(vault: &Vault, id: u64) -> Option<[u8; 32]> {
    let mut matches = vault.contacts().filter(|d| d.id == id && !d.legacy());
    let key = locked::public(&matches.next()?.login_key)?;
    matches.next().is_none().then_some(key)
}

#[cfg(windows)]
struct Session {
    viewer: Option<(u64, [u8; 32], usize)>,
    open: Option<([u8; 48], fs::File)>,
    started: bool,
}
#[cfg(windows)]
static SESSION: Mutex<Session> = Mutex::new(Session { viewer: None, open: None, started: false });

#[cfg(windows)]
impl Session {
    fn update(&mut self, dir: Option<&Path>, vault: Option<&Vault>) {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
        let Some(dir) = dir else { self.open = None; return };
        let path = dir.join(allow::SESSION);
        if !std::mem::replace(&mut self.started, true) {
            let _ = fs::remove_file(&path);
        }
        let record = self.viewer.and_then(|(id, key, monitor)| {
            if controlling(vault?, id)? != key { return None; }
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            unsafe { GetMonitorInfoW(HMONITOR(monitor as _), &mut info) }.ok().ok()?;
            let r = info.rcMonitor;
            Some(allow::session(&key, [r.left, r.top, r.right, r.bottom]))
        });
        if self.open.as_ref().map(|(b, _)| *b) != record {
            self.open = None;
            self.open = record.and_then(|b| seat::publish(&path, &b).ok().map(|file| (b, file)));
        }
    }
}

#[cfg(windows)]
pub(super) fn refresh(dir: Option<&Path>, saved: Option<&[u8]>, control: bool) {
    let mut session = SESSION.lock().unwrap();
    if !control { session.viewer = None; }
    let vault = session.viewer.and_then(|_| serde_json::from_slice(saved?).ok());
    session.update(dir, vault.as_ref());
}

/// Main Windows host only. Zero ends control before display teardown.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn live_login_display(live: &crate::Live, monitor: usize) {
    let mut session = SESSION.lock().unwrap();
    session.open = None;
    session.viewer = None;
    if monitor == 0 || !live.host || !live.timing.controlling || live.timing.viewer_removed { return; }
    let Some(link) = &live.link else { return };
    let Ok(vault) = serde_json::from_slice::<Vault>(&link.saved) else { return };
    let id = vault.viewer_id();
    let Some(key) = controlling(&vault, id) else { return };
    session.viewer = Some((id, key, monitor));
    session.update(account().ok().as_deref(), live.timing.pairings_vault.as_ref());
}

#[test]
fn only_one_authenticated_contact() {
    let key = laminar_locked::line::Key::new().public;
    let device = json!({"pin":"a","secret":[],"id":2,"login_key":allow::login::encode(&key)});
    let vault = |others: Value| serde_json::from_value(json!({
        "cert":[], "key":[], "pin":"b", "secret":[], "id":1, "others":others,
    })).unwrap();
    assert_eq!(controlling(&vault(json!([])), 2), None);
    assert_eq!(controlling(&vault(json!([device, device])), 2), None);
    assert_eq!(controlling(&vault(json!([device])), 1), None);
    assert_eq!(controlling(&vault(json!([device])), 2), Some(key));
}
