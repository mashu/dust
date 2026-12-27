//! Practice at sending: a character asked for at a time, or a group of
//! them, and read back as it was keyed.
//!
//! What was sent wrong is asked for more often until it goes right. How
//! each went the first time it was asked for is kept ([`SendingRecord`]),
//! apart from what copying is measured by: this is for the hand.

use std::collections::VecDeque;

use crate::alignment::align_holding;
use crate::keyer::LetterSent;
use crate::lesson::{shuffle, steady};
use crate::morse::{LCWO_SEQUENCE, morse_for};
use crate::rng::{Rng, weighted_random_pick};
use crate::settings::TrainingSettings;

mod record;

pub use record::{
    GroupTry, GroupsSent, LEFT_OUT, LetterTry, SendingRecord, SendingTries, UNREADABLE,
};

/// At most this share of what is asked for goes to the characters sent
/// wrong, however many there are: the rest are kept up meanwhile.
const WRONG_SHARE_MAX: f64 = 0.75;

/// A group is at least this long: one character is no group.
const GROUP_MIN: usize = 2;

/// How long after a mistake a group left unfinished is taken for given up.
const GIVEN_UP_MS: u32 = 2_000;

/// The least a group keyed to its end is waited on for more of it.
const GROUP_END_MIN_MS: f64 = 200.0;

/// What is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asking {
    /// A character at a time, of the whole pool.
    Mixed,
    /// A group at a time, to send without a break.
    Groups,
    /// This one character, over and over.
    One(char),
}

/// How a try at what is asked for went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Went {
    Right,
    Wrong,
}

/// A character asked for beside the one keyed in its place, for a screen to
/// show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compared {
    /// None for one keyed beyond what was asked for.
    pub asked: Option<char>,
    /// None where nothing is yet; [`LEFT_OUT`] once it is known to be
    /// missing, and [`UNREADABLE`] for elements that spell nothing.
    pub keyed: Option<char>,
    /// How it went, once the try is over; none for what it did not get to.
    pub went: Option<Went>,
}

/// Practice at sending, on what it asks for now.
#[derive(Clone, Debug, PartialEq)]
pub struct Sending {
    pool: Vec<char>,
    /// How long a group is, from and to.
    sizes: (usize, usize),
    asking: Asking,
    asked: Vec<char>,
    /// What was keyed for it, this try.
    keyed: Vec<LetterSent>,
    /// How this try went, once it is over.
    went: Option<Went>,
    /// What each came out as the first time it was got to.
    first: Vec<Option<char>>,
    /// Whether a try at it has gone wrong.
    again: bool,
    /// The speed the last group went at, its pauses among it.
    group_wpm: Option<f64>,
    record: SendingRecord,
    /// What of the record is still to be kept.
    fresh: SendingTries,
    /// What is still to come of the round, the next one first.
    round: VecDeque<char>,
}

impl Sending {
    /// Practice on `pool`, in an order `rng` shuffles; on every character
    /// Dust sends where the pool has none that is sent. Groups are from the
    /// first to the second of `sizes` long, and `record` says what has gone
    /// wrong before.
    pub fn new(
        pool: &[char],
        sizes: (u32, u32),
        record: SendingRecord,
        rng: &mut impl Rng,
    ) -> Self {
        let size = |size: u32| (size as usize).max(GROUP_MIN);
        let mut practice = Self {
            pool: Vec::new(),
            sizes: (size(sizes.0), size(sizes.1.max(sizes.0))),
            asking: Asking::Mixed,
            asked: Vec::new(),
            keyed: Vec::new(),
            went: None,
            first: Vec::new(),
            again: false,
            group_wpm: None,
            record,
            fresh: SendingTries::default(),
            round: VecDeque::new(),
        };
        practice.set_pool(pool, rng);
        practice
    }

    /// Go on with another pool. One character picked is let go of.
    pub fn set_pool(&mut self, pool: &[char], rng: &mut impl Rng) {
        let mut sendable: Vec<char> = Vec::new();
        for ch in pool.iter().filter(|ch| LCWO_SEQUENCE.contains(ch)) {
            if !sendable.contains(ch) {
                sendable.push(*ch);
            }
        }
        if sendable.is_empty() {
            sendable = LCWO_SEQUENCE.to_vec();
        }
        self.pool = sendable;
        self.round.clear();
        if matches!(self.asking, Asking::One(_)) {
            self.asking = Asking::Mixed;
        }
        self.next(rng);
    }

