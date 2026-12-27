//! Practice at sending: one character asked for at a time, shown with how it
//! is sent, and read back as it was keyed.
//!
//! Nothing here is timed, kept or counted, as nothing is in a lesson
//! ([`crate::Lesson`]): copying is what Dust measures, and this is for the
//! hand.

use std::collections::VecDeque;

use crate::lesson::{shuffle, steady};
use crate::morse::LCWO_SEQUENCE;
use crate::rng::Rng;
use crate::settings::TrainingSettings;

/// How many characters come between one sent wrong and it being asked for
/// again: soon enough to still remember how it went, late enough not to be
/// the same movement repeated.
const AGAIN_AFTER: usize = 3;

/// What was keyed for the character asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Right,
    /// Another character.
    Other(char),
    /// Elements that spell no character.
    Nothing,
}

/// Practice at sending, on the character it asks for now.
#[derive(Clone, Debug, PartialEq)]
pub struct Sending {
    pool: Vec<char>,
    /// The one character asked for over and over, when one was picked.
    picked: Option<char>,
    asked: char,
    sent: Option<Sent>,
    /// The character asked for was sent wrong before it was sent right.
    missed: bool,
    /// What is still to come, the next one first: whole rounds of the pool,
    /// and what was sent wrong between.
    to_come: VecDeque<char>,
}

impl Sending {
    /// Practice on `pool`, in an order `rng` shuffles; on every character
    /// Dust sends where the pool has none that is sent.
    pub fn new(pool: &[char], rng: &mut impl Rng) -> Self {
        let mut sendable: Vec<char> = Vec::new();
        for ch in pool.iter().filter(|ch| LCWO_SEQUENCE.contains(ch)) {
            if !sendable.contains(ch) {
                sendable.push(*ch);
            }
        }
        if sendable.is_empty() {
            sendable = LCWO_SEQUENCE.to_vec();
        }
        let mut practice = Self {
            asked: sendable[0],
            pool: sendable,
            picked: None,
            sent: None,
            missed: false,
            to_come: VecDeque::new(),
        };
        practice.take_next(rng);
        practice
    }

    /// The characters it asks for.
    pub fn pool(&self) -> &[char] {
        &self.pool
    }

    /// The character to send now.
    pub fn asked(&self) -> char {
        self.asked
    }

    /// The one character it stays on, if one was picked.
    pub fn picked(&self) -> Option<char> {
        self.picked
    }

    /// What was keyed for it last, if anything was.
    pub fn sent(&self) -> Option<&Sent> {
        self.sent.as_ref()
    }

    /// Whether it was sent right, and the next is due.
    pub fn done(&self) -> bool {
        self.sent == Some(Sent::Right)
    }

    /// A letter was keyed, or what spells none. One keyed after the right
    /// one, before the next character is up, is let go by.
    pub fn keyed(&mut self, letter: Option<char>) {
        if self.done() {
            return;
        }
        let sent = match letter {
            Some(letter) if letter == self.asked => Sent::Right,
            Some(letter) => Sent::Other(letter),
            None => Sent::Nothing,
        };
        self.missed |= sent != Sent::Right;
        self.sent = Some(sent);
    }

    /// On to the next character: the same one while one is picked, and
    /// otherwise the next of the round. Each of the pool comes once a round,
    /// in an order of its own, and one sent wrong comes again soon after.
    pub fn next(&mut self, rng: &mut impl Rng) {
        self.sent = None;
        let missed = std::mem::take(&mut self.missed);
        if self.picked.is_some() {
            return;
        }
        let soon = AGAIN_AFTER + 1;
        if missed && !self.to_come.iter().take(soon).any(|ch| *ch == self.asked) {
            self.to_come.insert(AGAIN_AFTER, self.asked);
        }
        self.take_next(rng);
    }

    /// Stay on `ch`, asked for over and over; or, with none, go back to the
    /// whole pool in turn.
    pub fn pick(&mut self, ch: Option<char>, rng: &mut impl Rng) {
        let ch = ch.filter(|ch| self.pool.contains(ch));
        let was = self.picked;
        self.picked = ch;
        match ch {
            Some(ch) => {
                self.asked = ch;
                self.sent = None;
                self.missed = false;
            }
            None if was.is_some() => {
                self.missed = false;
                self.next(rng);
            }
            None => {}
        }
    }

    /// Ask for the next character, with enough of those after it settled for
    /// one sent wrong to find its place among them.
    fn take_next(&mut self, rng: &mut impl Rng) {
        while self.to_come.len() <= AGAIN_AFTER + 1 {
            let mut round = self.pool.clone();
            shuffle(&mut round, rng);
            // Not twice running, from one round to the next.
            let end = round.len() - 1;
            let before = self.to_come.back().copied();
            if round.first().copied() == before {
                round.swap(0, end);
            }
            self.to_come.extend(round);
        }
        if let Some(next) = self.to_come.pop_front() {
            self.asked = next;
        }
    }
}

