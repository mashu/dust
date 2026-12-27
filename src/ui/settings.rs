//! The settings screen: one card per part of the trainer.
//!
//! Each card reads the slice of the settings it shows, through a memo, so a
//! slider moving on one card redraws that card and leaves the rest of the
//! page alone.

use cw_core::{
    ADJUST_COUNT_MAX, ADJUST_THRESHOLD_MAX_PCT, ADJUST_THRESHOLD_MIN_PCT, Aim, AutoLevelSettings,
    CONTEST_MINUTES_MAX, COUNTDOWN_MAX_SEC, COVERAGE_STRENGTH_MAX, CharSetMode, ContestSettings,
    ERROR_WEIGHT_MAX, EXTRA_WORD_SPACE_MAX, EXTRA_WORD_SPACE_MIN, Experience, GROUP_PAUSE_MAX_SEC,
    GROUP_REPEAT_MAX, GROUP_REPEAT_MIN, GROUP_SIZE_MAX, GROUP_SIZE_MIN, GROUP_TIMEOUT_MAX_SEC,
    KeyerMode, MASTER_VOLUME_MIN, MY_SENDING_MAX_DB, MY_SENDING_OFF_DB, NUM_GROUPS_MAX,
    NUM_GROUPS_MIN, RECOGNITION_BAND_MAX_MS, RECOGNITION_BAND_MIN_MS, RangeSetting,
    RecognitionBands, RecognitionEdge, SENDING_PAUSE_MAX_SEC, SIDE_TONE_MAX_HZ, SIDE_TONE_MIN_HZ,
    SettingsSection, SpeedPath, TrainingSettings, VOLUME_MAX, VOLUME_MIN, WPM_MAX, WPM_MIN,
    adaptive_speed_on, adapts_group_size, adapts_speed, aim_section,
};
use dioxus::prelude::*;

use crate::format::percent;
use crate::midi::HAS_MIDI;
use crate::state::Dialogue;
use crate::ui::app_widgets::SectionReset;
use crate::ui::band::BandConditionsCard;
use crate::ui::envelope::EnvelopeCard;
use crate::ui::help;
use crate::ui::paddle::{MidiControls, PaddlePad};
use crate::ui::settings_charset::CharsetCard;
use crate::ui::settings_station::StationCard;
use crate::ui::widgets::{
    CardHead, FoldPanel, Icon, IconName, NumberField, OptionsFold, Seg, SettingsRange, SliderField,
    Switch, control_id, db_share, html_bool, pretty_number, range_label, share_db, whole,
};

/// What an aim is called on screen.
pub(crate) fn aim_label(aim: Aim) -> &'static str {
    match aim {
        Aim::Comfortable => "Comfortable",
        Aim::Balanced => "Balanced",
        Aim::Stretch => "Stretch",
    }
}

/// The keyer modes, in the order the control offers them.
const KEYER_MODES: [(KeyerMode, &str); 4] = [
    (KeyerMode::Straight, "Straight"),
    (KeyerMode::IambicA, "Iambic A"),
    (KeyerMode::IambicB, "Iambic B"),
    (KeyerMode::Ultimatic, "Ultimatic"),
];

/// What a keyer mode does with the paddles.
fn keyer_description(mode: KeyerMode) -> &'static str {
    match mode {
        KeyerMode::Straight => {
            "One contact. Hold [ or ] — a short press is a dit, a long one a dah. You time the elements: set the key speed to the speed you send at, as it decides where a dit becomes a dah and how long a pause ends a letter."
        }
        KeyerMode::IambicA => {
            "Hold a paddle and it repeats at the key speed you set. Squeeze both to alternate. Let go and the element you were on finishes, then it stops."
        }
        KeyerMode::IambicB => {
            "Like Iambic A, but releasing a squeeze sends one extra opposite element — the extra dit after a dah is how C is often sent."
        }
        KeyerMode::Ultimatic => {
            "Last paddle you close wins and repeats. It does not alternate. Squeeze the dit paddle in a dah for the two dits in X, then let the dit go for the last dah."
        }
    }
}

/// A settings card's head: its icon, title and note, the button that puts
/// the section back to its defaults, and its ⓘ with what the options do;
/// for a card that folds, whether it is open ([`CardHead`]).
#[component]
fn SectionHead(
    icon: IconName,
    title: &'static str,
    note: &'static str,
    settings: Signal<TrainingSettings>,
    section: SettingsSection,
    help: Element,
    #[props(default)] fold: Option<Signal<bool>>,
) -> Element {
    rsx! {
        CardHead { icon, title, note, help, fold,
            SectionReset { card: title, settings, section }
        }
    }
}

