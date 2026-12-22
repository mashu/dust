//! The Listen screen's QSOs between other stations: which to hear, how
//! what is sent shows, and the lines as they are heard, each under the call
//! of who sent it.

use cw_core::{ContestKind, QsoChoice, RagchewLength, StreamShow, TrainingSettings};
use dioxus::prelude::*;

use crate::state::{Overheard, OverheardLine, OverheardWho};
use crate::ui::hear_qso::QsoHead;
use crate::ui::widgets::{Icon, IconName, Seg, control_id};

/// When what is sent shows, each choice with what its button says and what
/// it means, said under the buttons: the stream's choice, of whole
/// transmissions.
const QSO_SHOWS: [(StreamShow, &str, &str); 3] = [
    (
        StreamShow::AfterGroup,
        "After it is sent",
        "Each transmission shows once it has been sent: copy it by ear, then check.",
    ),
    (
        StreamShow::ByLetter,
        "Letter by letter",
        "Each character shows as it plays, just after it has sounded.",
    ),
    (
        StreamShow::FromTheStart,
        "At the start",
        "The whole transmission shows as it starts: read along as it sounds.",
    ),
];

/// The button for a ragchew's length.
fn length_label(length: RagchewLength) -> &'static str {
    match length {
        RagchewLength::Short => "Short",
        RagchewLength::Medium => "Medium",
        RagchewLength::Long => "Long",
    }
}

/// About how long a ragchew of `length` lasts at the speeds in `settings`,
/// in words.
fn about_minutes(length: RagchewLength, settings: &TrainingSettings) -> String {
    match length.minutes(settings).round() as u32 {
        0 | 1 => "about a minute".to_string(),
        minutes => format!("about {minutes} minutes"),
    }
}

/// Choose the QSOs, hear them, and read them as they come.
#[component]
pub fn ListenQsos(
    settings: TrainingSettings,
    /// They are playing.
    playing: bool,
    /// What has been heard of them, kept once they stop.
    overheard: Option<Overheard>,
    /// Play them, or while they play, leave the one on for another.
    on_play: EventHandler<()>,
    on_stop: EventHandler<()>,
    on_choice: EventHandler<QsoChoice>,
    on_length: EventHandler<RagchewLength>,
    on_show: EventHandler<StreamShow>,
) -> Element {
    let choice = settings.playback.listen_qsos;
    let length = settings.playback.listen_ragchew;
    let show = settings.playback.stream_show;
    let show_means = QSO_SHOWS
        .iter()
        .find(|(shows, ..)| *shows == show)
        .map_or("", |(_, _, means)| means);
    // Kept once they stop, but not when stopped before a line was heard.
    let overheard = overheard.filter(|heard| playing || !heard.lines.is_empty());
    let head = match &overheard {
        Some(heard) if playing => heard.kind.label().to_string(),
        Some(_) => "QSOs heard".to_string(),
        None => "Two other stations".to_string(),
    };
    rsx! {
        div { class: "card listen-stage listen-qsos",
            QsoHead { label: head,
                if playing {
                    div { class: "over-buttons",
                        button {
                            id: control_id("btn", "skip qso"),
                            class: "btn btn-secondary btn-sm",
                            title: "Leave this one for another. The next one starts by itself once this one ends.",
                            onclick: move |_| on_play.call(()),
                            "Skip"
                        }
                        button {
                            id: control_id("btn", "stop"),
                            class: "btn btn-secondary btn-sm",
                            onclick: move |_| on_stop.call(()),
                            Icon { name: IconName::Stop }
                            "Stop"
                        }
                    }
                }
            }
            match overheard {
                Some(heard) if !heard.lines.is_empty() => rsx! {
                    OverheardLines { lines: heard.lines, playing }
                },
                Some(_) => rsx! {
                    p { class: "muted qso-waiting", "Listening…" }
                },
                None => rsx! {
                    p { class: "muted qso-waiting",
                        "Listen in on stations talking to each other or working a contest. Each QSO is followed by another, on its own, until you press Stop."
                    }
                },
            }
            // On the stage, over the choices: they fill a phone's screen,
            // and it is what the screen is for.
            if !playing {
                div { class: "hero-actions",
                    button {
                        id: control_id("btn", "play qsos"),
                        class: "btn btn-primary",
                        onclick: move |_| on_play.call(()),
                        Icon { name: IconName::Play }
                        "Play QSOs"
                    }
                }
            }
        }
        div { class: "field",
            span { class: "field-label", "QSOs to hear" }
            div { class: "segmented", role: "group", aria_label: "QSOs to hear",
                Seg {
                    label: "A mix",
                    active: choice == QsoChoice::Mix,
                    onclick: move |_| on_choice.call(QsoChoice::Mix),
                }
                Seg {
                    label: "Ragchews",
                    active: choice == QsoChoice::Ragchew,
                    onclick: move |_| on_choice.call(QsoChoice::Ragchew),
                }
                Seg {
                    label: "Contests",
                    active: choice.is_contests(),
                    onclick: move |_| {
                        if !choice.is_contests() {
                            on_choice.call(QsoChoice::AnyContest);
                        }
                    },
                }
            }
            if choice.is_contests() {
                div { class: "mode-pills", role: "group", aria_label: "Contest to hear",
                    Seg {
                        label: "Any contest",
                        pill: true,
                        active: choice == QsoChoice::AnyContest,
                        onclick: move |_| on_choice.call(QsoChoice::AnyContest),
                    }
                    for kind in ContestKind::ALL {
                        Seg {
                            label: kind.label(),
                            pill: true,
                            active: choice == QsoChoice::Contest(kind),
                            onclick: move |_| on_choice.call(QsoChoice::Contest(kind)),
                        }
                    }
                }
            }
        }
        if choice.has_ragchews() {
            div { class: "field",
                span { class: "field-label", "Ragchew length" }
                div { class: "segmented", role: "group", aria_label: "Ragchew length",
                    for each in RagchewLength::ALL {
                        Seg {
                            label: length_label(each),
                            active: length == each,
                            onclick: move |_| on_length.call(each),
                        }
                    }
                }
                p { id: "listen-ragchew-lasts", class: "muted hint small",
                    "At the speed in Settings, a {length_label(length).to_lowercase()} ragchew lasts {about_minutes(length, &settings)}."
                }
            }
        }
        div { class: "field listen-show",
            span { class: "field-label", "Show what is sent" }
            div { class: "segmented", role: "group", aria_label: "Show what is sent",
                for (shows, label, _) in QSO_SHOWS {
                    Seg {
                        label,
                        active: show == shows,
                        onclick: move |_| on_show.call(shows),
                    }
                }
            }
            p { id: "listen-show-means", class: "muted hint small", "{show_means}" }
        }
        p { id: "listen-qsos-note", class: "muted small", style: "margin: 0;",
            "Speed, tone, sending style, noise, fading and filter are the ones in Settings. Your level is not used here: QSOs have nearly every letter and number in them, and = and ?. Nothing is scored or saved."
        }
    }
}

