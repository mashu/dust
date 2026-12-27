//! How the newest character of a level is coming along, against the ones
//! already known.
//!
//! A character is ready to be followed by the next once it is copied about
//! as well as the characters it joined, in the same groups at the same
//! speeds. Whatever else makes a session hard, a fast draw, noise, a tired
//! evening, makes it hard for all of them alike and says nothing of the
//! newest, so only the gap between the two is read. Held to a fixed share
//! instead, a learner whose speeds were drawn past what they copy never
//! reached it, however well they knew the letters, and auto level took the
//! letters away one by one.
//!
//! A new character is missed at first, by everyone. It is set aside again
//! only after a fair try ([`FAIR_TRY`]), and only while it is still far
//! behind ([`FAR_BEHIND`]).
//!
//! The figures were set with simulated learners (`learner_sim` holds
//! the ones the tests keep, and `docs/adaptive-speed.md` what was found).
//! With fewer tries characters were followed by luck, and with a fair try
//! half as long some were set aside that the learner would have learned.

use crate::session::SessionResult;
use crate::settings::{CharSetMode, LevelAxis, MixedAutoLevelAxis, TrainingSettings, unlocked};

/// How many of its latest tries the newest character is judged by.
pub const ENOUGH_TRIES: u32 = 12;
/// How far short of the others, as a share, still counts as keeping up.
pub const KEEPS_UP_WITHIN: f64 = 0.10;
/// How many tries a character gets before it can be set aside.
pub const FAIR_TRY: u32 = 160;
/// How far short of the others a character is after a fair try to be set
/// aside.
pub const FAR_BEHIND: f64 = 0.25;

/// How the newest character stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Heard too little to say.
    New,
    /// Copied about as well as the others: ready for the next.
    KeepsUp,
    /// Behind the others, and coming along.
    ComingAlong,
    /// Far behind the others after a fair try.
    FarBehind,
}

/// The newest character of one axis, and how it was copied beside the
/// others of that axis since its level brought it in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Newcomer {
    pub axis: LevelAxis,
    pub character: char,
    /// Every try at it since its level brought it in.
    pub heard: u32,
    /// Its latest tries, at least [`ENOUGH_TRIES`] of them once it has had
    /// as many, and how many of them were right.
    pub tries: u32,
    pub right: u32,
    /// The others of its axis over the sessions those tries are from.
    pub others_tries: u32,
    pub others_right: u32,
}

fn share(right: u32, tries: u32) -> Option<f64> {
    (tries > 0).then(|| f64::from(right) / f64::from(tries))
}

impl Newcomer {
    /// The newest character `axis` has unlocked under `settings`, as
    /// `newest_first` tells of it: the sessions of the same character set
    /// and order back to the one before the level last moved. A level gone
    /// back to starts its character afresh. None where the axis brings in
    /// no characters, as a callsign tier does not.
    pub fn of<'a>(
        axis: LevelAxis,
        newest_first: impl IntoIterator<Item = &'a SessionResult>,
        settings: &TrainingSettings,
    ) -> Option<Self> {
        if !matches!(axis, LevelAxis::Letters | LevelAxis::Digits) {
            return None;
        }
        let known = unlocked(settings, axis);
        let character = *known.last()?;
        let mut newcomer = Self {
            axis,
            character,
            heard: 0,
            tries: 0,
            right: 0,
            others_tries: 0,
            others_right: 0,
        };
        let mode = settings.curriculum.char_set_mode;
        let alphabet = settings.alphabet_fingerprint();
        let level = settings.level(axis);
        for session in newest_first
            .into_iter()
            .filter(|each| each.char_set_mode == mode && each.alphabet_fingerprint == alphabet)
        {
            let at = match axis {
                LevelAxis::Digits => session.digits_level,
                _ => session.level,
            };
            if at != level {
                break;
            }
            let compared = newcomer.tries < ENOUGH_TRIES;
            for (letter, copied) in session.letter_accuracy().iter() {
                if *letter == character {
                    newcomer.heard = newcomer.heard.saturating_add(copied.total);
                    if compared {
                        newcomer.tries = newcomer.tries.saturating_add(copied.total);
                        newcomer.right = newcomer.right.saturating_add(copied.correct);
                    }
                } else if compared && known.contains(letter) {
                    newcomer.others_tries = newcomer.others_tries.saturating_add(copied.total);
                    newcomer.others_right = newcomer.others_right.saturating_add(copied.correct);
                }
            }
        }
        Some(newcomer)
    }

    /// The share of its latest tries it was copied right, from 0 to 1.
    pub fn accuracy(&self) -> Option<f64> {
        share(self.right, self.tries)
    }

    /// The same of the others, in the same sessions.
    pub fn others_accuracy(&self) -> Option<f64> {
        share(self.others_right, self.others_tries)
    }

    pub fn standing(&self) -> Standing {
        let (Some(own), Some(others)) = (self.accuracy(), self.others_accuracy()) else {
            return Standing::New;
        };
        // Whole counts make the shares, so a hair is allowed for the
        // rounding of the two: 80% beside 90% keeps up.
        const HAIR: f64 = 1e-9;
        if self.tries < ENOUGH_TRIES {
            Standing::New
        } else if own >= others - KEEPS_UP_WITHIN - HAIR {
            Standing::KeepsUp
        } else if self.heard >= FAIR_TRY && own < others - FAR_BEHIND - HAIR {
            Standing::FarBehind
        } else {
            Standing::ComingAlong
        }
    }
}

