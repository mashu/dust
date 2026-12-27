use cw_core::{
    AutoLevelChange, ENOUGH_TRIES, Evidence, HeldTo, KEEPS_UP_WITHIN, LevelAxis,
    MixedAutoLevelAxis, Newcomer, Standing,
};

use super::{counted, percent};

/// A percentage as the level's messages give it: whole, or to a tenth where
/// it has one.
///
/// `value` is in percent already, 87.5 for "87.5%": not the share from 0 to
/// 1 that [`super::percent`] is handed and gives in whole percent.
pub fn percent_to_tenth(value: f64) -> String {
    let tenth = (value * 10.0).round() / 10.0;
    if tenth.fract() == 0.0 {
        format!("{tenth:.0}%")
    } else {
        format!("{tenth:.1}%")
    }
}

/// An accuracy beside the `threshold` it was held to, in whole percent, a
/// half going to the even one as every share on screen does, unless
/// rounding would carry it across the threshold: then to the tenth, cut
/// towards its own side. A session at 89.6% read "accuracy 90%, threshold
/// 90%" as it went down a level.
fn percent_beside(value: f64, threshold: f64) -> String {
    let whole = value.round_ties_even();
    match (value >= threshold, whole >= threshold) {
        (false, true) => format!("{:.1}%", (value * 10.0).floor() / 10.0),
        (true, false) => format!("{:.1}%", (value * 10.0).ceil() / 10.0),
        _ => format!("{whole:.0}%"),
    }
}

/// Whether a character and effective speed are spaced out, Farnsworth, as
/// far as whole WPM show it.
pub fn spaced_out((char_wpm, effective_wpm): (f64, f64)) -> bool {
    char_wpm - effective_wpm >= 0.5
}

/// A speed as the Speed settings put it: "30 WPM", or under Farnsworth
/// "20/15 WPM", the Character speed and then the Effective speed, as a
/// session's speed chip shows it.
pub fn wpm(speed: (f64, f64)) -> String {
    let (char_wpm, effective_wpm) = speed;
    if spaced_out(speed) {
        format!("{char_wpm:.0}/{effective_wpm:.0} WPM")
    } else {
        format!("{char_wpm:.0} WPM")
    }
}

/// What to tell the user when a session moved their level: the character
/// that joins or is set aside, and what it moved on.
pub fn change_message(change: &AutoLevelChange) -> String {
    let raised = change.raised();
    let verb = if raised { "increased" } else { "decreased" };
    let share = |accuracy: Option<f64>| percent(accuracy.unwrap_or(0.0));
    let sessions = counted(change.sessions, "session");
    let evidence = match change.evidence {
        Evidence::Session {
            accuracy_pct,
            at_wpm,
        } => {
            let at = at_wpm
                .map(|speed| format!(" at {}", wpm(speed)))
                .unwrap_or_default();
            format!(
                "accuracy {}{at}, threshold {}, {sessions} {}",
                percent_beside(accuracy_pct, change.threshold_pct),
                percent_to_tenth(change.threshold_pct),
                if raised { "above" } else { "below" },
            )
        }
        Evidence::Newest(newest) if raised => format!(
            "{} copied {}, the others {}, {sessions}",
            newest.character,
            share(newest.accuracy()),
            share(newest.others_accuracy()),
        ),
        Evidence::Newest(newest) => format!(
            "copied {} after {} tries, the others {}",
            share(newest.accuracy()),
            newest.heard,
            share(newest.others_accuracy()),
        ),
        Evidence::TheRest { accuracy_pct } => format!(
            "the characters before it copied {}, threshold {}",
            percent_beside(accuracy_pct, change.threshold_pct),
            percent_to_tenth(change.threshold_pct),
        ),
    };
    let whose = change
        .character
        .map(|character| {
            if raised {
                format!(": {character} joins")
            } else {
                format!(": {character} set aside for now")
            }
        })
        .unwrap_or_default();
    let Some(next) = change.next_mixed_axis else {
        let label = if change.axis == LevelAxis::Callsign {
            "Callsign tier"
        } else {
            "Level"
        };
        return format!("{label} {verb} to {}{whose} ({evidence})", change.to);
    };
    let (axis, level) = if change.axis == LevelAxis::Digits {
        ("digit", format!("digits {}", change.to))
    } else {
        ("letter", format!("alphabet {}", change.to))
    };
    let next = match next {
        MixedAutoLevelAxis::Letters => "letter",
        MixedAutoLevelAxis::Digits => "digit",
    };
    format!("Mixed {axis} level {verb} — {level}{whose} (next: {next}, {evidence})")
}

