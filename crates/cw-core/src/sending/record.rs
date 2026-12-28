//! How sending has gone: what each character came out as the first time it
//! was asked for, how the change to it from the one before went, and how the
//! groups went, which says how long the next ones are. Kept apart from the
//! history of copying, which it says nothing of.

use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::stats::{CharacterDiagnostic, classify_mastery, most_work_first};

/// What a character came out as where it was left out of its group. The
/// mark a character skipped has in an answer ([`crate::SKIPPED`]).
pub const LEFT_OUT: char = crate::SKIPPED;

/// What a character came out as where what was keyed spells nothing. No
/// key sends it.
pub const UNREADABLE: char = '*';

/// How many of a character's latest tries are kept: what its share sent
/// right is read from, and what it comes out as.
const LETTER_TRIES: usize = 40;

/// How many tries back one counts half as much as the latest: what a hand
/// has learned since shows within a few minutes.
const HALF_LIFE: f64 = 10.0;

/// How many of the latest groups are kept, and read from.
const GROUP_TRIES: usize = 20;

/// How many times running a character sent wrong has to be sent right
/// before it is asked for no more often than the rest.
pub(super) const RIGHT_AGAIN: u8 = 3;

/// How many of a change's latest tries are kept: from one character to the
/// next is one of many hundreds, met seldom.
const PAIR_TRIES: usize = 3;

/// How many pauses it takes to know what this hand's usual one is.
const USUAL_FROM: usize = 12;

/// A change is owed while it goes worse than this ([`SendingRecord::slip`]):
/// one gone wrong until it has gone right twice running.
const OWED_FROM: f64 = 0.25;

/// How long the longest groups are to begin with, and at the least: one and
/// two characters, by turns.
pub const REACH_MIN: usize = 2;

/// How long the longest groups get: past the five of the telegraphy
/// championships' and most callsigns.
pub const REACH_MAX: usize = 8;

/// How many groups running have to be right the first time for them to get
/// longer. One wrong makes them shorter, so about four in five come out
/// right wherever it settles.
const RIGHT_TO_GROW: u8 = 3;

/// One character asked for, and what it came out as, the first time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LetterTry {
    pub asked: char,
    /// The same, another, [`LEFT_OUT`] or [`UNREADABLE`].
    pub keyed: char,
}

/// A group asked for, and how the first try at it went.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GroupTry {
    /// Right to the end, without beginning again.
    pub right: bool,
    /// The speed it went at, its pauses among it, where it was right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wpm: Option<f64>,
}

/// The change from one character of a group to the next, the first time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairTry {
    pub from: char,
    pub to: char,
    /// The pause between them in dits, three of them being what Morse has;
    /// none where the second went wrong.
    pub pause: Option<f64>,
}

/// What the practice has judged and not handed over to be kept yet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SendingTries {
    pub letters: Vec<LetterTry>,
    pub pairs: Vec<PairTry>,
    pub groups: Vec<GroupTry>,
}

impl SendingTries {
    pub fn is_empty(&self) -> bool {
        self.letters.is_empty() && self.pairs.is_empty() && self.groups.is_empty()
    }
}

/// One character's tries.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct LetterRecord {
    /// Every try there was, and those sent right.
    tries: u32,
    right: u32,
    /// What the latest came out as, the newest last: a K sent as K, C and K
    /// is "KCK".
    lately: String,
}

/// How the latest groups went.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupsSent {
    pub tries: usize,
    pub right: usize,
    /// How fast those sent right went, on average.
    pub wpm: Option<f64>,
}

/// How sending has gone, as it is kept.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SendingRecord {
    letters: BTreeMap<char, LetterRecord>,
    /// How the latest changes from one character to the next went, the
    /// newest last: the pause in tenths of a dit, and 0 for one gone wrong.
    /// "KM" is from K to M.
    pairs: BTreeMap<String, Vec<u16>>,
    groups: VecDeque<GroupTry>,
    /// How long the longest groups are now ([`Self::reach`]), and how many
    /// have been right since it last changed.
    reach: usize,
    running: u8,
    /// What a later build added, kept for it.
    #[serde(flatten)]
    later: BTreeMap<String, serde_json::Value>,
}

