//! What the session pages say in words: how a session went, and why.
use super::*;
use crate::texts::number;

/// Numbers stay on one line with their units.
pub fn bound(text: impl Into<String>) -> String {
    ["ms", "s", "min", "h"].iter().fold(text.into(), |text, unit| {
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find(&format!(" {unit}")) {
            let (before, after) = (&rest[..at], &rest[at + 1 + unit.len()..]);
            let whole = before.ends_with(|c: char| c.is_ascii_digit()) && !after.starts_with(char::is_alphanumeric);
            out += before;
            out.push(if whole { '\u{a0}' } else { ' ' });
            out += unit;
            rest = after;
        }
        out + rest
    })
}
/// Of milliseconds.
fn seconds(ms: u16) -> String {
    number(f32::from(ms) / 1000., 1)
}
pub(super) fn length(s: u32) -> String {
    match s {
        0..60 => tr!("{s} s", s = s),
        60..3600 => tr!("{min} min", min = s / 60),
        _ => tr!("{h} h {min} min", h = s / 3600, min = s % 3600 / 60),
    }
}

impl Rough {
    /// Why, for a person.
    pub fn why(&self) -> String {
        let mut all = vec![];
        match self.drops {
            0 => {}
            1 if self.away > 0 => {
                all.push(tr!("Connection lost, {time} without it", time = length(self.away)));
            }
            1 => all.push(tr!("Connection lost").into()),
            2 => all.push(tr!("Connection lost twice").into()),
            n => all.push(count!(n, "Connection lost once", "Connection lost {n} times")),
        }
        if self.wait >= STOPPED {
            all.push(tr!("Picture stopped for {seconds} s", seconds = seconds(self.wait)));
        } else if self.stutters > 0 {
            all.push(match self.stutters {
                1 => tr!("A stutter of {ms} ms", ms = self.wait),
                _ => tr!("Stutters up to {ms} ms", ms = self.wait),
            });
        }
        if self.delay > 0. {
            all.push(tr!("Delay up to {ms} ms", ms = number(self.delay, 0)));
        }
        if self.link > 0 {
            all.push(tr!("Slow network").into());
        }
        all.join(". ")
    }
}
impl Verdict {
    /// The whole of it in a word or two, and its colour as the mark in the bar, 3
    /// for neither good nor bad. The words are the same on every viewer.
    pub fn word(&self) -> (String, u8) {
        let all = self.sum();
        // One second in a thousand goes unnoticed, one in ten doesn't.
        let share =
            |n: u32, of: u32| u64::from(n) * u64::from(of) >= u64::from(self.connected.max(1));
        match all.drops {
            1 => return (tr!("Dropped once").into(), 0),
            2 => return (tr!("Dropped twice").into(), 0),
            3.. => return (count!(all.drops, "Dropped once", "Dropped {n} times"), 0),
            0 => {}
        }
        if self.connected * 2 < self.length {
            (tr!("Mostly not connected").into(), 3)
        } else if !self.timed {
            (tr!("No delay data in this log").into(), 3)
        } else if all.health == 0 {
            (tr!("Picture stopped").into(), 0)
        } else if self.behind() {
            (tr!("Slow throughout").into(), 1)
        } else if self.bad > 0 && share(self.bad, 10) {
            (tr!("Rough").into(), 1)
        } else if self.bad > 0 && share(self.bad, 1000) {
            (tr!("Mostly smooth").into(), 2)
        } else {
            (tr!("Smooth").into(), 2)
        }
    }
    /// What is behind the word, in a sentence or three.
    pub fn line(&self) -> String {
        let all = self.sum();
        let mut line = vec![];
        if all.drops > 0 && all.away > 0 {
            line.push(tr!("{time} without a connection.", time = length(all.away)));
        } else if all.drops > 0 {
            line.push(tr!("It came back within a second.").into());
        } else if self.connected * 2 < self.length {
            line.push(tr!(
                "Connected for {time} of {whole}.",
                time = length(self.connected),
                whole = length(self.length)
            ));
        }
        if !self.timed {
            line.push(tr!("Delay and stutter weren’t logged for all of it.").into());
        }
        if self.behind() {
            line.push(tr!(
                "The picture ran {ms} ms behind, which feels slow.",
                ms = number(self.typical, 0)
            ));
        }
        if all.wait >= STOPPED {
            line.push(tr!(
                "The picture stopped for up to {seconds} s.",
                seconds = seconds(all.wait)
            ));
        } else if all.stutters > 0 {
            line.push(match all.stutters {
                1 => tr!("One stutter, of {ms} ms.", ms = all.wait),
                n => tr!(
                    "{time} with a stutter, the longest {ms} ms.",
                    time = length(n),
                    ms = all.wait
                ),
            });
        }
        if all.slow > 0 {
            line.push(tr!(
                "High delay for {time}, up to {ms} ms.",
                time = length(all.slow),
                ms = number(all.delay, 0)
            ));
        }
        if all.link > 0 {
            line.push(tr!("A slow network for {time}.", time = length(all.link)));
        }
        if line.is_empty() {
            line.push(tr!("No stutter, high delay or lost connection.").into());
        }
        line.join(" ")
    }
    /// The numbers beside the word, each with its name: what it was like all
    /// along. A lost connection is in the word already.
    pub fn figures(&self) -> [(String, &'static str); 3] {
        let some = |known: bool, text: String| if known { text } else { "–".into() };
        [
            (some(self.typical > 0., tr!("{ms} ms", ms = number(self.typical, 0))), tr!("typical delay")),
            (some(self.pace > 0., tr!("{fps} fps", fps = number(self.pace, 0))), tr!("while moving")),
            (some(self.timed, length(self.sum().stutters)), tr!("stutter")),
        ]
    }
}
impl Why {
    /// What ended it, for a person.
    pub fn text(self) -> &'static str {
        match self {
            Self::Unknown => tr!("Reason not logged"),
            Self::Closed => tr!("Closed on this device"),
            Self::Ended => tr!("Ended by the other computer"),
            Self::Resized => tr!("Reconnected for a new size"),
            Self::Lost => tr!("Connection lost"),
            Self::Other => tr!("Ended with an error"),
        }
    }
}
