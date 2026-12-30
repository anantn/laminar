//! Also used by the test host in look. The first byte beyond the record
//! is locked for the life of the writer, even across a reader opening it.
use std::{fs::{File, OpenOptions}, io::{self, Write}, os::windows::{fs::OpenOptionsExt, io::AsRawHandle}, path::Path};
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx},
    System::IO::OVERLAPPED,
};

pub fn publish(path: &Path, bytes: &[u8; 48]) -> io::Result<File> {
    let mut file = OpenOptions::new().create_new(true).write(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0).open(path)?;
    let mut at = OVERLAPPED::default();
    at.Anonymous.Anonymous.Offset = bytes.len() as u32;
    // A synchronous handle, and a new file. Closing it drops the lock.
    unsafe { LockFileEx(HANDLE(file.as_raw_handle()), LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, None, 1, 0, &mut at)? };
    if file.write(bytes)? != bytes.len() { return Err(io::ErrorKind::WriteZero.into()); }
    Ok(file)
}