    /// The characters it asks for.
    pub fn pool(&self) -> &[char] {
        &self.pool
    }

    pub fn asking(&self) -> Asking {
        self.asking
    }

    /// What to send now: one character, or a group.
    pub fn asked(&self) -> &[char] {
        &self.asked
    }

    /// How the last try at it went, until the next is begun; none while it
    /// is being keyed.
    pub fn went(&self) -> Option<Went> {
        self.went
    }

    /// Whether it was sent right, and the next is due.
    pub fn done(&self) -> bool {
        self.went == Some(Went::Right)
    }

    /// Whether it has gone wrong before, and is being sent again.
    pub fn again(&self) -> bool {
        self.again
    }

    /// The speed the last group went at, from its first element to its
    /// last, in words a minute: what it would be had the pauses between its
    /// characters been the ones Morse has at that speed. The key's own, for
    /// one sent without a break.
    pub fn group_wpm(&self) -> Option<f64> {
        self.group_wpm
    }

    /// How sending has gone, this practice and those before.
    pub fn record(&self) -> &SendingRecord {
        &self.record
    }

    /// The record as it is kept, with what another copy of the app added.
    pub fn set_record(&mut self, record: SendingRecord) {
        self.record = record;
    }

    /// What has been judged since this was last asked, to be kept.
    pub fn take_fresh(&mut self) -> SendingTries {
        std::mem::take(&mut self.fresh)
    }

    /// What is asked for beside what is keyed for it: in the order it is
    /// keyed until the try is over, and then each in the place it was meant
    /// for, so one left out does not put the rest out of step.
    pub fn compared(&self) -> Vec<Compared> {
        let (asked, keyed) = (&self.asked, letters(&self.keyed));
        match self.went {
            None => (0..asked.len().max(keyed.len()))
                .map(|at| Compared {
                    asked: asked.get(at).copied(),
                    keyed: keyed.get(at).copied(),
                    went: None,
                })
                .collect(),
            // Of a try begun again before it was over, what went right.
            Some(Went::Right) => (asked.iter())
                .map(|ch| Compared {
                    asked: Some(*ch),
                    keyed: Some(*ch),
                    went: Some(Went::Right),
                })
                .collect(),
            Some(Went::Wrong) => {
                let (pairs, lost) = align_holding(&text(asked), &text(&keyed));
                let not_got_to = asked[asked.len() - lost..].iter().map(|ch| Compared {
                    asked: Some(*ch),
                    keyed: None,
                    went: None,
                });
                pairs
                    .into_iter()
                    .map(|pair| Compared {
                        asked: pair.sent_char,
                        keyed: Some(pair.received_char.unwrap_or(LEFT_OUT)),
                        went: Some(if pair.matched {
                            Went::Right
                        } else {
                            Went::Wrong
                        }),
                    })
                    .chain(not_got_to)
                    .collect()
            }
        }
    }

    /// A letter was sent. What is asked for is right once the last letters
    /// keyed are it, so a group begun again before it was over counts too;
    /// a character that is another is wrong at once, and a group that has
    /// gone wrong is over once its end is reached ([`Self::over_in_ms`]).
    /// The next letter begins it again. One keyed after the last right one,
    /// before the next is up, is let go by, but for one character asked for
    /// over and over, which is known before it is up.
    pub fn keyed(&mut self, sent: LetterSent) {
        match self.went {
            Some(Went::Right) if matches!(self.asking, Asking::One(_)) => self.begin(),
            Some(Went::Right) => return,
            Some(Went::Wrong) => {
                self.went = None;
                self.keyed.clear();
            }
            None => {}
        }
        self.keyed.push(sent);
        let keyed = letters(&self.keyed);
        if keyed.ends_with(&self.asked) {
            let from = keyed.len() - self.asked.len();
            if from > 0 {
                self.fell_short(&keyed[..from]);
            }
            self.judge(&keyed[from..]);
            self.went = Some(Went::Right);
            if self.asked.len() > 1 {
                let took = sent.ended.saturating_sub(self.keyed[from].began).max(1);
                let wpm = DIT_MS_AT_1_WPM * dits(&self.asked) / took as f64;
                self.group_wpm = Some(wpm);
                if !self.again {
                    self.group_went(true, Some(wpm));
                }
            }
        } else if self.asked.len() == 1 {
            self.over();
        }
    }