/// How the newest character is coming along, in one line of Home's card.
pub fn standing(newest: &Newcomer) -> String {
    let character = newest.character;
    let share = |accuracy: Option<f64>| percent(accuracy.unwrap_or(0.0));
    let (own, others) = (share(newest.accuracy()), share(newest.others_accuracy()));
    let points = KEEPS_UP_WITHIN * 100.0;
    match newest.standing() {
        Standing::New if newest.heard == 0 => format!("{character} is new: not sent yet."),
        Standing::New => format!(
            "{character} is new: {} of the {ENOUGH_TRIES} tries it takes to tell.",
            newest.tries.min(ENOUGH_TRIES)
        ),
        Standing::KeepsUp => format!("{character} keeps up: {own}, the others {others}."),
        Standing::ComingAlong => format!(
            "{character} is coming along: {own}, the others {others}. Within {points:.0} points of them, it keeps up."
        ),
        Standing::FarBehind => format!(
            "{character} is far behind after {} tries: {own}, the others {others}.",
            newest.heard
        ),
    }
}

/// What a session has to do to count towards the next character, under how
/// its speeds are set.
pub fn counts_up(held_to: HeldTo) -> String {
    let and = "the newest character keeps up with the others";
    match held_to {
        HeldTo::EveryGroup => format!("A session counts up when it passes and {and}."),
        HeldTo::SlowerHalf => format!(
            "A session counts up when the slower half of its groups passes and {and}. The faster half is there to stretch you."
        ),
        HeldTo::SlowestSpeed(slowest) => format!(
            "A session counts up when {and}. Adapt speed to me is on, so it has to pass only once the speed is down at the bottom of your range, {}.",
            wpm(slowest)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cw_core::{CharSetMode, CountersKey, SessionResult, TrainingSettings, evaluate_auto_level};

    /// What twenty groups of `sent` do to the level, each copied `received`:
    /// or, at a callsign tier, a session of `accuracy`.
    fn change(
        settings: &TrainingSettings,
        (sent, received): (&str, &str),
        accuracy: f64,
    ) -> AutoLevelChange {
        let copies = vec![(sent, received); 20];
        let result = SessionResult {
            accuracy,
            char_set_mode: settings.curriculum.char_set_mode,
            level: settings.active_level(),
            digits_level: settings.level(LevelAxis::Digits),
            alphabet_fingerprint: settings.alphabet_fingerprint(),
            ..crate::testing::stored_session("2026-09-01", &copies)
        };
        evaluate_auto_level(&result, &[], settings, &mut Default::default()).expect("a change")
    }

    /// A share reads whole unless rounding would carry it onto or across
    /// its threshold.
    #[test]
    fn a_share_beside_its_threshold_stays_on_its_own_side() {
        assert_eq!(percent_beside(95.0, 90.0), "95%");
        assert_eq!(percent_beside(89.6, 90.0), "89.6%");
        assert_eq!(percent_beside(89.99, 90.0), "89.9%");
        assert_eq!(percent_beside(90.0, 90.0), "90%");
        assert_eq!(percent_beside(87.4, 87.5), "87%");
        assert_eq!(percent_beside(87.5, 87.5), "88%");
        assert_eq!(percent_beside(90.2, 90.4), "90%");
        assert_eq!(percent_beside(90.45, 90.45), "90.5%");
        assert_eq!(percent_beside(40.0, 90.0), "40%");
        assert_eq!(percent_to_tenth(87.5), "87.5%");
    }

    /// Read whole, a share half way between two percents goes to the even
    /// one, as every share on screen does, and beside its threshold it
    /// still keeps to its own side.
    #[test]
    fn a_half_beside_a_threshold_goes_to_the_even_percent() {
        assert_eq!(percent_beside(86.5, 90.0), "86%");
        assert_eq!(percent_beside(90.5, 80.0), "90%");
        assert_eq!(percent_beside(88.5, 89.0), "88%");
        assert_eq!(percent_beside(89.5, 90.0), "89.5%");
    }

    /// At level 4 of LCWO's order: K, M, U, R and E, the newest, with S
    /// next.
    fn koch() -> TrainingSettings {
        let mut koch = TrainingSettings::default();
        koch.curriculum.char_set_mode = CharSetMode::Koch;
        koch.curriculum.level = 4;
        koch.auto_level.auto_adjust_above_threshold_count = 1;
        koch
    }

    /// A move names the character it brings in or sets aside: "Level
    /// increased to 5" left the learner to find out from the next session
    /// what was new in it.
    #[test]
    fn the_message_names_the_character_and_the_evidence() {
        let koch = koch();
        assert_eq!(
            change_message(&change(&koch, ("EKMUR", "EKMUR"), 1.0)),
            "Level increased to 5: S joins (E copied 100%, the others 100%, 1 session)"
        );
        // Eight of the newest to a group: 160 tries, and none right.
        assert_eq!(
            change_message(&change(&koch, ("EEEEEEEEKMUR", "########KMUR"), 0.5)),
            "Level decreased to 3: E set aside for now (copied 0% after 160 tries, the others 100%)"
        );
        assert_eq!(
            change_message(&change(&koch, ("EKMUR", "EKM##"), 0.6)),
            "Level decreased to 3: E set aside for now (the characters before it copied 50%, threshold 90%)"
        );

        let mut mixed = koch;
        mixed.curriculum.char_set_mode = CharSetMode::Mixed;
        let moved = change(&mixed, ("EKMUR", "EKMUR"), 1.0);
        let message = change_message(&moved);
        assert!(
            message.starts_with("Mixed letter level increased — alphabet 5: S joins (next: digit"),
            "{message}"
        );
        assert_ne!(CountersKey::of(&mixed), moved.counters_cleared[1]);
    }

    /// A callsign tier brings in no character, and moves on the session's
    /// accuracy.
    #[test]
    fn a_tiers_message_names_the_accuracy_it_moved_on() {
        let mut callsigns = koch();
        callsigns.curriculum.char_set_mode = CharSetMode::Callsign;
        callsigns.curriculum.callsign_level = 3;
        let mut short = change(&callsigns, ("K1ABC", "K1ABC"), 0.2);
        assert!(change_message(&short).starts_with("Callsign tier decreased to 2 (accuracy 20%"));
        // Short of the threshold by less than rounding hides: to the tenth.
        let at = |accuracy_pct, at_wpm| Evidence::Session {
            accuracy_pct,
            at_wpm,
        };
        (short.evidence, short.sessions) = (at(89.96, None), 2);
        assert_eq!(
            change_message(&short),
            "Callsign tier decreased to 2 (accuracy 89.9%, threshold 90%, 2 sessions below)"
        );
        short.evidence = at(89.4, None);
        assert!(change_message(&short).contains("(accuracy 89%, threshold 90%"));
        // Sent at the top of an adaptive speed range, it says so; under
        // Farnsworth, as the Character and Effective speed it was sent at,
        // not as the copy speed they make together, 17 WPM, which no
        // setting shows.
        let mut fast = change(&callsigns, ("K1ABC", "K1ABC"), 0.95);
        for (speed, said) in [((30.0, 30.0), "30 WPM"), ((20.0, 15.0), "20/15 WPM")] {
            fast.evidence = at(95.0, Some(speed));
            let message = change_message(&fast);
            assert!(
                message.contains(&format!("(accuracy 95% at {said}, threshold 90%")),
                "{message}"
            );
        }
    }

    #[test]
    fn the_newest_character_is_said_to_be_where_it_stands() {
        let newest = |heard, right, others_right| Newcomer {
            axis: LevelAxis::Letters,
            character: 'E',
            heard,
            tries: heard.min(20),
            right,
            others_tries: 20,
            others_right,
        };
        for (newest, said) in [
            (newest(0, 0, 0), "E is new: not sent yet."),
            (
                newest(4, 1, 18),
                "E is new: 4 of the 12 tries it takes to tell.",
            ),
            (newest(20, 17, 18), "E keeps up: 85%, the others 90%."),
            (
                newest(20, 12, 18),
                "E is coming along: 60%, the others 90%. Within 10 points of them, it keeps up.",
            ),
            (
                newest(164, 8, 18),
                "E is far behind after 164 tries: 40%, the others 90%.",
            ),
        ] {
            assert_eq!(standing(&newest), said);
        }
    }
}
