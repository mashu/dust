//! A paddle on a MIDI adapter, keyed as the paddles on `[` and `]` are: a
//! note starting closes a contact, and the note ending opens it.
//!
//! It is one more thing that closes the keyer's contacts ([`Contacts`]), so
//! it works on every screen, with the modes, the key speed and the sidetone
//! the keys have. It is off until it is asked for: a browser puts a
//! question to the learner before a page may hear MIDI, and none should
//! come unasked.

use cw_core::{MidiNote, MidiNotes, midi_contact};
use dioxus::core::Task;

use super::*;
use crate::midi::{self, HAS_MIDI, Listening, MidiDevices, MidiNews, MidiRefusal};
use crate::ui::widgets::{Icon, IconName, Switch};

/// What a contact closed by a note is marked with, in place of the code of
/// a key: no key's code reads like it.
const MIDI_CODE: &str = "midi:";

fn midi_code(note: u8) -> String {
    format!("{MIDI_CODE}{note}")
}

/// How listening to MIDI stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MidiState {
    /// Not asked for.
    Off,
    /// The browser would put its question, and waits to be told to.
    AskFirst,
    /// The system, or the browser and the learner, are yet to answer.
    Asking,
    Listening(MidiDevices),
    Refused(MidiRefusal),
}

/// A paddle being taught: which contact is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Teaching {
    Dit,
    /// The dah, after this note for the dit.
    Dah(u8),
}

/// The app's MIDI paddle, as the screens reach it.
#[derive(Clone, Copy)]
pub struct MidiPaddle {
    keys: PaddleKeys,
    state: Signal<MidiState>,
    teaching: Signal<Option<Teaching>>,
    /// The last note that came in and is no contact, until one that is.
    stray: Signal<Option<u8>>,
    /// How often the learner has asked for it by hand, which lets the
    /// browser put its question.
    asked: Signal<usize>,
    listening: CopyValue<Option<Listening>>,
    /// Finding out whether the browser would put its question.
    finding_out: CopyValue<Option<Task>>,
}

/// Listen to a MIDI paddle for as long as the settings have it, and hand
/// what can be done with it to every screen below.
pub(super) fn listen_midi_paddle(keys: PaddleKeys) {
    let midi = use_context_provider(|| {
        in_root(|| MidiPaddle {
            keys,
            state: Signal::new(MidiState::Off),
            teaching: Signal::new(None),
            stray: Signal::new(None),
            asked: Signal::new(0),
            listening: CopyValue::new(None),
            finding_out: CopyValue::new(None),
        })
    });
    let news = use_callback(move |news| midi.hear(news));
    let wanted = use_memo(move || keys.settings.read().playback.midi_paddle);
    use_effect(move || {
        let asked = (midi.asked)() > 0;
        midi.stop();
        if HAS_MIDI && wanted() {
            midi.start(asked, news);
        }
    });
    use_drop(move || midi.stop());
}

impl MidiPaddle {
    /// Begin to listen. Asked for by hand, the browser may put its question;
    /// as the app opens with it on, it is listened to at once only where
    /// the learner has answered before.
    fn start(mut self, asked: bool, news: Callback<MidiNews>) {
        self.set_state(MidiState::Asking);
        if asked {
            self.listening.set(Some(midi::listen(news)));
            return;
        }
        let finding_out = dioxus::core::spawn_forever(async move {
            if midi::asks_first().await {
                self.set_state(MidiState::AskFirst);
            } else {
                self.listening.set(Some(midi::listen(news)));
            }
        });
        self.finding_out.set(Some(finding_out));
    }

    fn stop(mut self) {
        if let Some(finding_out) = self.finding_out.take() {
            finding_out.cancel();
        }
        self.listening.set(None);
        self.set_state(MidiState::Off);
        self.teach(None);
        self.set_stray(None);
        self.keys.open_midi();
    }

    /// The switch, and what else asks for it by hand.
    fn turn(mut self, on: bool) {
        self.keys.settings.write().playback.midi_paddle = on;
        self.asked.set(if on { *self.asked.peek() + 1 } else { 0 });
    }

    fn hear(self, news: MidiNews) {
        match news {
            MidiNews::Message(message) => {
                if let Some(note) = MidiNote::read(&message) {
                    self.note(note);
                }
            }
            MidiNews::Devices(devices) => {
                // One pulled out sends no more: nothing of it stays closed.
                self.keys.open_midi();
                self.set_state(MidiState::Listening(devices));
            }
            MidiNews::Refused(why) => {
                self.keys.open_midi();
                self.set_state(MidiState::Refused(why));
            }
        }
    }

