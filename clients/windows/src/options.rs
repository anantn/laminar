//! Every command-line option the viewer reads. An option it doesn't know
//! is ignored and said so (an error with --strict, for test scripts), so a
//! typo or an option that was removed never passes silently. The test
//! keeps this list and the code in step.

/// Options without a value, then those that take one (`--name=value`).
const PLAIN: &[&str] = &[
    "bridge", "computer", "cpu-video", "ctrl-cmd", "deck", "fullscreen", "paced", "probe-video",
    "reduce-motion", "strict", "studio", "this-computer", "ui-admin", "ui-closed", "ui-light", "ui-linux", "ui-mac", "ui-marks", "ui-mic-none", "ui-mic-on", "ui-mic-waits", "ui-more", "ui-pad",
    "ui-toast", "vsync", "win-cmd", "windowed",
];
const VALUED: &[&str] = &[
    "beside", "code", "computer", "connect", "flight", "game-hz", "host-speakers", "max-mbps", "monitor", "mouse-scale",
    "present", "profile", "session", "studio", "texts", "title", "trackpad", "ui-copying", "ui-dictate",
    "ui-hover", "ui-list", "ui-lit", "ui-locked", "ui-locked-picture", "ui-note", "ui-open", "ui-over",
    "ui-presses", "ui-ring", "ui-say", "ui-scale", "ui-screen", "ui-size", "ui-widest", "ui-stream",
];
/// Removed, still accepted from start commands written before: --ui chose
/// the new look, now the only one.
const IGNORED: &[&str] = &["no-vsync", "ui"];

/// The first argument that isn't a known option, if any.
pub fn unknown(args: impl IntoIterator<Item = String>) -> Option<String> {
    args.into_iter().skip(1).find(|a| {
        let Some(option) = a.strip_prefix("--") else { return true };
        match option.split_once('=') {
            Some((name, _)) => !VALUED.contains(&name),
            None => !PLAIN.contains(&option) && !IGNORED.contains(&option),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        std::iter::once("laminar-viewer").chain(list.iter().copied()).map(str::to_owned).collect()
    }

    #[test]
    fn known_options_pass_and_others_are_named() {
        assert_eq!(unknown(args(&["--computer", "--computer=1.2.3.4:5", "--studio=1.2.3.4:5", "--game-hz=120", "--paced"])), None);
        assert_eq!(unknown(args(&["--no-vsync"])), None);
        assert_eq!(unknown(args(&["--vsnyc"])).as_deref(), Some("--vsnyc"));
        assert_eq!(unknown(args(&["--paced=1"])).as_deref(), Some("--paced=1"));
        assert_eq!(unknown(args(&["--ui", "--no-vsync"])), None); // retired, accepted silently
        assert_eq!(unknown(args(&["--profile"])).as_deref(), Some("--profile"));
        assert_eq!(unknown(args(&["computer"])).as_deref(), Some("computer"));
    }

    /// Every option the code reads is in the list, and the list names
    /// nothing the code no longer reads.
    #[test]
    fn the_list_matches_the_code() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let (mut plain, mut valued) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("options.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (i, _) in text.match_indices("\"--") {
                let rest = &text[i + 3..];
                let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(rest.len());
                let name = &rest[..end];
                // Options passed to the host and systemctl.
                if name.is_empty() || name == "{name" || text[..i].ends_with("host.arg(") || (path.ends_with("share.rs") && matches!(name, "user" | "newer" | "choices")) {
                    continue;
                }
                if rest[end..].starts_with('=') { valued.insert(name.to_owned()) } else { plain.insert(name.to_owned()) };
            }
            // flag("name", ...) reads --name=0|1.
            for (i, _) in text.match_indices("flag(\"") {
                let rest = &text[i + 6..];
                valued.insert(rest[..rest.find('"').unwrap()].to_owned());
            }
        }
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(plain, list(PLAIN), "options without a value");
        assert_eq!(valued, list(VALUED), "options with a value");
    }
}