#[component]
pub fn SettingsView(
    settings: Signal<TrainingSettings>,
    previewing: bool,
    sample_playing: Option<String>,
    on_preview_band: EventHandler<()>,
    on_stop_band: EventHandler<()>,
    on_play_sample: EventHandler<String>,
    /// Hear a QSO is playing, from the Character set card in Contest mode.
    #[props(default)]
    hearing: bool,
    /// What Hear a QSO has played, kept once it ends.
    #[props(default)]
    dialogue: Option<Dialogue>,
    #[props(default)] on_hear_qsos: EventHandler<()>,
    /// Opened for the paddles, which start unfolded.
    #[props(default)]
    for_paddles: bool,
) -> Element {
    // A contest has a station of its own, and no level to move or groups to
    // set a preset for.
    let contest =
        use_memo(move || settings.read().curriculum.char_set_mode == CharSetMode::Contest)();
    // Nor has a word list a level for auto level to move.
    let levels = use_memo(move || settings.read().curriculum.char_set_mode.levels())();
    rsx! {
        div { class: "stack",
            header { class: "page-head",
                h2 { class: "page-title", "Settings" }
                p { class: "page-sub", "Everything the trainer sends, and how hard it makes you work." }
            }
            // From what a learner sets first to what there is least call
            // for. Every option is on the card of its topic: an open card
            // shows what is set often, and folds the rest away at its own
            // foot under a row that says how it is set ([`OptionsFold`]).
            // Then the cards that fold whole, the band and the keying
            // envelope first, the most there is to set: those two start
            // open for whoever has set them.
            if !contest {
                ExperienceCard { settings }
            }
            CharsetCard {
                settings,
                hearing,
                dialogue,
                on_hear: on_hear_qsos,
                on_stop: on_stop_band,
            }
            if contest {
                StationCard { settings }
            }
            SpeedCard { settings }
            SessionShapeCard { settings, for_paddles }
            ToneCard { settings }
            if levels {
                AutoLevelSettingsCard { settings }
            }
            BandConditionsCard {
                settings,
                previewing,
                on_preview: on_preview_band,
                on_stop: on_stop_band,
            }
            EnvelopeCard {
                settings,
                sample_playing,
                on_play: on_play_sample,
                on_stop: on_stop_band,
            }
            // What the trainer sends before what Stats colours it by. The
            // bands colour Letter accuracy, which keeps every mode's times,
            // contest runs' among them, whatever mode is on.
            SamplingCard { settings }
            RecognitionCard { settings }
            crate::ui::display::DisplayCard {}
            crate::ui::privacy::PrivacyCard {}
            crate::ui::credits::CreditsCard {}
        }
    }
}

/// What a preset sets, in a line: "Groups of 2–3 · 15–25 WPM".
fn experience_summary(experience: Experience) -> String {
    let (fewest, most) = experience.group_size();
    let (slowest, fastest) = experience.char_wpm();
    format!(
        "Groups of {} · {} WPM",
        range_label(f64::from(fewest), f64::from(most)),
        range_label(slowest, fastest),
    )
}

/// A starting point for the kind of learner you are. The preset the
/// settings are on is the one shown, so a change made anywhere on the page
/// to what it set shows them as your own.
#[component]
fn ExperienceCard(settings: Signal<TrainingSettings>) -> Element {
    let on = use_memo(move || Experience::of(&settings.read()))();
    let note = match on {
        Some(experience) => experience_summary(experience),
        None => "Sets group size and speed to start from.".to_string(),
    };
    rsx! {
        div { class: "card experience",
            CardHead {
                icon: IconName::Sparkle,
                title: "Experience",
                note,
                help: help::experience(),
                ExperiencePicker {
                    on,
                    on_pick: move |experience: Experience| experience.apply(&mut settings.write()),
                }
            }
        }
    }
}

/// The presets as a dropdown: the platform's own picker, dressed as a pill.
///
/// The option marked is the one shown, even after another was picked by
/// hand: the renderer sets `selected` on the option itself, not just in its
/// markup, which a select stops reading once it has been picked from.
#[component]
fn ExperiencePicker(on: Option<Experience>, on_pick: EventHandler<Experience>) -> Element {
    rsx! {
        span { class: "select-wrap",
            select {
                id: control_id("select", "experience"),
                class: if on.is_some() { "select chosen" } else { "select" },
                aria_label: "Experience",
                onchange: move |e| {
                    if let Some(experience) = Experience::from_key(&e.value()) {
                        on_pick.call(experience);
                    }
                },
                if on.is_none() {
                    option { value: "", disabled: html_bool(true), selected: html_bool(true), "Custom" }
                }
                for experience in Experience::ALL {
                    option {
                        value: experience.key(),
                        selected: html_bool(on == Some(experience)),
                        "{experience.name()}"
                    }
                }
            }
            Icon { name: IconName::Chevron }
        }
    }
}

/// What Show copy does, and what it costs a run.
const SHOW_COPY_NOTE: &str = "Shows each caller's text on the run screen a moment after it is sent. A run with it on is marked assisted: it counts in every stat, but is greyed on the board and never placed there.";

/// What the session-shape card shows.
#[derive(Clone, PartialEq)]
struct SessionShape {
    callsigns: bool,
    words: bool,
    /// A contest is timed rather than counted, and has no groups.
    contest: bool,
    contest_minutes: u32,
    /// Each caller's text shows on the run screen, and the run is assisted.
    show_copy: bool,
    /// The group size is one length, so there is nothing to adapt.
    one_size: bool,
    adaptive: bool,
    /// Adaptive group size is on and has lengths to choose between: what the
    /// sampler itself goes by.
    adapts: bool,
    /// Adaptive speed is steering too, so the aim covers characters.
    speed_adapts: bool,
    aim: Aim,
    num_groups: u32,
    group_timeout: f64,
    group_pause_sec: f64,
    replay_missed: bool,
    countdown_sec: u32,
    /// How many times a group is sent, fewest and most.
    sends: (f64, f64),
    lock_input: bool,
    keyer_mode: KeyerMode,
    keyer_wpm: f64,
    paddle_swap: bool,
    midi_paddle: bool,
    paddle_keys_by_place: bool,
    sending_pause_sec: f64,
}