    fn note(self, note: MidiNote) {
        if !note.on {
            self.keys.midi_opened(note.note);
            return;
        }
        // As a key does, it keys the window in use, and not Dust behind
        // another program, one keying the same paddle, maybe on the air.
        if !crate::page::in_use() {
            return;
        }
        let teaching = *self.teaching.peek();
        if let Some(teaching) = teaching {
            self.taught(teaching, note.note);
            return;
        }
        let taught = self.keys.settings.peek().playback.midi_notes;
        match midi_contact(note.note, taught) {
            Some(paddle) => {
                self.set_stray(None);
                self.keys.midi_closed(paddle, note.note);
            }
            None => self.set_stray(Some(note.note)),
        }
    }

    /// A note came in answer to what is asked for. The dit's again, asked
    /// for the dah, is the dit paddle pressed twice, and no answer.
    fn taught(mut self, teaching: Teaching, note: u8) {
        match teaching {
            Teaching::Dit => self.teach(Some(Teaching::Dah(note))),
            Teaching::Dah(dit) if dit != note => {
                let notes = Some(MidiNotes { dit, dah: note });
                self.keys.settings.write().playback.midi_notes = notes;
                self.teach(None);
            }
            Teaching::Dah(_) => {}
        }
    }

    fn teach(mut self, teaching: Option<Teaching>) {
        if *self.teaching.peek() != teaching {
            self.set_stray(None);
            self.keys.open_midi();
            self.teaching.set(teaching);
        }
    }

    fn set_state(mut self, state: MidiState) {
        let there = matches!(&state, MidiState::Listening(devices) if !devices.heard.is_empty());
        if *self.keys.midi_there.peek() != there {
            self.keys.midi_there.set(there);
        }
        if *self.state.peek() != state {
            self.state.set(state);
        }
    }

    fn set_stray(mut self, stray: Option<u8>) {
        if *self.stray.peek() != stray {
            self.stray.set(stray);
        }
    }
}

impl PaddleKeys {
    /// A note of the paddle's started: its contact closes, unless a key
    /// holds it closed already.
    fn midi_closed(mut self, paddle: Paddle, note: u8) {
        let closed = self.contacts.write().press(paddle, &midi_code(note));
        if closed {
            self.press(paddle);
        }
    }

    /// A note ended: the contact it closed opens, whichever that note reads
    /// as by now.
    fn midi_opened(mut self, note: u8) {
        let opened = self.contacts.write().release(&midi_code(note), None);
        if let Some(paddle) = opened {
            self.release(paddle);
        }
    }

    /// Open whatever a note closed, and nothing a key did.
    fn open_midi(mut self) {
        for paddle in [Paddle::Dit, Paddle::Dah] {
            let by_midi = self
                .contacts
                .write()
                .slot(paddle)
                .take_if(|code| code.starts_with(MIDI_CODE))
                .is_some();
            if by_midi {
                self.release(paddle);
            }
        }
    }
}