    /// How long nothing is to be keyed, from here, for a group that has
    /// gone wrong to be over, at `wpm`: the rest of a word space once it has
    /// been keyed to its end, and longer where it stops short. None while
    /// nothing has gone wrong, however long that takes to send.
    pub fn over_in_ms(&self, wpm: f64) -> Option<u32> {
        let keyed = letters(&self.keyed);
        if self.went.is_some() || self.asked.starts_with(&keyed) {
            return None;
        }
        let to_the_end = keyed.len() >= self.asked.len() || keyed.last() == self.asked.last();
        // Four dits are left of a word space's seven where a letter's end.
        let word_space = (4.0 * DIT_MS_AT_1_WPM / wpm.max(1.0)).max(GROUP_END_MIN_MS);
        Some(if to_the_end {
            word_space as u32
        } else {
            GIVEN_UP_MS
        })
    }

    /// Nothing more was keyed for as long as [`Self::over_in_ms`] said: the
    /// try is over.
    pub fn over(&mut self) {
        if self.went.is_none() {
            let keyed = letters(&self.keyed);
            self.went = Some(Went::Wrong);
            self.fell_short(&keyed);
        }
    }

    /// On to the next, or to the same again while one character is picked.
    pub fn next(&mut self, rng: &mut impl Rng) {
        self.ask(rng);
        self.begin();
    }

    /// Ask for something else from now on. A character the pool does not
    /// have is not picked.
    pub fn ask_for(&mut self, asking: Asking, rng: &mut impl Rng) {
        if let Asking::One(ch) = asking
            && !self.pool.contains(&ch)
        {
            return;
        }
        if asking != self.asking {
            self.asking = asking;
            self.group_wpm = None;
            self.next(rng);
        }
    }

    /// Start on what is asked for afresh.
    fn begin(&mut self) {
        self.keyed.clear();
        self.went = None;
        self.first = vec![None; self.asked.len()];
        self.again = false;
    }

    /// A try at it that keyed `keyed` was not right.
    fn fell_short(&mut self, keyed: &[char]) {
        self.judge(keyed);
        if self.asked.len() > 1 && !self.again {
            self.group_went(false, None);
        }
        self.again = true;
    }

    /// Note what each asked for came out as in `keyed`, of those not noted
    /// before: only the first try says how the hand is without being shown.
    /// What a try given up did not get to is left for the next.
    fn judge(&mut self, keyed: &[char]) {
        let (pairs, _) = align_holding(&text(&self.asked), &text(keyed));
        let mut tries = SendingTries::default();
        let sent = pairs.iter().filter(|pair| pair.sent_char.is_some());
        for ((asked, first), pair) in self.asked.iter().zip(&mut self.first).zip(sent) {
            if first.is_none() {
                let keyed = pair.received_char.unwrap_or(LEFT_OUT);
                *first = Some(keyed);
                let asked = *asked;
                tries.letters.push(LetterTry { asked, keyed });
            }
        }
        self.note(tries);
    }

    fn group_went(&mut self, right: bool, wpm: Option<f64>) {
        self.note(SendingTries {
            letters: Vec::new(),
            groups: vec![GroupTry { right, wpm }],
        });
    }

    fn note(&mut self, tries: SendingTries) {
        self.record.add(&tries);
        self.fresh.letters.extend(tries.letters);
        self.fresh.groups.extend(tries.groups);
    }

    fn ask(&mut self, rng: &mut impl Rng) {
        let count = match self.asking {
            Asking::One(ch) => {
                self.asked = vec![ch];
                return;
            }
            Asking::Mixed => 1,
            Asking::Groups => rng.usize_in(self.sizes.0, self.sizes.1),
        };
        // Not what was asked for last twice running, nor one character
        // twice in a group, where the pool has enough of them: the hand
        // is to change.
        let mut lately = self.asked.last().copied();
        self.asked.clear();
        for _ in 0..count {
            let ch = self.draw(lately, rng);
            self.asked.push(ch);
            lately = Some(ch);
        }
    }