impl SessionShape {
    fn of(settings: &TrainingSettings) -> Self {
        let p = &settings.playback;
        Self {
            callsigns: settings.curriculum.char_set_mode.sends_callsigns(),
            words: settings.curriculum.char_set_mode == CharSetMode::Words,
            contest: settings.curriculum.char_set_mode == CharSetMode::Contest,
            contest_minutes: settings.contest.contest_minutes,
            show_copy: settings.contest.contest_show_copy,
            one_size: settings.curriculum.min_group_size >= settings.curriculum.max_group_size,
            adaptive: settings.curriculum.adaptive_group_size,
            adapts: adapts_group_size(settings),
            speed_adapts: adapts_speed(settings),
            aim: settings.curriculum.aim,
            num_groups: settings.curriculum.num_groups,
            group_timeout: p.group_timeout,
            group_pause_sec: p.group_pause_sec,
            replay_missed: p.replay_missed,
            countdown_sec: p.countdown_sec,
            sends: {
                let sends = settings.range(RangeSetting::GroupRepeat);
                (sends.min, if sends.linked { sends.min } else { sends.max })
            },
            lock_input: p.lock_input_during_group_playback,
            keyer_mode: p.keyer_mode,
            keyer_wpm: p.keyer_wpm,
            paddle_swap: p.paddle_swap,
            midi_paddle: p.midi_paddle,
            paddle_keys_by_place: p.paddle_keys_by_place,
            sending_pause_sec: p.sending_pause_sec,
        }
    }
}

impl SessionShape {
    /// How the timing and the repeats are set, for the row they fold under:
    /// "10 s timeout, sent once". What is off by default is said once it is
    /// on, and what is on once it is off.
    fn timing_set(&self) -> String {
        let mut says = vec![if self.group_timeout > 0.0 {
            format!("{} s timeout", pretty_number(self.group_timeout))
        } else {
            "no timeout".to_string()
        }];
        if self.group_pause_sec > 0.0 {
            says.push(format!("{} s pause", pretty_number(self.group_pause_sec)));
        }
        says.push(match self.sends {
            (_, most) if most <= 1.0 => "sent once".to_string(),
            (fewest, most) => format!("sent {}×", range_label(fewest, most)),
        });
        if !self.replay_missed {
            says.push("no replay".to_string());
        }
        if self.lock_input {
            says.push("typing locked".to_string());
        }
        says.join(", ")
    }

    /// How the key is set, for the row it folds under: "Iambic B, 20 WPM".
    fn key_set(&self) -> String {
        let mode = KEYER_MODES
            .iter()
            .find(|(mode, _)| *mode == self.keyer_mode)
            .map_or("", |(_, label)| label);
        let swapped = if self.paddle_swap && !self.keyer_mode.is_straight() {
            ", paddles swapped"
        } else {
            ""
        };
        let midi = if self.midi_paddle && HAS_MIDI {
            ", MIDI paddle"
        } else {
            ""
        };
        let wpm = pretty_number(self.keyer_wpm);
        format!("{mode}, {wpm} WPM{swapped}{midi}")
    }
}

/// The options of the key, on the Session shape card.
pub const KEY_AND_PADDLES: &str = "Key and paddles";

/// What an aim asks of you, in a sentence: of the groups copied whole, if
/// group size adapts; of the characters right, if speed does.
fn aim_note(aim: Aim, groups: bool, chars: bool) -> String {
    let label = aim_label(aim);
    let whole = percent(aim.groups_whole());
    let right = percent(aim.chars_right());
    match (groups, chars) {
        (true, true) => format!(
            "{label} aims for {whole} of groups copied whole and {right} of characters right."
        ),
        (false, true) => format!("{label} aims for {right} of characters right."),
        _ => format!("{label} aims for {whole} of groups copied whole."),
    }
}

/// How hard the adaptive features push: one setting for group size and
/// speed alike.
#[component]
fn AimFor(settings: Signal<TrainingSettings>, aim: Aim, note: String) -> Element {
    rsx! {
        div { class: "field",
            span { class: "field-label", "Aim for" }
            div { class: "segmented", role: "group", aria_label: "Aim for",
                for each in Aim::ALL {
                    Seg {
                        label: aim_label(each),
                        active: aim == each,
                        onclick: move |_| settings.write().curriculum.aim = each,
                    }
                }
            }
            p { class: "muted hint small", "{note}" }
        }
    }
}

