// Loopback trial hosts only. No capture, OS input, or platform credentials.
use crate::{tests::settings, *};
use std::{ffi::CString, sync::Mutex, thread};

const CODE: &str = "12345678";
fn dial(host: &mut Live, hs: &mut Settings, vs: &mut Settings, code: &str) -> Result<()> {
    host.gate.ui.automatic = true;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?.to_string();
    host.listener.set(listener);
    thread::scope(|scope| {
        let viewer = scope.spawn(|| Live::new(false).connect(&addr, code, "", "", vs));
        let accepted = host.connect(&addr, if code.is_empty() { "" } else { CODE }, "", "", hs);
        let result = viewer.join().unwrap();
        assert_eq!(accepted.is_ok(), result.is_ok());
        accepted?;
        result?;
        assert_eq!(live_new_pairing(host), !code.is_empty());
        live_close(host);
        Ok(())
    })
}

fn list(s: &Settings) -> String {
    let mut buf = [0; 8192];
    assert_eq!(unsafe { live_viewers(s, buf.as_mut_ptr()) }, 1);
    unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap().into()
}

fn guid(s: &Settings) -> [u8; 16] {
    let mut out = [0; 16];
    assert_eq!(unsafe { live_display_id(s, 60, out.as_mut_ptr()) }, 1);
    out
}

#[test]
fn multiple_viewers() -> Result<()> {
    let mut host = Live::new(true);
    let mut hs = settings(320, 240);
    let mut duo = settings(320, 240);
    let mut mac = settings(320, 240);
    dial(&mut host, &mut hs, &mut duo, CODE)?;
    // Recreate the exact pre-PAIR2 JSON schema on both ends. Its viewer
    // sends a bare SPAKE message without a selector on reconnect.
    for s in [&mut hs, &mut duo] {
        let mut v: serde_json::Value = serde_json::from_slice(s.credentials()?)?;
        v.as_object_mut()
            .unwrap()
            .retain(|k, _| matches!(k.as_str(), "cert" | "key" | "pin" | "secret"));
        s.store(&serde_json::to_vec(&v)?)?;
    }
    let identity = discovery_id(&mut host, &hs)?;
    let original = guid(&hs);
    assert_eq!(list(&hs), "0000000000000000  Older device\n");
    let before = hs.credentials()?.to_vec();
    assert!(dial(&mut host, &mut hs, &mut mac, "12345679").is_err());
    assert_eq!(hs.credentials()?, before);
    assert_eq!(mac.length, 0);
    // A known viewer can return even during code backoff.
    dial(&mut host, &mut hs, &mut duo, "")?;
    dial(&mut host, &mut hs, &mut mac, CODE)?;
    assert_eq!(identity, discovery_id(&mut host, &hs)?);
    let added = guid(&hs);
    assert_ne!(original, added);
    let names = list(&hs);
    assert_eq!(names.lines().count(), 2);
    let id = CString::new(&names[..16])?;
    assert_ne!(id.to_bytes(), b"0000000000000000");
    let mut restored = Live::new(true);
    // A valid selector alone cannot use another viewer's credentials.
    let mut bad = settings(320, 240);
    let mut record: serde_json::Value = serde_json::from_slice(duo.credentials()?)?;
    record["id"] = u64::from_str_radix(id.to_str()?, 16)?.into();
    bad.store(&serde_json::to_vec(&record)?)?;
    assert!(dial(&mut restored, &mut hs, &mut bad, "").is_err());
    assert_eq!(list(&hs), names);
    for _ in 0..2 {
        dial(&mut restored, &mut hs, &mut duo, "")?;
        assert_eq!(guid(&hs), original);
        let previous = restored.session;
        dial(&mut restored, &mut hs, &mut mac, "")?;
        assert_ne!(restored.session, previous);
        assert_eq!(guid(&hs), added);
    }
    dial(&mut restored, &mut hs, &mut duo, "")?;
    assert_eq!(unsafe { live_remove_viewer(&mut hs, id.as_ptr()) }, 1);
    let retained = hs.credentials()?.to_vec();
    assert_eq!(unsafe { live_remove_viewer(&mut hs, id.as_ptr()) }, -1);
    assert!(dial(&mut restored, &mut hs, &mut mac, "").is_err());
    assert_eq!(hs.credentials()?, retained);
    dial(&mut restored, &mut hs, &mut duo, "")?;
    assert_eq!(guid(&hs), original);
    assert_eq!(unsafe { live_remove_viewer(&mut hs, c"0000000000000000".as_ptr()) }, 1);
    assert!(list(&hs).is_empty());
    assert_eq!(identity, discovery_id(&mut restored, &hs)?);
    assert!(dial(&mut restored, &mut hs, &mut duo, "").is_err());
    dial(&mut restored, &mut hs, &mut settings(320, 240), CODE)?;
    assert_eq!(identity, discovery_id(&mut restored, &hs)?);
    Ok(())
}