    /// The next character: one of those sent wrong lately about as often as
    /// not, more often the more there are, and otherwise the next of the
    /// round, in which each of the pool comes once.
    fn draw(&mut self, lately: Option<char>, rng: &mut impl Rng) -> char {
        let spare = self.pool.len() > self.asked.len();
        let taken = |ch: char, asked: &[char]| {
            self.pool.len() > 1 && lately == Some(ch) || spare && asked.contains(&ch)
        };
        let (owed, weights): (Vec<char>, Vec<f64>) = (self.pool.iter())
            .filter(|ch| !taken(**ch, &self.asked))
            .map(|ch| (*ch, f64::from(self.record.owed(*ch))))
            .filter(|(_, owed)| *owed > 0.0)
            .unzip();
        let count = owed.len() as f64;
        if rng.f64() < (count / (count + 1.0)).min(WRONG_SHARE_MAX)
            && let Some(ch) = weighted_random_pick(&owed, &weights, rng)
        {
            return ch;
        }
        loop {
            let next = self.round.iter().position(|ch| !taken(*ch, &self.asked));
            if let Some(ch) = next.and_then(|at| self.round.remove(at)) {
                return ch;
            }
            let mut round = self.pool.clone();
            shuffle(&mut round, rng);
            self.round.extend(round);
        }
    }
}

/// What `keyed` reads as.
fn letters(keyed: &[LetterSent]) -> Vec<char> {
    (keyed.iter())
        .map(|sent| sent.letter.unwrap_or(UNREADABLE))
        .collect()
}

fn text(letters: &[char]) -> String {
    letters.iter().collect()
}

/// A dit at one word a minute, in milliseconds: 50 of them make PARIS and
/// the space after it.
const DIT_MS_AT_1_WPM: f64 = 1_200.0;

/// How many dits long `text` is, from its first element to its last.
fn dits(text: &[char]) -> f64 {
    let elements = |ch: &char| -> f64 {
        let pattern = morse_for(*ch).unwrap_or_default();
        let long: usize = pattern
            .chars()
            .map(|mark| if mark == '-' { 3 } else { 1 })
            .sum();
        (long + pattern.len().saturating_sub(1)) as f64
    };
    let between = 3 * text.len().saturating_sub(1);
    text.iter().map(elements).sum::<f64>() + between as f64
}

/// How what is asked for is played for the learner to send after: at the speed
/// their own key sends at, on the pitch of its sidetone, with nothing else
/// on the band.
pub fn sending_settings(own: &TrainingSettings) -> TrainingSettings {
    let mut settings = TrainingSettings::default();
    let wpm = own.playback.keyer_wpm;
    steady(&mut settings, wpm, wpm, own.side_tone_center());
    settings.band.master_volume = own.band.master_volume;
    settings
}

/// Every character Dust sends, letters first, then digits, then signs: the
/// order to find one in, rather than the one they are learned in.
pub fn sendable_characters() -> Vec<char> {
    let mut all = LCWO_SEQUENCE.to_vec();
    all.sort_by_key(|ch| (!ch.is_ascii_alphabetic(), !ch.is_ascii_digit(), *ch));
    all
}

#[cfg(test)]
mod tests {
    use super::record::RIGHT_AGAIN;
    use super::*;
    use crate::rng::SplitMix64;
    use std::collections::BTreeSet;

    fn practice(pool: &str, seed: u64) -> (Sending, SplitMix64) {
        let mut rng = SplitMix64::new(seed);
        let pool: Vec<char> = pool.chars().collect();
        let practice = Sending::new(&pool, (3, 3), SendingRecord::default(), &mut rng);
        (practice, rng)
    }

    /// Key `letter`, when does not matter.
    fn key(practice: &mut Sending, letter: Option<char>) {
        practice.keyed(LetterSent {
            letter,
            began: 0,
            ended: 1,
        });
    }

    /// Key all of `text`, a star for what spells nothing.
    fn key_all(practice: &mut Sending, text: &str) {
        for ch in text.chars() {
            key(practice, (ch != UNREADABLE).then_some(ch));
        }
    }

