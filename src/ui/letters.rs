//! The Letter accuracy card: how often you copy each character right, how
//! sure that figure is, which way it is going, how fast you recognise it
//! and how long you pause to copy it, the ones that need the most work
//! first.
//!
//! A row is a bar, drawn as "What comes up next" draws its own: as long as
//! the share copied right, in the colour of where the character stands,
//! with a notch at the Mastered line and a paler stretch past the bar to
//! the top of where the accuracy likely is. The line under it says the
//! rest, how fast it is recognised among it, in the colour of its band:
//! green fast, yellow ICR, orange slow, red too slow, as Settings →
//! Recognition sets them (docs/recognition.md). Its copy time, the pause
//! before its key as you copy a group once it has ended, follows as a
//! plain figure, with no colour: it holds your typing, and is no
//! recognition. A summary above names the weak, the building and the ones
//! with too few tries to tell, and those recognised at once (ICR); a
//! character tried once is no longer called weak.

use cw_core::{
    CharacterDiagnostic, CopyTime, MASTERED_MIN_ACCURACY, MasteryStatus, RECOGNITION_MIN_TRIES,
    Recognition, RecognitionBand, RecognitionBands, TrainingSettings, character_diagnostics,
};
use dioxus::prelude::*;

use crate::format::percent;
use crate::ui::figures::History;

use crate::ui::bigram::id_part;
use crate::ui::help;
use crate::ui::widgets::{CardHead, IconName, control_id};

/// The share of the belief the likely range holds.
const LIKELY: f64 = 0.8;

fn status_class(status: MasteryStatus) -> &'static str {
    match status {
        MasteryStatus::Mastered => "solid",
        MasteryStatus::Building => "building",
        MasteryStatus::Weak => "to-work-on",
        MasteryStatus::FewTries => "finding-out",
    }
}

fn status_word(status: MasteryStatus) -> &'static str {
    match status {
        MasteryStatus::Mastered => "mastered",
        MasteryStatus::Building => "building",
        MasteryStatus::Weak => "weak",
        MasteryStatus::FewTries => "few tries",
    }
}

/// Which way a character is going: up or down by more than chance would
/// move it ([`CharacterDiagnostic::moved_lately`]), steady, or nothing to
/// say yet.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Trend {
    Up(f64),
    Down(f64),
    Steady,
    Unknown,
}

fn trend(letter: &CharacterDiagnostic) -> Trend {
    if letter.recent_pct.is_none() || letter.earlier_pct.is_none() {
        return Trend::Unknown;
    }
    match letter.moved_lately() {
        Some(points) if points > 0.0 => Trend::Up(points),
        Some(points) => Trend::Down(-points),
        None => Trend::Steady,
    }
}

/// A recognition time, in milliseconds to the nearest ten: "320 ms".
fn millis(ms: f64) -> String {
    format!("{:.0} ms", (ms / 10.0).round() * 10.0)
}

/// A band's class: its colour, green to red.
fn band_class(band: RecognitionBand) -> &'static str {
    match band {
        RecognitionBand::Fast => "rec-fast",
        RecognitionBand::Icr => "rec-icr",
        RecognitionBand::Slow => "rec-slow",
        RecognitionBand::TooSlow => "rec-too-slow",
    }
}

/// A band in a sentence, for `letter`, `instant` or not
/// ([`Recognition::Banded`]).
fn band_word(letter: &CharacterDiagnostic, band: RecognitionBand, instant: bool) -> String {
    match (band, instant) {
        (RecognitionBand::Fast, true) => "fast, ICR".to_string(),
        (RecognitionBand::Icr, true) => "ICR".to_string(),
        (RecognitionBand::Fast | RecognitionBand::Icr, false) => {
            format!("but not ICR while {}", status_word(letter.status))
        }
        (RecognitionBand::Slow, _) => "slow".to_string(),
        (RecognitionBand::TooSlow, _) => "too slow".to_string(),
    }
}

