//! What a session missed, for a short lesson on just that.
//!
//! Characters missed come round more often in the sessions after, one at a
//! time among all the rest. A few minutes on them alone, right after the
//! session that missed them and beside what they were taken for, says at
//! once what the difference is.

use crate::lesson::sounding_like;
use crate::morse::morse_for;
use crate::session::SessionResult;
use crate::stats::{character_diagnostics, mistake_stats, session_recognition};

/// How many characters the lesson is about: more would be a session.
const PRACTISED_MAX: usize = 3;
/// How many it holds in all, with what they are told from.
const LETTERS_MAX: usize = 5;
/// How many others it holds at least, where the session sent as many.
const BESIDE_MIN: usize = 2;
/// How many it takes at least, for there to be something to tell apart.
const LETTERS_MIN: usize = 2;
/// A character is slow once it takes this many times as long to recognise
/// as the session's characters did in the middle, over at least
/// [`SLOW_TRIES`] of them.
const SLOW_TIMES: f64 = 1.5;
const SLOW_TRIES: u32 = 2;

/// What a session missed, and what to practise it beside.
#[derive(Clone, Debug, PartialEq)]
pub struct Missed {
    /// The characters copied wrong, the most often missed first, three at
    /// most.
    pub missed: Vec<char>,
    /// Those copied right but recognised slowly, slowest first, while there
    /// is room for them.
    pub slow: Vec<char>,
    /// What the missed were taken for, and then what sounds most like them:
    /// characters the session sent, so none the learner has yet to meet.
    pub beside: Vec<char>,
    /// The character and effective speed the session was sent at.
    pub speed: (f64, f64),
    /// How long its groups were in the middle, from two to
    /// [`LETTERS_MAX`]: how long the lesson's get.
    pub length: usize,
}

impl Missed {
    /// What `session` missed or was slow on: none where there was nothing,
    /// or only one character was sent, with nothing to tell it from.
    pub fn in_session(session: &SessionResult) -> Option<Self> {
        let of = std::slice::from_ref(session);
        let mut letters = character_diagnostics(of);
        letters.retain(|letter| morse_for(letter.letter).is_some());
        // Most often missed first; as often, the one heard less, of which
        // more was missed. Its place in the alphabet settles the rest.
        let wrong = |total: u32, correct: u32| total.saturating_sub(correct);
        letters.sort_by_key(|letter| {
            (
                std::cmp::Reverse(wrong(letter.total, letter.correct)),
                letter.total,
                letter.letter,
            )
        });
        let missed: Vec<char> = letters
            .iter()
            .filter(|letter| letter.correct < letter.total)
            .map(|letter| letter.letter)
            .take(PRACTISED_MAX)
            .collect();
        let mut slow: Vec<(f64, char)> = match session_recognition(session) {
            Some(usual) => letters
                .iter()
                .filter(|letter| {
                    letter.correct == letter.total && letter.recognition_tries >= SLOW_TRIES
                })
                .filter_map(|letter| Some((letter.recognition_ms?, letter.letter)))
                .filter(|(ms, _)| *ms > SLOW_TIMES * usual.median_ms)
                .collect(),
            None => Vec::new(),
        };
        slow.sort_by(|a, b| b.0.total_cmp(&a.0));
        let slow: Vec<char> = slow
            .into_iter()
            .map(|(_, ch)| ch)
            .take(PRACTISED_MAX - missed.len())
            .collect();
        let practised: Vec<char> = missed.iter().chain(&slow).copied().collect();
        let first = *practised.first()?;
        let taken_for = mistake_stats(of, usize::MAX)
            .confusions
            .into_iter()
            .filter(|confusion| missed.contains(&confusion.sent))
            .filter_map(|confusion| confusion.typed)
            .filter(|typed| letters.iter().any(|sent| sent.letter == *typed));
        let mut beside: Vec<char> = Vec::new();
        for ch in taken_for {
            if practised.len() + beside.len() < LETTERS_MAX
                && !practised.contains(&ch)
                && !beside.contains(&ch)
            {
                beside.push(ch);
            }
        }
        let others: Vec<char> = letters
            .iter()
            .map(|letter| letter.letter)
            .filter(|ch| !practised.contains(ch) && !beside.contains(ch))
            .collect();
        let room = BESIDE_MIN.saturating_sub(beside.len());
        beside.extend(sounding_like(first, &others, room));
        (practised.len() + beside.len() >= LETTERS_MIN).then_some(Self {
            missed,
            slow,
            beside,
            speed: (session.char_wpm, session.effective_wpm),
            length: usual_length(session),
        })
    }

