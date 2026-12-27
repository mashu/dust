use cw_core::{
    CharSetMode, QsoChoice, RagchewLength, StreamShow, TrainingSettings, compute_char_pool,
    morse_for, newest_unlocked,
};
use dioxus::prelude::*;

use crate::state::{Dialogue, HeardGroup, Overheard, StreamNow};
use crate::ui::hear_qso::{HeardDialogue, QsoHead, heard_label};
use crate::ui::lesson::LessonCard;
use crate::ui::listen_qsos::ListenQsos;
use crate::ui::widgets::{Icon, IconName, Seg, control_id, html_bool};

/// When the stream shows a group's characters, each choice with what its
/// button says and what it means, said under the buttons.
const STREAM_SHOWS: [(StreamShow, &str, &str); 3] = [
    (
        StreamShow::AfterGroup,
        "After each group",
        "Each group shows once it has been sent: copy it by ear, then check.",
    ),
    (
        StreamShow::ByLetter,
        "Letter by letter",
        "Each character shows as it plays, just after it has sounded, as a flashcard turns.",
    ),
    (
        StreamShow::FromTheStart,
        "At the start",
        "The whole group shows as it starts: read along as it sounds.",
    ),
];

/// How a character of the group the stream is on is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CharState {
    /// Not shown yet: a dot holds its place.
    Unheard,
    /// The one heard now, or one of a group read along as it sounds: at its
    /// brightest.
    Current,
    /// Heard, and no longer the one heard now: an earlier letter of a group
    /// shown letter by letter, or any of a group that has been sent. It
    /// fades from its brightest, slowly, from the moment it becomes so.
    Past,
}

impl CharState {
    /// The character at `at` of `now`, where `by_letter` says its
    /// characters turn up one at a time: then only the last to turn up is
    /// the one heard now.
    fn of(now: &StreamNow, at: usize, by_letter: bool) -> Self {
        if at >= now.shown {
            Self::Unheard
        } else if now.sounding && (!by_letter || at + 1 == now.shown) {
            Self::Current
        } else {
            Self::Past
        }
    }

    fn class(self) -> &'static str {
        match self {
            Self::Unheard => "listen-now-char unheard",
            Self::Current => "listen-now-char current",
            Self::Past => "listen-now-char past",
        }
    }
}

/// The group the stream is on, large: each character that shows, and a
/// dot in the place of each still to come. A character is at its brightest
/// while it is the one heard, and fades slowly once it no longer is
/// ([`CharState`]), each from its own moment: so what is bright is what
/// sounds, and nothing that was heard is taken for it. One element a
/// character, kept as the group goes on, so that a fade under way is not
/// started again.
#[component]
fn StreamGlyph(now: StreamNow, by_letter: bool) -> Element {
    // Names of this screen's own: a session's results have a `sent`, a white
    // box in a face of its own, which a group sent was put in here too.
    let class = if now.sounding {
        "listen-glyph listen-now listen-sounding"
    } else {
        "listen-glyph listen-now listen-sent"
    };
    // How many characters it has, for its size: a long one fits a phone.
    let fits = format!("--chars: {}", now.text.chars().count());
    let said = if now.shown == 0 {
        "A group, not shown yet".to_string()
    } else {
        now.text.chars().take(now.shown).collect()
    };
    let chars: Vec<(usize, char, CharState)> = now
        .text
        .chars()
        .enumerate()
        .map(|(at, ch)| (at, ch, CharState::of(&now, at, by_letter)))
        .collect();
    rsx! {
        p { id: "listen-now", class, style: fits, aria_label: said,
            for (at, ch, state) in chars {
                span { key: "{at}", class: state.class(), "aria-hidden": "true",
                    if state == CharState::Unheard { "·" } else { "{ch}" }
                }
            }
        }
    }
}

