//! The lessons' screen, the ways in to it, and what a first launch asks:
//! whether the learner is new to Morse.

use cw_core::{Lesson, LessonKind, LessonTask, Missed, morse_for};
use dioxus::prelude::*;

use crate::page::{Caret, focus_by_id};
use crate::ui::listen::{MorseBars, spoken};
use crate::ui::training::char_name;
use crate::ui::widgets::{
    CardHead, GroupResultRow, Icon, IconName, ProgressHeader, ScoreRing, StatusDot, control_id,
    html_bool,
};

/// What holds the lesson, and takes the keys typed at it.
const LESSON_ID: &str = "lesson";

/// What a first launch shows in place of the practice screen: one question,
/// and the two ways to start. The practice screen, with everything it
/// offers, is behind either.
#[component]
pub fn Welcome(
    /// New to Morse: the first lesson.
    on_new: EventHandler<()>,
    /// Not new to it: the guided setup.
    on_known: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "stack",
            header { class: "page-head",
                h2 { class: "page-title", "Welcome to Dust" }
                p { class: "page-sub", "Learn to copy Morse code by ear. Where do you want to start?" }
            }
            button {
                id: control_id("btn", "new to morse"),
                class: "card welcome-choice first",
                onclick: move |_| on_new.call(()),
                span { class: "card-icon", Icon { name: IconName::Sparkle } }
                span { class: "welcome-says",
                    span { class: "welcome-title", "I'm new to Morse" }
                    span { class: "welcome-note",
                        "Hear two letters, tell them apart, then copy them two and three together. It takes a few minutes."
                    }
                }
                Icon { name: IconName::Play }
            }
            button {
                id: control_id("btn", "know some already"),
                class: "card welcome-choice",
                onclick: move |_| on_known.call(()),
                span { class: "card-icon", Icon { name: IconName::Signal } }
                span { class: "welcome-says",
                    span { class: "welcome-title", "I know some already" }
                    span { class: "welcome-note",
                        "Two settings to fit the trainer to you, then a first group to copy."
                    }
                }
                Icon { name: IconName::Play }
            }
            p { class: "muted hint",
                "You can change your mind: the lesson stays under Listen, and the guide behind the ? at the top."
            }
        }
    }
}

