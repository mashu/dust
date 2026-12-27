//! The sending practice's screen, and the way in to it: a character or a
//! group asked for at a time, and what was keyed shown under it. A character
//! is shown with how it is sent; a group is for the hand that knows, and
//! shows it only of one that went wrong.

use cw_core::{
    Asking, KeyerMode, SENDING_PAUSE_MAX_SEC, Sending, Sent, SplitMix64, WPM_MAX, WPM_MIN,
    compute_char_pool, morse_for, sendable_characters,
};
use dioxus::prelude::*;

use crate::page_hidden::SENDING_HIDDEN;
use crate::playback::start_sending_sample;
use crate::routes::use_preview_stop_when_hidden;
use crate::state::{AppCtx, Screen};
use crate::time::{seed_rng, sleep_ms};
use crate::ui::listen::{MorseBars, chip_id, spoken};
use crate::ui::paddle::{Elements, MidiControls, NoSidetone, PaddleKeys, paddle_hint};
use crate::ui::widgets::{
    CardHead, Icon, IconName, NumberField, Seg, control_id, html_bool, pretty_number,
};

/// The way in to the sending practice from another screen.
#[component]
pub fn SendingCard(on_sending: EventHandler<()>) -> Element {
    rsx! {
        div { class: "card lesson-way-in",
            CardHead {
                icon: IconName::Signal,
                title: "Practise sending",
                note: "Key characters or whole groups, and see how they came out.",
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
        // Groups as long as a session's are.
        let sizes = {
            let curriculum = &ctx.settings.peek().curriculum;
            (curriculum.min_group_size, curriculum.max_group_size)
        };
        Sending::new(&pool(ctx, false), sizes, &mut *rng.write())
    });
    // Counts what was asked for, and what was sent right, so that the wait
    // after one of those ends it and none since.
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
    // One character picked can be keyed again without waiting for it.
    let open = {
        let practice = practice.read();
        !practice.done() || matches!(practice.asking(), Asking::One(_))
    };
    keys.use_sending(open, move |sent| {
        practice.write().keyed(sent);
        if !practice.peek().done() {
            return;
        }
        *turn.write() += 1;
        let now = *turn.peek();
        let pause = ctx.settings.peek().playback.sending_pause_sec;
        spawn(async move {
            sleep_ms((pause * 1_000.0) as u32).await;
            // Begun again already, it is not cut off.
            let again =
                matches!(practice.peek().asking(), Asking::One(_)) && elements.peek().under_way();
            if *turn.peek() == now && !again {
                ask(&mut |practice, rng| practice.next(rng));
            }
        });
    });
    use_preview_stop_when_hidden(ctx, SENDING_HIDDEN);
    let settings = ctx.settings.read();
    // Nothing to choose between once every character is the learner's.
    let choice = pool(ctx, false).len() < sendable_characters().len();
    let mut own = ctx.settings;
    rsx! {
        SendingView {
            practice: practice(),
            elements: elements(),
            every: choice.then_some(every()),
            mode: settings.playback.keyer_mode,
            wpm: settings.playback.keyer_wpm,
            pause_sec: settings.playback.sending_pause_sec,
            on_every: move |all| {
                every.set(all);
                let pool = pool(ctx, all);
                ask(&mut |practice, rng| practice.set_pool(&pool, rng));
            },
            on_ask: move |asking| ask(&mut |practice, rng| practice.ask_for(asking, rng)),
            on_next: move |()| ask(&mut |practice, rng| practice.next(rng)),
            on_hear: move |()| start_sending_sample(ctx, practice.peek().asked().iter().collect()),
            on_wpm: move |wpm| own.write().playback.keyer_wpm = wpm,
            on_pause: move |sec| own.write().playback.sending_pause_sec = sec,
            on_back: move |()| ctx.go_to(Screen::Home),
        }
    }
}

/// How fast a group went, its pauses among it, beside the key's own speed:
/// the same, for one sent without a break.
fn went(group_wpm: f64, wpm: f64) -> String {
    let own = pretty_number(wpm);
    if group_wpm.round() >= wpm.round() {
        format!("your full {own} WPM")
    } else {
        format!("{} of your {own} WPM", pretty_number(group_wpm.round()))
    }
}

/// What to do, or how it went, in one line under what is asked for.
fn says(practice: &Sending, sent: Option<Sent>, wpm: f64) -> String {
    let group = practice.asking() == Asking::Groups;
    let text: String = practice.asked().iter().collect();
    let went = practice.group_wpm().map(|group_wpm| went(group_wpm, wpm));
    match sent {
        // Said again beside the next group, which may be up at once.
        None => match went {
            Some(went) => format!("Last one: {went}."),
            None => "Send it on your paddle.".to_string(),
        },
        Some(Sent::Right) => match went {
            Some(went) => format!("Right, at {went}."),
            None => "Right.".to_string(),
        },
        Some(Sent::Wrong { asked, keyed }) => {
            let what = keyed.map_or("no character".to_string(), |keyed| keyed.to_string());
            if group {
                format!("{asked} came out as {what}. Send {text} again.")
            } else if keyed.is_some() {
                format!("That was {what}. Send {text} again.")
            } else {
                format!("That is {what}. Send {text} again.")
            }
        }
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
    pause_sec: f64,
    on_every: EventHandler<bool>,
    on_ask: EventHandler<Asking>,
    on_next: EventHandler<()>,
    on_hear: EventHandler<()>,
    on_wpm: EventHandler<f64>,
    on_pause: EventHandler<f64>,
    on_back: EventHandler<()>,
) -> Element {
    let asking = practice.asking();
    let group = asking == Asking::Groups;
    let under_way = elements.under_way();
    // How a character went shows until it is begun again: tried again, it
    // does not start out wrong. A group's stays while the rest is keyed.
    let sent = practice.sent().filter(|_| group || !under_way);
    let (kind, icon) = match sent {
        None => ("", None),
        Some(Sent::Right) => (" good", Some(IconName::Check)),
        Some(Sent::Wrong { .. }) => (" bad", Some(IconName::X)),
    };
    // Each letter of a group is right or wrong as it ends.
    let keyed_kind = match sent {
        _ if under_way => "",
        None if practice.right() > 0 => " good",
        _ => kind,
    };
    // How to send it: of a group, only the one that went wrong.
    let shown = match sent {
        Some(Sent::Wrong { asked, .. }) if group => Some(asked),
        _ if group => None,
        _ => practice.asked().first().copied(),
    };
    let pattern = shown.and_then(morse_for).unwrap_or_default();
    let letters = practice.asked().iter().enumerate().map(|(at, ch)| {
        let how = match sent {
            _ if at < practice.right() => "good",
            Some(Sent::Wrong { .. }) if at == practice.right() => "bad",
            _ => "",
        };
        (at, *ch, how)
    });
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
            div { class: "chip-strip", role: "group", aria_label: "What to send",
                for (label, each) in [("Mixed", Asking::Mixed), ("Groups", Asking::Groups)] {
                    button {
                        key: "{label}",
                        id: control_id("btn", label),
                        class: "{chip(asking == each)} word-chip",
                        "aria-pressed": if asking == each { "true" } else { "false" },
                        onclick: move |_| on_ask.call(each),
                        "{label}"
                    }
                }
                for ch in practice.pool().iter().copied() {
                    button {
                        key: "{ch}",
                        id: chip_id(ch),
                        class: chip(asking == Asking::One(ch)),
                        "aria-pressed": if asking == Asking::One(ch) { "true" } else { "false" },
                        onclick: move |_| on_ask.call(Asking::One(ch)),
                        "{ch}"
                    }
                }
            }
            div { class: "card listen-stage lesson-stage sending-stage",
                p {
                    id: "sending-asked",
                    class: if group { "listen-glyph sending-group" } else { "listen-glyph" },
                    if group {
                        for (at, ch, how) in letters {
                            span { key: "{at}", class: how, "{ch}" }
                        }
                    } else {
                        for ch in practice.asked() {
                            "{ch}"
                        }
                    }
                }
                MorseBars { pattern }
                p { class: "mono lesson-sounds", {spoken(pattern)} }
                div {
                    id: "sending-keyed",
                    class: "sending-keyed{keyed_kind}",
                    "data-keyed": "{elements.pattern}",
                    MorseBars { pattern: elements.pattern.clone() }
                }
                p { id: "sending-says", class: "lesson-says{kind}", role: "status",
                    if let Some(icon) = icon {
                        Icon { name: icon }
                    }
                    {says(&practice, sent, wpm)}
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
                    disabled: html_bool(matches!(asking, Asking::One(_))),
                    onclick: move |_| on_next.call(()),
                    "Skip"
                }
            }
            div { class: "card sending-key",
                CardHead {
                    icon: IconName::Sliders,
                    title: "Key and pace",
                    note: paddle_hint(mode),
                }
                div { class: "sending-pace",
                    NumberField {
                        label: "Key speed",
                        value: wpm,
                        min: WPM_MIN,
                        max: WPM_MAX,
                        step: 1.0,
                        unit: "WPM",
                        onchange: move |wpm| on_wpm.call(wpm),
                    }
                    NumberField {
                        label: "Pause before the next",
                        value: pause_sec,
                        min: 0.0,
                        max: SENDING_PAUSE_MAX_SEC,
                        step: 0.1,
                        unit: "sec",
                        onchange: move |sec| on_pause.call(sec),
                    }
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
    /// As it comes, the pause before the next.
    const PAUSE_MS: u64 = 300;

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
            ui.advance(PAUSE_MS + 50).await;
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
            ui.advance(PAUSE_MS + 50).await;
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
            ui.advance(PAUSE_MS + 50).await;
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

    fn asked_group(ui: &Ui) -> Vec<char> {
        let html = ui.html();
        let from = html.find("id=\"sending-asked\"").expect("asked for");
        let group = &html[from..from + html[from..].find("</p>").expect("its end")];
        group
            .split("</span>")
            .filter_map(|letter| letter.rsplit('>').next()?.chars().next())
            .collect()
    }

    /// Groups as long as a session's, in groups of three here, each letter
    /// marked as it is sent; and how fast it went, once it is: the key's own
    /// speed without a break, and less with one.
    #[test]
    fn a_group_says_how_fast_it_went() {
        run(|| async {
            let mut settings = settings();
            settings.curriculum.level = 10;
            settings.curriculum.min_group_size = 3;
            settings.curriculum.max_group_size = 3;
            let (mut ui, _recorder) = practising(settings).await;
            ui.click("btn-groups");
            let group = asked_group(&ui);
            assert_eq!(group.len(), 3, "{group:?}");
            assert!(ui.has("Send it on your paddle."));
            assert!(
                ui.has("lesson-sounds\"></p>"),
                "not shown how: {}",
                ui.html()
            );
            key(&mut ui, morse_for(group[0]).expect("a pattern")).await;
            assert!(ui.has("class=\"good\""), "{}", ui.html());
            for ch in &group[1..] {
                key(&mut ui, morse_for(*ch).expect("a pattern")).await;
            }
            // The test's hand leaves four dits between letters, not three.
            let html = ui.html();
            let at = html.find("Right, at ").expect("right") + "Right, at ".len();
            let wpm: u32 = html[at..at + 2].parse().expect("a speed");
            assert!((17..20).contains(&wpm), "{wpm}: {html}");
            assert!(ui.has(" of your 20 WPM."), "{html}");
            ui.advance(PAUSE_MS + 50).await;
            assert_ne!(asked_group(&ui), group);
            // Said on beside the next, however short the pause.
            assert!(ui.has("Last one: "), "{}", ui.html());
        });
    }

    /// A group gone wrong names the letter that did, and shows how that one
    /// is sent; the rest keyed on is let go by, and it starts again from its
    /// first.
    #[test]
    fn a_group_gone_wrong_names_the_letter() {
        run(|| async {
            let mut settings = settings();
            settings.curriculum.min_group_size = 2;
            settings.curriculum.max_group_size = 2;
            let (mut ui, _recorder) = practising(settings).await;
            ui.click("btn-groups");
            let group = asked_group(&ui);
            let text: String = group.iter().collect();
            let patterns = [group[0], group[1]].map(|ch| morse_for(ch).expect("a pattern"));
            key(&mut ui, patterns[0]).await;
            key(&mut ui, ".").await;
            let wrong = format!("{} came out as E. Send {text} again.", group[1]);
            assert!(ui.has(&wrong), "{}", ui.html());
            assert!(ui.has("class=\"bad\"") && ui.has(&spoken(patterns[1])));
            key(&mut ui, "..").await;
            assert!(ui.has(&wrong), "the rest says nothing: {}", ui.html());
            key(&mut ui, patterns[0]).await;
            assert!(!ui.has(&wrong));
            key(&mut ui, patterns[1]).await;
            assert!(ui.has("Right, at "), "{}", ui.html());
        });
    }

    /// The wait before the next is the learner's to set, down to none, and
    /// is kept.
    #[test]
    fn the_pause_before_the_next_can_be_set() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            ui.click("less-number-pause-before-the-next");
            assert_eq!(ui.stored_settings().await.playback.sending_pause_sec, 0.2);
            ui.commit("number-pause-before-the-next", "2");
            let first = asked(&ui);
            key(&mut ui, morse_for(first).expect("a pattern")).await;
            ui.advance(1_700).await;
            assert_eq!(asked(&ui), first, "still up");
            ui.advance(300).await;
            let second = asked(&ui);
            assert_ne!(second, first);
            ui.commit("number-pause-before-the-next", "0");
            key(&mut ui, morse_for(second).expect("a pattern")).await;
            assert_ne!(asked(&ui), second, "at once");
        });
    }

    /// One character picked is known before it is up, so it can be sent
    /// again without waiting, and the wait does not cut it off.
    #[test]
    fn a_character_picked_can_be_sent_again_at_once() {
        run(|| async {
            let mut settings = settings();
            settings.playback.sending_pause_sec = 0.5;
            let (mut ui, _recorder) = practising(settings).await;
            ui.click("chip-k");
            key(&mut ui, "-.-").await;
            assert!(ui.has("Right."));
            // Under way as the wait runs out.
            key(&mut ui, "-.-").await;
            assert!(ui.has("Right."), "{}", ui.html());
            assert!(ui.has("data-keyed=\"-.-\""), "{}", ui.html());
            key(&mut ui, "-.").await;
            assert!(ui.has("That was N. Send K again."), "{}", ui.html());
        });
    }

    /// A paddle closed in the pause, and held, does not hold up the next.
    #[test]
    fn a_paddle_held_in_the_pause_does_not_hold_up_the_next() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            let first = asked(&ui);
            key(&mut ui, morse_for(first).expect("a pattern")).await;
            assert!(ui.has("Right."));
            fake::send(&[0x90, 2, 127]);
            ui.advance(PAUSE_MS + 50).await;
            assert_ne!(asked(&ui), first);
            fake::send(&[0x80, 2, 0]);
            ui.advance(10 * DIT_MS).await;
            let second = asked(&ui);
            key(&mut ui, morse_for(second).expect("a pattern")).await;
            assert!(ui.has("Right."), "{}", ui.html());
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
