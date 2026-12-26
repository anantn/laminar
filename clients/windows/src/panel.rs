//! More's rows and header, as every viewer has them: clients/icons/icons.json
//! "panel" gives their order, names, letters and the viewers that have each.
//! Windows, Linux and the Deck read it here; the Apple and Android viewers
//! from code tools/ui/icons.py writes from the same file.

use laminar_live::texts::said;
use std::sync::OnceLock;

/// One of More's rows.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    pub title: String,
    /// Its title while it is on, for a row that turns something on.
    pub then: Option<String>,
    /// Its letter on a keyboard.
    pub key: Option<String>,
    /// The viewers that have it.
    pub on: Vec<String>,
}

fn all() -> &'static serde_json::Value {
    static ALL: OnceLock<serde_json::Value> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("../../icons/icons.json")).unwrap_or_default())
}
fn source() -> &'static serde_json::Value {
    &all()["panel"]
}

/// How to type this device's code on a computer that nobody sits at, as every
/// viewer says it (icons.json "ssh").
pub struct OverSsh {
    pub title: String,
    pub note: String,
    /// The kind of computer, and what to run there.
    pub commands: Vec<(&'static str, String)>,
}
pub fn over_ssh(code: &str) -> OverSsh {
    let ssh = &all()["ssh"];
    let text = |v: &'static serde_json::Value| v.as_str().unwrap_or_default();
    OverSsh {
        title: said(text(&ssh["title"])),
        note: said(text(&ssh["note"])),
        commands: ssh["commands"].as_array().into_iter().flatten().map(|c| (text(&c[0]), text(&c[1]).replace("{code}", code))).collect(),
    }
}
#[test]
fn ssh_commands_carry_the_code() {
    let ssh = over_ssh("4827");
    assert_eq!(ssh.commands.len(), 3);
    assert!(ssh.commands.iter().all(|(_, run)| run.ends_with(" --pair 4827")));
}

/// Every row, in order.
pub fn items() -> &'static [Item] {
    static ITEMS: OnceLock<Vec<Item>> = OnceLock::new();
    ITEMS.get_or_init(|| {
        let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
        source()["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| Item {
                id: text(&i["id"]).unwrap_or_default(),
                title: text(&i["title"]).unwrap_or_default(),
                then: text(&i["then"]),
                key: text(&i["key"]),
                on: i["on"].as_array().into_iter().flatten().filter_map(text).collect(),
            })
            .collect()
    })
}

/// A spot of the quick menu, as icons.json "ring" has it.
pub struct Spot {
    pub id: &'static str,
    pub title: &'static str,
    /// Its title while it is on, and on a Mac computer.
    pub then: Option<&'static str>,
    pub mac: Option<&'static str>,
    pub icon: &'static str,
    /// Its letter on a keyboard.
    pub key: Option<&'static str>,
}
/// A name with its letter in brackets, as said where a keyboard is used.
pub fn keyed(title: &str, key: Option<&str>) -> String {
    key.filter(|k| !k.is_empty()).map_or_else(|| title.to_owned(), |k| format!("{title} ({k})"))
}
/// The spots `device` has, and the ones it shows until the person changes them.
pub fn spots(device: &str) -> Vec<Spot> {
    let has = |s: &&serde_json::Value| s["on"].as_array().into_iter().flatten().any(|d| d == device);
    let list = all()["ring"]["spots"].as_array().into_iter().flatten().filter(has);
    list.map(|s| Spot {
        id: s["id"].as_str().unwrap_or_default(),
        title: s["title"].as_str().unwrap_or_default(),
        then: s["then"].as_str(),
        mac: s["mac"].as_str(),
        icon: s["icon"].as_str().unwrap_or_default(),
        key: s["key"].as_str(),
    })
    .collect()
}
pub fn first_spots(device: &str) -> Vec<&'static str> {
    let list = &all()["ring"]["default"][if device == "deck" { "deck" } else { "desktop" }];
    list.as_array().into_iter().flatten().filter_map(|s| s.as_str()).collect()
}