#[component]
fn SessionShapeCard(settings: Signal<TrainingSettings>, for_paddles: bool) -> Element {
    let shape = use_memo(move || SessionShape::of(&settings.read()));
    let s = shape.read();
    // When the box takes typing while a group is sent again, as the lock
    // has it.
    let repeat_hint = if s.lock_input {
        "Each group is sent this many times before the answer box opens — one word space apart, like a station repeating its call. Switch to Random to vary it per group."
    } else {
        "Each group is sent this many times, one word space apart, like a station repeating its call: type along from the first send. Switch to Random to vary it per group."
    };
    rsx! {
        div { class: "card stack-sm",
            SectionHead {
                icon: IconName::Timer,
                title: "Session shape",
                note: "How much gets sent in one run",
                settings,
                section: SettingsSection::SessionShape,
                help: help::session_shape(),
            }
            div { class: "field-grid",
                if s.contest {
                    NumberField {
                        label: "Minutes per run",
                        value: f64::from(s.contest_minutes),
                        min: 0.0,
                        max: f64::from(CONTEST_MINUTES_MAX),
                        step: 1.0,
                        unit: "min",
                        onchange: move |v| settings.write().contest.contest_minutes = whole(v),
                    }
                    Countdown {
                        settings,
                        label: "Countdown before the first CQ",
                        seconds: s.countdown_sec,
                    }
                } else {
                    NumberField {
                        label: if s.callsigns {
                            "Callsigns per session"
                        } else if s.words {
                            "Words per session"
                        } else {
                            "Groups per session"
                        },
                        value: f64::from(s.num_groups),
                        min: f64::from(NUM_GROUPS_MIN),
                        max: f64::from(NUM_GROUPS_MAX),
                        step: 1.0,
                        onchange: move |v| settings.write().curriculum.num_groups = whole(v),
                    }
                }
            }
            if s.contest {
                p { class: "muted hint small",
                    "A run of zero minutes lasts until you stop it, and ends at {CONTEST_MINUTES_MAX} all the same."
                }
                Switch {
                    title: "Show copy",
                    description: "{SHOW_COPY_NOTE}",
                    checked: s.show_copy,
                    onchange: move |on| settings.write().contest.contest_show_copy = on,
                }
            }
            // A callsign or a word is as long as it is, so there is nothing to
            // set.
            if !s.callsigns && !s.words {
                SettingsRange {
                    settings,
                    which: RangeSetting::GroupSize,
                    label: "Group size",
                    unit: "chars",
                    min_bound: f64::from(GROUP_SIZE_MIN),
                    max_bound: f64::from(GROUP_SIZE_MAX),
                    step: 1.0,
                }
                Switch {
                    title: "Adapt group size to me",
                    description: if s.one_size {
                        "Set Group size to Random to use this: one size leaves nothing to adapt."
                    } else {
                        "Within this range: longer groups while you copy them whole, shorter ones when you don't. Your copy span is under Stats."
                    },
                    checked: s.adaptive,
                    onchange: move |on| settings.write().curriculum.adaptive_group_size = on,
                }
                if s.adapts {
                    AimFor {
                        settings,
                        aim: s.aim,
                        note: aim_note(s.aim, true, s.speed_adapts),
                    }
                }
            }
            // A caller sends again when you ask, and you type as it sends.
            if !s.contest {
                OptionsFold { title: "Timing and repeats", set: s.timing_set(),
                    div { class: "field-grid",
                        NumberField {
                            label: "Answer timeout",
                            value: s.group_timeout,
                            min: 0.0,
                            max: GROUP_TIMEOUT_MAX_SEC,
                            step: 1.0,
                            unit: "sec",
                            onchange: move |v| settings.write().playback.group_timeout = v,
                        }
                        NumberField {
                            label: "Pause after each group",
                            value: s.group_pause_sec,
                            min: 0.0,
                            max: GROUP_PAUSE_MAX_SEC,
                            step: 0.5,
                            unit: "sec",
                            onchange: move |v| settings.write().playback.group_pause_sec = v,
                        }
                        Countdown {
                            settings,
                            label: "Countdown before the first group",
                            seconds: s.countdown_sec,
                        }
                    }
                    p { class: "muted hint small",
                        "The answer timeout moves on from a group you have not started; at 0 it never does. Once you type, the group waits for you: it is checked when every character is in, or when you press Next or Enter."
                    }
                    p { class: "muted hint small",
                        "The pause is time to read the last group before the next send. Zero keeps contest pace. Repeats of the same group stay a word space apart."
                    }
                    Switch {
                        title: "Replay a group you missed",
                        description: "A group with a mistake is shown over what you typed and sent once more before the next, not scored. Next, or Enter, skips it.",
                        checked: s.replay_missed,
                        onchange: move |on| settings.write().playback.replay_missed = on,
                    }
                    SettingsRange {
                        settings,
                        which: RangeSetting::GroupRepeat,
                        label: "Sends per group",
                        unit: "×",
                        min_bound: f64::from(GROUP_REPEAT_MIN),
                        max_bound: f64::from(GROUP_REPEAT_MAX),
                        step: 1.0,
                        hint: repeat_hint,
                    }
                    Switch {
                        title: "Lock typing while sending",
                        description: "Keeps you copying by ear instead of typing along. While it is on, a group longer than one character is typed only once it has been heard whole, so its characters get a copy time but no recognition time, and none at all when a group is sent more than once: turn it off and key each one as you hear it to time how fast you recognise it.",
                        checked: s.lock_input,
                        onchange: move |on| settings.write().playback.lock_input_during_group_playback = on,
                    }
                }
            }
            OptionsFold {
                title: KEY_AND_PADDLES,
                set: s.key_set(),
                starts_open: for_paddles,
                div { class: "field",
                    span { class: "field-label", "Key" }
                    div { class: "segmented", role: "group", aria_label: "Key",
                        for (mode, label) in KEYER_MODES {
                            Seg {
                                label,
                                active: s.keyer_mode == mode,
                                onclick: move |_| settings.write().playback.keyer_mode = mode,
                            }
                        }
                    }
                    p { class: "muted hint small",
                        "{keyer_description(s.keyer_mode)}"
                    }
                }
                div { class: "key-pace",
                    NumberField {
                        label: "Key speed",
                        value: s.keyer_wpm,
                        min: WPM_MIN,
                        max: WPM_MAX,
                        step: 1.0,
                        unit: "WPM",
                        onchange: move |v| settings.write().playback.keyer_wpm = v,
                    }
                    NumberField {
                        label: "Pause in sending practice",
                        value: s.sending_pause_sec,
                        min: 0.0,
                        max: SENDING_PAUSE_MAX_SEC,
                        step: 0.1,
                        unit: "sec",
                        onchange: move |v| settings.write().playback.sending_pause_sec = v,
                    }
                }
                MidiControls {}
                PaddlePad { mode: s.keyer_mode }
                if !s.keyer_mode.is_straight() {
                    Switch {
                        title: "Swap [ and ] paddles",
                        description: "[ is dit and ] is dah. Turn this on if your paddles are the other way around.",
                        checked: s.paddle_swap,
                        onchange: move |on| settings.write().playback.paddle_swap = on,
                    }
                }
                Switch {
                    title: "Paddles on the keys right of P",
                    description: "The two keys right of P are the paddles, whatever your keyboard types on them, as a USB paddle needs; in a box they key nothing into, such as your words or your call, they type. Turn this off to type what they type in the answer box too, such as + on a German keyboard or / and = on a Dvorak; then only [ and ] key the paddles.",
                    checked: s.paddle_keys_by_place,
                    onchange: move |on| settings.write().playback.paddle_keys_by_place = on,
                }
            }
        }
    }
}