    /// Groups, asked for as `text`.
    fn group(text: &str) -> Sending {
        let (mut practice, mut rng) = practice(text, 1);
        practice.ask_for(Asking::Groups, &mut rng);
        practice.asked = text.chars().collect();
        practice.begin();
        practice
    }

    /// What is asked for over what was keyed, and how each went.
    fn compared(practice: &Sending) -> [String; 3] {
        let compared = practice.compared();
        let row = |of: fn(&Compared) -> char| compared.iter().map(of).collect();
        [
            row(|each| each.asked.unwrap_or(' ')),
            row(|each| each.keyed.unwrap_or(' ')),
            row(|each| match each.went {
                Some(Went::Right) => '+',
                Some(Went::Wrong) => '-',
                None => ' ',
            }),
        ]
    }

    /// What was judged, each beside what it came out as.
    fn judged(practice: &mut Sending) -> (String, Vec<bool>) {
        let fresh = practice.take_fresh();
        let letters = (fresh.letters.iter())
            .map(|each| format!("{}{} ", each.asked, each.keyed))
            .collect::<String>();
        let groups = fresh.groups.iter().map(|group| group.right).collect();
        (letters.trim_end().to_string(), groups)
    }

    /// Send all of what is asked for, right.
    fn send(practice: &mut Sending) {
        for ch in practice.asked().to_vec() {
            key(practice, Some(ch));
        }
        assert!(practice.done());
    }

    /// Send what is asked for, right, `count` times over: what was asked.
    fn right(practice: &mut Sending, rng: &mut SplitMix64, count: usize) -> Vec<char> {
        (0..count)
            .map(|_| {
                let asked = practice.asked()[0];
                send(practice);
                practice.next(rng);
                asked
            })
            .collect()
    }

    fn times(asked: &[char], ch: char) -> usize {
        asked.iter().filter(|each| **each == ch).count()
    }

    #[test]
    fn every_character_comes_as_often_as_another_and_never_twice_running() {
        for seed in 0..200 {
            let (mut practice, mut rng) = practice("KMURES", seed);
            let asked = right(&mut practice, &mut rng, 60);
            for ch in "KMURES".chars() {
                assert!((9..=11).contains(&times(&asked, ch)), "seed {seed}: {ch}");
            }
            assert!(
                asked.windows(2).all(|pair| pair[0] != pair[1]),
                "seed {seed}: {asked:?}"
            );
        }
    }

    #[test]
    fn one_character_alone_is_asked_for_again_and_again() {
        let (mut practice, mut rng) = practice("K", 1);
        assert_eq!(right(&mut practice, &mut rng, 4), ['K'; 4]);
        practice.ask_for(Asking::Groups, &mut rng);
        assert_eq!(practice.asked(), ['K'; 3]);
    }

    /// What was keyed is said, and the character stays until it is right:
    /// how it is sent is on the screen. Only the first try is noted.
    #[test]
    fn a_character_stays_until_it_is_sent_right() {
        let (mut practice, mut rng) = practice("KM", 1);
        practice.asked = vec!['K'];
        assert_eq!(practice.went(), None);
        key(&mut practice, None);
        assert_eq!(practice.went(), Some(Went::Wrong));
        assert_eq!(compared(&practice), ["K", "*", "-"]);
        key(&mut practice, Some('T'));
        assert_eq!(compared(&practice), ["K", "T", "-"]);
        assert!(!practice.done() && practice.again());
        key(&mut practice, Some('K'));
        assert!(practice.done());
        assert_eq!(compared(&practice), ["K", "K", "+"]);
        // The rest of a squeeze keyed on past it says nothing more.
        key(&mut practice, Some('E'));
        assert!(practice.done());
        assert_eq!(judged(&mut practice), ("K*".into(), vec![]));
        practice.next(&mut rng);
        assert_eq!((practice.went(), practice.again()), (None, false));
        assert_eq!(practice.asked(), ['M']);
    }

