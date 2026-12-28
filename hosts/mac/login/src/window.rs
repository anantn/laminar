//! The window and its answers stay in this administrator's process.
use crate::{Done, files, login_console, login_page};
use laminar_keeper::join::{self, Page};
use laminar_locked::allow::name;
use std::{
    ffi::{CStr, CString, c_char},
    sync::{
        Mutex,
        mpsc::{self, Sender},
    },
};

// Only the page showing the digits has a way to answer.
static ANSWER: Mutex<Option<Sender<String>>> = Mutex::new(None);

#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn login_reply(word: *const c_char) {
    if let Some(send) = ANSWER.lock().unwrap().take() {
        // Safety: Swift passes a terminated string for this call.
        let _ = send.send(unsafe { CStr::from_ptr(word) }.to_string_lossy().into_owned());
    }
}

fn show(page: Page, answer: Option<Sender<String>>) {
    *ANSWER.lock().unwrap() = None;
    let words = [&*page.head, &page.note, &page.from, page.no, page.yes].map(|s| CString::new(s).unwrap());
    let [head, note, from, no, yes] = words.each_ref().map(|s| s.as_ptr());
    // Safety: the window copies all five strings on the main thread.
    unsafe { login_page(head, note, from, no, yes, page.digits) }
    *ANSWER.lock().unwrap() = answer;
}

pub fn error(note: String) {
    show(Page { head: "Laminar couldn’t allow this device".into(), note, yes: "Close", ..Page::default() }, None)
}

pub fn open() -> Done {
    show(Page { head: "Getting ready…".into(), ..Page::default() }, None);
    files::install(true)?;
    let uid = unsafe { login_console() };
    if uid <= 0 {
        return Err("No one is signed in on this Mac’s screen".into());
    }
    let key = files::key()?;
    let mut buf = [0u8; 256];
    // Safety: the buffer has room for this many bytes.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let pc = name(String::from_utf8_lossy(&buf).trim_end_matches('\0').trim_end_matches(".local"));
    let (send, words) = mpsc::channel();
    join::wait(
        &key,
        &words,
        |now| {
            let line = now.line("This Mac");
            let (what, more, from) = Page::read(&line);
            let page = Page::show(what, more, from, &pc, true).expect("a known page");
            let answer = page.digits.then(|| send.clone());
            show(page, answer);
        },
        |joined| {
            // No Cancel between the new list and the answer to the device.
            show(Page { head: "Getting ready…".into(), ..Page::default() }, None);
            files::change(|list| {
                if unsafe { login_console() } != uid || files::key()?.public != key.public {
                    return Err("This session has ended".into());
                }
                join::add(list, joined, &uid.to_string())
            })?;
            Ok(pc.clone())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_page_takes_only_one_answer() {
        let (send, words) = mpsc::channel();
        *ANSWER.lock().unwrap() = Some(send);
        unsafe {
            login_reply(c"no".as_ptr());
            login_reply(c"1234".as_ptr());
        }
        assert_eq!(words.iter().collect::<Vec<_>>(), ["no"]);
    }
}