/// What was heard, a line for each send, the newest kept in view. A
/// conversation starts under what it is, but for the only one, while the
/// head over it says so; and each QSO of a contest is set apart from the
/// one before.
#[component]
fn OverheardLines(lines: Vec<OverheardLine>, playing: bool) -> Element {
    let only =
        lines.first().map(|line| line.conversation) == lines.last().map(|line| line.conversation);
    let named_above = playing && only;
    rsx! {
        div { class: "qso-scroll over-scroll",
            ol { id: "overheard", class: "qso",
                for (at, line) in lines.iter().enumerate() {
                    {
                        let before = at.checked_sub(1).map(|at| &lines[at]);
                        let begins = !named_above
                            && before.is_none_or(|before| before.conversation != line.conversation);
                        let next = !begins && before.is_some_and(|before| before.qso != line.qso);
                        rsx! {
                            OverheardRow { key: "{line.send}", line: line.clone(), begins, next, playing }
                        }
                    }
                }
            }
        }
    }
}

/// One line: who sent it, and as much of it as shows, under what its
/// conversation is where it `begins` one. `next` sets it apart as the first
/// of the next QSO.
#[component]
fn OverheardRow(line: OverheardLine, begins: bool, next: bool, playing: bool) -> Element {
    let mut class = String::from("qso-line over-line");
    if line.calls_cq {
        class.push_str(" cq");
    }
    if line.who == OverheardWho::Qrm {
        class.push_str(" qrm");
    }
    if next {
        class.push_str(" qso-next");
    }
    if playing && line.sounding {
        class.push_str(" sounding");
    }
    let who = match &line.who {
        OverheardWho::Call(call) => call.as_str(),
        // Its call is still to be copied.
        OverheardWho::NotYet => "…",
        OverheardWho::Qrm => "QRM",
    };
    rsx! {
        if begins {
            li { class: "over-begins tiny", "{line.kind.label()}" }
        }
        li { class,
            span { class: "over-who", "{who}" }
            span { class: "call", "{line.text}" }
        }
    }
}