/// The start of the line under a row's bar: where it stands, how often it
/// was tried, and where its accuracy likely is.
fn letter_note(letter: &CharacterDiagnostic) -> String {
    let (low, high) = letter.accuracy_interval(LIKELY);
    let word = status_word(letter.status);
    let mut status = word.chars();
    let status = status
        .next()
        .map(|first| first.to_uppercase().chain(status).collect::<String>())
        .unwrap_or_default();
    let tries = match letter.total {
        1 => "1 try".to_string(),
        total => format!("{total} tries"),
    };
    format!(
        "{status} · {tries} · likely {:.0}–{:.0}%",
        low * 100.0,
        high * 100.0
    )
}

/// What a screen reader hears for a row; `timing` as for [`row_view`].
fn letter_label(letter: &CharacterDiagnostic, bands: RecognitionBands, timing: bool) -> String {
    let (low, high) = letter.accuracy_interval(LIKELY);
    let mut text = format!(
        "{}: {:.0}% right of {}, likely {} to {}, {}",
        letter.letter,
        letter.accuracy_pct,
        letter.total,
        percent(low),
        percent(high),
        status_word(letter.status)
    );
    match trend(letter) {
        Trend::Up(points) => text.push_str(&format!(", up {points:.0} points lately")),
        Trend::Down(points) => text.push_str(&format!(", down {points:.0} points lately")),
        Trend::Steady => text.push_str(", steady lately"),
        Trend::Unknown => {}
    }
    match letter.recognition(bands) {
        Recognition::Banded { ms, band, instant } => text.push_str(&format!(
            ", recognised in {}, {}",
            millis(ms),
            band_word(letter, band, instant)
        )),
        Recognition::Provisional { ms, tries } => text.push_str(&format!(
            ", recognised in about {} so far, {tries} of {RECOGNITION_MIN_TRIES} tries timed",
            millis(ms)
        )),
        Recognition::Untimed if timing && letter.copy_tries == 0 => {
            text.push_str(", not timed yet");
        }
        Recognition::Untimed => {}
    }
    match letter.copy_time() {
        CopyTime::Timed { ms } => text.push_str(&format!(", copy time {}", millis(ms))),
        CopyTime::Provisional { ms, tries } => text.push_str(&format!(
            ", copy time about {} so far, {tries} of {RECOGNITION_MIN_TRIES} tries timed",
            millis(ms)
        )),
        CopyTime::Untimed => {}
    }
    text
}

/// A share as a place along the bar, in percent.
fn along(share: f64) -> f64 {
    (share * 100.0).clamp(0.0, 100.0)
}

