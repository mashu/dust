//! Practice at sending: a character asked for at a time, or a group of
//! them, and read back as it was keyed.
//!
//! What was sent wrong is asked for more often until it goes right. Beyond
//! that nothing here is kept or counted, as nothing is in a lesson
//! ([`crate::Lesson`]): copying is what Dust measures, and this is for the
//! hand.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::keyer::LetterSent;
use crate::lesson::{shuffle, steady};
use crate::morse::{LCWO_SEQUENCE, morse_for};
use crate::rng::{Rng, weighted_random_pick};
use crate::settings::TrainingSettings;

/// How many times running a character sent wrong has to be sent right
/// before it is asked for no more often than the rest.
const RIGHT_AGAIN: u8 = 3;

/// At most this share of what is asked for goes to the characters sent
/// wrong, however many there are: the rest are kept up meanwhile.
const WRONG_SHARE_MAX: f64 = 0.75;

/// A group is at least this long: one character is no group.
const GROUP_MIN: usize = 2;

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

/// What was keyed for what is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Right,
    /// The first that went wrong.
    Wrong {
        /// The character it was to be.
        asked: char,
        /// The one it was, or none for elements that spell nothing.
        keyed: Option<char>,
    },
}

/// Practice at sending, on what it asks for now.
#[derive(Clone, Debug, PartialEq)]
pub struct Sending {
    pool: Vec<char>,
    /// How long a group is, from and to.
    sizes: (usize, usize),
    asking: Asking,
    asked: Vec<char>,
    /// How many of them, from the first, are sent right so far.
    right: usize,
    /// What the one after those was, sent wrong.
    wrong: Option<Option<char>>,
    /// Which were sent wrong before they were sent right.
    missed: BTreeSet<char>,
    /// When the first of them was begun.
    began: u64,
    /// The speed the last group went at, its pauses among it.
    group_wpm: Option<f64>,
    /// The characters sent wrong, and how many times each is still to be
    /// sent right to be done with.
    owed: BTreeMap<char, u8>,
    /// What is still to come of the round, the next one first.
    round: VecDeque<char>,
}

impl Sending {
    /// Practice on `pool`, in an order `rng` shuffles; on every character
    /// Dust sends where the pool has none that is sent. Groups are from the
    /// first to the second of `sizes` long.
    pub fn new(pool: &[char], sizes: (u32, u32), rng: &mut impl Rng) -> Self {
        let size = |size: u32| (size as usize).max(GROUP_MIN);
        let mut practice = Self {
            pool: Vec::new(),
            sizes: (size(sizes.0), size(sizes.1.max(sizes.0))),
            asking: Asking::Mixed,
            asked: Vec::new(),
            right: 0,
            wrong: None,
            missed: BTreeSet::new(),
            began: 0,
            group_wpm: None,
            owed: BTreeMap::new(),
            round: VecDeque::new(),
        };
        practice.set_pool(pool, rng);
        practice
    }