/// How a character is played for the learner to send after: at the speed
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
        (Sending::new(&pool, &mut rng), rng)
    }

    /// Send what is asked for, right, `count` times over: what was asked.
    fn right(practice: &mut Sending, rng: &mut SplitMix64, count: usize) -> Vec<char> {
        (0..count)
            .map(|_| {
                let asked = practice.asked();
                practice.keyed(Some(asked));
                assert!(practice.done());
                practice.next(rng);
                asked
            })
            .collect()
    }

    #[test]
    fn every_character_comes_once_a_round_and_never_twice_running() {
        for seed in 0..200 {
            let (mut practice, mut rng) = practice("KMURES", seed);
            let asked = right(&mut practice, &mut rng, 60);
            for round in asked.chunks(6) {
                let mut round = round.to_vec();
                round.sort_unstable();
                assert_eq!(round, ['E', 'K', 'M', 'R', 'S', 'U'], "seed {seed}");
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
    }

    /// What was keyed is said, and the character stays until it is right:
    /// how it is sent is on the screen.
    #[test]
    fn a_character_stays_until_it_is_sent_right() {
        let (mut practice, mut rng) = practice("KM", 1);
        let asked = practice.asked();
        assert_eq!(practice.sent(), None);
        practice.keyed(None);
        assert_eq!(practice.sent(), Some(&Sent::Nothing));
        practice.keyed(Some('T'));
        assert_eq!(practice.sent(), Some(&Sent::Other('T')));
        assert!(!practice.done());
        assert_eq!(practice.asked(), asked);
        practice.keyed(Some(asked));
        assert_eq!(practice.sent(), Some(&Sent::Right));
        // The rest of a squeeze keyed on past it says nothing more.
        practice.keyed(Some('E'));
        assert_eq!(practice.sent(), Some(&Sent::Right));
        practice.next(&mut rng);
        assert_eq!(practice.sent(), None);
        assert_ne!(practice.asked(), asked);
    }

    /// One sent wrong is asked for again a few characters on, not at once,
    /// and not only once the rest of a long pool has been through.
    #[test]
    fn a_character_sent_wrong_comes_again_soon() {
        for seed in 0..200 {
            let (mut practice, mut rng) = practice("KMURESNAPTLW", seed);
            right(&mut practice, &mut rng, (seed % 12) as usize);
            let missed = practice.asked();
            practice.keyed(None);
            practice.keyed(Some(missed));
            practice.next(&mut rng);
            let next = right(&mut practice, &mut rng, 12);
            let again = next.iter().position(|ch| *ch == missed);
            assert!(
                again.is_some_and(|at| (1..=AGAIN_AFTER + 2).contains(&at)),
                "seed {seed}: {missed} in {next:?}"
            );
        }
    }

    /// However it goes, no character is asked for twice running while there
    /// is another, and none is left out.
    #[test]
    fn a_shaky_hand_still_gets_every_character_in_turn() {
        for seed in 0..200 {
            let (mut practice, mut rng) = practice("KMUR", seed);
            let mut asked = Vec::new();
            for at in 0..80 {
                let now = practice.asked();
                asked.push(now);
                if at % 3 == 0 {
                    practice.keyed(Some('?'));
                }
                practice.keyed(Some(now));
                practice.next(&mut rng);
            }
            assert!(
                asked.windows(2).all(|pair| pair[0] != pair[1]),
                "seed {seed}: {asked:?}"
            );
            for ch in practice.pool() {
                let times = asked.iter().filter(|each| *each == ch).count();
                assert!(times >= 10, "seed {seed}: {ch} {times} times");
            }
        }
    }

    /// Picked, a character stays however often it is sent, until the whole
    /// pool is asked for again; one the pool does not have is not picked.
    #[test]
    fn a_character_picked_stays() {
        let (mut practice, mut rng) = practice("KMUR", 3);
        practice.pick(Some('U'), &mut rng);
        assert_eq!(practice.picked(), Some('U'));
        assert_eq!(right(&mut practice, &mut rng, 5), ['U'; 5]);
        practice.keyed(None);
        practice.pick(Some('R'), &mut rng);
        assert_eq!((practice.asked(), practice.sent()), ('R', None));
        practice.pick(None, &mut rng);
        assert_eq!(practice.picked(), None);
        let asked = right(&mut practice, &mut rng, 8);
        assert_eq!(asked.iter().filter(|ch| **ch == 'U').count(), 2);
        practice.pick(Some('Q'), &mut rng);
        assert_eq!(practice.picked(), None, "not in the pool");
    }

    #[test]
    fn a_pool_with_nothing_to_send_is_every_character() {
        let (practice, _) = practice("", 1);
        assert_eq!(practice.pool(), LCWO_SEQUENCE);
        let mut rng = SplitMix64::new(1);
        let doubled = Sending::new(&['K', 'K', ' ', 'M'], &mut rng);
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