    /// The characters the lesson is about.
    pub fn practised(&self) -> Vec<char> {
        self.missed.iter().chain(&self.slow).copied().collect()
    }
}

/// How long the groups of `session` were in the middle, as long as a lesson
/// has room for.
fn usual_length(session: &SessionResult) -> usize {
    let mut lengths: Vec<usize> = session
        .groups
        .iter()
        .map(|group| group.sent.chars().count())
        .collect();
    lengths.sort_unstable();
    let middle = lengths.get(lengths.len() / 2).copied().unwrap_or(2);
    middle.clamp(2, LETTERS_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recognition::CharTimes;
    use crate::session::SessionTiming;

    fn session(copies: &[(&str, &str)]) -> SessionResult {
        let mut result = SessionResult::empty_for_test();
        (result.char_wpm, result.effective_wpm) = (22.0, 16.0);
        for (sent, received) in copies {
            result.tally.add(sent, received);
            result.groups.push(crate::session::GroupResult {
                sent: (*sent).into(),
                received: (*received).into(),
                correct: sent == received,
            });
        }
        result
    }

    #[test]
    fn it_is_what_was_missed_most_beside_what_it_was_taken_for() {
        let missed = Missed::in_session(&session(&[
            ("SHK", "HHK"),
            ("SEK", "IEK"),
            ("UKM", "VKM"),
            ("RKM", "RKM"),
            ("VIM", "VIM"),
        ]))
        .expect("something missed");
        assert_eq!(missed.missed, ['S', 'U']);
        assert!(missed.slow.is_empty());
        // What they were taken for, V for every U first.
        assert_eq!(missed.beside, ['V', 'H', 'I']);
        assert_eq!(missed.speed, (22.0, 16.0));
        assert_eq!(missed.length, 3);
    }

    /// Missed with nothing typed for it, a character is told from what of
    /// the session sounds most like it. No more than three are practised.
    #[test]
    fn a_character_left_out_is_told_from_what_sounds_like_it() {
        let missed = Missed::in_session(&session(&[("SHMK", "#HMK"), ("OIMK", "OIMK")]))
            .expect("something missed");
        assert_eq!(missed.practised(), ['S']);
        assert_eq!(missed.beside.len(), 2);
        assert!(missed.beside.contains(&'H') && missed.beside.contains(&'I'));

        let missed = Missed::in_session(&session(&[("SHMKU", "#####")])).expect("missed");
        assert_eq!(missed.practised().len(), 3);
        assert_eq!(missed.beside.len(), 2);
    }

    /// A character typed that the session never sent is a slip, or one the
    /// learner has yet to meet, and the lesson does not spring it on them.
    #[test]
    fn a_character_never_sent_is_not_brought_in() {
        let missed = Missed::in_session(&session(&[("SHK", "XHK"), ("MKH", "MKH")]))
            .expect("something missed");
        assert_eq!(missed.practised(), ['S']);
        assert_eq!(missed.beside.len(), 2);
        assert!(!missed.beside.contains(&'X'));
        assert!(missed.beside.contains(&'H'));
    }

    #[test]
    fn a_session_copied_whole_has_nothing_to_practise() {
        assert_eq!(Missed::in_session(&session(&[("KM", "KM")])), None);
        assert_eq!(Missed::in_session(&session(&[])), None);
        // One character alone has nothing to be told from.
        assert_eq!(Missed::in_session(&session(&[("KK", "K#")])), None);
    }

    /// A character copied right every time, and recognised far slower than
    /// the rest, is practised too.
    #[test]
    fn a_character_recognised_slowly_is_practised_too() {
        // Each typed along, S a second after its sound and the rest a
        // third of one.
        let mut result = session(&[("K", "K"), ("M", "M"), ("S", "S"), ("S", "S"), ("U", "U")]);
        for group in &result.groups {
            let took = if group.sent == "S" { 1_000 } else { 330 };
            result.group_timings.push(SessionTiming {
                char_times: Some(CharTimes {
                    ends: vec![200],
                    keys: vec![Some(200 + took)],
                    corrected: Vec::new(),
                    latency_ms: 0,
                    box_open: true,
                }),
                ..SessionTiming::default()
            });
        }
        let missed = Missed::in_session(&result).expect("a slow one");
        assert_eq!(
            (missed.missed.len(), missed.slow.as_slice()),
            (0, &['S'][..])
        );
    }
}