/// One character's row; `timing` is whether any character has been timed,
/// so that one never timed says so. Until any is, the card says how timing
/// works once, rather than every row saying it has none. `more` is said
/// after the rest, where there is more to say.
pub fn row_view(
    letter: &CharacterDiagnostic,
    bands: RecognitionBands,
    timing: bool,
    more: Option<String>,
) -> Element {
    let label = letter_label(letter, bands, timing);
    let label = match &more {
        Some(more) => format!("{label}, {more}"),
        None => label,
    };
    let (low, high) = letter.accuracy_interval(LIKELY);
    let (low, high) = (along(low), along(high));
    rsx! {
        div {
            id: control_id("letter", &id_part(letter.letter)),
            class: "letter-row stat-row {status_class(letter.status)}",
            role: "listitem",
            aria_label: "{label}",
            span { class: "letter-key group-text", "{letter.letter}" }
            div { class: "bar-track marked",
                span {
                    class: "stat-range",
                    style: "left: {low:.1}%; width: {high - low:.1}%;",
                }
                span {
                    class: "bar-fill stat-fill",
                    style: "width: {letter.accuracy_pct.clamp(0.0, 100.0):.1}%;",
                }
                span {
                    class: "bar-mark",
                    style: "left: {along(MASTERED_MIN_ACCURACY):.1}%;",
                }
            }
            span { class: "mono muted stat-value", "{letter.accuracy_pct:.0}%" }
            span { class: "tiny",
                "{letter_note(letter)}"
                match trend(letter) {
                    Trend::Up(points) => rsx! {
                        " · "
                        b { class: "acc-trend up", "↑ {points:.0}" }
                        " lately"
                    },
                    Trend::Down(points) => rsx! {
                        " · "
                        b { class: "acc-trend down", "↓ {points:.0}" }
                        " lately"
                    },
                    Trend::Steady => rsx! { " · steady lately" },
                    Trend::Unknown => rsx! {},
                }
                match letter.recognition(bands) {
                    Recognition::Banded { ms, band, instant } => rsx! {
                        " · "
                        b { class: "rec-chip {band_class(band)}",
                            if instant {
                                "ICR {millis(ms)}"
                            } else {
                                "{millis(ms)}"
                            }
                        }
                    },
                    Recognition::Provisional { ms, tries } => rsx! { " · recognised in about {millis(ms)} so far, {tries} of {RECOGNITION_MIN_TRIES} tries timed" },
                    Recognition::Untimed if timing && letter.copy_tries == 0 => rsx! { " · not timed yet" },
                    Recognition::Untimed => rsx! {},
                }
                match letter.copy_time() {
                    CopyTime::Timed { ms } => rsx! { " · copy time {millis(ms)}" },
                    CopyTime::Provisional { ms, tries } => rsx! { " · copy time about {millis(ms)} so far, {tries} of {RECOGNITION_MIN_TRIES} tries timed" },
                    CopyTime::Untimed => rsx! {},
                }
                if let Some(more) = more {
                    " · {more}"
                }
            }
        }
    }
}

/// The characters of `letters` with `status`.
fn with_status(letters: &[CharacterDiagnostic], status: MasteryStatus) -> Vec<char> {
    letters
        .iter()
        .filter(|letter| letter.status == status)
        .map(|letter| letter.letter)
        .collect()
}