    /// One sent wrong comes about every third time until it has been sent
    /// right three times running, however long the pool, and then no more
    /// often than the rest.
    #[test]
    fn a_character_sent_wrong_comes_more_often_until_it_goes_right() {
        let mut waits = Vec::new();
        for seed in 0..400 {
            let pool = "KMURESNAPTLWI.JZ=FOY,VG5/Q92H38B?47C1D60X";
            let (mut practice, mut rng) = practice(pool, seed);
            let missed = practice.asked()[0];
            key(&mut practice, None);
            send(&mut practice);
            practice.next(&mut rng);
            for _ in 0..RIGHT_AGAIN {
                let mut wait = 1;
                while practice.asked() != [missed] {
                    right(&mut practice, &mut rng, 1);
                    wait += 1;
                }
                right(&mut practice, &mut rng, 1);
                waits.push(wait);
            }
            assert_eq!(practice.record().owed(missed), 0, "seed {seed}");
            // Five rounds of the 41.
            let later = times(&right(&mut practice, &mut rng, 205), missed);
            assert!((4..=6).contains(&later), "seed {seed}: {later}");
        }
        let mean = f64::from(waits.iter().sum::<i32>()) / waits.len() as f64;
        assert!((2.5..3.5).contains(&mean), "every {mean} on average");
    }

    /// Wrong again, it starts over; and several take most of the turns
    /// between them, but never all.
    #[test]
    fn the_rest_are_kept_up_while_many_go_wrong() {
        for seed in 0..100 {
            let (mut practice, mut rng) = practice("KMURESNAPTLW", seed);
            let mut asked = Vec::new();
            for _ in 0..200 {
                let now = practice.asked()[0];
                asked.push(now);
                if "KMURES".contains(now) {
                    key(&mut practice, None);
                }
                send(&mut practice);
                practice.next(&mut rng);
            }
            let wrong = asked.iter().filter(|ch| "KMURES".contains(**ch)).count();
            assert!((130..=190).contains(&wrong), "seed {seed}: {wrong} of 200");
            for ch in "NAPTLW".chars() {
                assert!(times(&asked, ch) >= 2, "seed {seed}: {ch}");
            }
            assert!(asked.windows(2).all(|pair| pair[0] != pair[1]));
        }
    }

    /// A group is as long as asked for, no character twice in it, and right
    /// once the last of it is.
    #[test]
    fn a_group_is_sent_character_by_character() {
        let mut rng = SplitMix64::new(5);
        let pool: Vec<char> = "KMURES".chars().collect();
        let mut practice = Sending::new(&pool, (2, 5), SendingRecord::default(), &mut rng);
        practice.ask_for(Asking::Groups, &mut rng);
        let mut sizes = BTreeSet::new();
        for _ in 0..200 {
            let group = practice.asked().to_vec();
            sizes.insert(group.len());
            let distinct: BTreeSet<char> = group.iter().copied().collect();
            assert_eq!(distinct.len(), group.len(), "{group:?}");
            for ch in &group {
                assert_eq!(practice.went(), None);
                assert_eq!(practice.over_in_ms(20.0), None, "however long it takes");
                key(&mut practice, Some(*ch));
            }
            assert!(practice.done());
            practice.next(&mut rng);
        }
        assert_eq!(sizes, BTreeSet::from([2, 3, 4, 5]));
        // One character is no group, whatever a session's groups are.
        let mut practice = Sending::new(&pool, (1, 1), SendingRecord::default(), &mut rng);
        practice.ask_for(Asking::Groups, &mut rng);
        assert_eq!(practice.asked().len(), 2);
    }

    /// A group gone wrong is keyed on to its end, and only then over: each
    /// is set against the one meant for its place. The next letter begins it
    /// again, whichever it is, and once it is right the next is due. Its
    /// first try is what is noted.
    #[test]
    fn a_group_gone_wrong_is_sent_again_from_its_start() {
        let mut practice = group("MESK");
        key_all(&mut practice, "ME");
        assert_eq!(compared(&practice), ["MESK", "ME  ", "    "]);
        key_all(&mut practice, "I");
        assert_eq!(practice.went(), None);
        assert_eq!(practice.over_in_ms(20.0), Some(GIVEN_UP_MS));
        key_all(&mut practice, "K");
        assert_eq!(practice.over_in_ms(20.0), Some(240), "a word space");
        practice.over();
        assert_eq!(practice.went(), Some(Went::Wrong));
        assert_eq!(compared(&practice), ["MESK", "MEIK", "++-+"]);
        assert_eq!(practice.over_in_ms(20.0), None);
        let noted = ("MM EE SI KK".to_string(), vec![false]);
        assert_eq!(judged(&mut practice), noted);
        // Not from its first: wrong again, and nothing new is noted.
        key_all(&mut practice, "K");
        assert_eq!((practice.went(), practice.again()), (None, true));
        assert_eq!(compared(&practice), ["MESK", "K   ", "    "]);
        practice.over();
        key_all(&mut practice, "MESK");
        assert!(practice.done());
        assert_eq!(compared(&practice), ["MESK", "MESK", "++++"]);
        assert_eq!(judged(&mut practice), (String::new(), vec![]));
    }