/// How long is counted down before what is sent first: a group, or a run's
/// first CQ, as `label` has it.
#[component]
fn Countdown(settings: Signal<TrainingSettings>, label: &'static str, seconds: u32) -> Element {
    rsx! {
        NumberField {
            label,
            value: f64::from(seconds),
            min: 0.0,
            max: f64::from(COUNTDOWN_MAX_SEC),
            step: 1.0,
            unit: "sec",
            onchange: move |v| settings.write().playback.countdown_sec = whole(v),
        }
    }
}

/// What the speed card shows beyond its two ranges.
#[derive(Clone, Copy, PartialEq)]
struct Speed {
    tied: bool,
    fist_variation: f64,
    extra_word_space: f64,
    /// The switch that has the speed adapt: group training's, or in Contest
    /// mode the callers' own.
    adaptive: bool,
    /// More than one speed to choose from.
    room: bool,
    adapts: bool,
    /// The aim is set here, not under Session shape.
    aim_here: bool,
    aim: Aim,
    /// The ranges are a contest's callers'.
    contest: bool,
    /// The effective speeds the spacing is sent at, where some of the range
    /// set is above the fastest character speed and goes at that.
    held: Option<(f64, f64)>,
    /// The fastest character speed.
    fastest_char: f64,
}

/// Why an adaptive speed switch does nothing with one speed set, naming
/// only the ranges the card shows: tied, Effective speed is hidden. An
/// effective speed held down to a single character speed is a range that
/// leaves one speed all the same, and says so.
fn one_speed(speed: &Speed) -> String {
    if speed.tied {
        "Give Character speed a range to use this: one speed leaves nothing to adapt.".to_string()
    } else if speed.held.is_some() {
        let fastest = pretty_number(speed.fastest_char);
        format!(
            "Effective speed is never faster than Character speed, so it is sent at {fastest}\u{a0}WPM and one speed is left: give Character speed a range, or Effective speed one under {fastest}\u{a0}WPM, to use this."
        )
    } else {
        "Give Character speed or Effective speed a range to use this: one speed leaves nothing to adapt.".to_string()
    }
}

/// What an effective speed held down to the characters is used as, under
/// its range: "Used as 20 WPM: the spacing is never faster than Character
/// speed."
fn held_note((slowest, fastest): (f64, f64)) -> String {
    format!(
        "Used as {}\u{a0}WPM: the spacing is never faster than Character speed.",
        range_label(slowest, fastest)
    )
}