#[test]
fn knock_and_busy() -> Result<()> {
    static EVENTS: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());
    extern "C" fn prompt(event: i32, text: *const c_char, _: u32) -> i32 {
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned();
        EVENTS.lock().unwrap().push((event, text));
        1
    }
    let mut host = Live::new(true);
    live_pairing(&mut host, Some(prompt), 0);
    live_show_code(&mut host);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?.to_string();
    host.listener.set(listener);

    let mut vs = settings(320, 240);
    thread::scope(|scope| -> Result<()> {
        let viewer = scope.spawn(|| -> Result<()> {
            let mut first = Live::new(false);
            let name = CString::new(addr.as_str())?;
            assert_eq!(unsafe { live_reachable(name.as_ptr()) }, 1);
            for _ in 0..2 {
                assert_eq!(unsafe { live_knock(name.as_ptr()) }, 1);
            }
            let code = {
                let events = EVENTS.lock().unwrap();
                assert_eq!(events.len(), 1);
                assert_eq!(events[0].0, 1);
                events[0].1.clone()
            };
            first.connect(&addr, &code, "", "", &mut vs)?;
            for mut s in [vs, settings(320, 240)] {
                let mut other = Live::new(false);
                let e = other.connect(&addr, CODE, "", "", &mut s).unwrap_err();
                assert_eq!(e.to_string(), pair::BUSY);
                assert_eq!(other.path, pair::BUSY);
            }
            first.step()?;
            ensure!(first.ready());
            Ok(())
        });
        host.connect(&addr, "", "", "", &mut settings(320, 240))?;
        assert_eq!(EVENTS.lock().unwrap().iter().map(|e| e.0).collect::<Vec<_>>(), [1, 0]);
        let start = Instant::now();
        while !viewer.is_finished() {
            ensure!(start.elapsed() < Duration::from_secs(4));
            host.step()?;
            thread::sleep(Duration::from_millis(1));
        }
        viewer.join().unwrap()?;
        assert!(host.ready());
        Ok(())
    })
}

/// A host as people have it, with no code of its own. Nothing that asks for one
/// begins an exchange or ends the wait, nobody sees a code, and a device that
/// was paired before hears that it no longer is, also where the list is empty.
#[test]
fn a_host_has_no_code_of_its_own() -> Result<()> {
    use std::io::{Read, Write};
    static SHOWN: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    extern "C" fn prompt(event: i32, _: *const c_char, _: u32) -> i32 {
        SHOWN.lock().unwrap().push(event);
        1
    }
    for paired in [false, true] {
        let (mut hs, mut known, mut other) = (settings(320, 240), settings(320, 240), settings(320, 240));
        dial(&mut Live::new(true), &mut settings(320, 240), &mut other, CODE)?;
        if paired {
            dial(&mut Live::new(true), &mut hs, &mut known, CODE)?;
        }
        let mut host = Live::new(true);
        live_pairing(&mut host, Some(prompt), 1);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?.to_string();
        host.listener.set(listener);
        thread::scope(|scope| -> Result<()> {
            let asks = scope.spawn(|| {
                let raw = |first: &[u8]| {
                    let mut s = TcpStream::connect(&addr).unwrap();
                    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    s.write_all(first).unwrap();
                    let mut said = vec![];
                    let _ = s.read_to_end(&mut said);
                    said
                };
                assert_eq!(raw(b"?"), b"-", "it is there, and shows none");
                // Made with an empty password, as a host without a code would have it.
                let (_, half) = laminar_code::begin(b"", false, b"laminar/1/client", b"laminar/1/host");
                assert_eq!(raw(&[b"P", &half[..]].concat()), b"");
                // The original viewer. Where somebody is paired it hears that it isn't.
                assert_eq!(raw(&half), if paired { &[b'~'; 33][..] } else { b"" });
            });
            if paired {
                // That answer ends this wait, as for any device it doesn't know.
                assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
            }
            let forgotten = scope.spawn(|| {
                asks.join().unwrap();
                Live::new(false).connect(&addr, "", "", "", &mut other).unwrap_err().to_string()
            });
            assert!(host.connect(&addr, "", "", "", &mut hs).is_err());
            assert_eq!(forgotten.join().unwrap(), pair::FORGOTTEN);
            Ok(())
        })?;
        assert!(host.gate.code.is_empty() && host.gate.expires.is_none());
        assert!(SHOWN.lock().unwrap().iter().all(|e| *e == 0), "{:?}", SHOWN.lock().unwrap());
    }
    Ok(())
}

#[test]
fn full_list_does_not_evict_or_block_known_viewers() -> Result<()> {
    let mut host = Live::new(true);
    let mut hs = settings(320, 240);
    let mut first = settings(320, 240);
    dial(&mut host, &mut hs, &mut first, CODE)?;
    let first_id = guid(&hs);
    for _ in 1..16 {
        dial(&mut host, &mut hs, &mut settings(320, 240), CODE)?;
    }
    let before = hs.credentials()?.to_vec();
    assert_eq!(list(&hs).lines().count(), 16);
    let mut extra = settings(320, 240);
    assert_eq!(dial(&mut host, &mut hs, &mut extra, CODE).unwrap_err().to_string(), pair::FULL);
    assert_eq!(hs.credentials()?, before);
    assert_eq!(extra.length, 0);
    dial(&mut host, &mut hs, &mut first, "")?;
    assert_eq!(guid(&hs), first_id);
    Ok(())
}