/// A character chip's id. Most characters slug to themselves; `?`, `/`, `.`
/// and the rest would slug to nothing and share one, so they go by their
/// code point.
pub(super) fn chip_id(ch: char) -> String {
    if ch.is_ascii_alphanumeric() {
        control_id("chip", &ch.to_string())
    } else {
        format!("chip-u{:x}", u32::from(ch))
    }
}

/// `pattern` as an operator says it: "dah di dah" for K's, and "dah dit" for
/// N's. A dot is "di", and "dit" where it is the last.
pub fn spoken(pattern: &str) -> String {
    let last = pattern.chars().count().saturating_sub(1);
    let said: Vec<&str> = pattern
        .chars()
        .enumerate()
        .map(|(at, symbol)| match symbol {
            '.' if at == last => "dit",
            '.' => "di",
            _ => "dah",
        })
        .collect();
    said.join(" ")
}

/// Dots and dashes drawn as keyed elements rather than punctuation.
#[component]
pub fn MorseBars(#[props(into)] pattern: String) -> Element {
    rsx! {
        div { class: "listen-morse", "aria-hidden": "true",
            for symbol in pattern.chars() {
                i { class: if symbol == '.' { "dit" } else { "dah" } }
            }
        }
    }
}

#[component]
pub fn ListenView(
    settings: TrainingSettings,
    playing: bool,
    on_play: EventHandler<String>,
    on_stop: EventHandler<()>,
    on_back: EventHandler<()>,
    #[props(default)] streaming: bool,
    #[props(default)] heard: Vec<HeardGroup>,
    /// The group the stream is on, and how much of it shows.
    #[props(default)]
    now: Option<StreamNow>,
    /// Choose when the stream shows a group's characters.
    #[props(default)]
    on_show: EventHandler<StreamShow>,
    #[props(default)] on_stream: EventHandler<()>,
    /// Hear a QSO is playing, offered in Contest mode.
    #[props(default)]
    hearing: bool,
    /// What Hear a QSO has played, kept once it ends.
    #[props(default)]
    dialogue: Option<Dialogue>,
    #[props(default)] on_hear: EventHandler<()>,
    /// QSOs between other stations are playing.
    #[props(default)]
    overhearing: bool,
    /// What has been heard of them, kept once they stop.
    #[props(default)]
    overheard: Option<Overheard>,
    /// Play them, or while they play, go on to another.
    #[props(default)]
    on_overhear: EventHandler<()>,
    #[props(default)] on_qsos: EventHandler<QsoChoice>,
    #[props(default)] on_ragchew: EventHandler<RagchewLength>,
    /// Put away what Hear a QSO played, for a character picked since.
    #[props(default)]
    on_put_away: EventHandler<()>,
    /// The first lesson, for whoever has not met the letters yet.
    #[props(default)]
    on_lesson: EventHandler<()>,
    /// The groups in a window of their own, over other programs: offered
    /// where there is one to open, the desktop.
    #[props(default)]
    can_float: bool,
    #[props(default)] floating: bool,
    #[props(default)] on_float: EventHandler<()>,
    /// Whether clicks go through the floating window to what is under it.
    #[props(default)]
    float_locked: bool,
    #[props(default)] on_float_lock: EventHandler<()>,
) -> Element {
    let pool = compute_char_pool(&settings);
    let newest = newest_unlocked(&settings);
    let default_idx = newest
        .and_then(|newest| pool.iter().position(|ch| *ch == newest))
        .unwrap_or(0);
    let mut selected = use_signal(|| None::<usize>);
    let idx = selected()
        .unwrap_or(default_idx)
        .min(pool.len().saturating_sub(1));
    let current = pool.get(idx).copied();
    let pattern = current.and_then(morse_for).unwrap_or("");
    let spoken = spoken(pattern);
    let all_chars: String = pool.iter().collect();
    let pool_empty = all_chars.is_empty();
    let busy = playing || streaming || hearing || overhearing;
    // The QSOs between other stations, or everything else: whichever plays,
    // or was picked last.
    let mut picked_qsos = use_signal(|| false);
    let qsos = overhearing || (picked_qsos() && !busy);
    // What plays belongs to the side it was started from, so the other side
    // opens in silence.
    let mut pick = move |to_qsos: bool| {
        if busy && to_qsos != qsos {
            on_stop.call(());
        }
        picked_qsos.set(to_qsos);
    };
    // In Contest mode, a few QSOs of the contest to hear.
    let contest = (settings.curriculum.char_set_mode == CharSetMode::Contest)
        .then_some(settings.contest.contest_kind);
    // What Hear a QSO played, while it is of the contest chosen now: kept
    // once it ends, but not when it stopped before a line was heard.
    let dialogue = dialogue
        .filter(|dialogue| Some(dialogue.kind) == contest)
        .filter(|dialogue| hearing || !dialogue.lines.is_empty())
        .filter(|_| !streaming);
    // On the stage while it plays, Stop stays put above lines that come.
    let stop_on_stage = hearing && dialogue.is_some();
    let show = settings.playback.stream_show;
    let choosing = dialogue.is_none() && !pool_empty;
    let show_means = STREAM_SHOWS
        .iter()
        .find(|(choice, ..)| *choice == show)
        .map_or("", |(_, _, means)| means);
    // The group on, once sent, is the last of those heard: it stands large,
    // and only those before it sit underneath.
    let sent_now = now.as_ref().is_some_and(|now| !now.sounding);
    let earlier = heard.len().saturating_sub(usize::from(sent_now));
    let earlier: Vec<HeardGroup> = heard[..earlier].to_vec();
    rsx! {
        div { class: "stack",
            header { class: "row-between",
                div {
                    h2 { class: "page-title", "Listen" }
                    p { class: "page-sub",
                        if qsos {
                            "Listen in on QSOs between other stations. Nothing is scored."
                        } else if streaming {
                            "Groups from your current settings. Nothing is scored."
                        } else if let Some(kind) = contest {
                            "Hear a few QSOs of {kind.label()}, or play one character, the pool, or a stream of groups."
                        } else {
                            "Play one character, the pool, or a stream of groups."
                        }
                    }
                }
                button {
                    id: control_id("btn", "listen back"),
                    class: "btn btn-secondary btn-sm",
                    onclick: move |_| on_back.call(()),
                    Icon { name: IconName::Back }
                    "Back"
                }
            }
            div { class: "segmented", role: "group", aria_label: "What to listen to",
                Seg {
                    label: "Characters and groups",
                    active: !qsos,
                    onclick: move |_| pick(false),
                }
                Seg {
                    label: "QSOs",
                    active: qsos,
                    onclick: move |_| pick(true),
                }
            }
            if qsos {
                ListenQsos {
                    settings,
                    playing: overhearing,
                    overheard,
                    on_play: on_overhear,
                    on_stop,
                    on_choice: on_qsos,
                    on_length: on_ragchew,
                    on_show,
                }
            } else {
                div { class: "chip-strip",
                    for (i, ch) in pool.iter().copied().enumerate() {
                        {
                            // Nothing is picked while the stage shows something
                            // else.
                            let active = i == idx && !streaming && dialogue.is_none();
                            // A character picked once QSOs heard are up puts
                            // them away, to show it instead.
                            let put_away = dialogue.is_some() && !hearing;
                            let class = if active {
                                "letter-chip active"
                            } else if Some(ch) == newest {
                                "letter-chip newest"
                            } else {
                                "letter-chip"
                            };
                            rsx! {
                                button {
                                    id: chip_id(ch),
                                    class: class,
                                    onclick: move |_| {
                                        selected.set(Some(i));
                                        if put_away {
                                            on_put_away.call(());
                                        }
                                    },
                                    "{ch}"
                                }
                            }
                        }
                    }
                }
                if let Some(dialogue) = dialogue {
                    div { class: "card listen-stage listen-qsos",
                        QsoHead { label: format!("{} · {}", heard_label(&dialogue, hearing), dialogue.kind.label()),
                            if hearing {
                                button {
                                    id: control_id("btn", "stop"),
                                    class: "btn btn-secondary btn-sm",
                                    onclick: move |_| on_stop.call(()),
                                    Icon { name: IconName::Stop }
                                    "Stop"
                                }
                            }
                        }
                        HeardDialogue { dialogue, hearing }
                    }
                } else {
                    div { class: "card listen-stage",
                        if streaming {
                            if let Some(now) = now.clone() {
                                StreamGlyph { now, by_letter: show == StreamShow::ByLetter }
                            } else {
                                p { class: "listen-glyph", "·−" }
                            }
                            if sent_now && let Some(last) = heard.last() {
                                p { id: "listen-speed", class: "mono listen-speed", "{last.speed_label()}" }
                            }
                            p { id: "listen-now-says", class: "muted", style: "margin: 0.5rem 0 0;", role: "status",
                                match &now {
                                    Some(now) if now.sounding => "Playing now.",
                                    Some(_) => "Just played. The next group is coming.",
                                    None => "Listening…",
                                }
                            }
                            if !earlier.is_empty() {
                                p { class: "muted small", style: "margin: 0.9rem 0 0;", "Earlier groups" }
                                div { class: "listen-heard",
                                    for (i, group) in earlier.iter().enumerate() {
                                        span {
                                            class: if i + 1 == earlier.len() { "listen-heard-item latest" } else { "listen-heard-item" },
                                            title: group.speed_label(),
                                            "{group.text}"
                                        }
                                    }
                                }
                            }
                        } else if let Some(ch) = current {
                            div { class: "listen-glyph", "{ch}" }
                            MorseBars { pattern: pattern.to_string() }
                            p { class: "mono", style: "margin: 0; letter-spacing: 0.16em; color: var(--copper-deep); font-size: 0.9rem;",
                                "{spoken}"
                            }
                            p { class: "muted", style: "margin: 0.5rem 0 0;",
                                if current == newest { "Newest unlocked character" } else { "From your current pool" }
                            }
                        } else {
                            p { class: "muted", "No characters in the pool." }
                        }
                    }
                }
                if choosing {
                    div { class: "field listen-show",
                        span { class: "field-label", "Show a stream's groups" }
                        div { class: "segmented", role: "group", aria_label: "Show a stream's groups",
                            for (choice, label, _) in STREAM_SHOWS {
                                Seg {
                                    label,
                                    active: show == choice,
                                    onclick: move |_| on_show.call(choice),
                                }
                            }
                        }
                        p { id: "listen-show-means", class: "muted hint small", "{show_means}" }
                    }
                }
                div { class: "hero-actions",
                    if busy && !stop_on_stage {
                        button {
                            id: control_id("btn", "stop"),
                            class: "btn btn-secondary",
                            onclick: move |_| on_stop.call(()),
                            Icon { name: IconName::Stop }
                            "Stop"
                        }
                    } else if !busy {
                        if contest.is_some() {
                            button {
                                id: control_id("btn", "hear a qso"),
                                class: "btn btn-primary",
                                onclick: move |_| on_hear.call(()),
                                Icon { name: IconName::Signal }
                                "Hear a QSO"
                            }
                        }
                        if let Some(ch) = current {
                            button {
                                id: control_id("btn", "play"),
                                class: if contest.is_some() { "btn btn-secondary" } else { "btn btn-primary" },
                                onclick: move |_| on_play.call(ch.to_string()),
                                Icon { name: IconName::Play }
                                "Play {ch}"
                            }
                        }
                        button {
                            id: control_id("btn", "play all"),
                            class: "btn btn-secondary",
                            disabled: html_bool(pool_empty),
                            onclick: move |_| on_play.call(all_chars.clone()),
                            Icon { name: IconName::Headphones }
                            "Play all"
                        }
                        button {
                            id: control_id("btn", "stream groups"),
                            class: "btn btn-secondary",
                            disabled: html_bool(pool_empty),
                            onclick: move |_| on_stream.call(()),
                            Icon { name: IconName::Repeat }
                            "Stream groups"
                        }
                    }
                    if can_float {
                        button {
                            id: control_id("btn", "floating window"),
                            class: "btn btn-secondary",
                            title: "Show the groups in a small window kept above your other programs",
                            "aria-pressed": if floating { "true" } else { "false" },
                            onclick: move |_| on_float.call(()),
                            Icon { name: IconName::Sparkle }
                            if floating { "Close floating window" } else { "Floating window" }
                        }
                        if floating {
                            button {
                                id: control_id("btn", "lock floating window"),
                                class: "btn btn-secondary",
                                title: "Locked, clicks go through the floating window to the program underneath",
                                "aria-pressed": if float_locked { "true" } else { "false" },
                                onclick: move |_| on_float_lock.call(()),
                                if float_locked { "Unlock floating window" } else { "Lock floating window (click-through)" }
                            }
                            if !float_locked {
                                p { id: "floating-hint", class: "muted", style: "margin: 0; font-size: 0.85rem;",
                                    "Drag it where you want it. To keep it above other windows, right-click it and choose Always on Top, then lock it."
                                }
                            }
                        }
                    }
                }
                if !busy {
                    LessonCard { on_lesson }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CharState, chip_id, spoken};
    use crate::state::StreamNow;

    /// As operators say it: a dot that ends a character is "dit".
    #[test]
    fn a_dot_is_said_dit_where_it_is_the_last() {
        let said = [".", "-.", "-.-", "...", "--", ""].map(spoken);
        assert_eq!(
            said,
            ["dit", "dah dit", "dah di dah", "di di dit", "dah dah", ""]
        );
    }

    /// A character is at its brightest only while it is the one heard, and
    /// past, to fade, from the moment it no longer is: an earlier letter
    /// of a group shown letter by letter, and every letter of a group once
    /// it has been sent. A group read along as it sounds is bright whole.
    /// The whole group dimmed at a stroke as it was sent, the letter that
    /// had only just shown with it.
    #[test]
    fn only_the_character_heard_now_is_at_its_brightest() {
        let states = |shown, sounding, by_letter| -> Vec<CharState> {
            let now = StreamNow {
                text: "KMR".into(),
                shown,
                sounding,
            };
            (0..3)
                .map(|at| CharState::of(&now, at, by_letter))
                .collect()
        };
        use CharState::{Current, Past, Unheard};
        assert_eq!(states(0, true, true), [Unheard, Unheard, Unheard]);
        assert_eq!(states(1, true, true), [Current, Unheard, Unheard]);
        assert_eq!(states(2, true, true), [Past, Current, Unheard]);
        assert_eq!(states(3, true, true), [Past, Past, Current]);
        assert_eq!(states(3, false, true), [Past, Past, Past]);
        // Read along, or shown once sent.
        assert_eq!(states(3, true, false), [Current, Current, Current]);
        assert_eq!(states(3, false, false), [Past, Past, Past]);
        assert_eq!(states(0, true, false), [Unheard, Unheard, Unheard]);
    }

    #[test]
    fn every_character_chip_has_an_id_of_its_own() {
        assert_eq!(chip_id('K'), "chip-k");
        assert_eq!(chip_id('7'), "chip-7");
        let punctuation: Vec<String> = ['?', '/', '.', ',', '=', '+'].map(chip_id).into();
        let mut unique = punctuation.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), punctuation.len(), "{punctuation:?}");
        assert!(punctuation.iter().all(|id| id.starts_with("chip-")));
    }
}