#[component]
fn SpeedCard(settings: Signal<TrainingSettings>) -> Element {
    let speed = use_memo(move || {
        let all = settings.read();
        let p = &all.playback;
        let contest = all.curriculum.char_set_mode == CharSetMode::Contest;
        Speed {
            tied: p.link_char_to_effective,
            fist_variation: p.fist_variation,
            extra_word_space: p.extra_word_space_multiplier,
            adaptive: adaptive_speed_on(&all),
            room: SpeedPath::of(&all).has_room(),
            adapts: adapts_speed(&all),
            aim_here: aim_section(&all) == SettingsSection::Speed,
            aim: all.curriculum.aim,
            contest,
            held: all.effective_wpm_held(),
            fastest_char: if p.link_char_wpm {
                p.char_wpm_min
            } else {
                p.char_wpm_max.max(p.char_wpm_min)
            },
        }
    })();
    let note = if speed.contest {
        "The callers' speeds, Farnsworth spacing, and yours"
    } else {
        "Character speed and Farnsworth spacing"
    };
    rsx! {
        div { class: "card stack-sm",
            SectionHead {
                icon: IconName::Gauge,
                title: "Speed",
                note,
                settings,
                section: SettingsSection::Speed,
                help: help::speed_settings(),
            }
            SettingsRange {
                settings,
                which: RangeSetting::CharWpm,
                label: "Character speed",
                unit: "WPM",
                min_bound: WPM_MIN,
                max_bound: WPM_MAX,
                step: 1.0,
            }
            // What it shows and hides is the range under it.
            Switch {
                title: "Tie effective speed to character speed",
                description: "Off gives you Farnsworth spacing controls.",
                checked: speed.tied,
                onchange: move |on| {
                    let w = &mut *settings.write();
                    w.playback.link_char_to_effective = on;
                    w.sync_effective_to_char();
                },
            }
            if !speed.tied {
                SettingsRange {
                    settings,
                    which: RangeSetting::EffectiveWpm,
                    label: "Effective speed",
                    unit: "WPM",
                    min_bound: WPM_MIN,
                    max_bound: WPM_MAX,
                    step: 1.0,
                    hint: "Farnsworth: characters stay fast, the gaps between them stretch.",
                }
                if let Some(held) = speed.held {
                    p { id: "effective-held", class: "muted hint small", "{held_note(held)}" }
                }
            }
            if speed.contest {
                p { class: "muted hint small",
                    "Callers come at speeds drawn from these ranges. Group training sends at them too."
                }
                Switch {
                    title: "Adapt callers' speed to me",
                    description: if speed.room {
                        "New callers come faster while you copy calls and numbers clean, slower when you miss them; those already calling keep their speed. Your copy speed is under Stats."
                            .to_string()
                    } else {
                        one_speed(&speed)
                    },
                    checked: speed.adaptive,
                    onchange: move |on| settings.write().contest.contest_adapt_speed = on,
                }
            } else {
                Switch {
                    title: "Adapt speed to me",
                    description: if speed.room {
                        "Within these speeds: faster while you copy the characters, slower when you miss them. Your copy speed is under Stats."
                            .to_string()
                    } else {
                        one_speed(&speed)
                    },
                    checked: speed.adaptive,
                    onchange: move |on| settings.write().playback.adaptive_speed = on,
                }
            }
            if speed.aim_here {
                AimFor {
                    settings,
                    aim: speed.aim,
                    note: aim_note(speed.aim, false, true),
                }
            } else if speed.adapts {
                p { class: "muted hint small",
                    "{aim_note(speed.aim, false, true)} Aim for is set under Session shape, for group size and speed together."
                }
            }
            if speed.contest {
                YourSpeed { settings }
            }
            OptionsFold {
                title: "Sending style",
                set: format!(
                    "fists {}, word space {}×",
                    percent(speed.fist_variation),
                    pretty_number(speed.extra_word_space),
                ),
                SliderField {
                    label: "Operator fists",
                    id: control_id("slider", "operator fists"),
                    value_label: if speed.fist_variation <= 0.0 {
                        "Keyers".to_string()
                    } else {
                        percent(speed.fist_variation)
                    },
                    value: speed.fist_variation,
                    min: 0.0,
                    max: 1.0,
                    step: 0.05,
                    disabled: false,
                    onchange: move |v| settings.write().playback.fist_variation = v,
                }
                p { class: "muted hint",
                    "How far the stations calling stray from a keyer — heavier or lighter elements, longer or shorter dahs, each operator sending their own way. At zero every station is a machine, which is what you want while a character is still new."
                }
                NumberField {
                    label: "Word space",
                    value: speed.extra_word_space,
                    min: EXTRA_WORD_SPACE_MIN,
                    max: EXTRA_WORD_SPACE_MAX,
                    step: 0.1,
                    unit: "×",
                    onchange: move |v| settings.write().playback.extra_word_space_multiplier = v,
                }
                p { id: "word-space-line", class: "muted hint small",
                    "Every gap between words and groups, times the standard seven units: 1× is standard, 2× twice as long, 0.5× half."
                }
            }
        }
    }
}

/// Your speed in a run, in whole words a minute: one of your own, kept from
/// run to run as − and + leave it, or until you set one the middle of the
/// callers' range, which follows the range, rounded as the run bar shows
/// it. Set, a press puts it back to the middle. It reads its own values, so
/// the card around it never redraws for them.
#[component]
fn YourSpeed(settings: Signal<TrainingSettings>) -> Element {
    let (my_wpm, shown) = use_memo(move || {
        let all = settings.read();
        (all.contest.my_wpm, all.my_wpm().round())
    })();
    rsx! {
        NumberField {
            label: "Your speed",
            value: shown,
            min: WPM_MIN,
            max: WPM_MAX,
            step: 1.0,
            unit: "WPM",
            onchange: move |v: f64| settings.write().contest.my_wpm = whole(v),
        }
        if my_wpm == 0 {
            p { id: "your-speed-line", class: "muted hint small",
                "The middle of the callers' range until you set it. The run screen's − and + move it, and it is kept for the next run."
            }
        } else {
            p { id: "your-speed-line", class: "muted hint small",
                "Yours from run to run: the run screen's − and + move it, and it is kept for the next run."
            }
            div {
                button {
                    id: control_id("btn", "callers middle"),
                    class: "btn btn-secondary btn-sm",
                    r#type: "button",
                    onclick: move |_| settings.write().contest.my_wpm = 0,
                    "Send at the callers' middle"
                }
            }
        }
    }
}

/// How loud everything plays, the band, the stations, your sending and the
/// paddle's sidetone together, as a share of full: the one control for
/// that, the station strength below being how strong a station is against
/// the band. In whole decibels down from full, as a rig's AF gain turns
/// ([`share_db`]). It reads its own value, so the card around it never
/// redraws for it.
#[component]
fn MasterVolume(settings: Signal<TrainingSettings>) -> Element {
    let volume = use_memo(move || settings.read().band.master_volume)();
    let db = share_db(volume, MASTER_VOLUME_MIN);
    rsx! {
        SliderField {
            label: "Volume",
            value_label: volume_label(db),
            value: db,
            min: share_db(MASTER_VOLUME_MIN, MASTER_VOLUME_MIN),
            max: 0.0,
            step: 1.0,
            disabled: false,
            onchange: move |v: f64| {
                settings.write().band.master_volume = db_share(v, MASTER_VOLUME_MIN);
            },
        }
    }
}