/// The way in to the lesson from another screen.
#[component]
pub fn LessonCard(on_lesson: EventHandler<()>) -> Element {
    rsx! {
        div { class: "card lesson-way-in",
            CardHead {
                icon: IconName::Letters,
                title: "First lesson",
                note: "New to Morse? Two letters by ear, in a few minutes.",
                button {
                    id: control_id("btn", "first lesson"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_lesson.call(()),
                    Icon { name: IconName::Play }
                    "Start"
                }
            }
        }
    }
}

/// The way in to the character a level just brought in: on the results of
/// the session that earned it, and on Home until it has been practised.
#[component]
pub fn MeetCard(character: char, on_meet: EventHandler<()>) -> Element {
    rsx! {
        div { class: "card lesson-way-in",
            CardHead {
                icon: IconName::Sparkle,
                title: "New: {character}",
                note: "Hear it by itself and tell it from the others, before it comes in a group.",
                button {
                    id: control_id("btn", "meet"),
                    class: "btn btn-primary btn-sm",
                    onclick: move |_| on_meet.call(()),
                    Icon { name: IconName::Play }
                    "Meet {character}"
                }
            }
        }
    }
}

/// The way in, from a session's results, to what it missed.
#[component]
pub fn MissedCard(missed: Missed, on_missed: EventHandler<Missed>) -> Element {
    let note = missed_note(&missed);
    // Copied right throughout, it is the slow ones that are left.
    let title = if missed.missed.is_empty() {
        "Practise what was slow"
    } else {
        "Practise what I missed"
    };
    rsx! {
        div { class: "card lesson-way-in",
            CardHead {
                icon: IconName::Letters,
                title,
                note,
                button {
                    id: control_id("btn", "practise missed"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_missed.call(missed.clone()),
                    Icon { name: IconName::Play }
                    "Start"
                }
            }
        }
    }
}

/// What the lesson on what was missed is about: "S and U, in groups with H
/// and V. Not scored."
fn missed_note(missed: &Missed) -> String {
    let slow = match missed.slow.as_slice() {
        [] => String::new(),
        slow if missed.missed.is_empty() => format!("{}, slow to come", named(slow)),
        slow => format!(", and {}, slow to come", named(slow)),
    };
    let with = if missed.beside.is_empty() {
        String::new()
    } else {
        format!(" with {}", named(&missed.beside))
    };
    let about = if missed.missed.is_empty() {
        String::new()
    } else {
        named(&missed.missed)
    };
    format!("{about}{slow}, in groups{with}. Not scored.")
}

/// `letters` as a sentence says them: "K and M", "K, M and U".
fn named(letters: &[char]) -> String {
    let names: Vec<String> = letters.iter().map(char::to_string).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// How the lesson says a letter sounds: "dah di dah".
fn sounds(letter: char) -> String {
    spoken(morse_for(letter).unwrap_or_default())
}

/// The part of the lesson `task` is in, over the bar.
fn part(kind: LessonKind, task: &LessonTask) -> &'static str {
    match task {
        LessonTask::Meet(_) => match kind {
            LessonKind::First => "New letters",
            LessonKind::Meet(_) => "New character",
            LessonKind::Missed => "Hear it again",
        },
        LessonTask::Tell(_) if kind == LessonKind::First => "Which letter?",
        LessonTask::Tell(_) => "Which was it?",
        LessonTask::Copy(group) => match group.len() {
            2 => "Two together",
            3 => "Three together",
            4 => "Four together",
            _ => "Five together",
        },
    }
}

/// What to do, or how it went, in one line under what was sent: short enough
/// for one line of a phone, but for a letter met.
fn says(lesson: &Lesson, task: &LessonTask) -> String {
    match (task, lesson.outcome()) {
        (LessonTask::Meet(_), _) => {
            "Hear it as one sound, a little tune, and not as dots and dashes to count.".to_string()
        }
        (LessonTask::Tell(_), None) => {
            format!("Which was it? Press {}.", either(lesson.letters()))
        }
        (LessonTask::Copy(group), None) => {
            let count = match group.len() {
                2 => "two",
                3 => "three",
                4 => "four",
                _ => "five",
            };
            let what = if lesson.letters().iter().all(char::is_ascii_alphabetic) {
                "letters"
            } else {
                "characters"
            };
            format!("Press the {count} {what} you hear.")
        }
        (LessonTask::Tell(letter), Some(true)) => format!("Right, that was {letter}."),
        (LessonTask::Copy(_), Some(true)) => "Right.".to_string(),
        (task, Some(false)) => format!("Not this time: that was {}.", task.sent()),
    }
}

/// `letters` as a choice: "K or M", "K, M or U".
fn either(letters: &[char]) -> String {
    named(letters).replace(" and ", " or ")
}

/// What a finished lesson comes to, and what to do next.
fn verdict(lesson: &Lesson, adds: Option<char>) -> String {
    let letters = named(lesson.letters());
    let well = lesson.went_well();
    match (lesson.kind(), well) {
        (LessonKind::First, _) => {}
        (LessonKind::Meet(new), true) => {
            return format!(
                "You can tell {new} from the rest. It comes in your groups from here on."
            );
        }
        (LessonKind::Meet(new), false) => {
            return format!(
                "A new sound takes a while. Go round again, or train: {new} gets plenty of tries before it counts against you."
            );
        }
        (LessonKind::Missed, true) => {
            return "Those came through this time. Train again to hear them among the rest."
                .to_string();
        }
        (LessonKind::Missed, false) => {
            return "Not steady yet. Go round again, or train: what you miss comes round more often."
                .to_string();
        }
    }
    match adds {
        _ if !well => format!(
            "The first letters are the hardest. Go round again until {letters} come without thinking."
        ),
        Some(next) => {
            format!(
                "You can copy {letters} by ear. Go round again, or add the next letter, {next}."
            )
        }
        None => format!("You can copy {letters} by ear. Practice takes you on from here."),
    }
}

/// The lesson: the task it is on, or once it is over, how it went.
#[component]
pub fn LessonView(
    lesson: Lesson,
    /// What it asks about is being sent, or about to be.
    sounding: bool,
    /// The letter the next lesson would add, while there is one.
    adds: Option<char>,
    /// The letters practice starts on, while a lesson has it start where it
    /// left off.
    starts_on: Option<Vec<char>>,
    on_letter: EventHandler<char>,
    on_delete: EventHandler<()>,
    on_hear: EventHandler<()>,
    on_next: EventHandler<()>,
    on_again: EventHandler<()>,
    on_add: EventHandler<()>,
    on_standard: EventHandler<()>,
    on_leave: EventHandler<()>,
    /// Start a session, where a lesson that came of practice is over.
    #[props(default)]
    on_train: EventHandler<()>,
) -> Element {
    let title = match lesson.kind() {
        LessonKind::First => "First lesson".to_string(),
        LessonKind::Meet(character) => format!("Meet {character}"),
        LessonKind::Missed => "What you missed".to_string(),
    };
    // Where the cursor goes as the lesson goes on: to Next while there is
    // only that to press, so Enter goes on, and otherwise to the lesson
    // itself, so that letters typed on a keyboard reach it. A button pressed
    // and gone, or off, would leave them going nowhere.
    let at = lesson.at();
    let on_next_now = lesson.task().is_some() && !lesson.takes_letters();
    use_effect(use_reactive!(|at, on_next_now| {
        let _ = at;
        if on_next_now {
            focus_by_id(&control_id("btn", "next"), Caret::AsIs);
        } else {
            focus_by_id(LESSON_ID, Caret::AsIs);
        }
    }));
    rsx! {
        div {
            id: LESSON_ID,
            class: "stack lesson",
            tabindex: "-1",
            onkeydown: move |e| {
                let shortcut = Modifiers::CONTROL | Modifiers::ALT | Modifiers::META;
                if e.modifiers().intersects(shortcut) || e.is_auto_repeating() {
                    return;
                }
                match e.key() {
                    Key::Character(typed) => {
                        let mut typed = typed.chars();
                        if let (Some(letter), None) = (typed.next(), typed.next()) {
                            on_letter.call(letter);
                        }
                    }
                    Key::Backspace => on_delete.call(()),
                    _ => {}
                }
            },
            header { class: "row-between",
                h2 { class: "page-title", "{title}" }
                button {
                    id: control_id("btn", "leave lesson"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_leave.call(()),
                    Icon { name: IconName::Back }
                    "Back"
                }
            }
            if let Some(task) = lesson.task().cloned() {
                TaskCard { lesson, task, sounding, on_letter, on_delete, on_hear, on_next }
            } else {
                ResultCard {
                    lesson,
                    adds,
                    starts_on,
                    on_again,
                    on_add,
                    on_standard,
                    on_leave,
                    on_train,
                }
            }
        }
    }
}

/// The task the lesson is on: how far it has come, what is sent, the letters
/// to press, and on.
#[component]
fn TaskCard(
    lesson: Lesson,
    task: LessonTask,
    sounding: bool,
    on_letter: EventHandler<char>,
    on_delete: EventHandler<()>,
    on_hear: EventHandler<()>,
    on_next: EventHandler<()>,
) -> Element {
    let (place, of) = lesson.place();
    let outcome = lesson.outcome();
    let open = lesson.takes_letters();
    let dot = if sounding {
        StatusDot::Live
    } else if open {
        StatusDot::Ready
    } else {
        StatusDot::Waiting
    };
    // The letter shown: one to meet, or one told once the answer is in.
    let shown = match &task {
        LessonTask::Meet(letter) => Some(*letter),
        LessonTask::Tell(letter) => outcome.map(|_| *letter),
        LessonTask::Copy(_) => None,
    };
    let says_class = match outcome {
        Some(true) => "lesson-says good",
        Some(false) => "lesson-says bad",
        None => "lesson-says",
    };
    let copies = matches!(task, LessonTask::Copy(_));
    rsx! {
        ProgressHeader {
            status: part(lesson.kind(), &task),
            dot,
            figure: format!("{place} / {of}"),
            pct: lesson.percent_done(),
        }
        div { class: "card listen-stage lesson-stage",
            if let LessonTask::Copy(group) = &task {
                LessonSlots { sent: group.clone(), typed: lesson.typed().to_string(), answered: outcome.is_some() }
            } else if let Some(letter) = shown {
                p { id: "lesson-letter", class: "listen-glyph", "{letter}" }
                MorseBars { pattern: morse_for(letter).unwrap_or_default().to_string() }
                p { class: "mono lesson-sounds", {sounds(letter)} }
            } else {
                p { class: "listen-glyph lesson-unknown", "aria-hidden": "true", "?" }
            }
            p { id: "lesson-says", class: says_class, role: "status",
                if let Some(right) = outcome {
                    Icon { name: if right { IconName::Check } else { IconName::X } }
                }
                {says(&lesson, &task)}
            }
        }
        if !matches!(task, LessonTask::Meet(_)) {
            div { class: "lesson-keys", role: "group", aria_label: "Letters",
                for letter in lesson.letters().iter().copied() {
                    button {
                        key: "{letter}",
                        id: control_id("lesson-key", &char_name(letter)),
                        class: "lesson-key",
                        r#type: "button",
                        aria_label: char_name(letter),
                        disabled: html_bool(!open),
                        onclick: move |_| on_letter.call(letter),
                        "{letter}"
                    }
                }
                if copies {
                    button {
                        id: "lesson-key-delete",
                        class: "lesson-key",
                        r#type: "button",
                        aria_label: "Delete the last letter",
                        disabled: html_bool(!open || lesson.typed().is_empty()),
                        onclick: move |_| on_delete.call(()),
                        "⌫"
                    }
                }
            }
        }
        div { class: "lesson-actions",
            button {
                id: control_id("btn", "hear again"),
                class: "btn btn-secondary",
                onclick: move |_| on_hear.call(()),
                Icon { name: IconName::Volume }
                "Hear again"
            }
            button {
                id: control_id("btn", "next"),
                class: "btn btn-primary",
                disabled: html_bool(open),
                onclick: move |_| on_next.call(()),
                "Next"
            }
        }
    }
}

/// A place for each letter of a group: what has been typed, and once the
/// answer is in, which of them were right, with what was sent above where
/// one was not.
#[component]
fn LessonSlots(sent: String, typed: String, answered: bool) -> Element {
    let missed = answered && sent != typed;
    let mut typed = typed.chars();
    let slots: Vec<(usize, &'static str, String)> = sent
        .chars()
        .enumerate()
        .map(|(at, letter)| {
            let got = typed.next();
            let class = if !answered {
                "lesson-slot"
            } else if got == Some(letter) {
                "lesson-slot good"
            } else {
                "lesson-slot bad"
            };
            (at, class, got.map(String::from).unwrap_or_default())
        })
        .collect();
    let said = if slots[0].2.is_empty() {
        "Nothing typed yet".to_string()
    } else {
        slots.iter().map(|(.., got)| got.as_str()).collect()
    };
    rsx! {
        // The line keeps its place while it has nothing to say, so that a
        // wrong answer moves nothing under a finger. The line under the
        // slots says it to a screen reader.
        div { class: "lesson-slots lesson-sent", "aria-hidden": "true",
            if missed {
                for (at, letter) in sent.chars().enumerate() {
                    span { key: "{at}", class: "lesson-slot", "{letter}" }
                }
            }
        }
        div { class: "lesson-slots", role: "img", aria_label: "Your answer: {said}",
            for (at, class, got) in slots {
                span { key: "{at}", class, "{got}" }
            }
        }
    }
}

/// How the lesson went, where to next, and the groups missed.
#[component]
fn ResultCard(
    lesson: Lesson,
    adds: Option<char>,
    starts_on: Option<Vec<char>>,
    on_again: EventHandler<()>,
    on_add: EventHandler<()>,
    on_standard: EventHandler<()>,
    on_leave: EventHandler<()>,
    on_train: EventHandler<()>,
) -> Element {
    let first = lesson.kind() == LessonKind::First;
    let (right, of) = (lesson.right(), lesson.copied().len());
    let went_well = lesson.went_well();
    let adding = adds.is_some();
    // One of the three stands out: what the lesson says to do.
    let look = |stands_out: bool| {
        if stands_out {
            "btn btn-primary"
        } else {
            "btn btn-secondary"
        }
    };
    let missed: Vec<_> = lesson
        .copied()
        .iter()
        .cloned()
        .enumerate()
        .filter(|(_, group)| !group.correct)
        .collect();
    rsx! {
        div { class: "card",
            div { class: "score-hero",
                ScoreRing {
                    pct: right as f64 / of.max(1) as f64 * 100.0,
                    value: format!("{right}/{of}"),
                    caption: "GROUPS",
                }
                div { class: "score-copy", role: "status",
                    h2 { "{right} of {of} right" }
                    p { class: "muted hint", {verdict(&lesson, adds)} }
                }
            }
        }
        div { class: "lesson-actions three",
            button {
                id: control_id("btn", "again"),
                class: look(!went_well),
                onclick: move |_| on_again.call(()),
                Icon { name: IconName::Repeat }
                "Again"
            }
            if adding {
                button {
                    id: control_id("btn", "add a letter"),
                    class: look(went_well),
                    onclick: move |_| on_add.call(()),
                    Icon { name: IconName::Letters }
                    "Add a letter"
                }
            }
            if first {
                button {
                    id: control_id("btn", "practice"),
                    class: look(went_well && !adding),
                    onclick: move |_| on_leave.call(()),
                    Icon { name: IconName::Signal }
                    "Practice"
                }
            } else {
                button {
                    id: control_id("btn", "start training"),
                    class: look(went_well),
                    onclick: move |_| on_train.call(()),
                    Icon { name: IconName::Signal }
                    "Start training"
                }
            }
        }
        // What practice is like from here, by the button that leads there.
        if !first {
            p { class: "muted hint", "Nothing here is scored or kept." }
        } else if let Some(letters) = starts_on {
            div { class: "lesson-start",
                p { id: "lesson-start", class: "muted hint",
                    "Practice now starts from here: {named(&letters)}, two at a time, slow and without noise. More speed and band noise are in Settings, for later."
                }
                button {
                    id: control_id("btn", "use standard settings"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_standard.call(()),
                    "Use standard settings"
                }
            }
        } else {
            p { class: "muted hint",
                "Nothing here is kept, and your settings are as they were. Practice runs on those: the ? at the top shows you round it."
            }
        }
        if !missed.is_empty() {
            div { class: "card stack-sm",
                p { class: "field-label", style: "margin: 0;", "What was sent, over what you typed" }
                for (index, group) in missed {
                    GroupResultRow { key: "{index}", index, group }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use cw_core::{CharSetMode, LessonTask, Missed, TrainingSettings, morse_for};
    use dioxus::prelude::{Code, Key, Modifiers, ReadableExt};

    use super::{missed_note, named, sounds};
    use crate::audio::fake::{Behaviour, Call, Recorder};
    use crate::lesson_runtime::{BEFORE_SEND_MS, RIGHT_SHOWS_MS};
    use crate::persist::Store;
    use crate::persist::memory::MemoryStore;
    use crate::testing::{Ui, run, stored_session, test_settings, whole_session};

    /// Long enough for the longest of a lesson's sends to be heard out.
    const HEARD_OUT_MS: u64 = 12_000;

    /// A first launch, with the lesson chosen.
    fn in_the_lesson() -> (Ui, Rc<Recorder>) {
        let (mut ui, recorder) = Ui::launch(Rc::new(MemoryStore::default()));
        ui.click("btn-new-to-morse");
        assert_eq!(ui.screen(), "lesson");
        (ui, recorder)
    }

    /// What the lesson asks now, or nothing once it is over.
    fn task(ui: &mut Ui) -> Option<LessonTask> {
        ui.with_app(|ctx| {
            let lesson = ctx.lesson.peek();
            lesson.as_ref().expect("a lesson").task().cloned()
        })
    }

    /// Another letter of the lesson than `letter`.
    fn other_than(ui: &mut Ui, letter: char) -> char {
        ui.with_app(|ctx| {
            let lesson = ctx.lesson.peek();
            let letters = lesson.as_ref().expect("a lesson").letters().to_vec();
            letters
                .into_iter()
                .find(|other| *other != letter)
                .expect("two letters")
        })
    }

    async fn heard_out(ui: &mut Ui) {
        ui.advance(u64::from(BEFORE_SEND_MS) + 100).await;
        let quiet = |ui: &Ui| !ui.has("status-dot live");
        assert!(ui.run_until(HEARD_OUT_MS, quiet).await, "{}", ui.html());
    }

    /// Answer what is asked with the letters on the screen, and go on.
    async fn answer(ui: &mut Ui, right: bool) {
        let asked = task(ui).expect("a task");
        heard_out(ui).await;
        if !matches!(asked, LessonTask::Meet(_)) {
            for letter in asked.sent().chars() {
                let press = if right {
                    letter
                } else {
                    other_than(ui, letter)
                };
                ui.click(&format!("lesson-key-{}", press.to_ascii_lowercase()));
            }
            let says = if right { "Right" } else { "Not this time" };
            assert!(ui.has(says), "{says}: {}", ui.html());
        }
        ui.click("btn-next");
    }

    /// The rest of the lesson, every answer right.
    async fn finish(ui: &mut Ui) {
        while task(ui).is_some() {
            answer(ui, true).await;
        }
    }

    /// A character a level has just brought in is offered on Home by name,
    /// heard and shown before anything is asked of it, and practice starts
    /// from the end of it. Once a session has had it in play it is new no
    /// more.
    #[test]
    fn a_character_a_level_brought_in_is_met_before_it_comes_in_a_group() {
        run(|| async {
            let mut settings = test_settings();
            let before = whole_session(&settings, "2026-09-01", 12);
            settings.curriculum.level = 2;
            let (mut ui, recorder) =
                Ui::app_with_history(settings.clone(), std::slice::from_ref(&before));
            assert!(ui.has("New: U"), "{}", ui.html());
            ui.click("btn-meet");
            assert_eq!(ui.screen(), "lesson");
            assert!(ui.has("New character"), "{}", ui.html());
            assert_eq!(task(&mut ui), Some(LessonTask::Meet('U')));
            assert!(ui.has("di di dah"));
            heard_out(&mut ui).await;
            assert_eq!(recorder.texts(), ["U"]);
            finish(&mut ui).await;
            assert!(ui.has("You can tell U from the rest"), "{}", ui.html());
            assert!(!ui.shows("btn-add-a-letter"));
            assert!(ui.store.load_sessions().len() == 1, "nothing of it is kept");
            ui.click("btn-start-training");
            assert_eq!(ui.screen(), "training");

            let after = whole_session(&settings, "2026-09-02", 12);
            let (ui, _recorder) = Ui::app_with_history(settings, &[before, after]);
            assert!(!ui.has("New: U"), "{}", ui.html());
        });
    }

    /// What a session missed can be practised from its results, beside what
    /// it was taken for, and Back leads to those results again. A session
    /// copied whole offers nothing of the kind, nor one that sent a single
    /// character, with nothing to tell it from.
    #[test]
    fn what_a_session_missed_is_practised_from_its_results() {
        for missed in [true, false] {
            run(|| async move {
                let (mut ui, recorder) = Ui::app_with_settings(test_settings());
                ui.click("btn-start-training");
                for index in 0..2 {
                    assert!(ui.run_until(5_000, |ui| ui.has("Your turn")).await);
                    let sent = recorder.texts().last().cloned().expect("a group");
                    let typed: String = sent
                        .chars()
                        .map(|ch| if missed && ch == 'K' { 'M' } else { ch })
                        .collect();
                    let field = format!("group-input-{index}");
                    ui.type_into(&field, &typed);
                    ui.press_enter(&field);
                }
                assert!(ui.run_until(5_000, |ui| ui.has("Session complete")).await);
                let sent = recorder.texts().concat();
                let offers = missed && sent.contains('K') && sent.contains('M');
                assert_eq!(ui.has("Practise what I missed"), offers, "{}", ui.html());
                if !offers {
                    return;
                }
                assert!(ui.has("K, in groups with M. Not scored."));
                ui.click("btn-practise-missed");
                assert_eq!(ui.screen(), "lesson");
                assert_eq!(task(&mut ui), Some(LessonTask::Meet('K')));
                ui.click("btn-leave-lesson");
                assert_eq!(ui.screen(), "results");
                ui.click("btn-practise-missed");
                finish(&mut ui).await;
                assert!(ui.has("Those came through this time."), "{}", ui.html());
                assert_eq!(ui.store.load_sessions().len(), 1, "nothing of it is kept");
            });
        }
    }

    #[test]
    fn what_was_missed_is_named_and_what_was_slow_beside_it() {
        let missed = |missed: &[char], slow: &[char]| {
            missed_note(&Missed {
                missed: missed.to_vec(),
                slow: slow.to_vec(),
                beside: vec!['H'],
                speed: (20.0, 20.0),
                length: 3,
            })
        };
        assert_eq!(
            missed(&['S', 'U'], &['5']),
            "S and U, and 5, slow to come, in groups with H. Not scored."
        );
        assert_eq!(
            missed(&[], &['5']),
            "5, slow to come, in groups with H. Not scored."
        );
    }

    /// The whole lesson, by the buttons alone: each letter shown and sent,
    /// then one at a time to tell apart, then two and three together, each
    /// task sent once by itself, and how it went. Nothing of it is kept.
    #[test]
    fn a_first_lesson_goes_from_one_letter_to_three_and_keeps_nothing() {
        run(|| async {
            let (mut ui, recorder) = in_the_lesson();
            let mut asked = Vec::new();
            for part in ["New letters"; 2]
                .into_iter()
                .chain(["Which letter?"; 6])
                .chain(["Two together"; 5])
                .chain(["Three together"; 3])
            {
                assert!(ui.has(part), "{part}: {}", ui.html());
                let now = task(&mut ui).expect("a task");
                if let LessonTask::Meet(letter) = now {
                    assert!(ui.shows("lesson-letter"), "{}", ui.html());
                    assert!(ui.has(&sounds(letter)), "{}", ui.html());
                } else {
                    assert!(!ui.shows("lesson-letter"), "it gives the answer away");
                }
                asked.push(now.sent());
                answer(&mut ui, true).await;
            }
            assert_eq!(asked[..2], ["K", "M"]);
            assert_eq!(recorder.texts(), asked, "each is sent once by itself");
            assert!(ui.has("8 of 8 right"), "{}", ui.html());
            assert!(ui.has("You can copy K and M by ear."), "{}", ui.html());

            ui.click("btn-practice");
            assert_eq!(ui.screen(), "home");
            assert!(ui.shows("btn-start-training"), "{}", ui.html());
            assert!(ui.store.load_sessions().is_empty(), "it was kept");
        });
    }

    /// Practice starts where the lesson left off, from the moment it is over:
    /// its letters in twos, at its speed, on a clear band. It says so, and
    /// the app closed there and then opens on it.
    #[test]
    fn practice_starts_where_the_lesson_left_off() {
        run(|| async {
            let (mut ui, _recorder) = in_the_lesson();
            let shipped = ui.with_app(|ctx| ctx.settings.peek().clone());
            for _ in 0..15 {
                answer(&mut ui, true).await;
            }
            assert_eq!(ui.with_app(|ctx| ctx.settings.peek().clone()), shipped);
            answer(&mut ui, true).await;
            assert!(
                ui.has("Practice now starts from here: K and M,"),
                "{}",
                ui.html()
            );
            assert!(!ui.has("your settings are as they were"), "{}", ui.html());

            // One letter more, and practice has it too.
            ui.click("btn-add-a-letter");
            finish(&mut ui).await;
            assert!(ui.has("from here: K, M and U,"), "{}", ui.html());

            let stored = ui.stored_settings().await;
            let store = ui.store.clone();
            drop(ui);
            let (mut ui, recorder) = Ui::launch(store);
            assert_eq!(ui.with_app(|ctx| ctx.settings.peek().clone()), stored);
            for shown in ["Level 2", ">15<", "20 × 2<"] {
                assert!(ui.has(shown), "{shown}: {}", ui.html());
            }
            ui.click("btn-start-training");
            let sent = |_: &Ui| !recorder.voices().is_empty();
            assert!(ui.run_until(20_000, sent).await, "nothing was sent");
            let voice = recorder.voices()[0];
            assert_eq!((voice.char_wpm, voice.effective_wpm), (15.0, 10.0));
            assert_eq!(voice.tone_hz, 600.0);
            let group = recorder.texts().swap_remove(0);
            assert_eq!(group.trim().len(), 2, "{group}");
            assert!(group.trim().chars().all(|ch| "KMU".contains(ch)), "{group}");
        });
    }

    /// The standard settings are a press away, and once asked for they stay,
    /// whatever lesson is taken after.
    #[test]
    fn the_standard_settings_can_be_had_instead() {
        run(|| async {
            let (mut ui, _recorder) = in_the_lesson();
            let shipped = ui.with_app(|ctx| ctx.settings.peek().clone());
            finish(&mut ui).await;
            assert_ne!(ui.with_app(|ctx| ctx.settings.peek().clone()), shipped);
            ui.click("btn-use-standard-settings");
            assert!(!ui.shows("btn-use-standard-settings"), "{}", ui.html());
            assert!(ui.has("your settings are as they were"), "{}", ui.html());
            assert_eq!(ui.with_app(|ctx| ctx.settings.peek().clone()), shipped);
            ui.click("btn-again");
            finish(&mut ui).await;
            assert_eq!(ui.with_app(|ctx| ctx.settings.peek().clone()), shipped);
        });
    }

    /// Whoever has practised, or has set for themselves what the lesson
    /// would, keeps their settings to the last one.
    #[test]
    fn a_lesson_leaves_settings_in_use_alone() {
        run(|| async {
            let mut chosen = TrainingSettings::default();
            chosen.band.noise_enabled = false;
            let practised = [stored_session("2026-10-01", &[("KM", "KM")])];
            for (settings, history) in [
                (TrainingSettings::default(), &practised[..]),
                (chosen, &[][..]),
            ] {
                let (mut ui, _recorder) = Ui::app_with_history(settings, history);
                let before = ui.with_app(|ctx| ctx.settings.peek().clone());
                ui.click("btn-listen-to-letters");
                ui.click("btn-first-lesson");
                finish(&mut ui).await;
                assert_eq!(ui.with_app(|ctx| ctx.settings.peek().clone()), before);
                assert!(ui.has("your settings are as they were"), "{}", ui.html());
                assert!(!ui.shows("btn-use-standard-settings"), "{}", ui.html());
            }
        });
    }

    /// Every send is one clean voice at one slow speed, though the settings
    /// ask for a band of noise and fading and a different speed each time.
    #[test]
    fn it_is_sent_at_one_speed_and_pitch_with_nothing_on_the_band() {
        run(|| async {
            let (mut ui, recorder) = in_the_lesson();
            for _ in 0..10 {
                answer(&mut ui, true).await;
            }
            let voices = recorder.voices();
            assert_eq!(voices.len(), 10);
            assert!(voices.iter().all(|voice| *voice == voices[0]));
            assert_eq!((voices[0].char_wpm, voices[0].tone_hz), (15.0, 600.0));
            assert!(recorder.starts().iter().all(|start| start.qsb.is_none()));
        });
    }

    /// A right answer goes on by itself in a moment; a wrong one stays, says
    /// what it was, and sends it again, until Next.
    #[test]
    fn a_right_answer_goes_on_and_a_wrong_one_is_heard_again() {
        run(|| async {
            let (mut ui, recorder) = in_the_lesson();
            for _ in 0..2 {
                answer(&mut ui, true).await;
            }
            let sent = task(&mut ui).expect("a letter").sent();
            heard_out(&mut ui).await;
            ui.click(&format!("lesson-key-{}", sent.to_ascii_lowercase()));
            assert!(ui.has("1 / 6"), "{}", ui.html());
            ui.advance(u64::from(RIGHT_SHOWS_MS) + 100).await;
            assert!(ui.has("2 / 6"), "it did not go on: {}", ui.html());

            let sent = task(&mut ui).expect("a letter").sent();
            let letter = sent.chars().next().expect("a letter");
            heard_out(&mut ui).await;
            let wrong = other_than(&mut ui, letter);
            let times = recorder.texts().len();
            ui.click(&format!("lesson-key-{}", wrong.to_ascii_lowercase()));
            assert!(
                ui.has(&format!("Not this time: that was {letter}.")),
                "{}",
                ui.html()
            );
            assert!(ui.shows("lesson-letter"), "{}", ui.html());
            heard_out(&mut ui).await;
            ui.advance(60_000).await;
            assert!(ui.has("2 / 6"), "it went on unasked: {}", ui.html());
            assert_eq!(
                recorder.texts()[times..],
                [sent],
                "once more, and only once"
            );
            ui.click("btn-next");
            assert!(ui.has("3 / 6"), "{}", ui.html());
        });
    }

    /// Nothing is timed: a task waits for its answer as long as it takes,
    /// and can be heard again as often as asked.
    #[test]
    fn a_task_waits_and_can_be_heard_again() {
        run(|| async {
            let (mut ui, recorder) = in_the_lesson();
            for _ in 0..2 {
                answer(&mut ui, true).await;
            }
            let sent = task(&mut ui).expect("a letter").sent();
            ui.advance(300_000).await;
            assert!(ui.has("1 / 6"), "{}", ui.html());
            assert!(ui.input_tag("btn-next").contains("disabled"));
            for _ in 0..3 {
                ui.click("btn-hear-again");
                heard_out(&mut ui).await;
            }
            assert_eq!(recorder.texts()[2..], vec![sent; 4]);
        });
    }

    /// On a keyboard the letters are typed and Enter goes on: the lesson
    /// holds the cursor while it waits for letters, and Next has it
    /// otherwise. A key held down types once, and a shortcut nothing.
    #[test]
    fn it_can_be_taken_from_the_keyboard() {
        run(|| async {
            let (mut ui, _recorder) = in_the_lesson();
            assert_eq!(ui.take_focused().last().expect("focus"), "btn-next");
            ui.click("btn-next");
            assert_eq!(ui.take_focused().last().expect("focus"), "btn-next");
            ui.click("btn-next");
            assert_eq!(ui.take_focused().last().expect("focus"), "lesson");
            while task(&mut ui).is_some_and(|task| task.sent().len() < 2) {
                answer(&mut ui, true).await;
            }

            let sent = task(&mut ui).expect("a group").sent();
            let k = || Key::Character("k".into());
            ui.press_key_held("lesson", k(), Code::KeyK, Modifiers::CONTROL);
            assert!(ui.has("Nothing typed yet"), "{}", ui.html());
            ui.press_key("lesson", k(), Code::KeyK);
            ui.repeat_key("lesson", k(), Code::KeyK);
            assert!(ui.has("Your answer: K\""), "{}", ui.html());
            ui.press_key("lesson", Key::Backspace, Code::Backspace);
            assert!(ui.has("Nothing typed yet"), "{}", ui.html());
            ui.press_key("lesson", Key::Character("x".into()), Code::KeyX);
            assert!(ui.has("Nothing typed yet"), "X is no letter of it");
            ui.take_focused();
            for letter in sent.to_ascii_lowercase().chars() {
                ui.press_key("lesson", Key::Character(letter.into()), Code::KeyK);
            }
            assert!(ui.has("Right."), "{}", ui.html());
            assert_eq!(ui.take_focused(), ["btn-next"]);
        });
    }

    /// A lesson that went badly says to go round again; one that went well,
    /// to add a letter, and the next lesson brings that one in.
    #[test]
    fn it_says_to_go_round_again_or_to_add_a_letter() {
        run(|| async {
            let (mut ui, _recorder) = in_the_lesson();
            while let Some(asked) = task(&mut ui) {
                answer(&mut ui, asked.sent().len() != 3).await;
            }
            assert!(ui.has("5 of 8 right"), "{}", ui.html());
            assert!(ui.has("Go round again until K and M"), "{}", ui.html());
            assert!(ui.input_tag("btn-again").contains("btn-primary"));
            assert_eq!(ui.html().matches("result-row bad").count(), 3);

            ui.click("btn-again");
            assert_eq!(task(&mut ui), Some(LessonTask::Meet('K')));
            finish(&mut ui).await;
            assert!(ui.input_tag("btn-add-a-letter").contains("btn-primary"));
            for letter in ['U', 'R', 'E'] {
                assert!(ui.has(&format!("the next letter, {letter}")), "{letter}");
                ui.click("btn-add-a-letter");
                assert_eq!(task(&mut ui), Some(LessonTask::Meet(letter)));
                finish(&mut ui).await;
            }
            assert!(!ui.shows("btn-add-a-letter"), "past what a lesson holds");
            assert!(ui.input_tag("btn-practice").contains("btn-primary"));
        });
    }

    /// Leaving stops the sound, and the lesson with it; and it starts over
    /// the next time. The page put out of sight stops the sound alone, and
    /// nothing is sent to nobody.
    #[test]
    fn leaving_it_or_hiding_the_page_stops_the_sound() {
        run(|| async {
            let (mut ui, recorder) = in_the_lesson();
            ui.click("btn-next");
            ui.click("nav-settings");
            ui.advance(5_000).await;
            assert_eq!(recorder.texts(), Vec::<String>::new());
            ui.click("nav-practice");
            ui.click("btn-first-lesson");
            assert_eq!(task(&mut ui), Some(LessonTask::Meet('K')));

            ui.advance(u64::from(BEFORE_SEND_MS) + 100).await;
            assert_eq!(recorder.texts(), ["K"]);
            assert!(ui.has("status-dot live"), "{}", ui.html());
            ui.with_app(|_| crate::page_hidden::hide_page());
            assert!(!ui.has("status-dot live"), "{}", ui.html());
            ui.click("btn-next");
            ui.advance(5_000).await;
            assert_eq!(recorder.texts(), ["K"], "sent to nobody");
            ui.with_app(|_| crate::page_hidden::show_page());
            ui.click("btn-hear-again");
            ui.advance(100).await;
            assert_eq!(recorder.texts(), ["K", "M"]);
        });
    }

    /// Audio that will not start is said so, and the lesson can still be
    /// walked through and left.
    #[test]
    fn audio_that_fails_does_not_hold_the_lesson() {
        run(|| async {
            let (mut ui, recorder) = in_the_lesson();
            recorder.set(Behaviour::RefuseToStart);
            let told = |ui: &Ui| ui.has("class=\"toast\"");
            assert!(ui.run_until(10_000, told).await, "{}", ui.html());
            assert!(!ui.has("status-dot live"), "{}", ui.html());
            ui.click("btn-next");
            assert_eq!(task(&mut ui), Some(LessonTask::Meet('M')));
            ui.click("btn-leave-lesson");
            assert_eq!(ui.screen(), "home");
        });
    }

    /// A first launch asks where to start, and shows nothing else to press
    /// but the nav; it asks again until it is told, and then never again.
    #[test]
    fn a_first_launch_asks_until_it_is_told() {
        run(|| async {
            let store = Rc::new(MemoryStore::default());
            let (mut ui, recorder) = Ui::launch(store.clone());
            assert_eq!(ui.controls("btn-new"), ["btn-new-to-morse"]);
            assert!(ui.shows("btn-know-some-already"));
            assert!(!ui.shows("btn-start-training"), "{}", ui.html());
            assert!(!ui.shows("tour-next"), "{}", ui.html());
            ui.click("nav-settings");
            ui.click("nav-practice");
            assert!(ui.shows("btn-new-to-morse"), "it was not answered");
            assert!(!store.tutorial_done());
            drop(ui);

            let (mut ui, _recorder) = Ui::launch(store.clone());
            ui.click("btn-new-to-morse");
            assert!(store.tutorial_done());
            assert!(!ui.shows("tour-next"), "both at once");
            ui.click("btn-leave-lesson");
            assert!(ui.shows("btn-start-training"), "{}", ui.html());
            drop(ui);

            let (ui, _recorder) = Ui::launch(store);
            assert!(!ui.shows("btn-new-to-morse"), "it asked again");
            assert!(ui.shows("btn-start-training"), "{}", ui.html());
            assert!(
                !recorder
                    .calls()
                    .iter()
                    .any(|call| matches!(call, Call::Start(_) | Call::Band(_))),
                "asking makes no sound"
            );
        });
    }

    /// The question goes once there is a history, brought by a sync or a
    /// restore, or once another device has answered it.
    #[test]
    fn a_history_or_another_device_answers_a_first_launch() {
        run(|| async {
            let (mut ui, _recorder) = Ui::launch(Rc::new(MemoryStore::default()));
            assert!(ui.shows("btn-new-to-morse"));
            ui.with_app(crate::state::AppCtx::chose_a_start);
            assert!(!ui.shows("btn-new-to-morse"), "{}", ui.html());

            let store = Rc::new(MemoryStore::default());
            store.save_sessions(&[stored_session("2026-10-01", &[("KM", "KM")])]);
            let (ui, _recorder) = Ui::launch(store.clone());
            assert!(!ui.shows("btn-new-to-morse"), "{}", ui.html());
            assert!(!store.tutorial_done());
        });
    }

    /// The lesson stays a press away: on the practice screen until there is
    /// a session, and on Listen for good. Opening it closes the guide.
    #[test]
    fn it_is_offered_on_home_until_a_session_and_on_listen_always() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app();
            ui.click("btn-guided-setup");
            ui.click("nav-practice");
            assert!(ui.shows("tour-next"), "{}", ui.html());
            ui.click("btn-first-lesson");
            assert_eq!(ui.screen(), "lesson");
            assert!(!ui.shows("tour-next"), "the guide stayed up");
            // The guide opened over it goes to where it starts.
            ui.click("btn-guided-setup");
            assert_eq!(ui.screen(), "settings");
            assert!(ui.shows("tour-next"));

            let practised = [stored_session("2026-10-01", &[("KM", "KM")])];
            for mode in [CharSetMode::Mixed, CharSetMode::Contest] {
                let mut settings = TrainingSettings::default();
                settings.curriculum.char_set_mode = mode;
                let (mut ui, _recorder) = Ui::app_with_history(settings, &practised);
                assert!(!ui.shows("btn-first-lesson"), "{}", ui.html());
                ui.click("btn-listen-to-letters");
                ui.click("btn-first-lesson");
                assert_eq!(ui.screen(), "lesson");
            }
        });
    }

    #[test]
    fn letters_and_sounds_are_named_as_they_are_said() {
        assert_eq!(named(&['K']), "K");
        assert_eq!(named(&['K', 'M']), "K and M");
        assert_eq!(named(&['K', 'M', 'U']), "K, M and U");
        assert_eq!(super::either(&['K', 'M', 'U']), "K, M or U");
        assert_eq!(sounds('K'), "dah di dah");
        assert_eq!(morse_for('K'), Some("-.-"));
    }
}