/// Over the monitors that another window can show, at the end of Screen's list.
pub fn also() -> String {
    said(source()["screen"]["also"].as_str().unwrap_or_default())
}
/// This viewer's name in the panel's `on` lists.
pub fn device() -> &'static str {
    if super::deck() {
        "deck"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

/// The rows `device` shows now: those it has, where `can` says it can do
/// them at the moment (a row with a `when`).
pub fn rows<'a>(device: &str, can: impl Fn(&str) -> bool) -> Vec<&'a Item> {
    items().iter().filter(|i| i.on.iter().any(|d| d == device) && can(&i.id)).collect()
}

/// The header's numbers, the same on every viewer: whole ms and fps, Mb/s to
/// one decimal, "–" while unknown.
pub fn detail(rtt: f32, fps: f32, mbps: f32) -> String {
    let n = |v: f32| if v > 0. { format!("{v:.0}") } else { "–".into() };
    tr!("{rtt} ms · {fps} fps · {mbps} Mb/s", rtt = n(rtt), fps = n(fps), mbps = laminar_live::texts::number(mbps, 1))
}

/// The keyboard viewers' shortcuts at More's foot, in order.
pub fn footer(controller: bool) -> Vec<(String, String)> {
    let list = &source()["footer"][if controller { "controller" } else { "keyboard" }];
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p[0].as_str()?.to_owned(), said(p[1].as_str()?))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_as_everywhere() {
        let s = &source()["header_sample"];
        let f = |k: &str| s[k].as_f64().unwrap() as f32;
        assert_eq!(detail(f("rtt"), f("fps"), f("mbps")), s["text"].as_str().unwrap());
        assert_eq!(detail(0., 0., 0.), s["unknown"].as_str().unwrap());
    }

    /// Every viewer's page for a computer has the rows that icons.json's "page"
    /// gives it, and this one's (also the Windows app's) in that order.
    #[test]
    fn every_page_has_its_rows() {
        let page: serde_json::Value = serde_json::from_str(include_str!("../../icons/icons.json")).unwrap();
        let page = page["page"]["items"].as_array().unwrap();
        let has = |row: &serde_json::Value, device: &str| row["on"].as_array().unwrap().iter().any(|d| d == device);
        let mut set = crate::shell::Settings::default();
        set.launchers.insert("pc:1".into(), vec![("a".into(), "Steam".into())]);
        let own: Vec<_> = crate::shell::rows(&set, "pc:1", None).iter().map(|r| (r.what, r.title.clone())).collect();
        let own: Vec<_> = own.iter().map(|r| (r.0, &*r.1)).collect();
        for device in ["windows", "linux", "deck"] {
            let wanted: Vec<_> = page.iter().filter(|r| has(r, device)).map(|r| (r["id"].as_str().unwrap(), r["title"].as_str().unwrap())).collect();
            assert_eq!(own, wanted, "{device}");
        }
        let source = |file: &str| std::fs::read_to_string(format!("{}/../{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        for (devices, file, name) in [
            (&["mac", "iphone", "tv"][..], "apple/Computers.swift", "\\(computer.title)"),
            (&["android"], "android/src/main/java/in/kix/laminar/Computers.kt", "{name}"),
            (&["web"], "web/web/main.js", "${name}"),
        ] {
            let text = source(file);
            for row in page.iter().filter(|r| devices.iter().any(|d| has(r, d))) {
                let title = row["title"].as_str().unwrap().replace("{name}", name);
                assert!(text.contains(&title), "{file} has no \u{201c}{title}\u{201d}");
            }
        }
    }

    #[test]
    fn android_rows_as_everywhere() {
        let kotlin = include_str!("../../android/src/main/java/in/kix/laminar/PanelItems.kt");
        let panel = kotlin.split_once("companion object").unwrap().0;
        let have: Vec<_> = panel
            .lines()
            .filter(|line| line.contains("\"android\""))
            .map(|line| line.trim().split_once('(').unwrap().0)
            .collect();
        let want: Vec<_> = rows("android", |_| true).iter().map(|row| row.id.as_str()).collect();
        assert_eq!(have, want);
    }

    #[test]
    fn full_screen_style_is_mac_only() {
        for (list, after) in [("page", "resolution"), ("panel", "fullScreen")] {
            let rows = all()[list]["items"].as_array().unwrap();
            let at = rows.iter().position(|r| r["id"] == after).unwrap();
            let style = &rows[at + 1];
            assert_eq!(style["id"], "fullScreenStyle");
            assert_eq!(style["on"], serde_json::json!(["mac"]));
            assert!(style["key"].is_null());
        }
    }

    #[test]
    fn every_row_named_and_placed() {
        let devices: Vec<&str> = source()["devices"].as_array().unwrap().iter().filter_map(|d| d.as_str()).collect();
        assert!(items().len() >= 5);
        for i in items() {
            assert!(!i.id.is_empty() && !i.title.is_empty());
            assert!(i.on.iter().all(|d| devices.contains(&d.as_str())), "{} names an unknown viewer", i.id);
        }
        // End is last on every viewer.
        assert_eq!(items().last().map(|i| i.id.as_str()), Some("end"));
    }
}
