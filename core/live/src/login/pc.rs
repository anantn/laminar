//! The ordinary host reads only the public half in the installed service folder.
use super::*;
use std::os::windows::fs::MetadataExt;
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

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

fn folder() -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None)?;
        let value = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(value?).join("Laminar"))
    }
}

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

pub(crate) fn offer() -> Option<Value> {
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
    let value = serde_json::from_slice(&bytes).ok()?;
    locked::LoginOffer::checked(&value)?;
    Some(value)
}

// An indication for the UI and the sealed Hello. Only the hand grants access.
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

pub(crate) fn prompts(device: &crate::pair::Contact, on: bool) -> locked::Prompts {
    if on && let Some((list, sid)) = grants() { return right(&list, &sid, device); }
    locked::Prompts::Off
}

pub(super) fn status(saved: &[u8], pending: Vec<String>, control: bool) -> Value {
    let mut keys = serde_json::Map::new();
    if control && let Ok(vault) = serde_json::from_slice::<Vault>(saved) && let Some((list, sid)) = grants() {
        for d in vault.contacts() {
            if !d.person.pending() && locked::public(&d.login_key).is_some() && right(&list, &sid, d) == locked::Prompts::Off {
                keys.insert(format!("{:016x}", d.id), json!(d.login_key));
            }
        }
    }
    json!({"pending": pending, "keys": keys})
}
