//! The sending practice's screen, and the way in to it: a group asked for at
//! a time, of one character or more, and what was keyed shown with it. A
//! character by itself is shown with how it is sent; a longer group is for
//! the hand that knows, and shows it only of one that went wrong. How sending has gone is on Stats
//! ([`SendingProgress`]) and the paddles are set on Settings, each a press
//! away and back.

use cw_core::{
    Asking, Compared, KeyerMode, LEFT_OUT, Sending, SendingRecord, SplitMix64, UNREADABLE, Went,
    compute_char_pool, morse_for, sendable_characters,
};
use dioxus::prelude::*;

use crate::page_hidden::SENDING_HIDDEN;
use crate::playback::start_sending_sample;
use crate::routes::use_preview_stop_when_hidden;
use crate::state::{AppCtx, Aside, Screen, SendingChoice};
use crate::time::{seed_rng, sleep_ms};
use crate::ui::listen::{MorseBars, chip_id, spoken};
use crate::ui::paddle::{Elements, NoSidetone, PaddleChip, PaddleKeys};
use crate::ui::widgets::{CardHead, Icon, IconName, Seg, control_id, html_bool, pretty_number};

mod progress;

pub use progress::SendingProgress;

/// The way in to the sending practice from another screen.
#[component]
pub fn SendingCard(on_sending: EventHandler<()>) -> Element {
    rsx! {
        div { class: "card lesson-way-in",
            CardHead {
                icon: IconName::Signal,
                title: "Practise sending",
                note: "Key groups that get longer as you send them right.",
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

/// How sending has gone, as this device keeps it.
pub fn kept(ctx: AppCtx) -> SendingRecord {
    let kept = ctx.app().store.load_sending();
    kept.map_or_else(SendingRecord::default, |raw| SendingRecord::read(&raw))
}

/// Keep what `practice` has judged since it last was: added to what is kept
/// now, which another window of the app may have added to since. Where
/// nothing can be kept, the practice goes on by its own.
fn keep(ctx: AppCtx, practice: &mut Sending) {
    let fresh = practice.take_fresh();
    if fresh.is_empty() {
        return;
    }
    let mut record = kept(ctx);
    record.add(&fresh);
    if ctx.app().store.save_sending(&record.written()) {
        practice.set_record(record);
    }
}

#[component]
pub fn SendingRoute() -> Element {
    let ctx = use_context::<AppCtx>();
    let keys = use_context::<PaddleKeys>();
    let mut choice = ctx.sending;
    let every = choice.read().every;
    let mut rng = use_hook(|| CopyValue::new(SplitMix64::new(seed_rng())));
    let mut practice = use_signal(move || {
        keys.clear_elements();
        let SendingChoice { every, asking } = *choice.peek();
        let mut rng = rng.write();
        let mut practice = Sending::new(&pool(ctx, every), kept(ctx), &mut *rng);
        practice.ask_for(asking, &mut *rng);
        practice
    });
    // Counts what was asked for, and each letter a wait follows, so that the
    // wait ends what it was for and nothing since.
    let mut turn = use_hook(|| CopyValue::new(0_u32));
    let mut ask = move |change: &mut dyn FnMut(&mut Sending, &mut SplitMix64)| {
        *turn.write() += 1;
        keys.stop();
        keys.clear_elements();
        change(&mut practice.write(), &mut rng.write());
        choice.write().asking = practice.peek().asking();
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
        let playback = ctx.settings.peek().playback.clone();
        let (done, wait) = {
            let mut practice = practice.write();
            practice.keyed(sent);
            keep(ctx, &mut practice);
            let pause = (playback.sending_pause_sec * 1_000.0) as u32;
            let done = practice.done();
            let over = practice.over_in_ms(playback.keyer_wpm);
            (done, if done { Some(pause) } else { over })
        };
        *turn.write() += 1;
        let Some(wait) = wait else {
            return;
        };
        let now = *turn.peek();
        spawn(async move {
            sleep_ms(wait).await;
            if *turn.peek() != now {
                return;
            }
            // Keyed on, a group is not over yet, and one character picked,
            // begun again already, is not cut off.
            let under_way = elements.peek().under_way();
            if !done {
                if !under_way {
                    let mut practice = practice.write();
                    practice.over();
                    keep(ctx, &mut practice);
                }
            } else if !under_way || !matches!(practice.peek().asking(), Asking::One(_)) {
                ask(&mut |practice, rng| practice.next(rng));
            }
        });
    });
    use_preview_stop_when_hidden(ctx, SENDING_HIDDEN);
    let settings = ctx.settings.read();
    // Nothing to choose between once every character is the learner's.
    let some = pool(ctx, false).len() < sendable_characters().len();
    rsx! {
        SendingView {
            practice: practice(),
            elements: elements(),
            every: some.then_some(every),
            mode: settings.playback.keyer_mode,
            wpm: settings.playback.keyer_wpm,
            on_every: move |all| {
                choice.write().every = all;
                let pool = pool(ctx, all);
                ask(&mut |practice, rng| practice.set_pool(&pool, rng));
            },
            on_ask: move |asking| ask(&mut |practice, rng| practice.ask_for(asking, rng)),
            on_next: move |()| ask(&mut |practice, rng| practice.next(rng)),
            on_hear: move |()| start_sending_sample(ctx, practice.peek().asked().iter().collect()),
            on_look: move |aside| ctx.look_at(aside),
            on_back: move |()| ctx.go_to(Screen::Home),
        }
    }
}

/// How fast a group went, its pauses among it, beside the key's own speed:
/// the same, for one sent without a break.
fn at_speed(group_wpm: f64, wpm: f64) -> String {
    let own = pretty_number(wpm);
    if group_wpm.round() >= wpm.round() {
        format!("your full {own} WPM")
    } else {
        format!("{} of your {own} WPM", pretty_number(group_wpm.round()))
    }
}

/// What went wrong in a group of `size`, in a few words: which, where only
/// one did.
fn went_wrong(wrong: &[Compared], size: usize) -> String {
    let of_it: Vec<(char, Option<char>)> = (wrong.iter())
        .filter_map(|each| Some((each.asked?, each.keyed)))
        .collect();
    match (of_it.as_slice(), wrong) {
        ([(asked, None | Some(LEFT_OUT))], _) => format!("{asked} was left out."),
        ([(asked, Some(UNREADABLE))], _) => format!("{asked} came out as no character."),
        ([(asked, Some(keyed))], _) => format!("{asked} came out as {keyed}."),
        (
            [],
            [
                Compared {
                    keyed: Some(keyed), ..
                },
            ],
        ) if *keyed != UNREADABLE => {
            format!("One {keyed} too many.")
        }
        ([], _) => format!("{} too many.", wrong.len()),
        (of_it, _) => format!("{} of {size} went wrong.", of_it.len()),
    }
}

/// What is asked for, under the page's title: how long the groups are now,
/// where they can be any longer than one.
fn asks_for(practice: &Sending) -> String {
    match (practice.asking(), practice.sizes()) {
        (Asking::One(ch), _) => format!("Only {ch}, over and over."),
        (Asking::Groups, (_, 1)) => "Read back as you key it.".to_string(),
        (Asking::Groups, (from, to)) => format!("Groups of {from} to {to} for now."),
    }
}

/// What to do, or how it went, in one line under what is asked for. `went`
/// is how, as the screen shows it: none while it is being keyed.
fn says(practice: &Sending, went: Option<Went>, wrong: &[Compared], wpm: f64) -> String {
    let speed = practice
        .group_wpm()
        .map(|group_wpm| at_speed(group_wpm, wpm));
    let group = practice.asked().len() > 1;
    match (went, speed) {
        (None, _) if practice.again() && group => "Again, from the start.".to_string(),
        // Said again beside the next group, which may be up at once.
        (None, Some(speed)) => format!("Last one: {speed}."),
        (None, None) => "Send it on your paddle.".to_string(),
        (Some(Went::Right), Some(speed)) => format!("Right, at {speed}."),
        (Some(Went::Right), None) => "Right.".to_string(),
        (Some(Went::Wrong), _) if group => {
            format!("{} Start again.", went_wrong(wrong, practice.asked().len()))
        }
        (Some(Went::Wrong), _) => {
            let text: String = practice.asked().iter().collect();
            match wrong.first().and_then(|wrong| wrong.keyed) {
                Some(keyed) if keyed != UNREADABLE => {
                    format!("That was {keyed}. Send {text} again.")
                }
                _ => format!("That is no character. Send {text} again."),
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
    on_every: EventHandler<bool>,
    on_ask: EventHandler<Asking>,
    on_next: EventHandler<()>,
    on_hear: EventHandler<()>,
    on_look: EventHandler<Aside>,
    on_back: EventHandler<()>,
) -> Element {
    let asking = practice.asking();
    let group = practice.asked().len() > 1;
    let under_way = elements.under_way();
    // How it went shows until it is begun again: tried again, it does not
    // start out wrong, nor with what was keyed before.
    let went = practice.went().filter(|_| !under_way);
    let compared = if practice.went().is_some() && under_way {
        let not_keyed = |ch: &char| Compared {
            asked: Some(*ch),
            keyed: None,
            went: None,
        };
        practice.asked().iter().map(not_keyed).collect()
    } else {
        practice.compared()
    };
    let wrong: Vec<Compared> = (compared.iter().copied())
        .filter(|each| went.is_some() && each.went == Some(Went::Wrong))
        .collect();
    let (kind, icon) = match went {
        None => ("", None),
        Some(Went::Right) => (" good", Some(IconName::Check)),
        Some(Went::Wrong) => (" bad", Some(IconName::X)),
    };
    // How to send it: of a group, only the first that went wrong.
    let shown = if group {
        wrong.iter().find_map(|wrong| wrong.asked)
    } else {
        practice.asked().first().copied()
    };
    let pattern = shown.and_then(morse_for).unwrap_or_default();
    let sounds = match shown {
        Some(shown) if group => format!("{shown}: {}", spoken(pattern)),
        _ => spoken(pattern),
    };
    let asked: String = practice.asked().iter().collect();
    // What is being keyed. Of a group it is in the place of how to send one
    // of it, and gone once the letters keyed say how it went.
    let elements = if group && went.is_some() {
        Elements::default()
    } else {
        elements
    };
    let keyed = rsx! {
        div {
            id: "sending-keyed",
            class: "sending-keyed{kind}",
            "data-keyed": "{elements.pattern}",
            MorseBars { pattern: elements.pattern.clone() }
        }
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
                    p { id: "sending-asks-for", class: "page-sub", {asks_for(&practice)} }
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
                button {
                    id: control_id("btn", "groups"),
                    class: "{chip(asking == Asking::Groups)} word-chip",
                    "aria-pressed": if asking == Asking::Groups { "true" } else { "false" },
                    onclick: move |_| on_ask.call(Asking::Groups),
                    "Groups"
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
                    "data-asked": "{asked}",
                    class: if group { "listen-glyph sending-group" } else { "listen-glyph" },
                    if group {
                        for (at , each) in compared.iter().enumerate() {
                            span {
                                key: "{at}",
                                class: match each.went {
                                    Some(Went::Right) => "sending-letter good",
                                    Some(Went::Wrong) => "sending-letter bad",
                                    None => "sending-letter",
                                },
                                b { {each.asked.unwrap_or('\u{a0}').to_string()} }
                                i { {each.keyed.unwrap_or('\u{a0}').to_string()} }
                            }
                        }
                    } else {
                        "{asked}"
                    }
                }
                if group && shown.is_none() {
                    {keyed.clone()}
                } else {
                    MorseBars { pattern }
                }
                p { class: "mono lesson-sounds", "{sounds}" }
                if !group {
                    {keyed}
                }
                p { id: "sending-says", class: "lesson-says{kind}", role: "status",
                    if let Some(icon) = icon {
                        Icon { name: icon }
                    }
                    {says(&practice, went, &wrong, wpm)}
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
            NoSidetone {}
            div { class: "sending-ways",
                PaddleChip { mode, onclick: move |()| on_look.call(Aside::Paddles) }
                button {
                    id: control_id("btn", "how you send"),
                    class: "link-toggle",
                    onclick: move |_| on_look.call(Aside::HowYouSend),
                    Icon { name: IconName::Chart }
                    if let Some(right) = practice.record().right_pct() {
                        "How you send · {right.round()}%"
                    } else {
                        "How you send"
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::fake::{Call, Recorder};
    use crate::midi::fake;
    use crate::persist::Store;
    use crate::testing::{Ui, run};
    use cw_core::{GroupTry, SendingTries, TrainingSettings};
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

    /// What `name` holds of what is on the screen.
    fn held(ui: &Ui, name: &str) -> String {
        let html = ui.html();
        let from = html.find(&format!("{name}=\"")).expect(name) + name.len() + 2;
        let held = &html[from..];
        held[..held.find('"').expect("its end")].to_string()
    }

    fn asked(ui: &Ui) -> char {
        held(ui, "data-asked").chars().next().expect("a character")
    }

    fn asked_group(ui: &Ui) -> Vec<char> {
        held(ui, "data-asked").chars().collect()
    }

    /// Skip what is asked for until it is `count` characters.
    fn skip_to(ui: &mut Ui, count: usize) {
        while asked_group(ui).len() != count {
            ui.click("btn-skip");
        }
    }

    /// Key all that is asked for, right.
    async fn key_asked(ui: &mut Ui) {
        for ch in asked_group(ui) {
            key(ui, morse_for(ch).expect("a pattern")).await;
        }
    }

    /// The letters keyed for a group, as they show under it.
    fn keyed(ui: &Ui) -> Vec<char> {
        let html = ui.html();
        let from = html.find("sending-asked").expect("asked for");
        let group = &html[from..from + html[from..].find("</p>").expect("its end")];
        group
            .split("<i>")
            .skip(1)
            .filter_map(|keyed| keyed.chars().next())
            .filter(|keyed| *keyed != '\u{a0}')
            .collect()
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
            skip_to(&mut ui, 1);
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
            ui.click("btn-groups");
            let now = asked_group(&ui);
            ui.advance(PAUSE_MS + 50).await;
            assert_eq!(asked_group(&ui), now);
            skip_to(&mut ui, 1);
            let now = asked(&ui);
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
            let sent = Call::Start(asked_group(&ui).into_iter().collect());
            assert!(recorder.calls.borrow().contains(&sent));
            assert!(ui.with_app(|ctx| ctx.preview.peek().is_letters()));
            fake::send(&[0x90, 1, 127]);
            ui.advance(20).await;
            assert!(!ui.with_app(|ctx| ctx.preview.peek().is_letters()));
            fake::send(&[0x80, 1, 0]);
            ui.advance(10 * DIT_MS).await;
        });
    }

    /// A group, of three here, has each letter shown as it is keyed; and how
    /// fast it went, once it is right: the key's own speed without a break,
    /// and less with one.
    #[test]
    fn a_group_says_how_fast_it_went() {
        run(|| async {
            let mut settings = settings();
            settings.curriculum.level = 10;
            let (mut ui, _recorder) = practising(settings).await;
            grow_to(&mut ui, 3);
            skip_to(&mut ui, 3);
            let group = asked_group(&ui);
            assert_eq!(group.len(), 3, "{group:?}");
            assert!(ui.has("Send it on your paddle."));
            assert!(
                ui.has("lesson-sounds\"></p>"),
                "not shown how: {}",
                ui.html()
            );
            for ch in &group {
                assert!(!ui.has("Right"), "{}", ui.html());
                key(&mut ui, morse_for(*ch).expect("a pattern")).await;
                assert_eq!(keyed(&ui).last(), Some(ch), "{}", ui.html());
            }
            assert_eq!(ui.html().matches("sending-letter good").count(), 3);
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

    /// Keep a record of groups sent right until the longest are `count`, and
    /// come back to the practice with it.
    fn grow_to(ui: &mut Ui, count: usize) {
        let mut record = SendingRecord::default();
        while record.reach() < count {
            let group = GroupTry {
                right: true,
                wpm: None,
            };
            record.add(&SendingTries {
                groups: vec![group],
                ..SendingTries::default()
            });
        }
        ui.store.save_sending(&record.written());
        ui.click("btn-sending-back");
        ui.click("btn-practise-sending");
    }

    /// The one practice says how long its groups are, and they get longer as
    /// they are sent right, also the next time it is opened.
    #[test]
    fn groups_get_longer_as_they_are_sent_right() {
        run(|| async {
            let mut settings = settings();
            settings.curriculum.level = 10;
            let (mut ui, _recorder) = practising(settings).await;
            assert!(!ui.has("btn-mixed"), "{}", ui.html());
            assert!(ui.has("Groups of 1 to 2 for now."));
            for _ in 0..3 {
                skip_to(&mut ui, 2);
                key_asked(&mut ui).await;
                assert!(ui.has("Right, at "), "{}", ui.html());
                ui.advance(PAUSE_MS + 50).await;
            }
            assert!(ui.has("Groups of 2 to 3 for now."), "{}", ui.html());
            ui.click("btn-sending-back");
            ui.click("btn-practise-sending");
            assert!(ui.has("Groups of 2 to 3 for now."), "{}", ui.html());
            ui.click("chip-k");
            assert!(ui.has("Only K, over and over."), "{}", ui.html());
            ui.click("btn-groups");
            assert!(ui.has("Groups of 2 to 3 for now."), "{}", ui.html());
        });
    }

    /// A group of two asked for.
    async fn practising_pairs() -> (Ui, [char; 2]) {
        let (mut ui, _recorder) = practising(settings()).await;
        skip_to(&mut ui, 2);
        let pair = asked_group(&ui).try_into().expect("a pair");
        (ui, pair)
    }

    /// A group gone wrong is keyed to its end before anything is said of
    /// it: then which letter went wrong, and how that one is sent. The next
    /// paddle begins it again, whichever that is, and it is asked for until
    /// it is right.
    #[test]
    fn a_group_gone_wrong_is_sent_again_until_it_is_right() {
        run(|| async {
            let (mut ui, pair) = practising_pairs().await;
            let patterns = pair.map(|ch| morse_for(ch).expect("a pattern"));
            key(&mut ui, ".").await;
            assert!(!ui.has("Start again"), "not over: {}", ui.html());
            assert!(!ui.has("sending-letter bad"));
            key(&mut ui, patterns[1]).await;
            // The rest of a word space.
            ui.advance(4 * DIT_MS + 20).await;
            let wrong = format!("{} came out as E. Start again.", pair[0]);
            assert!(ui.has(&wrong), "{}", ui.html());
            assert_eq!(keyed(&ui), ['E', pair[1]]);
            let marks = |ui: &Ui, how| ui.html().matches(how).count();
            assert_eq!(marks(&ui, "sending-letter bad"), 1);
            assert_eq!(marks(&ui, "sending-letter good"), 1);
            assert!(ui.has(&format!("{}: {}", pair[0], spoken(patterns[0]))));
            // Only the last of it, as if to put that right: a new try.
            fake::send(&[0x90, 1, 127]);
            ui.advance(20).await;
            assert!(ui.has("Again, from the start."), "{}", ui.html());
            assert!(keyed(&ui).is_empty(), "{}", ui.html());
            assert!(!ui.has("sending-letter bad"));
            fake::send(&[0x80, 1, 0]);
            ui.advance(5 * DIT_MS).await;
            assert_eq!(keyed(&ui), ['E']);
            // Given up on there, it is over a while after.
            ui.advance(2_100).await;
            assert!(ui.has(&wrong), "{}", ui.html());
            for pattern in patterns {
                key(&mut ui, pattern).await;
            }
            assert!(ui.has("Right, at "), "{}", ui.html());
            ui.advance(PAUSE_MS + 50).await;
            assert_ne!(asked_group(&ui), pair);
        });
    }

    /// How sending goes shows as it goes, the first try at each counting,
    /// and the whole of it is on Stats, a press away and back to the groups
    /// that were being sent; and it is there the next time.
    #[test]
    fn how_sending_went_is_kept() {
        run(|| async {
            let (mut ui, pair) = practising_pairs().await;
            for keyed in [".", morse_for(pair[1]).expect("a pattern")] {
                key(&mut ui, keyed).await;
            }
            assert!(!ui.has("How you send ·"), "not over yet");
            ui.advance(4 * DIT_MS + 20).await;
            assert!(ui.has("How you send · 50%"), "{}", ui.html());
            for ch in pair {
                key(&mut ui, morse_for(ch).expect("a pattern")).await;
            }
            assert!(ui.has("Right, at "), "{}", ui.html());
            let kept = ui.store.load_sending().expect("kept");
            let letters = SendingRecord::read(&kept).letters();
            assert_eq!(letters.iter().map(|letter| letter.total).sum::<u32>(), 2);
            let shown = |ui: &Ui| {
                assert_eq!(ui.screen(), "stats");
                assert!(ui.has("0 of 1"), "{}", ui.html());
                assert!(ui.has("came out as E once"), "{}", ui.html());
            };
            ui.click("btn-how-you-send");
            shown(&ui);
            ui.click("btn-back-to-sending");
            assert_eq!(ui.screen(), "sending");
            assert!(ui.has("How you send · 50%"), "{}", ui.html());
            // Stats opened for itself leads back nowhere.
            ui.click("nav-stats");
            assert!(!ui.has("btn-back-to-sending") && !ui.has("0 of 1"));
            ui.click("seg-sending");
            shown(&ui);
        });
    }

    /// The paddles are set on Settings, unfolded there and at the head of
    /// the window, with the way back in reach; the chip says how they stand.
    #[test]
    fn the_paddles_are_a_press_away_and_back() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            assert!(ui.has("MIDI paddle connected"), "{}", ui.html());
            ui.click("chip-k");
            ui.click("btn-paddle-settings");
            assert_eq!(ui.screen(), "settings");
            assert!(ui.has("switch-midi-paddle"), "unfolded: {}", ui.html());
            let at = ui.take_scroll_to();
            assert_eq!(at.as_deref(), Some("disclosure-key-and-paddles"));
            ui.commit("switch-midi-paddle", "false");
            ui.click("btn-back-to-sending");
            assert_eq!(ui.screen(), "sending");
            assert_eq!(asked(&ui), 'K', "still the one picked");
            assert!(ui.has("Paddles: [ and ]"), "{}", ui.html());
            ui.click("nav-settings");
            assert!(!ui.has("btn-back-to-sending") && !ui.has("switch-midi-paddle"));
            assert_eq!(ui.take_scroll_to(), None);
        });
    }

    /// Another window of the app practising too loses nothing of what this
    /// one kept, nor this one of the other's.
    #[test]
    fn two_windows_add_to_one_record() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            let elsewhere = r#"{"letters":{"Q":{"tries":4,"right":1,"lately":"YYQY"}}}"#;
            ui.store.save_sending(elsewhere);
            skip_to(&mut ui, 1);
            key_asked(&mut ui).await;
            let kept = SendingRecord::read(&ui.store.load_sending().expect("kept"));
            assert_eq!(kept.letters().len(), 2);
            assert_eq!(kept.came_out('Q'), Some(('Y', 3)));
        });
    }

    /// What went wrong is said of the group's own letters: a letter keyed
    /// beyond them is one too many, and not one more of them wrong.
    #[test]
    fn what_went_wrong_is_said_in_a_few_words() {
        let wrong = |asked: Option<char>, keyed: char| Compared {
            asked,
            keyed: Some(keyed),
            went: Some(Went::Wrong),
        };
        let (s, k) = (Some('S'), Some('K'));
        for (each, says) in [
            (vec![wrong(s, 'I')], "S came out as I."),
            (vec![wrong(s, LEFT_OUT)], "S was left out."),
            (vec![wrong(s, UNREADABLE)], "S came out as no character."),
            (vec![wrong(None, 'E')], "One E too many."),
            (vec![wrong(None, UNREADABLE)], "1 too many."),
            (vec![wrong(None, 'E'), wrong(None, 'T')], "2 too many."),
            (vec![wrong(s, 'I'), wrong(None, 'E')], "S came out as I."),
            (vec![wrong(s, 'I'), wrong(k, 'T')], "2 of 4 went wrong."),
        ] {
            assert_eq!(went_wrong(&each, 4), says);
        }
    }

    /// The wait before the next is the learner's to set, down to none, and
    /// is kept.
    #[test]
    fn the_pause_before_the_next_can_be_set() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            ui.click("btn-paddle-settings");
            ui.commit("number-pause-in-sending-practice", "2");
            ui.click("btn-back-to-sending");
            assert_eq!(ui.stored_settings().await.playback.sending_pause_sec, 2.0);
            skip_to(&mut ui, 1);
            let first = asked(&ui);
            key_asked(&mut ui).await;
            ui.advance(1_700).await;
            assert_eq!(asked(&ui), first, "still up");
            ui.advance(300).await;
            let second = asked(&ui);
            assert_ne!(second, first);
            ui.click("btn-paddle-settings");
            ui.commit("number-pause-in-sending-practice", "0");
            ui.click("btn-back-to-sending");
            skip_to(&mut ui, 1);
            let second = asked(&ui);
            key_asked(&mut ui).await;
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
            skip_to(&mut ui, 1);
            let first = asked(&ui);
            key_asked(&mut ui).await;
            assert!(ui.has("Right."));
            fake::send(&[0x90, 2, 127]);
            ui.advance(PAUSE_MS + 50).await;
            assert_ne!(asked(&ui), first);
            fake::send(&[0x80, 2, 0]);
            ui.advance(10 * DIT_MS).await;
            skip_to(&mut ui, 1);
            key_asked(&mut ui).await;
            assert!(ui.has("Right."), "{}", ui.html());
        });
    }

    /// Leaving puts the keyer back to what the other screens have of it,
    /// and nothing practised is stored.
    #[test]
    fn leaving_keeps_nothing() {
        run(|| async {
            let (mut ui, _recorder) = practising(settings()).await;
            key_asked(&mut ui).await;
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