impl SendingRecord {
    /// The record `raw` holds, as [`Self::written`] wrote it; an empty one
    /// where it does not read.
    pub fn read(raw: &str) -> Self {
        let mut record: Self = serde_json::from_str(raw).unwrap_or_default();
        for letter in record.letters.values_mut() {
            cut(&mut letter.lately);
            let kept = letter.lately.chars().count() as u32;
            letter.tries = letter.tries.max(kept);
            letter.right = letter.right.min(letter.tries);
        }
        record.letters.retain(|_, letter| !letter.lately.is_empty());
        for pauses in record.pairs.values_mut() {
            latest(pauses);
        }
        (record.pairs).retain(|pair, pauses| pair.chars().count() == 2 && !pauses.is_empty());
        let excess = record.groups.len().saturating_sub(GROUP_TRIES);
        record.groups.drain(..excess);
        for group in &mut record.groups {
            group.wpm = group.wpm.filter(|wpm| wpm.is_finite() && *wpm > 0.0);
        }
        record
    }

    /// The record as it is kept.
    pub fn written(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Whether nothing has been sent yet.
    pub fn is_empty(&self) -> bool {
        self.letters.is_empty()
    }

    pub fn add(&mut self, tries: &SendingTries) {
        for LetterTry { asked, keyed } in &tries.letters {
            let letter = self.letters.entry(*asked).or_default();
            letter.tries = letter.tries.saturating_add(1);
            letter.right = letter.right.saturating_add(u32::from(asked == keyed));
            letter.lately.push(*keyed);
            cut(&mut letter.lately);
        }
        for PairTry { from, to, pause } in &tries.pairs {
            let pauses = self.pairs.entry(pair(*from, *to)).or_default();
            pauses.push(pause.map_or(0, |dits| (dits * 10.0).round().clamp(1.0, 9_999.0) as u16));
            latest(pauses);
        }
        for group in &tries.groups {
            self.groups.push_back(*group);
            if self.groups.len() > GROUP_TRIES {
                self.groups.pop_front();
            }
            let reach = self.reach();
            self.running = if group.right {
                self.running.saturating_add(1)
            } else {
                0
            };
            self.reach = if !group.right {
                (reach - 1).max(REACH_MIN)
            } else if self.running >= RIGHT_TO_GROW {
                self.running = 0;
                (reach + 1).min(REACH_MAX)
            } else {
                reach
            };
        }
    }

    /// How long the longest groups are to be now: longer as they come out
    /// right, and shorter as they do not.
    pub fn reach(&self) -> usize {
        self.reach.clamp(REACH_MIN, REACH_MAX)
    }

    /// The changes from one character to the next that went badly lately,
    /// each with how badly, from 0 to 1: gone wrong, or with twice the pause
    /// this hand usually makes or longer, is as bad as it gets, and one that
    /// has gone right since is let go of.
    pub(super) fn slips(&self) -> Vec<((char, char), f64)> {
        let usual = self.usual_pause();
        let bad = |pause: u16| match (pause, usual) {
            (0, _) => 1.0,
            (_, None) => 0.0,
            (pause, Some(usual)) => (f64::from(pause) / usual - 1.0).clamp(0.0, 1.0),
        };
        (self.pairs.iter())
            .filter_map(|(pair, pauses)| {
                let mut each = pair.chars();
                let pair = (each.next()?, each.next()?);
                // As if it had gone right once besides.
                let tries = pauses.len() as f64 + 1.0;
                let slip = pauses.iter().map(|pause| bad(*pause)).sum::<f64>() / tries;
                (slip > OWED_FROM).then_some((pair, slip))
            })
            .collect()
    }

    /// The pause this hand usually makes between two characters, in tenths
    /// of a dit, once it has made enough of them to say.
    fn usual_pause(&self) -> Option<f64> {
        let mut pauses: Vec<u16> = (self.pairs.values().flatten().copied())
            .filter(|pause| *pause > 0)
            .collect();
        pauses.sort_unstable();
        (pauses.len() >= USUAL_FROM).then(|| f64::from(pauses[pauses.len() / 2]))
    }

    /// How many times running `ch` is still to be sent right to be done
    /// with, after it last came out wrong; none where it never did, of the
    /// tries kept, or is done with.
    pub(super) fn owed(&self, ch: char) -> u8 {
        let Some(letter) = self.letters.get(&ch) else {
            return 0;
        };
        let since = letter.lately.chars().rev().position(|keyed| keyed != ch);
        since.map_or(0, |right| {
            RIGHT_AGAIN.saturating_sub(right.min(usize::from(u8::MAX)) as u8)
        })
    }

    /// Each character sent, the ones that need the most work first, as the
    /// Letter accuracy card has them of copying. The latest tries count
    /// most, each half as much as one ten tries later.
    pub fn letters(&self) -> Vec<CharacterDiagnostic> {
        let mut letters: Vec<CharacterDiagnostic> = self
            .letters
            .iter()
            .map(|(ch, letter)| {
                let (right, weight) = faded(*ch, &letter.lately);
                let share = right / weight;
                CharacterDiagnostic {
                    letter: *ch,
                    accuracy_pct: share * 100.0,
                    total: letter.tries,
                    correct: letter.right,
                    weight,
                    status: classify_mastery(share, letter.tries),
                    recent_pct: None,
                    earlier_pct: None,
                    recent_tries: 0,
                    earlier_tries: 0,
                    recognition_ms: None,
                    recognition_tries: 0,
                    copy_ms: None,
                    copy_tries: 0,
                }
            })
            .collect();
        most_work_first(&mut letters);
        letters
    }

    /// The share of what was sent lately that came out right, whatever it
    /// was, in percent.
    pub fn right_pct(&self) -> Option<f64> {
        let (right, weight) = self
            .letters
            .iter()
            .map(|(ch, letter)| faded(*ch, &letter.lately))
            .fold((0.0, 0.0), |sum, each| (sum.0 + each.0, sum.1 + each.1));
        (weight > 0.0).then(|| 100.0 * right / weight)
    }

    /// What `ch` came out as most often of the tries kept, where it went
    /// wrong, and how many times: of two as often, the later.
    pub fn came_out(&self, ch: char) -> Option<(char, usize)> {
        let lately = &self.letters.get(&ch)?.lately;
        lately
            .chars()
            .enumerate()
            .filter(|(_, keyed)| *keyed != ch)
            .map(|(at, keyed)| {
                (
                    lately.chars().filter(|each| *each == keyed).count(),
                    at,
                    keyed,
                )
            })
            .max()
            .map(|(times, _, keyed)| (keyed, times))
    }

    /// How the latest groups went; none before the first.
    pub fn groups(&self) -> Option<GroupsSent> {
        let speeds: Vec<f64> = self.groups.iter().filter_map(|group| group.wpm).collect();
        (!self.groups.is_empty()).then(|| GroupsSent {
            tries: self.groups.len(),
            right: self.groups.iter().filter(|group| group.right).count(),
            wpm: (!speeds.is_empty()).then(|| speeds.iter().sum::<f64>() / speeds.len() as f64),
        })
    }
}

/// What the change from `from` to `to` is kept under.
fn pair(from: char, to: char) -> String {
    [from, to].iter().collect()
}

/// `pauses`, no more of them than are kept.
fn latest(pauses: &mut Vec<u16>) {
    pauses.drain(..pauses.len().saturating_sub(PAIR_TRIES));
}

/// `lately`, no longer than it is kept.
fn cut(lately: &mut String) {
    let excess = lately.chars().count().saturating_sub(LETTER_TRIES);
    if let Some((from, _)) = lately.char_indices().nth(excess) {
        lately.drain(..from);
    }
}

/// How much of `lately` came out as `ch`, and how much there is of it, each
/// try counting for less the longer ago it was.
fn faded(ch: char, lately: &str) -> (f64, f64) {
    lately
        .chars()
        .rev()
        .enumerate()
        .fold((0.0, 0.0), |(right, all), (ago, keyed)| {
            let weight = 0.5_f64.powf(ago as f64 / HALF_LIFE);
            let right = if keyed == ch { right + weight } else { right };
            (right, all + weight)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::MasteryStatus;

    fn tries(asked: char, keyed: &str) -> SendingTries {
        SendingTries {
            letters: keyed
                .chars()
                .map(|keyed| LetterTry { asked, keyed })
                .collect(),
            ..SendingTries::default()
        }
    }

    /// The change from K to M, with each of these pauses in turn, or gone
    /// wrong.
    fn changes(pauses: &[Option<f64>]) -> SendingTries {
        SendingTries {
            pairs: (pauses.iter())
                .map(|pause| PairTry {
                    from: 'K',
                    to: 'M',
                    pause: *pause,
                })
                .collect(),
            ..SendingTries::default()
        }
    }

    fn record(letters: &[(char, &str)]) -> SendingRecord {
        let mut record = SendingRecord::default();
        for (asked, keyed) in letters {
            record.add(&tries(*asked, keyed));
        }
        record
    }

    #[test]
    fn the_letters_that_need_the_most_work_come_first() {
        let record = record(&[
            ('K', "KKKKKKKK"),
            ('C', "CKKCKKCK"),
            ('S', "SSSISSSS"),
            ('E', "E"),
        ]);
        let letters: Vec<(char, MasteryStatus)> = (record.letters().iter())
            .map(|letter| (letter.letter, letter.status))
            .collect();
        assert_eq!(
            letters,
            [
                ('C', MasteryStatus::Weak),
                ('S', MasteryStatus::Building),
                ('E', MasteryStatus::FewTries),
                ('K', MasteryStatus::Mastered),
            ]
        );
    }

    /// The latest count most, so a letter put right shows as such soon.
    #[test]
    fn a_letter_put_right_is_not_held_to_what_it_was() {
        let share = |keyed: &str| record(&[('C', keyed)]).letters()[0].accuracy_pct;
        let [then, now] = ["CCCCCCCCCCKKKKKKKKKK", "KKKKKKKKKKCCCCCCCCCC"].map(share);
        assert!((then - 33.3).abs() < 0.1, "{then}");
        assert!((now - 66.7).abs() < 0.1, "{now}");
        let long: String = "K".repeat(40) + &"C".repeat(40);
        let letters = record(&[('C', &long)]).letters();
        assert_eq!((letters[0].accuracy_pct, letters[0].total), (100.0, 80));
        assert_eq!(letters[0].correct, 40);
    }

    #[test]
    fn what_a_letter_mostly_comes_out_as_is_known() {
        let record = record(&[('C', "CKCK*R"), ('S', "SI_"), ('E', "EE")]);
        assert_eq!(record.came_out('C'), Some(('K', 2)));
        assert_eq!(record.came_out('S'), Some((LEFT_OUT, 1)), "the later");
        assert_eq!(record.came_out('E'), None);
        assert_eq!(record.came_out('Q'), None);
        let right = record.right_pct().expect("a share");
        assert!((40.0..50.0).contains(&right), "{right}");
        assert_eq!(SendingRecord::default().right_pct(), None);
    }

    #[test]
    fn a_letter_is_owed_until_it_is_right_three_times_running() {
        let owed = |keyed: &str| record(&[('K', keyed)]).owed('K');
        let each = ["KKK", "C", "CK", "KKKCKK", "CKKK", "*KCKKKK", "_"].map(owed);
        assert_eq!(each, [0, 3, 2, 1, 0, 0, 3]);
        assert_eq!(SendingRecord::default().owed('K'), 0);
    }

    #[test]
    fn the_latest_groups_say_how_they_went() {
        let mut record = SendingRecord::default();
        assert_eq!(record.groups(), None);
        let mut add = |right, wpm| {
            record.add(&SendingTries {
                groups: vec![GroupTry { right, wpm }],
                ..SendingTries::default()
            });
            record.groups().expect("groups")
        };
        let (tries, right) = (1, 0);
        let wpm = None;
        assert_eq!(add(false, None), GroupsSent { tries, right, wpm });
        add(true, Some(16.0));
        let groups = add(true, Some(18.0));
        assert_eq!((groups.tries, groups.right), (3, 2));
        assert_eq!(groups.wpm, Some(17.0));
        for _ in 0..30 {
            add(true, Some(20.0));
        }
        let groups = record.groups().expect("groups");
        assert_eq!(
            (groups.tries, groups.right, groups.wpm),
            (20, 20, Some(20.0))
        );
    }

    /// A change gone wrong is owed until it has gone right twice running.
    #[test]
    fn a_change_gone_wrong_is_owed_until_it_goes_right() {
        let slip = |pauses: &[Option<f64>]| {
            let mut record = SendingRecord::default();
            record.add(&changes(pauses));
            let slips = record.slips();
            assert!(slips.iter().all(|(pair, _)| *pair == ('K', 'M')));
            slips.first().map(|(_, slip)| *slip)
        };
        let (wrong, right) = (None, Some(3.0));
        assert_eq!(slip(&[]), None);
        assert_eq!(slip(&[right]), None);
        assert_eq!(slip(&[wrong]), Some(0.5));
        assert_eq!(slip(&[wrong, wrong, wrong]), Some(0.75));
        assert_eq!(slip(&[wrong, wrong, right]), Some(0.5));
        assert_eq!(slip(&[wrong, wrong, right, right]), None);
        // Longer than the rest says nothing before there is a rest.
        assert_eq!(slip(&[Some(30.0)]), None);
    }

    /// One with a longer pause than this hand usually makes is owed too, and
    /// one as long as usual is not, however slow the hand.
    #[test]
    fn a_change_paused_before_is_owed_by_what_is_usual() {
        for usual in [3.2, 9.0] {
            let slipped = |pause: f64| {
                let mut record = SendingRecord::default();
                for to in "ABCDEFGHIJLNOPQ".chars() {
                    let pause = Some(usual);
                    let pairs = vec![PairTry {
                        from: 'K',
                        to,
                        pause,
                    }];
                    record.add(&SendingTries {
                        pairs,
                        ..SendingTries::default()
                    });
                }
                record.add(&changes(&[Some(pause)]));
                record.slips().len()
            };
            assert_eq!(slipped(usual), 0);
            assert_eq!(slipped(1.3 * usual), 0, "a little longer");
            assert_eq!(slipped(1.8 * usual), 1);
            assert_eq!(slipped(1_000_000.0), 1);
        }
    }

    /// What is kept reads back; what a later build added stays; and what
    /// was meddled with is made sense of, or let go.
    #[test]
    fn a_record_reads_back_as_it_was_written() {
        let mut kept = record(&[('K', "KC*_K"), ('?', "?"), ('"', "\"")]);
        kept.add(&changes(&[Some(3.2), None, Some(4.0), Some(0.0)]));
        assert!(kept.written().contains(r#""pairs":{"KM":[0,40,1]}"#));
        kept.add(&SendingTries {
            groups: vec![
                GroupTry {
                    right: true,
                    wpm: Some(17.5),
                },
                GroupTry::default(),
            ],
            ..SendingTries::default()
        });
        assert_eq!(SendingRecord::read(&kept.written()), kept);
        assert_eq!(SendingRecord::read(""), SendingRecord::default());
        assert_eq!(SendingRecord::read("no record"), SendingRecord::default());
        let raw = r#"{"letters":{"K":{"tries":1,"right":9,"lately":"KKC"},"M":{}},
            "pairs":{"K":[0],"KM":[],"KU":[0,0,0,0,30]},"reach":99,"running":255,
            "groups":[{"right":true,"wpm":-1.0}],"streak":7}"#;
        let mut read = SendingRecord::read(raw);
        assert_eq!(read.slips(), [(('K', 'U'), 0.5)]);
        assert_eq!(read.reach(), REACH_MAX);
        // One kept by a build whose groups were all as long.
        let before = SendingRecord::read(r#"{"groups":[{"right":true}]}"#);
        assert_eq!(before.reach(), REACH_MIN);
        let letters = read.letters();
        assert_eq!(letters.len(), 1);
        assert_eq!((letters[0].total, letters[0].correct), (3, 3));
        assert_eq!(read.groups().expect("a group").wpm, None);
        read.add(&SendingTries {
            groups: vec![GroupTry {
                right: true,
                wpm: None,
            }],
            ..SendingTries::default()
        });
        assert_eq!(read.reach(), REACH_MAX);
        assert!(
            read.written().contains("\"streak\":7"),
            "{}",
            read.written()
        );
    }
}