    /// Go on with another pool: what is owed is still owed, where the pool
    /// has it. One character picked is let go of.
    pub fn set_pool(&mut self, pool: &[char], rng: &mut impl Rng) {
        self.settle();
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
        self.ask(rng);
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

    /// How many of those, from the first, are sent right so far.
    pub fn right(&self) -> usize {
        self.right
    }

    /// How it went, once that is known: right to the end, or wrong at the
    /// first that was, until it is begun again.
    pub fn sent(&self) -> Option<Sent> {
        match self.wrong {
            Some(keyed) => Some(Sent::Wrong {
                asked: *self.asked.get(self.right)?,
                keyed,
            }),
            None => self.done().then_some(Sent::Right),
        }
    }

    /// Whether it was sent right, and the next is due.
    pub fn done(&self) -> bool {
        self.right == self.asked.len()
    }

    /// The speed the last group went at, from its first element to its
    /// last, in words a minute: what it would be had the pauses between its
    /// characters been the ones Morse has at that speed. The key's own, for
    /// one sent without a break.
    pub fn group_wpm(&self) -> Option<f64> {
        self.group_wpm
    }

    /// A letter was sent. One wrong in a group is the end of it, and the
    /// rest, keyed on past it, is let go by until the group is begun again
    /// at its first. One sent after the last right one, before the next is
    /// up, is let go by too, but for one character asked for over and over,
    /// which is known before it is up.
    pub fn keyed(&mut self, sent: LetterSent) {
        if self.done() {
            if !matches!(self.asking, Asking::One(_)) {
                return;
            }
            self.settle();
        }
        let first = self.asked[0];
        if self.wrong.is_some() && self.asked.len() > 1 && sent.letter != Some(first) {
            return;
        }
        if self.wrong.take().is_some() {
            self.right = 0;
        }
        if self.right == 0 {
            self.began = sent.began;
        }
        let asked = self.asked[self.right];
        if sent.letter != Some(asked) {
            self.missed.insert(asked);
            self.wrong = Some(sent.letter);
            return;
        }
        self.right += 1;
        if self.done() && self.asked.len() > 1 {
            let took = sent.ended.saturating_sub(self.began).max(1);
            self.group_wpm = Some(DIT_MS_AT_1_WPM * dits(&self.asked) / took as f64);
        }
    }

    /// On to the next, or to the same again while one character is picked.
    pub fn next(&mut self, rng: &mut impl Rng) {
        self.settle();
        self.ask(rng);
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
            self.settle();
            self.asking = asking;
            self.group_wpm = None;
            self.ask(rng);
        }
    }

    /// Be done with what was asked for: each sent wrong on the way is owed,
    /// and each of a try that went right, right the first time, is owed one
    /// less.
    fn settle(&mut self) {
        let done = self.done();
        for ch in std::mem::take(&mut self.asked) {
            if self.missed.contains(&ch) {
                self.owed.insert(ch, RIGHT_AGAIN);
            } else if done && let Some(owed) = self.owed.get_mut(&ch) {
                *owed -= 1;
                if *owed == 0 {
                    self.owed.remove(&ch);
                }
            }
            self.asked.push(ch);
        }
        self.missed.clear();
        self.wrong = None;
        self.right = 0;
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
        // is to change, and a group begun again is known by its first.
        let mut lately = self.asked.last().copied();
        self.asked.clear();
        for _ in 0..count {
            let ch = self.draw(lately, rng);
            self.asked.push(ch);
            lately = Some(ch);
        }
    }

