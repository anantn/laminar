//! The last stream with the keyboard keeps its turn until another stream gets it.
use super::{App, beside, emit, session};
use serde_json::json;
use std::{io::BufRead, sync::mpsc::{self, Receiver}};

#[derive(Debug, PartialEq)]
enum Command {
    Front(bool),
    Show(String),
    Rename,
    Close,
}

fn read(lines: impl BufRead, extra: bool, mut send: impl FnMut(Command)) {
    for line in lines.lines().map_while(Result::ok) {
        match line.as_str() {
            "close" => return send(Command::Close),
            "front" if !extra => send(Command::Front(true)),
            "behind" if !extra => send(Command::Front(false)),
            "rename" => send(Command::Rename),
            "show" => send(Command::Show(String::new())),
            _ if line.starts_with("show ") => send(Command::Show(line[5..].to_owned())),
            _ => {}
        }
    }
    if extra {
        send(Command::Close);
    }
}

pub struct Parent {
    commands: Option<Receiver<Command>>,
    streaming: bool,
    pub front: bool,
    pub changed: bool,
}

impl Parent {
    pub fn new() -> Self {
        let extra = beside().is_some();
        let managed = session().is_some() && std::env::var_os("LAMINAR_LIST").is_some();
        let commands = (extra || managed).then(|| {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || read(std::io::stdin().lock(), extra, |cmd| { let _ = tx.send(cmd); }));
            rx
        });
        let front = !extra && !managed;
        laminar_live::viewer::clipboard_front(front);
        Self { commands, streaming: false, front, changed: false }
    }

    pub fn managed(&self) -> bool {
        self.commands.is_some()
    }

    pub fn connected(&mut self, focused: bool) {
        if !self.streaming {
            self.streaming = true;
            if focused { self.focused(); }
        }
    }

    pub fn focused(&self) {
        if self.streaming && self.managed() {
            emit(json!({"event":"front"}));
        }
    }
}

impl App {
    pub fn commands(&mut self) {
        let Some(rx) = &self.parent.commands else { return };
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Command::Close => self.quit = true,
                Command::Front(front) => {
                    self.parent.changed |= self.parent.front != front;
                    self.parent.front = front;
                    laminar_live::viewer::clipboard_front(front);
                    if !front {
                        self.mic = None;
                        #[cfg(target_os = "linux")]
                        emit(json!({"event":"behind"}));
                    }
                }
                Command::Rename => {
                    super::shell::renamed(&self.v1_address);
                    self.v1_host = super::shell::short(&self.v1_address);
                    let _ = self.canvas.window().set_title(&self.v1_host);
                }
                Command::Show(token) => {
                    let window = self.canvas.window_mut();
                    if window.is_minimized() {
                        window.restore();
                    }
                    #[cfg(target_os = "linux")]
                    if let Some(display) = &mut self.activation && display.activate(token) {
                        continue;
                    }
                    #[cfg(not(target_os = "linux"))]
                    let _ = token;
                    window.raise();
                }
            }
        }
    }
}

#[test]
fn only_an_extra_monitor_closes_on_eof() {
    let mut events = vec![];
    read(&b"behind\r\nshow token\nfront\nunknown\nshow\n"[..], false, |c| events.push(c));
    assert_eq!(events, [Command::Front(false), Command::Show("token".into()), Command::Front(true), Command::Show(String::new())]);
    for lines in ["", "close\n", "front\nclose\n"] {
        let mut events = vec![];
        read(lines.as_bytes(), true, |c| events.push(c));
        assert_eq!(events, [Command::Close]);
    }
}