/// What the volume reads as: "Full", or "−6 dB" turned down.
fn volume_label(db: f64) -> String {
    if db >= 0.0 {
        "Full".to_string()
    } else {
        format!("\u{2212}{:.0} dB", -db)
    }
}

/// What your sending reads as: "−3 dB", or "Off" at the bottom.
fn sending_label(db: i32) -> String {
    if db <= MY_SENDING_OFF_DB {
        "Off".to_string()
    } else if db < 0 {
        format!("\u{2212}{} dB", -db)
    } else {
        format!("{db} dB")
    }
}

/// How loud you hear your own messages in a run, in Contest mode only: from
/// off to the loudest, in decibels as MorseRunner's self-monitor reads,
/// whatever the station strength range above says, at the volume. It reads
/// its own value, so the card around it never redraws for it.
#[component]
fn SendingLevel(settings: Signal<TrainingSettings>) -> Element {
    let sending = use_memo(move || {
        let all = settings.read();
        (all.curriculum.char_set_mode == CharSetMode::Contest).then_some(all.contest.my_sending_db)
    })();
    let Some(db) = sending else {
        return rsx! {};
    };
    // Where it starts, which cw-core keeps.
    let start = sending_label(ContestSettings::default().my_sending_db);
    rsx! {
        SliderField {
            label: "Your sending",
            value_label: sending_label(db),
            value: f64::from(db),
            min: f64::from(MY_SENDING_OFF_DB),
            max: f64::from(MY_SENDING_MAX_DB),
            step: 3.0,
            disabled: false,
            onchange: move |v: f64| settings.write().contest.my_sending_db = v.round() as i32,
        }
        p { id: "sending-line", class: "muted hint small",
            "Your own messages in a run, apart from the station strength above: 0 dB is the loudest, {start} about level with an average caller, and Off silent, the run keeping its time."
        }
    }
}

/// Whether the band is heard through your own messages, in Contest mode
/// only: with full break-in, as a rig that has it hears between the
/// elements it sends; without it, as MorseRunner ships it, the receiver
/// muted while you send. It reads its own value, so the card around it
/// never redraws for it.
#[component]
fn FullBreakIn(settings: Signal<TrainingSettings>) -> Element {
    let qsk = use_memo(move || {
        let all = settings.read();
        (all.curriculum.char_set_mode == CharSetMode::Contest).then_some(all.contest.contest_qsk)
    })();
    let Some(on) = qsk else {
        return rsx! {};
    };
    rsx! {
        Switch {
            title: "Full break-in (QSK)",
            description: "Hear the band through your own messages, and a caller sending across one. Off, the receiver is muted while you send, as on a rig without it, and nothing sent meanwhile reaches you.",
            checked: on,
            onchange: move |on| settings.write().contest.contest_qsk = on,
        }
    }
}

/// Nothing but the volume and ranges, which read their own values, and in
/// Contest mode your sending and full break-in, which read their own: this
/// card itself never redraws for a setting.
#[component]
fn ToneCard(settings: Signal<TrainingSettings>) -> Element {
    rsx! {
        div { class: "card stack-sm",
            SectionHead {
                icon: IconName::Volume,
                title: "Tone & volume",
                note: "Volume, pitch and station strength",
                settings,
                section: SettingsSection::ToneAndVolume,
                help: help::tone(),
            }
            MasterVolume { settings }
            SettingsRange {
                settings,
                which: RangeSetting::SideTone,
                label: "Side tone",
                unit: "Hz",
                min_bound: SIDE_TONE_MIN_HZ,
                max_bound: SIDE_TONE_MAX_HZ,
                step: 10.0,
                hint: "A range picks a fresh pitch per group, the way different stations sound.",
            }
            SettingsRange {
                settings,
                which: RangeSetting::Volume,
                label: "Station strength",
                unit: "dB",
                min_bound: VOLUME_MIN,
                max_bound: VOLUME_MAX,
                step: 1.0,
                decibels: true,
                hint: "How far the station stands over the band's noise, not how loud it plays: 0 dB is the strongest. A range draws a fresh strength per group.",
            }
            SendingLevel { settings }
            FullBreakIn { settings }
        }
    }
}

/// The auto-level settings, which both of the cards below read.
fn use_auto_level(settings: Signal<TrainingSettings>) -> Memo<AutoLevelSettings> {
    use_memo(move || settings.read().auto_level.clone())
}