    /// One left out, one too many, and one split in two put nothing after
    /// them out of step; and what a try given up did not get to is judged
    /// at the next.
    #[test]
    fn a_group_out_of_step_is_judged_letter_by_letter() {
        let try_at = |keyed: &str| {
            let mut practice = group("MESK");
            key_all(&mut practice, keyed);
            assert!(practice.over_in_ms(20.0).is_some(), "{keyed}");
            practice.over();
            (compared(&practice), judged(&mut practice).0, practice)
        };
        let (shown, noted, _) = try_at("MEK");
        assert_eq!(shown, ["MESK", "ME_K", "++-+"]);
        assert_eq!(noted, "MM EE S_ KK");
        let (shown, noted, _) = try_at("MEESK");
        assert_eq!(shown[1], "MEESK");
        assert_eq!(shown[2].matches('-').count(), 1, "{shown:?}");
        assert_eq!(noted, "MM EE SS KK");
        let (_, noted, _) = try_at("MESTA");
        assert_eq!(noted.split(' ').count(), 4);
        assert!(noted.starts_with("MM EE SS K"), "{noted}");
        let (shown, noted, mut practice) = try_at("MI");
        assert_eq!(shown, ["MESK", "MI  ", "+-  "]);
        assert_eq!(noted, "MM EI");
        key_all(&mut practice, "MESK");
        assert_eq!(judged(&mut practice).0, "SS KK");
    }

    /// Begun again on the spot, without waiting for it to be over, a group
    /// is right as soon as it has been keyed right; at the speed of that.
    #[test]
    fn a_group_begun_again_on_the_spot_counts() {
        let mut practice = group("MES");
        for (at, ch) in "MIMES".chars().enumerate() {
            assert!(!practice.done());
            let began = at as u64 * 1_000;
            practice.keyed(LetterSent {
                letter: Some(ch),
                began,
                ended: began + 400,
            });
        }
        assert!(practice.done());
        assert_eq!(compared(&practice), ["MES", "MES", "+++"]);
        let noted = ("MM EI SS".to_string(), vec![false]);
        assert_eq!(judged(&mut practice), noted);
        let wpm = practice.group_wpm().expect("a speed");
        assert!((wpm - 1_200.0 * 19.0 / 2_400.0).abs() < 1e-9, "{wpm}");
    }

    /// A practice begun anew asks for what went wrong the last time.
    #[test]
    fn what_went_wrong_before_comes_more_often() {
        let mut record = SendingRecord::default();
        record.add(&SendingTries {
            letters: vec![LetterTry {
                asked: 'Q',
                keyed: 'Y',
            }],
            groups: Vec::new(),
        });
        let first = (0..200).filter(|seed| {
            let mut rng = SplitMix64::new(*seed);
            let practice = Sending::new(LCWO_SEQUENCE, (2, 3), record.clone(), &mut rng);
            practice.asked() == ['Q']
        });
        assert!((80..=125).contains(&first.count()));
    }

    /// What is owed is asked for in groups too, and counts there.
    #[test]
    fn what_went_wrong_comes_more_often_in_groups() {
        let mut with = 0;
        for seed in 0..200 {
            let (mut practice, mut rng) = practice("KMURESNAPTLWI", seed);
            practice.ask_for(Asking::One('K'), &mut rng);
            key(&mut practice, None);
            practice.ask_for(Asking::Groups, &mut rng);
            with += usize::from(practice.asked().contains(&'K'));
        }
        // Three of thirteen, 46 of 200, were it as likely as the rest.
        assert!((150..=190).contains(&with), "{with} of 200");
    }