#[component]
pub fn LettersTab(settings: TrainingSettings, #[props(into)] sessions: History) -> Element {
    let bands = settings.recognition;
    let letters = sessions.figure("letters", (), character_diagnostics);
    if letters.is_empty() {
        return rsx! {
            div { class: "card", p { class: "muted", "No letter data yet." } }
        };
    }
    let groups = [
        (MasteryStatus::Weak, "Weak"),
        (MasteryStatus::Building, "Building"),
        (MasteryStatus::FewTries, "Few tries"),
    ];
    let mastered = with_status(&letters, MasteryStatus::Mastered).len();
    let line = percent(MASTERED_MIN_ACCURACY);
    // Recognised at once, of those timed enough to say, each with its band;
    // and whether any is timed enough, or at all.
    let banded: Vec<(char, RecognitionBand, bool)> = letters
        .iter()
        .filter_map(|letter| match letter.recognition(bands) {
            Recognition::Banded { band, instant, .. } => Some((letter.letter, band, instant)),
            _ => None,
        })
        .collect();
    let at_once: Vec<(char, RecognitionBand)> = banded
        .iter()
        .filter(|(_, _, instant)| *instant)
        .map(|&(letter, band, _)| (letter, band))
        .collect();
    let timed = !banded.is_empty();
    let recognising = letters.iter().any(|letter| letter.recognition_tries > 0);
    let timing = recognising || letters.iter().any(|letter| letter.copy_tries > 0);
    rsx! {
        div { class: "card stack-sm",
            CardHead {
                icon: IconName::Letters,
                title: "Letter accuracy",
                note: "How often you copy each character right, which way it is going, how fast you recognise it, and how long you pause to copy it",
                help: help::letters(bands),
            }
            div { class: "err-summary",
                for (status , label) in groups {
                    {
                        let characters = with_status(&letters, status);
                        rsx! {
                            if !characters.is_empty() {
                                div { class: "err-sum-row",
                                    span { class: "err-sum-label {status_class(status)}", "{label} · {characters.len()}" }
                                    span { class: "err-chips",
                                        for character in characters.iter() {
                                            span { class: "err-chip {status_class(status)} group-text", "{character}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "err-sum-row",
                    span { class: "err-sum-label solid", "Mastered · {mastered}" }
                }
                if timed {
                    div { class: "err-sum-row",
                        span { class: "err-sum-label solid", "Instant (ICR) · {at_once.len()}" }
                        span { class: "err-chips",
                            for (character , band) in at_once.iter() {
                                span { class: "err-chip {band_class(*band)} group-text", "{character}" }
                            }
                        }
                    }
                }
            }
            if !timing {
                p { class: "muted", style: "margin: 0; font-size: 0.85rem;",
                    "Each character you key right is timed: keyed along while its group sounds, by how soon after its sound you key it; keyed once its group has ended, by how long you pause before its key as you copy. Keys after a group is sent again are not timed."
                }
            }
            div { class: "err-legend", aria_hidden: "true",
                span { i { class: "err-swatch solid" } "mastered" }
                span { i { class: "err-swatch building" } "building" }
                span { i { class: "err-swatch to-work-on" } "weak" }
                span { i { class: "err-swatch finding-out" } "few tries" }
                span { i { class: "err-swatch range" } "where it likely is" }
                span { i { class: "err-swatch mark" } "mastered from {line}" }
            }
            if recognising {
                div { class: "err-legend", aria_hidden: "true",
                    span { "Recognised in" }
                    span { i { class: "err-swatch rec-fast" } "ICR, under {bands.fast_ms} ms" }
                    span { i { class: "err-swatch rec-icr" } "ICR, under {bands.icr_ms}" }
                    span { i { class: "err-swatch rec-slow" } "under {bands.slow_ms}" }
                    span { i { class: "err-swatch rec-too-slow" } "{bands.slow_ms} and over" }
                }
            }
            div { class: "stat-rows", role: "list",
                for letter in letters.iter() {
                    {row_view(letter, bands, timing, None)}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(correct: u32, total: u32) -> CharacterDiagnostic {
        let accuracy = f64::from(correct) / f64::from(total.max(1));
        CharacterDiagnostic {
            letter: 'P',
            accuracy_pct: accuracy * 100.0,
            total,
            correct,
            weight: f64::from(total),
            status: if total < 5 {
                MasteryStatus::FewTries
            } else if accuracy >= MASTERED_MIN_ACCURACY {
                MasteryStatus::Mastered
            } else {
                MasteryStatus::Weak
            },
            recent_pct: None,
            earlier_pct: None,
            recent_tries: 0,
            earlier_tries: 0,
            recognition_ms: None,
            recognition_tries: 0,
            copy_ms: None,
            copy_tries: 0,
        }
    }

    #[test]
    fn a_row_reads_out_what_it_shows() {
        let bands = RecognitionBands::default();
        let label = |p: &CharacterDiagnostic| letter_label(p, bands, true);
        let mut p = letter(1, 2);
        assert_eq!(p.status, MasteryStatus::FewTries);
        assert_eq!(
            label(&p),
            "P: 50% right of 2, likely 20% to 80%, few tries, not timed yet"
        );
        assert_eq!(letter_note(&p), "Few tries · 2 tries · likely 20–80%");
        p = letter(1, 1);
        assert!(
            letter_note(&p).contains(" · 1 try · "),
            "{}",
            letter_note(&p)
        );
        p = letter(27, 30);
        p.recent_pct = Some(100.0);
        p.earlier_pct = Some(60.0);
        (p.recent_tries, p.earlier_tries) = (20, 100);
        p.recognition_tries = 3;
        p.recognition_ms = Some(452.0);
        assert!(
            label(&p).ends_with(
                "mastered, up 40 points lately, recognised in about 450 ms so far, 3 of 8 tries timed"
            ),
            "{}",
            label(&p)
        );
        assert!(letter_note(&p).starts_with("Mastered · 30 tries · likely "));
        // Timed enough, each in the band its time falls in.
        p.recognition_tries = 12;
        for (ms, band, said) in [
            (
                321.0,
                RecognitionBand::Fast,
                ", recognised in 320 ms, fast, ICR",
            ),
            (520.0, RecognitionBand::Icr, ", recognised in 520 ms, ICR"),
            (640.0, RecognitionBand::Slow, ", recognised in 640 ms, slow"),
            (
                910.0,
                RecognitionBand::TooSlow,
                ", recognised in 910 ms, too slow",
            ),
        ] {
            p.recognition_ms = Some(ms);
            assert_eq!(
                p.recognition(bands),
                Recognition::Banded {
                    ms,
                    band,
                    instant: band.counts_as_icr(),
                }
            );
            assert!(label(&p).ends_with(said), "{}", label(&p));
        }
        // A weak one's time is of the tries it got right: fast, but not
        // called ICR until it is copied right more often.
        let mut weak = letter(10, 30);
        weak.recognition_tries = 12;
        weak.recognition_ms = Some(321.0);
        assert_eq!(weak.status, MasteryStatus::Weak);
        assert!(matches!(
            weak.recognition(bands),
            Recognition::Banded {
                band: RecognitionBand::Fast,
                instant: false,
                ..
            }
        ));
        assert!(
            label(&weak).ends_with(", recognised in 320 ms, but not ICR while weak"),
            "{}",
            label(&weak)
        );
        // Never timed: once another one is, it is said to be not timed yet;
        // until then the card says how timing works, and no row says more.
        // Nothing stands in for a time.
        let untimed = letter(27, 30);
        assert!(
            letter_label(&untimed, bands, false).ends_with(", mastered"),
            "{}",
            letter_label(&untimed, bands, false)
        );
        assert!(
            letter_label(&untimed, bands, true).ends_with(", mastered, not timed yet"),
            "{}",
            letter_label(&untimed, bands, true)
        );
    }

    /// A copy time is read out after the recognition time, as a plain
    /// figure, never in a band: about so far under eight tries. A letter
    /// with only a copy time is timed, not "not timed yet".
    #[test]
    fn a_row_reads_out_its_copy_time_apart() {
        let bands = RecognitionBands::default();
        let mut copied = letter(27, 30);
        copied.copy_tries = 3;
        copied.copy_ms = Some(452.0);
        let label = letter_label(&copied, bands, true);
        assert!(
            label.ends_with(", mastered, copy time about 450 ms so far, 3 of 8 tries timed"),
            "{label}"
        );
        assert!(!label.contains("not timed yet"), "{label}");
        let mut both = letter(27, 30);
        both.recognition_tries = 12;
        both.recognition_ms = Some(321.0);
        both.copy_tries = 12;
        both.copy_ms = Some(452.0);
        let label = letter_label(&both, bands, true);
        assert!(
            label.ends_with(", recognised in 320 ms, fast, ICR, copy time 450 ms"),
            "{label}"
        );
    }

    /// A trend is a move further than chance would make over the tries
    /// behind it: fifteen points over twenty recent tries is steady, forty
    /// is not. Without both windows there is nothing to say.
    #[test]
    fn a_trend_is_a_move_past_chance() {
        let mut p = letter(27, 30);
        assert_eq!(trend(&p), Trend::Unknown);
        p.recent_pct = Some(95.0);
        p.earlier_pct = Some(80.0);
        (p.recent_tries, p.earlier_tries) = (20, 100);
        assert_eq!(trend(&p), Trend::Steady);
        p.earlier_pct = Some(60.0);
        assert!(matches!(trend(&p), Trend::Up(up) if (up - 35.0).abs() < 1e-9));
        p.recent_pct = Some(60.0);
        p.earlier_pct = Some(95.0);
        assert!(matches!(trend(&p), Trend::Down(down) if (down - 35.0).abs() < 1e-9));
        // The same move over five times the tries is plain.
        p.recent_pct = Some(95.0);
        p.earlier_pct = Some(80.0);
        (p.recent_tries, p.earlier_tries) = (100, 500);
        assert!(matches!(trend(&p), Trend::Up(_)));
    }
}