#[component]
fn AutoLevelSettingsCard(settings: Signal<TrainingSettings>) -> Element {
    let auto = use_auto_level(settings);
    let a = auto.read();
    // In Callsigns the level is the callsign tier: the shape of the calls
    // climbs, not the characters.
    let callsigns = use_memo(move || settings.read().curriculum.char_set_mode.sends_callsigns());
    let does = if callsigns() {
        "Moves to a harder callsign tier after a run of good sessions."
    } else {
        "Brings in a new character once the newest keeps up with the rest."
    };
    rsx! {
        div { class: "card stack-sm",
            SectionHead {
                icon: IconName::Target,
                title: "Auto level",
                note: "Move the level from session accuracy",
                settings,
                section: SettingsSection::AutoLevel,
                help: help::auto_level(),
            }
            Switch {
                title: "Adjust the level for me",
                description: does,
                checked: a.auto_adjust_level,
                onchange: move |on| settings.write().auto_level.auto_adjust_level = on,
            }
            OptionsFold { title: "When it moves", set: moves_when(&a),
                NumberField {
                    label: "Accuracy threshold",
                    value: a.auto_adjust_threshold,
                    min: ADJUST_THRESHOLD_MIN_PCT,
                    max: ADJUST_THRESHOLD_MAX_PCT,
                    step: 1.0,
                    unit: "%",
                    onchange: move |v| settings.write().auto_level.auto_adjust_threshold = v,
                }
                div { class: "field-grid",
                    NumberField {
                        label: "Sessions above to level up",
                        value: f64::from(a.auto_adjust_above_threshold_count),
                        min: 0.0,
                        max: f64::from(ADJUST_COUNT_MAX),
                        step: 1.0,
                        onchange: move |v| settings.write().auto_level.auto_adjust_above_threshold_count = whole(v),
                    }
                    NumberField {
                        label: "Sessions below to level down",
                        value: f64::from(a.auto_adjust_below_threshold_count),
                        min: 0.0,
                        max: f64::from(ADJUST_COUNT_MAX),
                        step: 1.0,
                        onchange: move |v| settings.write().auto_level.auto_adjust_below_threshold_count = whole(v),
                    }
                }
            }
        }
    }
}

/// When auto level moves, for the row its numbers fold under: "at 90%, up
/// after 2, down after 1". A count of zero never moves it that way.
fn moves_when(auto: &AutoLevelSettings) -> String {
    let after = |way: &str, sessions: u32| match sessions {
        0 => format!("never {way}"),
        sessions => format!("{way} after {sessions}"),
    };
    format!(
        "at {}%, {}, {}",
        pretty_number(auto.auto_adjust_threshold),
        after("up", auto.auto_adjust_above_threshold_count),
        after("down", auto.auto_adjust_below_threshold_count),
    )
}

/// Where recognising a character counts as fast, instant (ICR), slow and
/// too slow, on Letter accuracy: three edges, each kept in order with the
/// others as it moves.
#[component]
fn RecognitionCard(settings: Signal<TrainingSettings>) -> Element {
    let bands = use_memo(move || settings.read().recognition);
    let RecognitionBands {
        fast_ms: fast,
        icr_ms: icr,
        slow_ms: slow,
    } = bands();
    let edge = move |which: RecognitionEdge| {
        move |ms: f64| {
            let mut settings = settings.write();
            settings.recognition = settings.recognition.with(which, whole(ms));
        }
    };
    let (low, high) = (
        f64::from(RECOGNITION_BAND_MIN_MS),
        f64::from(RECOGNITION_BAND_MAX_MS),
    );
    let open = use_signal(|| false);
    rsx! {
        div { class: "card stack-sm",
            SectionHead {
                icon: IconName::Timer,
                title: "Recognition",
                note: "How fast counts as ICR on Letter accuracy",
                settings,
                section: SettingsSection::Recognition,
                help: help::recognition(),
                fold: open,
            }
            FoldPanel { title: "Recognition", open,
                div { class: "field-grid",
                    NumberField {
                        label: "Fast under",
                        value: f64::from(fast),
                        min: low,
                        max: high,
                        step: 50.0,
                        unit: "ms",
                        onchange: edge(RecognitionEdge::Fast),
                    }
                    NumberField {
                        label: "ICR under",
                        value: f64::from(icr),
                        min: low,
                        max: high,
                        step: 50.0,
                        unit: "ms",
                        onchange: edge(RecognitionEdge::Icr),
                    }
                    NumberField {
                        label: "Slow under",
                        value: f64::from(slow),
                        min: low,
                        max: high,
                        step: 50.0,
                        unit: "ms",
                        onchange: edge(RecognitionEdge::Slow),
                    }
                }
                p { class: "muted hint small",
                    "Green under {fast} ms, yellow (ICR) under {icr} ms, orange under {slow} ms, red from {slow} ms: the time from a character's sound going out to your speaker or headphones to your key."
                }
            }
        }
    }
}

#[component]
fn SamplingCard(settings: Signal<TrainingSettings>) -> Element {
    let auto = use_auto_level(settings);
    let a = auto.read();
    let open = use_signal(|| false);
    rsx! {
        div { class: "card stack-sm",
            SectionHead {
                icon: IconName::Shuffle,
                title: "Character sampling",
                note: "Which characters come round more often",
                settings,
                section: SettingsSection::CharacterSampling,
                help: help::sampling(),
                fold: open,
            }
            FoldPanel { title: "Character sampling", open,
                div { class: "field-grid",
                    NumberField {
                        label: "Error-weight strength",
                        value: a.error_weight_strength,
                        min: 0.0,
                        max: ERROR_WEIGHT_MAX,
                        step: 0.5,
                        onchange: move |v| settings.write().auto_level.error_weight_strength = v,
                    }
                    NumberField {
                        label: "Coverage strength",
                        value: a.char_sampling_coverage_strength,
                        min: 0.0,
                        max: COVERAGE_STRENGTH_MAX,
                        step: 0.5,
                        onchange: move |v| settings.write().auto_level.char_sampling_coverage_strength = v,
                    }
                }
            }
        }
    }
}
