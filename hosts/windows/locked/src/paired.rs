//! Only administrators create the directories. Treat every file in one as hostile.
use crate::{
    join::Done,
    win::{self, Person},
};
use laminar_locked::{allow::login, hand::PairedDevice};
use std::{
    collections::BTreeSet,
    fs::{File, OpenOptions},
    io::Read,
    mem::offset_of,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
};
use windows::{
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::*},
    Win32::{
        Foundation::{HANDLE, HLOCAL, LocalFree, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING},
        Security::{
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        },
        Storage::FileSystem::*,
        System::IO::IO_STATUS_BLOCK,
    },
    core::PWSTR,
};

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn owner(file: &File) -> Done<String> {
    let (mut sid, mut desc) = (PSID::default(), PSECURITY_DESCRIPTOR::default());
    // The descriptor owns the SID until the copy is made.
    unsafe {
        GetSecurityInfo(handle(file), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION, Some(&mut sid), None, None, None, Some(&mut desc))
            .ok()?;
        let copy = win::written(sid);
        LocalFree(Some(HLOCAL(desc.0)));
        Ok(copy.ok_or("missing owner")?)
    }
}

fn check(file: &File, directory: bool, sid: &str) -> Done<u64> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle(file), &mut info)? };
    let attributes = FILE_FLAGS_AND_ATTRIBUTES(info.dwFileAttributes);
    let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    let who = owner(file)?;
    if attributes.contains(FILE_ATTRIBUTE_DIRECTORY) != directory
        || attributes.0 & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE).0 != 0
        || unsafe { GetFileType(handle(file)) } != FILE_TYPE_DISK
        || !directory && (info.nNumberOfLinks != 1 || size > 16384)
        || who != "S-1-5-32-544" && if directory { who != "S-1-5-18" } else { who != sid }
    {
        return Err("unsafe login file".into());
    }
    Ok(size)
}

fn child(parent: &File, name: &str, directory: bool) -> Done<File> {
    if name.is_empty() || name.contains(['/', '\\', ':', '\0']) || name == "." || name == ".." {
        return Err("bad component".into());
    }
    let mut wide: Vec<_> = name.encode_utf16().collect();
    let n = u16::try_from(wide.len() * 2)?;
    let text = UNICODE_STRING { Length: n, MaximumLength: n, Buffer: PWSTR(wide.as_mut_ptr()) };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: handle(parent),
        ObjectName: &text,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let flags = if directory { FILE_DIRECTORY_FILE } else { FILE_NON_DIRECTORY_FILE };
    let mut raw = HANDLE::default();
    // One component per call. Deny writers while checking and reading the same object.
    unsafe {
        NtOpenFile(
            &mut raw,
            FILE_GENERIC_READ.0,
            &attributes,
            &mut IO_STATUS_BLOCK::default(),
            (FILE_SHARE_READ | FILE_SHARE_DELETE).0,
            (flags | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT).0,
        )
        .ok()?;
        Ok(File::from_raw_handle(raw.0))
    }
}

fn read(root: &File, sid: &str) -> Done<Vec<login::Pairing>> {
    let dir = child(root, sid, true)?;
    check(&dir, true, sid)?;
    let file = child(&dir, "paired.json", false)?;
    let size = check(&file, false, sid)?;
    let mut bytes = Vec::new();
    file.take(16385).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != size {
        return Err("list changed".into());
    }
    login::windows(&bytes).map_err(|_| "invalid paired list".into())
}

// Enumerate the same directory we checked. Only names are used here.
fn accounts(root: &File) -> Done<Vec<String>> {
    use windows::Win32::Foundation::ERROR_NO_MORE_FILES;
    let mut names = Vec::new();
    let mut buf = [0u64; 1024];
    loop {
        let size = size_of_val(&buf);
        let base = buf.as_mut_ptr().cast::<u8>();
        // Windows writes a chain of eight-byte aligned entries, each ending in UTF-16.
        unsafe {
            if let Err(e) = GetFileInformationByHandleEx(handle(root), FileIdBothDirectoryInfo, base.cast(), size as u32) {
                if e.code() == ERROR_NO_MORE_FILES.to_hresult() {
                    return Ok(names);
                }
                return Err(e.into());
            }
            let mut at = 0;
            loop {
                if at % 8 != 0 || at + size_of::<FILE_ID_BOTH_DIR_INFO>() > size {
                    return Err("bad entry".into());
                }
                let entry = &*base.add(at).cast::<FILE_ID_BOTH_DIR_INFO>();
                let start = at + offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
                let len = entry.FileNameLength as usize;
                if len % 2 != 0 || start + len > size {
                    return Err("bad name".into());
                }
                let name = std::slice::from_raw_parts(base.add(start).cast::<u16>(), len / 2);
                if let Ok(sid) = String::from_utf16(name)
                    && sid.starts_with("S-1-")
                    && sid[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-')
                {
                    names.push(sid);
                }
                if entry.NextEntryOffset == 0 {
                    break;
                }
                at += entry.NextEntryOffset as usize;
            }
        }
    }
}

fn root(folder: &std::path::Path) -> Done<File> {
    let home =
        OpenOptions::new().read(true).custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0).open(folder)?;
    let root = child(&home, "Paired", true)?;
    check(&root, true, "")?;
    Ok(root)
}

pub fn snapshot(folder: &std::path::Path, sid: &str) -> Done<Vec<login::Pairing>> {
    read(&root(folder)?, sid)
}

pub fn devices(person: &Person) -> Done<Vec<PairedDevice>> {
    let root = root(&win::home())?;
    let accounts = match person {
        Person::This(sid) => vec![sid.clone()],
        Person::Nobody => accounts(&root)?,
        Person::Unknown => return Err("unknown account".into()),
    };
    let mut keys = BTreeSet::new();
    for sid in accounts {
        if let Ok(devices) = read(&root, &sid) {
            keys.extend(devices.into_iter().map(|d| d.key));
        }
    }
    Ok(keys.into_iter().map(|key| PairedDevice { key }).collect())
}