/// How it stands, in a line under the switch. The devices go unnamed: what
/// one calls itself is its maker's name for it, and not what it is.
fn midi_says(
    state: &MidiState,
    teaching: Option<Teaching>,
    stray: Option<u8>,
    taught: Option<MidiNotes>,
) -> String {
    let devices = match state {
        MidiState::Off => return String::new(),
        MidiState::AskFirst => {
            return "Your browser asks you before it lets Dust hear MIDI.".to_string();
        }
        MidiState::Asking => return "Waiting for MIDI…".to_string(),
        MidiState::Refused(MidiRefusal::NotHere) if cfg!(target_os = "android") => {
            return "This phone has no MIDI. A USB paddle that types [ and ] works without it."
                .to_string();
        }
        MidiState::Refused(MidiRefusal::NotHere) => {
            return "This browser has no MIDI. Chrome, Edge and Firefox have it; Safari does not."
                .to_string();
        }
        MidiState::Refused(MidiRefusal::Blocked) => {
            return "Your browser blocks MIDI for this page. Allow it in the page's site settings, then try again.".to_string();
        }
        MidiState::Refused(MidiRefusal::Failed) => {
            return "MIDI could not be opened here.".to_string();
        }
        MidiState::Listening(devices) => devices,
    };
    match teaching {
        Some(Teaching::Dit) => return "Press your dit paddle.".to_string(),
        Some(Teaching::Dah(_)) => return "Now press your dah paddle.".to_string(),
        None => {}
    }
    if let Some(note) = stray {
        return format!("Note {note} came in, which is neither paddle yet. Set your paddles.");
    }
    let mut says = Vec::new();
    if devices.heard.is_empty() && devices.busy.is_empty() {
        says.push("No MIDI device found. Plug yours in and it is picked up.".to_string());
    }
    if !devices.heard.is_empty() {
        says.push(match devices.heard.len() {
            1 => "MIDI device connected.".to_string(),
            count => format!("{count} MIDI devices connected."),
        });
        if let Some(MidiNotes { dit, dah }) = taught {
            says.push(format!("Note {dit} is the dit, {dah} the dah."));
        }
    }
    if !devices.busy.is_empty() {
        let which = match (devices.heard.len(), devices.busy.len()) {
            (0, 1) => "Your MIDI device is".to_string(),
            (_, 1) => "Another is".to_string(),
            (_, count) => format!("{count} are"),
        };
        says.push(format!(
            "{which} in use by another program: close it there, then turn this off and on."
        ));
    }
    says.join(" ")
}

/// How the paddles stand in a few words, for a screen that has no more of
/// them than that, and the dot that goes before a MIDI one's.
fn chip_says(
    state: &MidiState,
    stray: bool,
    mode: KeyerMode,
) -> (Option<&'static str>, &'static str) {
    let says = match state {
        MidiState::Off if mode.is_straight() => return (None, "Key: [ or ]"),
        MidiState::Off => return (None, "Paddles: [ and ]"),
        MidiState::Asking => "Looking for a MIDI paddle",
        MidiState::AskFirst => "MIDI paddle not allowed yet",
        MidiState::Refused(MidiRefusal::NotHere) => "No MIDI here",
        MidiState::Refused(MidiRefusal::Blocked) => "MIDI is blocked",
        MidiState::Refused(MidiRefusal::Failed) => "MIDI could not be opened",
        MidiState::Listening(devices) if !devices.heard.is_empty() => {
            if !stray {
                return (Some("status-dot ready"), "MIDI paddle connected");
            }
            "MIDI paddle not set yet"
        }
        MidiState::Listening(devices) if devices.busy.is_empty() => "No MIDI paddle found",
        MidiState::Listening(_) => "MIDI paddle in use elsewhere",
    };
    (Some("status-dot"), says)
}

/// How the paddles stand, on a chip that leads to where they are set.
#[component]
pub fn PaddleChip(mode: KeyerMode, onclick: EventHandler<()>) -> Element {
    let midi = try_use_context::<MidiPaddle>().filter(|_| HAS_MIDI);
    let (dot, says) = match midi {
        Some(midi) => chip_says(&midi.state.read(), (midi.stray)().is_some(), mode),
        None => chip_says(&MidiState::Off, false, mode),
    };
    rsx! {
        span { role: "status",
            button {
                id: control_id("btn", "paddle settings"),
                class: "link-toggle",
                title: "Paddle settings",
                onclick: move |_| onclick.call(()),
                if let Some(dot) = dot {
                    span { class: dot, aria_hidden: "true" }
                } else {
                    Icon { name: IconName::Sliders }
                }
                "{says}"
            }
        }
    }
}

