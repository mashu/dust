//! The sending practice's screen, and the way in to it: one character asked
//! for at a time, shown how it is sent, and what was keyed shown under it.

use cw_core::{
    KeyerMode, Sending, Sent, SplitMix64, WPM_MAX, WPM_MIN, compute_char_pool, morse_for,
    sendable_characters,
};
use dioxus::prelude::*;

use crate::page_hidden::SENDING_HIDDEN;
use crate::playback::start_sending_sample;
use crate::routes::use_preview_stop_when_hidden;
use crate::state::{AppCtx, Screen};
use crate::time::{seed_rng, sleep_ms};
use crate::ui::listen::{MorseBars, chip_id, spoken};
use crate::ui::paddle::{Elements, MidiControls, NoSidetone, PaddleKeys, paddle_hint};
use crate::ui::widgets::{CardHead, Icon, IconName, NumberField, Seg, control_id, html_bool};

/// How long a character sent right shows so before the next is asked for.
pub(crate) const RIGHT_SHOWS_MS: u32 = 900;

/// The way in to the sending practice from another screen.
#[component]
pub fn SendingCard(on_sending: EventHandler<()>) -> Element {
    rsx! {
        div { class: "card lesson-way-in",
            CardHead {
                icon: IconName::Signal,
                title: "Practise sending",
                note: "Key one character at a time, shown how each is sent.",
                button {
                    id: control_id("btn", "practise sending"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_sending.call(()),
                    Icon { name: IconName::Play }
                    "Start"
                }
            }
        }
    }
}

/// The characters practised: those the learner copies now, or every one.
fn pool(ctx: AppCtx, every: bool) -> Vec<char> {
    if every {
        sendable_characters()
    } else {
        compute_char_pool(&ctx.settings.peek())
            .into_iter()
            .collect()
    }
}

#[component]
pub fn SendingRoute() -> Element {
    let ctx = use_context::<AppCtx>();
    let keys = use_context::<PaddleKeys>();
    let mut every = use_signal(|| false);
    let mut rng = use_hook(|| CopyValue::new(SplitMix64::new(seed_rng())));
    let mut practice = use_signal(move || {
        keys.clear_elements();
        Sending::new(&pool(ctx, false), &mut *rng.write())
    });
    // Counts what was asked for, so that the wait after a character sent
    // right ends that one and none picked since.
    let mut turn = use_hook(|| CopyValue::new(0_u32));
    let mut ask = move |change: &mut dyn FnMut(&mut Sending, &mut SplitMix64)| {
        *turn.write() += 1;
        keys.stop();
        keys.clear_elements();
        change(&mut practice.write(), &mut rng.write());
    };
    // What plays is not what is keyed: it stops as the first element comes.
    let elements = keys.elements();
    use_effect(move || {
        if !elements.read().pattern.is_empty() && ctx.preview.peek().is_letters() {
            ctx.stop_audio();
        }
    });
    let open = !practice.read().done();
    keys.use_sending(open, move |letter| {
        practice.write().keyed(letter);
        if !practice.peek().done() {
            return;
        }
        let now = *turn.peek();
        spawn(async move {
            sleep_ms(RIGHT_SHOWS_MS).await;
            if *turn.peek() == now {
                ask(&mut |practice, rng| practice.next(rng));
            }
        });
    });
    use_preview_stop_when_hidden(ctx, SENDING_HIDDEN);
    let settings = ctx.settings.read();
    // Nothing to choose between once every character is the learner's.
    let choice = pool(ctx, false).len() < sendable_characters().len();
    rsx! {
        SendingView {
            practice: practice(),
            elements: elements(),
            every: choice.then_some(every()),
            mode: settings.playback.keyer_mode,
            wpm: settings.playback.keyer_wpm,
            on_every: move |all| {
                every.set(all);
                let pool = pool(ctx, all);
                ask(&mut |practice, rng| *practice = Sending::new(&pool, rng));
            },
            on_pick: move |ch| ask(&mut |practice, rng| practice.pick(ch, rng)),
            on_next: move |()| ask(&mut |practice, rng| practice.next(rng)),
            on_hear: move |()| start_sending_sample(ctx, practice.peek().asked()),
            on_wpm: move |wpm| {
                let mut settings = ctx.settings;
                settings.write().playback.keyer_wpm = wpm;
            },
            on_back: move |()| ctx.go_to(Screen::Home),
        }
    }
}

/// What to do, or what was keyed, in one line under what is asked for.
fn says(asked: char, sent: Option<&Sent>) -> String {
    match sent {
        None => "Send it on your paddle.".to_string(),
        Some(Sent::Right) => "Right.".to_string(),
        Some(Sent::Other(keyed)) => format!("That was {keyed}. Send {asked} again."),
        Some(Sent::Nothing) => format!("That is no character. Send {asked} again."),
    }
}

#[component]
pub fn SendingView(
    practice: Sending,
    /// What is being keyed, or was last.
    elements: Elements,
    /// Whether every character is practised, rather than the learner's own;
    /// none where those are every one.
    every: Option<bool>,
    mode: KeyerMode,
    wpm: f64,
    on_every: EventHandler<bool>,
    on_pick: EventHandler<Option<char>>,
    on_next: EventHandler<()>,
    on_hear: EventHandler<()>,
    on_wpm: EventHandler<f64>,
    on_back: EventHandler<()>,
) -> Element {
    let asked = practice.asked();
    let picked = practice.picked();
    let pattern = morse_for(asked).unwrap_or_default();
    let Elements {
        pattern: keyed,
        ended,
    } = elements;
    // Right or wrong once a letter has ended, and until another is begun:
    // one tried again does not start out wrong.
    let sent = practice.sent().filter(|_| ended);
    let (kind, icon) = match sent {
        None => ("", None),
        Some(Sent::Right) => (" good", Some(IconName::Check)),
        Some(_) => (" bad", Some(IconName::X)),
    };
    let chip = |active| {
        if active {
            "letter-chip active"
        } else {
            "letter-chip"
        }
    };
    rsx! {
        div { class: "stack",
            header { class: "row-between",
                div {
                    h2 { class: "page-title", "Practise sending" }
                    p { class: "page-sub", "Nothing here is scored." }
                }
                button {
                    id: control_id("btn", "sending back"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_back.call(()),
                    Icon { name: IconName::Back }
                    "Back"
                }
            }
            if let Some(every) = every {
                div { class: "segmented", role: "group", aria_label: "Which characters",
                    Seg {
                        label: "Your characters",
                        active: !every,
                        onclick: move |()| on_every.call(false),
                    }
                    Seg {
                        label: "All characters",
                        active: every,
                        onclick: move |()| on_every.call(true),
                    }
                }
            }
            div { class: "chip-strip", role: "group", aria_label: "Character to send",
                button {
                    id: control_id("btn", "mixed"),
                    class: "{chip(picked.is_none())} word-chip",
                    "aria-pressed": if picked.is_none() { "true" } else { "false" },
                    onclick: move |_| on_pick.call(None),
                    "Mixed"
                }
                for ch in practice.pool().iter().copied() {
                    button {
                        key: "{ch}",
                        id: chip_id(ch),
                        class: chip(picked == Some(ch)),
                        "aria-pressed": if picked == Some(ch) { "true" } else { "false" },
                        onclick: move |_| on_pick.call(Some(ch)),
                        "{ch}"
                    }
                }
            }
            div { class: "card listen-stage lesson-stage sending-stage",
                p { id: "sending-asked", class: "listen-glyph", "{asked}" }
                MorseBars { pattern }
                p { class: "mono lesson-sounds", {spoken(pattern)} }
                div { id: "sending-keyed", class: "sending-keyed{kind}", "data-keyed": "{keyed}",
                    MorseBars { pattern: keyed.clone() }
                }
                p { id: "sending-says", class: "lesson-says{kind}", role: "status",
                    if let Some(icon) = icon {
                        Icon { name: icon }
                    }
                    {says(asked, sent)}
                }
            }
            div { class: "lesson-actions",
                button {
                    id: control_id("btn", "hear it"),
                    class: "btn btn-secondary",
                    onclick: move |_| on_hear.call(()),
                    Icon { name: IconName::Headphones }
                    "Hear it"
                }
                button {
                    id: control_id("btn", "skip"),
                    class: "btn btn-secondary",
                    disabled: html_bool(picked.is_some()),
                    onclick: move |_| on_next.call(()),
                    "Skip"
                }
            }
            div { class: "card sending-key",
                CardHead {
                    icon: IconName::Sliders,
                    title: "Your key",
                    note: paddle_hint(mode),
                }
                NumberField {
                    label: "Key speed",
                    value: wpm,
                    min: WPM_MIN,
                    max: WPM_MAX,
                    step: 1.0,
                    unit: "WPM",
                    onchange: move |wpm| on_wpm.call(wpm),
                }
                NoSidetone {}
                MidiControls {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::fake::{Call, Recorder};
    use crate::midi::fake;
    use crate::testing::{Ui, run};
    use cw_core::TrainingSettings;
    use std::rc::Rc;

    /// 20 WPM: a dit is 60 ms.
    const DIT_MS: u64 = 60;

    /// The practice opened from Home, with a MIDI paddle there to key it.
    async fn practising(settings: TrainingSettings) -> (Ui, Rc<Recorder>) {
        fake::ask_first(false);
        crate::page::set_in_use(true);
        let (mut ui, recorder) = Ui::app_with_settings(settings);
        ui.advance(20).await;
        fake::plug_in(&["Paddle"]);
        ui.click("btn-practise-sending");
        assert_eq!(ui.screen(), "sending");
        (ui, recorder)
    }

    fn settings() -> TrainingSettings {
        let mut settings = TrainingSettings::default();
        settings.playback.keyer_mode = KeyerMode::IambicA;
        settings.playback.midi_paddle = true;
        settings
    }

    fn asked(ui: &Ui) -> char {
        let html = ui.html();
        let from = html.find("id=\"sending-asked\"").expect("asked for");
        let from = from + html[from..].find('>').expect("a tag") + 1;
        html[from..].chars().next().expect("a character")
    }

    /// Key `pattern` a paddle at a time, each let go in its own element.
    async fn key(ui: &mut Ui, pattern: &str) {
        for mark in pattern.chars() {
            let (note, dits) = if mark == '.' { (1, 1) } else { (2, 3) };
            fake::send(&[0x90, note, 127]);
            ui.advance(20).await;
            fake::send(&[0x80, note, 0]);
            // The rest of the element, and the space after it.
            ui.advance((dits + 1) * DIT_MS - 20).await;
        }
        // The letter's space.
        ui.advance(3 * DIT_MS).await;
    }

    /// A character is shown with how it is sent; keyed right, it says so
    /// and another comes.
    #[test]
    fn a_character_sent_right_brings_the_next() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            let first = asked(&ui);
            let pattern = morse_for(first).expect("a pattern");
            assert!(ui.has(&spoken(pattern)), "shown how: {}", ui.html());
            assert!(ui.has("Send it on your paddle."));
            key(&mut ui, pattern).await;
            assert!(ui.has("Right."), "{first} {pattern}: {}", ui.html());
            assert!(ui.has(&format!("data-keyed=\"{pattern}\"")));
            ui.advance(u64::from(RIGHT_SHOWS_MS) + 50).await;
            assert_ne!(asked(&ui), first);
            assert!(ui.has("data-keyed=\"\""), "nothing keyed for it yet");
            assert!(ui.has("Send it on your paddle."));
        });
    }

    /// Keyed wrong, the character stays, with what was keyed under it: one
    /// that is another character is named, and one that is none said so.
    #[test]
    fn a_character_sent_wrong_stays_and_says_what_was_keyed() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            ui.click("seg-all-characters");
            ui.click("chip-k");
            key(&mut ui, "-.").await;
            assert!(ui.has("That was N. Send K again."), "{}", ui.html());
            assert!(ui.has("data-keyed=\"-.\""));
            // More dits than any character has.
            key(&mut ui, ".......").await;
            assert!(ui.has("That is no character. Send K again."));
            assert!(ui.has("data-keyed=\".......\""), "{}", ui.html());
            assert!(ui.has("lesson-says bad"));
            // Tried again, it does not start out wrong.
            fake::send(&[0x90, 2, 127]);
            ui.advance(20).await;
            assert!(ui.has("data-keyed=\"-\""), "{}", ui.html());
            assert!(ui.has("Send it on your paddle.") && !ui.has("lesson-says bad"));
            fake::send(&[0x80, 2, 0]);
            ui.advance(8 * DIT_MS).await;
            assert!(ui.has("That was T. Send K again."), "{}", ui.html());
            key(&mut ui, "-.-").await;
            assert!(ui.has("Right."), "{}", ui.html());
            // Picked, it stays for as long as it is wanted.
            ui.advance(u64::from(RIGHT_SHOWS_MS) + 50).await;
            assert_eq!(asked(&ui), 'K');
            assert!(ui.has("Send it on your paddle."));
        });
    }

    /// The elements show as they are keyed, before the letter has ended.
    #[test]
    fn what_is_keyed_shows_as_it_is_keyed() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            fake::send(&[0x90, 2, 127]);
            ui.advance(20).await;
            assert!(ui.has("data-keyed=\"-\""), "{}", ui.html());
            ui.advance(4 * DIT_MS).await;
            assert!(ui.has("data-keyed=\"--\""), "held, it repeats");
            fake::send(&[0x80, 2, 0]);
            ui.advance(10 * DIT_MS).await;
        });
    }

    /// The paddles of a keyboard key it as MIDI ones do.
    #[test]
    fn the_brackets_key_it_too() {
        run(|| async {
            let mut settings = settings();
            settings.playback.midi_paddle = false;
            let (mut ui, _recorder) = practising(settings).await;
            ui.click("seg-all-characters");
            ui.click("chip-t");
            let dah = Key::Character("]".into());
            ui.press_key("btn-hear-it", dah.clone(), Code::BracketRight);
            ui.advance(20).await;
            ui.release_key("btn-hear-it", dah, Code::BracketRight);
            ui.advance(8 * DIT_MS).await;
            assert!(ui.has("Right."), "{}", ui.html());
        });
    }

    /// Picking another character while a right one still shows is not
    /// undone by the wait for the next.
    #[test]
    fn a_character_picked_is_not_taken_away_again() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            ui.click("seg-all-characters");
            ui.click("chip-e");
            key(&mut ui, ".").await;
            assert!(ui.has("Right."));
            ui.click("btn-mixed");
            let now = asked(&ui);
            ui.advance(u64::from(RIGHT_SHOWS_MS) + 50).await;
            assert_eq!(asked(&ui), now);
            ui.click("btn-skip");
            assert_ne!(asked(&ui), now);
        });
    }

    /// Hear it plays the character, and stops as the learner's own comes.
    #[test]
    fn it_can_be_heard_first() {
        run(|| async {
            let (mut ui, recorder) = practising(settings()).await;
            ui.click("btn-hear-it");
            ui.advance(20).await;
            let sent = Call::Start(asked(&ui).to_string());
            assert!(recorder.calls.borrow().contains(&sent));
            assert!(ui.with_app(|ctx| ctx.preview.peek().is_letters()));
            fake::send(&[0x90, 1, 127]);
            ui.advance(20).await;
            assert!(!ui.with_app(|ctx| ctx.preview.peek().is_letters()));
            fake::send(&[0x80, 1, 0]);
            ui.advance(10 * DIT_MS).await;
        });
    }

    /// Leaving puts the keyer back to what the other screens have of it,
    /// and nothing practised is stored.
    #[test]
    fn leaving_keeps_nothing() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            let pattern = morse_for(asked(&ui)).expect("a pattern");
            key(&mut ui, pattern).await;
            ui.click("btn-sending-back");
            assert_eq!(ui.screen(), "home");
            assert!(ui.store.load_sessions().is_empty());
            ui.click("nav-settings");
            ui.unfold("key-and-paddles");
            key(&mut ui, "-").await;
            assert!(ui.has(">T<"), "{}", ui.html());
        });
    }
}