    /// The next character: one of those owed about as often as not, more
    /// often the more there are, and otherwise the next of the round, in
    /// which each of the pool comes once.
    fn draw(&mut self, lately: Option<char>, rng: &mut impl Rng) -> char {
        let spare = self.pool.len() > self.asked.len();
        let taken = |ch: char, asked: &[char]| {
            self.pool.len() > 1 && lately == Some(ch) || spare && asked.contains(&ch)
        };
        let owed: Vec<(char, f64)> = (self.owed.iter())
            .filter(|(ch, _)| self.pool.contains(ch) && !taken(**ch, &self.asked))
            .map(|(ch, owed)| (*ch, f64::from(*owed)))
            .collect();
        let count = owed.len() as f64;
        if rng.f64() < (count / (count + 1.0)).min(WRONG_SHARE_MAX) {
            let (owed, weights): (Vec<char>, Vec<f64>) = owed.into_iter().unzip();
            if let Some(ch) = weighted_random_pick(&owed, &weights, rng) {
                return ch;
            }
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
    use super::*;
    use crate::rng::SplitMix64;

    fn practice(pool: &str, seed: u64) -> (Sending, SplitMix64) {
        let mut rng = SplitMix64::new(seed);
        let pool: Vec<char> = pool.chars().collect();
        (Sending::new(&pool, (3, 3), &mut rng), rng)
    }

    /// Key `letter`, when does not matter.
    fn key(practice: &mut Sending, letter: Option<char>) {
        practice.keyed(LetterSent {
            letter,
            began: 0,
            ended: 1,
        });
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
    /// how it is sent is on the screen.
    #[test]
    fn a_character_stays_until_it_is_sent_right() {
        let (mut practice, mut rng) = practice("KM", 1);
        let asked = practice.asked()[0];
        let wrong = |keyed| Some(Sent::Wrong { asked, keyed });
        assert_eq!(practice.sent(), None);
        key(&mut practice, None);
        assert_eq!(practice.sent(), wrong(None));
        key(&mut practice, Some('T'));
        assert_eq!(practice.sent(), wrong(Some('T')));
        assert!(!practice.done());
        assert_eq!(practice.asked(), [asked]);
        key(&mut practice, Some(asked));
        assert_eq!(practice.sent(), Some(Sent::Right));
        // The rest of a squeeze keyed on past it says nothing more.
        key(&mut practice, Some('E'));
        assert_eq!(practice.sent(), Some(Sent::Right));
        practice.next(&mut rng);
        assert_eq!(practice.sent(), None);
        assert_ne!(practice.asked(), [asked]);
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
            assert_eq!(practice.owed, BTreeMap::new(), "seed {seed}");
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
        let mut practice = Sending::new(&pool, (2, 5), &mut rng);
        practice.ask_for(Asking::Groups, &mut rng);
        let mut sizes = BTreeSet::new();
        for _ in 0..200 {
            let group = practice.asked().to_vec();
            sizes.insert(group.len());
            let distinct: BTreeSet<char> = group.iter().copied().collect();
            assert_eq!(distinct.len(), group.len(), "{group:?}");
            for (at, ch) in group.iter().enumerate() {
                assert_eq!((practice.right(), practice.sent()), (at, None));
                key(&mut practice, Some(*ch));
            }
            assert_eq!(practice.sent(), Some(Sent::Right));
            practice.next(&mut rng);
        }
        assert_eq!(sizes, BTreeSet::from([2, 3, 4, 5]));
        // One character is no group, whatever a session's groups are.
        let mut practice = Sending::new(&pool, (1, 1), &mut rng);
        practice.ask_for(Asking::Groups, &mut rng);
        assert_eq!(practice.asked().len(), 2);
    }

    /// A group gone wrong is wrong at the first that was: what is keyed on
    /// past it is not judged. It is begun again at its first, and then only
    /// what went wrong is owed.
    #[test]
    fn a_group_gone_wrong_is_begun_again_at_its_first() {
        let (mut practice, mut rng) = practice("KMURES", 2);
        practice.ask_for(Asking::Groups, &mut rng);
        let [first, second, third] = practice.asked().to_vec()[..] else {
            panic!("three long");
        };
        key(&mut practice, Some(first));
        key(&mut practice, Some('T'));
        let wrong = Some(Sent::Wrong {
            asked: second,
            keyed: Some('T'),
        });
        assert_eq!((practice.right(), practice.sent()), (1, wrong));
        key(&mut practice, Some(third));
        key(&mut practice, None);
        assert_eq!((practice.right(), practice.sent()), (1, wrong));
        key(&mut practice, Some(first));
        assert_eq!((practice.right(), practice.sent()), (1, None));
        key(&mut practice, Some(second));
        key(&mut practice, Some(third));
        assert_eq!(practice.sent(), Some(Sent::Right));
        practice.next(&mut rng);
        assert_eq!(practice.owed, BTreeMap::from([(second, RIGHT_AGAIN)]));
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
            let mut practice = Sending::new(&['T'], (2, 2), &mut rng);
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
        assert_eq!((practice.asked(), practice.sent()), (&['R'][..], None));
        practice.ask_for(Asking::One('Q'), &mut rng);
        assert_eq!(practice.asking(), Asking::One('R'), "not in the pool");
        practice.ask_for(Asking::Mixed, &mut rng);
        assert_eq!(practice.owed, BTreeMap::from([('U', RIGHT_AGAIN)]));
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
        assert_eq!(practice.owed, BTreeMap::from([('K', RIGHT_AGAIN)]));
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
        let doubled = Sending::new(&['K', 'K', ' ', 'M'], (2, 3), &mut rng);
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
