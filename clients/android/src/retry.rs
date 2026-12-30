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

/// One computer, across dials. Only the page itself starts and ends the pause.
/// Kotlin reads the state less often than the stream does, so count returns
/// to the desktop here, with two samples of the same viewer.
#[derive(Clone, Default)]
#[cfg_attr(target_os = "android", derive(serde::Serialize))]
pub struct Prompt {
    pub answering: bool,
    pub refused: bool,
    desktops: u32,
    desk_refused: bool,
    // A session or its control can come and go between two UI polls.
    desk_turn: u32,
}
impl Prompt {
    pub fn page(&mut self, value: i32) {
        self.answering = value == 1;
        if value == 2 { self.refused = true; }
    }
    pub fn denied(&mut self, stream: usize, refused: i32) {
        if stream != 0 && stream as i32 == refused { self.desk_refused = true; }
    }
    pub fn new_session(&mut self) {
        self.desk_refused = false;
    }
    pub fn leave_desk(&mut self) {
        self.desk_turn = self.desk_turn.wrapping_add(1);
    }
    pub fn report(&mut self, previous: u32, screen: u32, lost_control: bool) {
        if lost_control || screen == 1 { self.leave_desk(); }
        if previous == 2 && screen != 2 {
            self.refused = false;
            if screen == 0 { self.desktops = self.desktops.wrapping_add(1); }
        }
    }
    pub fn pairing_changed(&mut self) {
        self.desk_refused = false;
        self.refused = false;
    }
}

pub fn ready(visible: bool, lost: bool, asking: bool, answering: bool) -> bool {
    visible && !answering && (asking || !lost)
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

#[test]
fn the_page_outlasts_a_stream_and_its_retries() {
    let mut prompt = Prompt::default();
    prompt.page(1);
    for asking in [false, true] {
        assert!(!ready(true, false, asking, prompt.answering));
        let (phase, why) = connected("lost", "asking", false);
        assert_eq!(connected(phase, why, true), ("streaming", ""));
        prompt.report(0, 0, false); // A new viewer starts with an empty sample.
        prompt.report(0, 2, false);
        assert_eq!(prompt.desktops, 0);
        assert!(prompt.answering);
    }
    prompt.report(2, 0, false);
    assert_eq!(prompt.desktops, 1);
    prompt.page(0);
    assert!(ready(true, false, false, prompt.answering));
    prompt.page(1);
    prompt.page(2);
    assert!(ready(true, true, true, prompt.answering));
    prompt.report(0, 0, false);
    prompt.report(0, 2, false);
    assert!(prompt.refused);
    prompt.report(2, 0, false);
    assert!(!prompt.refused);
    prompt.page(2);
    prompt.pairing_changed();
    assert!(!prompt.refused);

    // The desk link waits for Gone even after the ordinary desktop returns.
    prompt.page(1);
    prompt.new_session();
    prompt.report(2, 0, false);
    assert_eq!(prompt.desk_turn, 0);
    prompt.report(0, 0, true);
    prompt.report(0, 1, false);
    prompt.leave_desk();
    assert_eq!(prompt.desk_turn, 3);
    assert!(prompt.answering);
    prompt.page(0);
    prompt.denied(1, 1);
    prompt.report(2, 0, false);
    assert!(prompt.desk_refused && !prompt.answering && !prompt.refused);
    prompt.new_session();
    assert!(!prompt.desk_refused);
    prompt.denied(2, 1);
    assert!(!prompt.desk_refused);
    prompt.denied(2, 2);
    prompt.pairing_changed();
    assert!(!prompt.desk_refused);
}