    /// A group sent at the key's speed with the pauses Morse has went at
    /// that speed, and one with longer pauses slower.
    #[test]
    fn a_group_says_how_fast_it_went_with_its_pauses() {
        let sent = |pause_dits: u64| {
            let mut rng = SplitMix64::new(1);
            let mut practice = Sending::new(&['T'], (2, 2), SendingRecord::default(), &mut rng);
            practice.ask_for(Asking::Groups, &mut rng);
            // Two dahs, 180 ms each at 20 WPM.
            for at in [1_000, 1_000 + 180 + pause_dits * 60] {
                practice.keyed(LetterSent {
                    letter: Some('T'),
                    began: at,
                    ended: at + 180,
                });
            }
            practice.group_wpm().expect("a speed")
        };
        assert!((sent(3) - 20.0).abs() < 1e-9);
        assert!((sent(12) - 10.0).abs() < 1e-9);
        assert_eq!(dits(&['K', 'M', 'R']), 9.0 + 3.0 + 7.0 + 3.0 + 7.0);
    }

    /// Picked, a character stays however often it is sent, and can be begun
    /// again before the wait after it is over; until something else is asked
    /// for. One the pool does not have is not picked.
    #[test]
    fn a_character_picked_stays() {
        let (mut practice, mut rng) = practice("KMUR", 3);
        practice.ask_for(Asking::One('U'), &mut rng);
        assert_eq!(practice.asking(), Asking::One('U'));
        assert_eq!(right(&mut practice, &mut rng, 5), ['U'; 5]);
        send(&mut practice);
        key(&mut practice, Some('V'));
        assert!(!practice.done(), "begun again");
        practice.ask_for(Asking::One('R'), &mut rng);
        assert_eq!((practice.asked(), practice.went()), (&['R'][..], None));
        practice.ask_for(Asking::One('Q'), &mut rng);
        assert_eq!(practice.asking(), Asking::One('R'), "not in the pool");
        assert_eq!(practice.record().owed('U'), RIGHT_AGAIN);
    }

    /// Another pool is gone on with, not started over: what went wrong is
    /// still owed.
    #[test]
    fn another_pool_keeps_what_is_owed() {
        let (mut practice, mut rng) = practice("KM", 1);
        practice.ask_for(Asking::One('K'), &mut rng);
        key(&mut practice, None);
        practice.set_pool(&['K', 'M', 'U'], &mut rng);
        assert_eq!(practice.asking(), Asking::Mixed);
        assert_eq!(practice.pool(), ['K', 'M', 'U']);
        assert_eq!(practice.record().owed('K'), RIGHT_AGAIN);
        practice.ask_for(Asking::Groups, &mut rng);
        practice.set_pool(&['M', 'U'], &mut rng);
        assert_eq!(practice.asking(), Asking::Groups);
        assert!(!practice.asked().contains(&'K'));
    }

    #[test]
    fn a_pool_with_nothing_to_send_is_every_character() {
        let (practice, _) = practice("", 1);
        assert_eq!(practice.pool(), LCWO_SEQUENCE);
        let mut rng = SplitMix64::new(1);
        let doubled = Sending::new(
            &['K', 'K', ' ', 'M'],
            (2, 3),
            SendingRecord::default(),
            &mut rng,
        );
        assert_eq!(doubled.pool(), ['K', 'M']);
    }

    #[test]
    fn every_character_is_listed_in_the_order_to_find_it_in() {
        let all: String = sendable_characters().into_iter().collect();
        assert_eq!(all, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789,./=?");
    }

    /// Played at the key's own speed and pitch, and nothing of the band's.
    #[test]
    fn a_character_is_played_as_the_key_would_send_it() {
        let mut own = TrainingSettings::default();
        own.playback.keyer_wpm = 14.0;
        own.band.side_tone_min = 500.0;
        own.band.side_tone_max = 700.0;
        own.band.master_volume = 0.4;
        let heard = sending_settings(&own).clamp();
        assert_eq!(heard.playback.char_wpm_min, 14.0);
        assert_eq!(heard.playback.char_wpm_max, 14.0);
        assert_eq!(heard.playback.effective_wpm_max, 14.0);
        assert_eq!(heard.band.side_tone_min, 600.0);
        assert_eq!(heard.band.side_tone_max, 600.0);
        assert_eq!(heard.band.master_volume, 0.4);
        assert!(!heard.band.noise_enabled && !heard.band.qrn_enabled);
    }
}
