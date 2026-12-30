//! Interactive input for a disposable test PC. No ordinary stream here.
use super::{Done, Key, PORT, Wire, chip, sign};
use laminar_locked::{keys, say::{Input, Text}, view::{Act, Show, View}};
use std::{fs, io, sync::mpsc, time::{Duration, Instant}};

fn key(name: &str) -> Done<u8> {
    Ok(match name {
        "ctrl" => 224, "shift" => 225, "alt" => 226, "win" => 227,
        "enter" => 40, "esc" | "escape" => 41, "backspace" => 42, "tab" => 43, "space" => 44,
        "insert" => 73, "home" => 74, "pageup" => 75, "delete" => 76, "end" => 77, "pagedown" => 78,
        "right" => 79, "left" => 80, "down" => 81, "up" => 82,
        s if s.len() == 1 => keys::usage(s.as_bytes()[0].into(), &mut 1).ok_or("unknown key")? as u8,
        s if s.starts_with('f') => s[1..].parse::<u8>().ok().filter(|n| (1..=12).contains(n)).ok_or("expected f1 to f12")? + 57,
        _ => return Err("unknown key".into()),
    })
}

fn inputs(line: &str) -> Done<Vec<Input>> {
    let button = |button, down| Input::Button { button, down, modifiers: 0 };
    let physical = |key, down| Input::Physical { key, down, modifiers: 0 };
    if let Some(text) = line.strip_prefix("text ") { return Ok(vec![Input::Text(Text(text.into()), 0)]); }
    Ok(match line.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["click", x, y] => vec![Input::Place(x.parse()?, y.parse()?), button(0, true), button(0, false)],
        ["place", x, y] => vec![Input::Place(x.parse()?, y.parse()?)],
        ["step", x, y] => vec![Input::Step(x.parse()?, y.parse()?)],
        ["wheel", y] => vec![Input::Wheel { x: 0, y: y.parse()?, phase: 2, momentum: 0, modifiers: 0 }],
        [op @ ("down" | "up"), b] => vec![button(b.parse()?, *op == "down")],
        [op @ ("hold" | "let"), k] => vec![physical(key(&k.to_lowercase())?, *op == "hold")],
        ["key", chord] => {
            let keys = chord.to_lowercase().split('+').map(key).collect::<Done<Vec<_>>>()?;
            if keys[..keys.len()-1].iter().any(|&k| k < 224) { return Err("expected modifiers before key".into()); }
            keys.iter().map(|&k| physical(k, true)).chain(keys.iter().rev().map(|&k| physical(k, false))).collect()
        }
        _ => return Err("expected tap, place, step, down, up, click, wheel, text, key, hold, let, wait, yes, no or state".into()),
    })
}

pub fn run(host: &str, file: &str, signed: bool) -> Done {
    let kept = fs::read(file)?;
    if kept.len() != 128 { return Err("expected a look key file".into()); }
    let key = Key::load(&kept[..64]).map_err(|_| "key")?;
    let mut wire = Wire::to(host, PORT)?;
    let (mut view, first) = View::desk(&key, &kept[96..].try_into()?, 0, signed, 6).map_err(|_| "desk")?;
    wire.send(&first)?;
    let start = Instant::now();
    let ms = || start.elapsed().as_millis() as u64;
    let (send, lines) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in io::stdin().lines() {
            if send.send(line).is_err() { break; }
        }
    });
    let (mut ready, mut until) = (false, 0);
    loop {
        let now = ms();
        if ready && now >= until {
            match lines.try_recv() {
                Ok(line) => {
                    let line = line?;
                    match line.trim() {
                        "" => {}
                        "tap" => view.tap(),
                        "state" => println!("{now:6} {:?}", view.control()),
                        s @ ("yes" | "no") => if let Some(record) = view.act(Act::Answer(s == "yes"), now).map_err(|_| "answer")? { wire.send(&record)?; }
                        s if s.starts_with("wait ") => until = now + s[5..].trim().parse::<u64>()?,
                        _ => for input in inputs(&line)? {
                            if !view.input(input).map_err(|_| "invalid input")? {
                                println!("{now:6} ordinary host needed");
                            }
                        },
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            }
        }
        let _ = view.ordinary();
        while let Some(record) = view.next_input(now).map_err(|_| "input")? { wire.send(&record)?; }
        if let Some(record) = view.tick(now).map_err(|_| "timed out")? { wire.send(&record)?; }
        let Some(record) = wire.next(Duration::from_millis(8))? else { continue };
        let now = ms();
        let (reply, event) = view.hear(&record, now).map_err(|_| "invalid reply")?;
        if let Some(record) = reply { wire.send(&record)?; }
        match event {
            Some(Show::Agree(mark)) => wire.send(&view.agreed(sign(&chip(&kept), &mark), now).map_err(|_| "agree")?)?,
            Some(Show::Part { picture, last: true, .. }) => {
                if let Some(record) = view.shown(picture, now).map_err(|_| "picture")? { wire.send(&record)?; }
            }
            Some(Show::Part { .. }) | None => {}
            Some(event) => {
                println!("{now:6} {event:?}");
                if event == Show::Busy { return Err("busy".into()); }
                if event == Show::Ready { ready = true; }
            }
        }
    }
}

#[test]
fn commands() {
    assert!(inputs("key a+b").is_err());
    assert!(inputs("hold bad").is_err());
    let chord = inputs("key Ctrl+Shift+V").unwrap();
    let keys: Vec<_> = chord.iter().map(|i| match i {
        Input::Physical { key, down, .. } => if *down { *key as i32 } else { -(*key as i32) },
        _ => panic!(),
    }).collect();
    assert_eq!(keys, [224, 225, 25, -25, -225, -224]);
    assert_eq!(inputs("text two words").unwrap(), [Input::Text(Text("two words".into()), 0)]);
    assert_eq!(inputs("click 10 20").unwrap().len(), 3);
}