/// The character a level has just brought in and no session has sent yet,
/// with those it joined, as `sessions`, oldest first, tell of it: what a
/// learner is to hear by itself before it comes in a group.
///
/// Only where the last session of this character set and order was a level
/// below, so a learner who sets the trainer to where they already are is
/// not introduced to what they know.
pub fn to_meet(
    settings: &TrainingSettings,
    sessions: &[SessionResult],
) -> Option<(char, Vec<char>)> {
    let mode = settings.curriculum.char_set_mode;
    let alphabet = settings.alphabet_fingerprint();
    let last = sessions
        .iter()
        .rev()
        .find(|each| each.char_set_mode == mode && each.alphabet_fingerprint == alphabet)?;
    let axes = if mode == CharSetMode::Mixed {
        [MixedAutoLevelAxis::Letters, MixedAutoLevelAxis::Digits]
            .into_iter()
            .filter(|axis| settings.mixed_axis_practised(*axis))
            .map(LevelAxis::from)
            .collect()
    } else {
        vec![mode.axis()]
    };
    axes.into_iter().find_map(|axis| {
        let was = match axis {
            LevelAxis::Letters => last.level,
            LevelAxis::Digits => last.digits_level,
            LevelAxis::Callsign | LevelAxis::Words => return None,
        };
        if settings.level(axis) != was.saturating_add(1) {
            return None;
        }
        let mut known = unlocked(settings, axis);
        let character = known.pop()?;
        Some((character, known))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn koch(level: u32) -> TrainingSettings {
        let mut settings = TrainingSettings::default();
        settings.curriculum.char_set_mode = CharSetMode::Koch;
        settings.curriculum.level = level;
        settings
    }

    /// A session at `settings` of `copies`, sent and received.
    fn session(settings: &TrainingSettings, copies: &[(&str, &str)]) -> SessionResult {
        let mut result = SessionResult::empty_for_test();
        result.char_set_mode = settings.curriculum.char_set_mode;
        result.level = settings.active_level();
        result.digits_level = settings.level(LevelAxis::Digits);
        result.alphabet_fingerprint = settings.alphabet_fingerprint();
        for (sent, received) in copies {
            result.tally.add(sent, received);
        }
        result
    }

    fn newest(sessions: &[SessionResult], settings: &TrainingSettings) -> Newcomer {
        Newcomer::of(LevelAxis::Letters, sessions.iter().rev(), settings).expect("a character")
    }

    /// At level 2 of LCWO's order, K, M and U: U against K and M.
    #[test]
    fn the_newest_is_held_against_the_others_of_the_same_sessions() {
        let settings = koch(2);
        let half = session(&settings, &[("UUKM", "U#KM"), ("UUKM", "U#K#")]);
        let one = newest(std::slice::from_ref(&half), &settings);
        assert_eq!((one.character, one.tries, one.right), ('U', 4, 2));
        assert_eq!((one.others_tries, one.others_right), (4, 3));
        assert_eq!(one.standing(), Standing::New, "four tries say little");

        let clean = session(&settings, &[("UUUUUUKM", "UUUUUUKM"); 2]);
        let sessions = [half, clean];
        let two = newest(&sessions, &settings);
        // The latest twelve tries are the last session's alone; every try is
        // counted towards the fair one.
        assert_eq!((two.tries, two.right, two.heard), (12, 12, 16));
        assert_eq!(two.standing(), Standing::KeepsUp);
    }

    /// The gap is what counts, not the share: a letter copied 60% beside
    /// others at 70% keeps up, and one at 80% beside a clean rest does not.
    #[test]
    fn a_hard_session_is_as_hard_for_the_others() {
        let standing = |right, others_right, heard| {
            Newcomer {
                axis: LevelAxis::Letters,
                character: 'U',
                heard,
                tries: 20,
                right,
                others_tries: 20,
                others_right,
            }
            .standing()
        };
        assert_eq!(standing(12, 14, 20), Standing::KeepsUp);
        assert_eq!(standing(16, 18, 20), Standing::KeepsUp, "ten points short");
        assert_eq!(standing(16, 20, 20), Standing::ComingAlong);
        assert_eq!(standing(4, 18, FAIR_TRY - 1), Standing::ComingAlong);
        assert_eq!(standing(4, 18, FAIR_TRY), Standing::FarBehind);
        assert_eq!(standing(13, 18, 500), Standing::ComingAlong, "25 short");
    }

    /// The count of a character begins where its level did: sessions at
    /// another level end it, those of another order or character set are
    /// passed over.
    #[test]
    fn a_level_gone_back_to_starts_its_character_afresh() {
        let settings = koch(2);
        let missed = session(&settings, &[("UUUUUUUUUUKM", "##########KM")]);
        let below = session(&koch(1), &[("KMKM", "KMKM")]);
        let now = session(&settings, &[("UUKM", "UUKM")]);
        let back = newest(&[missed.clone(), below, now.clone()], &settings);
        assert_eq!((back.heard, back.right), (2, 2));

        let mut digits = settings.clone();
        digits.curriculum.char_set_mode = CharSetMode::Digits;
        let other = session(&digits, &[("0101", "0101")]);
        let through = newest(&[missed, other, now], &settings);
        assert_eq!((through.heard, through.right), (12, 2));
    }

    #[test]
    fn each_axis_of_mixed_has_a_newest_of_its_own() {
        let mut mixed = koch(2);
        mixed.curriculum.char_set_mode = CharSetMode::Mixed;
        mixed.curriculum.digits_level = 1;
        let sessions = [session(&mixed, &[("UK10", "UK#0"), ("M1", "M1")])];
        let of = |axis| Newcomer::of(axis, sessions.iter().rev(), &mixed).expect("a character");
        let letter = of(LevelAxis::Letters);
        assert_eq!((letter.character, letter.others_tries), ('U', 2));
        let digit = of(LevelAxis::Digits);
        assert_eq!((digit.character, digit.tries, digit.right), ('1', 2, 1));
        assert_eq!(digit.others_tries, 1, "the 0 alone");
        assert_eq!(
            Newcomer::of(LevelAxis::Callsign, sessions.iter(), &mixed),
            None
        );
    }

    /// A character is to be met once a level has brought it in, until a
    /// session has had it in play: not where the level was set by hand to
    /// where the learner is, gone back to, or left where it was.
    #[test]
    fn a_character_a_level_just_brought_in_is_to_be_met() {
        let at = |level| session(&koch(level), &[("KM", "KM")]);
        let known = vec!['K', 'M', 'U', 'R', 'E'];
        assert_eq!(to_meet(&koch(5), &[at(3), at(4)]), Some(('S', known)));
        assert_eq!(to_meet(&koch(5), &[at(4), at(5)]), None, "practised");
        assert_eq!(to_meet(&koch(5), &[]), None, "set to where they start");
        assert_eq!(to_meet(&koch(5), &[at(2)]), None, "set by hand");
        assert_eq!(to_meet(&koch(4), &[at(5)]), None, "gone back to");

        let mut mixed = koch(5);
        mixed.curriculum.char_set_mode = CharSetMode::Mixed;
        mixed.curriculum.digits_level = 2;
        let mut before = mixed.clone();
        before.curriculum.digits_level = 1;
        let last = session(&before, &[("KM", "KM")]);
        assert_eq!(to_meet(&mixed, &[last]), Some(('2', vec!['0', '1'])));

        let mut callsigns = koch(5);
        callsigns.curriculum.char_set_mode = CharSetMode::Callsign;
        callsigns.curriculum.callsign_level = 3;
        let mut last = session(&callsigns, &[("K1A", "K1A")]);
        last.level = 2;
        assert_eq!(to_meet(&callsigns, &[last]), None, "a tier brings in none");
    }
}