/// Hear a MIDI paddle or not, how that stands, and what its paddles are.
/// Nothing at all in a build that has no MIDI, or drawn without the app's
/// keyer.
#[component]
pub fn MidiControls() -> Element {
    let midi = try_use_context::<MidiPaddle>().filter(|_| HAS_MIDI);
    let Some(midi) = midi else {
        return rsx! {};
    };
    let (on, taught) = {
        let playback = &midi.keys.settings.read().playback;
        (playback.midi_paddle, playback.midi_notes)
    };
    let state = midi.state.read();
    let teaching = (midi.teaching)();
    let says = midi_says(&state, teaching, (midi.stray)(), taught);
    let can_teach = matches!(&*state, MidiState::Listening(devices) if !devices.heard.is_empty());
    let can_ask = matches!(
        &*state,
        MidiState::AskFirst | MidiState::Refused(MidiRefusal::Blocked | MidiRefusal::Failed)
    );
    rsx! {
        Switch {
            title: "MIDI paddle",
            description: "For a paddle on a USB MIDI adapter. Dust does the keying, at your key speed.",
            checked: on,
            onchange: move |on| midi.turn(on),
        }
        if on {
            div { class: "midi-line",
                p { id: "midi-says", class: "muted hint small", role: "status", "{says}" }
                if can_ask {
                    button {
                        id: control_id("btn", "allow midi"),
                        class: "btn btn-secondary btn-sm",
                        onclick: move |_| midi.turn(true),
                        if *state == MidiState::AskFirst { "Allow MIDI" } else { "Try again" }
                    }
                } else if teaching.is_some() {
                    button {
                        id: control_id("btn", "cancel paddles"),
                        class: "btn btn-secondary btn-sm",
                        onclick: move |_| midi.teach(None),
                        "Cancel"
                    }
                } else if can_teach {
                    button {
                        id: control_id("btn", "set paddles"),
                        class: "btn btn-secondary btn-sm",
                        onclick: move |_| midi.teach(Some(Teaching::Dit)),
                        "Set paddles"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi::fake;
    use crate::testing::{Ui, run};

    const DIT: u8 = 69;
    const DAH: u8 = 70;

    fn down(ui: &mut Ui, note: u8) {
        fake::send(&[0x90, note, 100]);
        ui.settle();
    }

    fn up(ui: &mut Ui, note: u8) {
        fake::send(&[0x80, note, 0]);
        ui.settle();
    }

    /// The app on Settings, iambic A at 20 WPM, listening to a paddle that
    /// was plugged in.
    fn listening() -> Ui {
        fake::ask_first(false);
        fake::take_listened();
        crate::page::set_in_use(true);
        let mut settings = TrainingSettings::default();
        settings.playback.keyer_mode = KeyerMode::IambicA;
        let (mut ui, _recorder) = Ui::app_with_settings(settings);
        ui.click("nav-settings");
        ui.unfold("key-and-paddles");
        ui.commit("switch-midi-paddle", "true");
        fake::plug_in(&["Paddle"]);
        ui.settle();
        ui
    }

    /// A paddle that is plugged in has the output awake on every screen, so
    /// that a squeeze never waits for the sound device to start; pulled
    /// out, or with the page out of sight, the output sleeps as it does for
    /// everyone else.
    #[test]
    fn a_paddle_plugged_in_keeps_the_output_awake() {
        run(|| async {
            fake::ask_first(false);
            fake::take_listened();
            let mut settings = TrainingSettings::default();
            settings.playback.midi_paddle = true;
            let (mut ui, recorder) = Ui::app_with_settings(settings);
            ui.advance(100).await;
            fake::plug_in(&["Paddle"]);
            ui.click("nav-stats");
            ui.advance(5_000).await;
            assert_eq!(recorder.sleeps.get(), 0, "ready for a squeeze");
            assert!(recorder.quick.get(), "and quick to answer it");

            ui.with_app(|_| crate::page_hidden::hide_page());
            ui.advance(3_000).await;
            assert!(recorder.asleep.get(), "asleep out of sight");
            ui.with_app(|_| crate::page_hidden::show_page());
            ui.advance(3_000).await;
            assert!(!recorder.asleep.get(), "ready again back in sight");

            fake::plug_in(&[]);
            ui.advance(3_000).await;
            assert!(recorder.asleep.get(), "asleep with none plugged in");
        });
    }

    /// The chip says how a MIDI paddle stands, and is green for one that
    /// keys; with none to hear, it says what the paddles are.
    #[test]
    fn the_chip_says_how_the_paddles_stand() {
        let devices = |heard: &[&str], busy: &[&str]| {
            let names = |names: &[&str]| names.iter().map(ToString::to_string).collect();
            MidiState::Listening(MidiDevices {
                heard: names(heard),
                busy: names(busy),
            })
        };
        let mode = KeyerMode::IambicB;
        let ready = (Some("status-dot ready"), "MIDI paddle connected");
        assert_eq!(chip_says(&devices(&["A"], &["B"]), false, mode), ready);
        for (state, stray, says) in [
            (devices(&["A"], &[]), true, "MIDI paddle not set yet"),
            (devices(&[], &[]), false, "No MIDI paddle found"),
            (devices(&[], &["B"]), false, "MIDI paddle in use elsewhere"),
            (MidiState::AskFirst, false, "MIDI paddle not allowed yet"),
            (
                MidiState::Refused(MidiRefusal::NotHere),
                false,
                "No MIDI here",
            ),
        ] {
            assert_eq!(chip_says(&state, stray, mode), (Some("status-dot"), says));
        }
        let off = |mode| chip_says(&MidiState::Off, false, mode);
        assert_eq!(off(mode), (None, "Paddles: [ and ]"));
        assert_eq!(off(KeyerMode::Straight), (None, "Key: [ or ]"));
    }

    fn heard(ui: &Ui, letters: &str) -> bool {
        ui.has(&format!(">{letters}<"))
    }

    fn says(ui: &Ui, text: &str) {
        assert!(ui.has(text), "{text}: {}", ui.html());
    }

    /// A paddle on a MIDI adapter keys as one on `[` and `]` does: a tap,
    /// a hold that repeats, and a squeeze that alternates.
    #[test]
    fn a_midi_paddle_keys_the_keyer() {
        run(|| async {
            let mut ui = listening();
            says(&ui, "MIDI device connected.");
            // A dah let go is T.
            down(&mut ui, DAH);
            ui.advance(40).await;
            up(&mut ui, DAH);
            ui.advance(600).await;
            assert!(heard(&ui, "T"), "{}", ui.html());
            // Dits for as long as it is held: 120 ms each with its space.
            down(&mut ui, DIT);
            ui.advance(300).await;
            up(&mut ui, DIT);
            ui.advance(600).await;
            assert!(heard(&ui, "TS"), "{}", ui.html());
            // Squeezed, dah first, and let go in the third element: K.
            down(&mut ui, DAH);
            ui.advance(12).await;
            down(&mut ui, DIT);
            ui.advance(360).await;
            up(&mut ui, DIT);
            up(&mut ui, DAH);
            ui.advance(800).await;
            assert!(heard(&ui, "TSK"), "{}", ui.html());
        });
    }

    /// A note started at no velocity ends it, as many devices end one, and
    /// what is no note, a clock or a controller, keys nothing.
    #[test]
    fn a_note_ended_at_no_velocity_opens_the_paddle() {
        run(|| async {
            let mut ui = listening();
            down(&mut ui, DAH);
            fake::send(&[0xf8]);
            fake::send(&[0xb0, 0, 0]);
            ui.advance(40).await;
            fake::send(&[0x90, DAH, 0]);
            ui.advance(1_000).await;
            assert!(heard(&ui, "T"), "{}", ui.html());
        });
    }

    /// Off until asked for: nothing listens, so no browser asks. Turned off
    /// again it is let go of, a paddle held at the time not left keying.
    #[test]
    fn midi_is_listened_to_only_while_it_is_on() {
        run(|| async {
            fake::take_listened();
            let (mut ui, _recorder) = Ui::app();
            ui.advance(100).await;
            assert!(!fake::listened_to());
            assert_eq!(fake::take_listened(), 0);
            ui.click("nav-settings");
            ui.unfold("key-and-paddles");
            assert!(!ui.shows("midi-says"));
            ui.commit("switch-midi-paddle", "true");
            assert_eq!(fake::take_listened(), 1, "once, so asked once");
            fake::plug_in(&["Paddle"]);
            down(&mut ui, DAH);
            ui.commit("switch-midi-paddle", "false");
            assert!(!fake::listened_to());
            ui.advance(3_000).await;
            assert!(heard(&ui, "T"), "one dah, not many: {}", ui.html());
        });
    }

    /// Kept on, it is on again as the app opens, but a browser that would
    /// put its question waits for the learner to ask for it.
    #[test]
    fn the_app_opening_asks_the_learner_nothing() {
        run(|| async {
            let mut settings = TrainingSettings::default();
            settings.playback.midi_paddle = true;
            fake::ask_first(false);
            fake::take_listened();
            let (mut ui, _recorder) = Ui::app_with_settings(settings.clone());
            ui.advance(20).await;
            assert_eq!(fake::take_listened(), 1, "answered before");
            drop(ui);

            fake::ask_first(true);
            let (mut ui, _recorder) = Ui::app_with_settings(settings);
            ui.advance(20).await;
            assert_eq!(fake::take_listened(), 0);
            ui.click("nav-settings");
            ui.unfold("key-and-paddles");
            says(&ui, "Your browser asks you before it lets Dust hear MIDI.");
            ui.click("btn-allow-midi");
            assert_eq!(fake::take_listened(), 1);
            fake::ask_first(false);
        });
    }

    /// A paddle on notes nobody published is taught, by pressing each: what
    /// came in says so, the presses that teach key nothing, and from then
    /// on those notes key and the published ones do not.
    #[test]
    fn a_paddle_on_other_notes_is_taught() {
        run(|| async {
            let mut ui = listening();
            down(&mut ui, 60);
            up(&mut ui, 60);
            says(&ui, "Note 60 came in, which is neither paddle yet.");
            ui.click("btn-set-paddles");
            says(&ui, "Press your dit paddle.");
            down(&mut ui, 62);
            up(&mut ui, 62);
            says(&ui, "Now press your dah paddle.");
            // The dit again is no answer.
            down(&mut ui, 62);
            up(&mut ui, 62);
            says(&ui, "Now press your dah paddle.");
            down(&mut ui, 60);
            up(&mut ui, 60);
            says(
                &ui,
                "MIDI device connected. Note 62 is the dit, 60 the dah.",
            );
            ui.advance(600).await;
            assert!(!heard(&ui, "E") && !heard(&ui, "T"), "{}", ui.html());
            down(&mut ui, 60);
            ui.advance(40).await;
            up(&mut ui, 60);
            ui.advance(600).await;
            assert!(heard(&ui, "T"), "{}", ui.html());
            down(&mut ui, DIT);
            up(&mut ui, DIT);
            ui.advance(600).await;
            assert!(heard(&ui, "T"), "{}", ui.html());
            let kept = ui.stored_settings().await.playback.midi_notes;
            assert_eq!(kept, Some(MidiNotes { dit: 62, dah: 60 }));
        });
    }

    #[test]
    fn teaching_can_be_called_off() {
        run(|| async {
            let mut ui = listening();
            ui.click("btn-set-paddles");
            down(&mut ui, 62);
            up(&mut ui, 62);
            ui.click("btn-cancel-paddles");
            says(&ui, "MIDI device connected.");
            assert_eq!(ui.stored_settings().await.playback.midi_notes, None);
        });
    }

    /// Pulled out with a paddle held, a device sends no end to its note:
    /// the paddle opens, rather than key on for good. A key held stays.
    #[test]
    fn a_device_pulled_out_opens_what_it_held() {
        run(|| async {
            let mut ui = listening();
            down(&mut ui, DAH);
            ui.advance(40).await;
            fake::plug_in(&[]);
            ui.advance(2_000).await;
            assert!(heard(&ui, "T"), "{}", ui.html());
            says(&ui, "No MIDI device found.");
        });
    }

    /// With another program in front, one keying the same paddle on the air
    /// say, Dust keeps quiet, as it does for a key pressed there; a paddle
    /// let go is heard all the same.
    #[test]
    fn a_paddle_keys_dust_only_while_dust_is_in_use() {
        run(|| async {
            let mut ui = listening();
            crate::page::set_in_use(false);
            down(&mut ui, DAH);
            up(&mut ui, DAH);
            ui.advance(1_000).await;
            assert!(!heard(&ui, "T"), "{}", ui.html());
            crate::page::set_in_use(true);
            down(&mut ui, DAH);
            ui.advance(40).await;
            crate::page::set_in_use(false);
            up(&mut ui, DAH);
            ui.advance(2_000).await;
            assert!(heard(&ui, "T"), "one dah, not many: {}", ui.html());
            crate::page::set_in_use(true);
        });
    }

    #[test]
    fn a_refusal_says_what_to_do() {
        run(|| async {
            let mut ui = listening();
            fake::refuse(MidiRefusal::Blocked);
            ui.settle();
            says(&ui, "Your browser blocks MIDI for this page.");
            fake::take_listened();
            ui.click("btn-allow-midi");
            assert_eq!(fake::take_listened(), 1, "asked again");
            fake::refuse(MidiRefusal::NotHere);
            ui.settle();
            says(&ui, "This browser has no MIDI.");
            assert!(!ui.shows("btn-allow-midi"), "nothing to try again");
            fake::plug_in_busy("Paddle");
            ui.settle();
            says(&ui, "Your MIDI device is in use by another program");
        });
    }
}
