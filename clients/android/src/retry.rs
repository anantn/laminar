/// The phase and reason shown by Kotlin when a dial succeeds.
pub fn connected(phase: &'static str, why: &str, picture: bool) -> (&'static str, &'static str) {
    if why == "asking" && !picture { (phase, "asking") } else { ("streaming", "") }
}

/// A second refusal before a picture belongs to the same wait.
pub fn ended(why: &str, asking: bool, since: f64, tries: u32, now: f64) -> (f64, u32) {
    if why == "asking" && asking { (since, tries) } else { (now, 0) }
}

pub fn prompt_sheet(offer: bool, elapsed: f64) -> bool {
    offer || elapsed >= f64::from(laminar_live::REDIAL_FOR_MS) / 1000.
}

pub fn ready(visible: bool, lost: bool, asking: bool, answering: bool) -> bool {
    visible && if asking { !answering } else { !lost }
}

pub fn delay(asking: bool, more: bool, quick: bool, steady: bool, tries: u32) -> f64 {
    if asking {
        f64::from(laminar_live::REDIAL_ASKING_MS) / 1000.
    } else if more {
        0.
    } else if quick {
        0.25
    } else if steady {
        f64::from(laminar_live::REDIAL_MS) / 1000.
    } else {
        0.25 * f64::from(1 << tries.min(5))
    }
}

#[test]
fn a_handshake_does_not_clear_a_permission_prompt() {
    let (since, tries) = ended("", true, 0., 0, 1.);
    let pause = delay(true, false, false, true, tries);
    let (phase, why) = connected("reconnecting", "asking", false);
    let (since, tries) = ended(why, true, since, tries + 1, 4.);
    assert_eq!((phase, why, since, pause), ("reconnecting", "asking", 1., 2.));
    assert_eq!(delay(true, false, false, true, tries), pause);
    assert!(!prompt_sheet(false, 3.));
    for (offer, elapsed) in [(true, 3.), (false, 61.)] {
        let lost = prompt_sheet(offer, elapsed);
        assert!(lost);
        assert!(ready(true, lost, true, false));
        assert_eq!(connected("lost", why, false), ("lost", "asking"));
        assert_eq!(ended(why, true, since, tries, elapsed), (since, tries));
        assert!(!ready(false, lost, true, false));
        assert!(!ready(true, lost, true, true));
        assert!(ready(true, lost, true, false));
        assert_eq!(connected("lost", why, true), ("streaming", ""));
    }
    assert_eq!(ended(why, false, since, tries, 70.), (70., 0));
    assert!(!ready(true, true, false, false));
    assert_eq!(connected(phase, why, true), ("streaming", ""));
    assert_eq!(connected("lost", "dropped", false), ("streaming", ""));
}
