//! Software paddle keyer for HID `[` / `]` mappings.
//!
//! Holding a paddle repeats that element at PARIS speed — dah-dah-dah for O
//! is a hold, not three taps. Keyboard auto-repeat is the wrong clock; this
//! module is the keyer.
//!
//! Modes follow the Curtis / Accu-keyer / W6SRY conventions, not the mangled
//! "ultimatic" in most web trainers:
//!
//! - **Straight** — the key is a contact. Hold length is the element; two dits
//!   is the dit/dah split.
//! - **Iambic A** (Curtis) — squeeze alternates. Releasing both during an
//!   element finishes that element and stops. A tap of the opposite paddle
//!   during an element is remembered once, and sent next, whether or not the
//!   first paddle is still held: hold the dit and tap the dah for U, hold the
//!   dah and tap the dit for N... and Y is a held dah with a dit tapped in.
//! - **Iambic B** (Accu-keyer) — same squeeze, but the opposite paddle being
//!   down at any point in the element latches one extra opposite element after
//!   you let go. That extra dit after a squeeze-released dah is the whole
//!   difference.
//! - **Ultimatic** (W6SRY) — last paddle still held wins and *repeats*, it does
//!   not alternate. Squeeze-dit while holding dah is a run of dits; release the
//!   dit and the still-held dah continues. A tap of the opposite paddle inserts
//!   one opposite element (dit/dah memory) and then the held paddle resumes.
//!   That last-dash-or-dot rule is how X (`-..-`) and P (`.--.`) are sent.
//!
//! [`Keyer`] puts those rules on a clock: it times the elements and the
//! letter and word spaces, and says when the sidetone sounds, which letter
//! was keyed, and when a word ended.

use serde::{Deserialize, Serialize};

mod clock;
mod midi;

pub use clock::{KeyedLetter, Keyer, KeyerOutput, LetterSent, ToneEdge};
pub use midi::{MidiNote, MidiNotes, MidiStream, midi_contact};

use crate::morse::{decode_morse_pattern, dot_seconds, is_morse_code_prefix};

/// Dot duration in milliseconds for paddle letter-spacing.
pub fn dit_ms_for_wpm(wpm: f64) -> u64 {
    (dot_seconds(wpm) * 1000.0).round().clamp(1.0, 1_000.0) as u64
}

/// Quiet, in dits, after an element at which its letter is over.
/// Intra-character spacing is one dit; inter-character is three. Two is the
/// split between them, as an autospacing keyer and a decoder take it, for
/// every kind of key.
const LETTER_GAP_DITS: u64 = 2;

/// Quiet, in dits, after a letter's last element at which its word is over.
/// A run takes the word's end as Space, to move between its fields, so it
/// is held near a whole word space of seven, not at the split of five: a
/// pause of five dits between the letters of a call never moves the cursor
/// out of it. A dit short of seven, though, so a word space sent on time
/// always ends the word, rather than half the time, as one judged at
/// exactly seven would.
const WORD_GAP_DITS: u64 = 6;

/// Hold longer than this many dits and a straight key is a dah.
const STRAIGHT_DAH_DITS: u64 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyerMode {
    Straight,
    IambicA,
    #[default]
    IambicB,
    Ultimatic,
}

impl KeyerMode {
    pub fn is_straight(self) -> bool {
        matches!(self, Self::Straight)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paddle {
    Dit,
    Dah,
}

impl Paddle {
    pub fn mark(self) -> char {
        match self {
            Self::Dit => '.',
            Self::Dah => '-',
        }
    }

    #[must_use]
    pub fn flipped(self) -> Self {
        match self {
            Self::Dit => Self::Dah,
            Self::Dah => Self::Dit,
        }
    }

    /// Element length in dits, not counting the trailing space.
    pub fn dits(self) -> u64 {
        match self {
            Self::Dit => 1,
            Self::Dah => 3,
        }
    }
}

/// `[` is dit and `]` is dah, unless `swap` is set.
pub fn paddle_from_bracket(ch: char, swap: bool) -> Option<Paddle> {
    let paddle = match ch {
        '[' => Paddle::Dit,
        ']' => Paddle::Dah,
        _ => return None,
    };
    Some(if swap { paddle.flipped() } else { paddle })
}

/// How many of a letter's elements are kept: more than any character has,
/// and than the eight dits of the error sign. A paddle held down keys on for
/// as long as it is held.
const PATTERN_KEEP: usize = 12;

/// The Morse character being keyed, element by element.
#[derive(Clone, Debug, Default)]
pub struct PaddleDecoder {
    /// The elements keyed so far, a character's or not.
    pattern: String,
    /// The elements so far begin no character. Whatever follows, the letter
    /// is nothing — not the character its first few elements spelled, which
    /// is what dropping the stray element used to make of it: eight dits, the
    /// error sign, came out as a 5.
    invalid: bool,
}

impl PaddleDecoder {
    /// The elements keyed so far, the first [`PATTERN_KEEP`] of them.
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    pub fn push(&mut self, paddle: Paddle) {
        if self.pattern.len() < PATTERN_KEEP {
            self.pattern.push(paddle.mark());
        }
        self.invalid |= !is_morse_code_prefix(&self.pattern);
    }

    /// End the letter: what it decodes to, if it is one, and a clean slate.
    #[must_use = "a decoded letter that is not used is a letter lost"]
    pub fn take_letter(&mut self) -> Option<char> {
        let letter = if self.invalid {
            None
        } else {
            decode_morse_pattern(&self.pattern)
        };
        *self = Self::default();
        letter
    }
}

/// Held-paddle state for an electronic keyer: squeeze and hold, elements
/// come out at the session WPM until you let go.
#[derive(Clone, Debug)]
pub struct PaddleKeyer {
    mode: KeyerMode,
    dit_held: bool,
    dah_held: bool,
    /// First paddle that went down in this hold, so an iambic squeeze starts
    /// with the side you closed first.
    lead: Option<Paddle>,
    /// Most recently pressed paddle that is still down. Ultimatic uses this.
    last_pressed: Option<Paddle>,
    last_sent: Option<Paddle>,
    sending: Option<Paddle>,
    dit_mem: bool,
    dah_mem: bool,
    straight_down_at: Option<u64>,
}

impl Default for PaddleKeyer {
    fn default() -> Self {
        Self::with_mode(KeyerMode::default())
    }
}

impl PaddleKeyer {
    pub fn with_mode(mode: KeyerMode) -> Self {
        Self {
            mode,
            dit_held: false,
            dah_held: false,
            lead: None,
            last_pressed: None,
            last_sent: None,
            sending: None,
            dit_mem: false,
            dah_mem: false,
            straight_down_at: None,
        }
    }

    pub fn mode(&self) -> KeyerMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: KeyerMode) {
        self.mode = mode;
        self.reset();
    }

    pub fn any_held(&self) -> bool {
        self.dit_held || self.dah_held
    }

    /// Whether an element is owed: a paddle tapped while another was
    /// sounding, which the keyer sends next.
    pub fn any_remembered(&self) -> bool {
        self.dit_mem || self.dah_mem
    }

    fn held(&self, paddle: Paddle) -> bool {
        match paddle {
            Paddle::Dit => self.dit_held,
            Paddle::Dah => self.dah_held,
        }
    }

    fn set_held(&mut self, paddle: Paddle, on: bool) {
        match paddle {
            Paddle::Dit => self.dit_held = on,
            Paddle::Dah => self.dah_held = on,
        }
    }

    fn set_mem(&mut self, paddle: Paddle, on: bool) {
        match paddle {
            Paddle::Dit => self.dit_mem = on,
            Paddle::Dah => self.dah_mem = on,
        }
    }

    /// A paddle closed at `now_ms`. A straight key is timed from the moment
    /// it closes, so the time is not optional.
    pub fn press(&mut self, paddle: Paddle, now_ms: u64) {
        let was_up = !self.held(paddle);
        let was_any = self.any_held();
        if self.mode.is_straight() && !was_any {
            self.straight_down_at = Some(now_ms);
        }
        self.set_held(paddle, true);
        if !was_any {
            self.lead = Some(paddle);
        }
        self.last_pressed = Some(paddle);
        if self.mode.is_straight() || !was_up {
            return;
        }
        // A newly closed paddle during the opposite element is remembered once.
        // Iambic A only latches this edge; Iambic B also latches "already held"
        // at the start of the next element.
        if self.sending == Some(paddle.flipped()) {
            self.set_mem(paddle, true);
        }
    }

    pub fn release(&mut self, paddle: Paddle) {
        self.set_held(paddle, false);
        if self.last_pressed == Some(paddle) {
            self.last_pressed = if self.dit_held {
                Some(Paddle::Dit)
            } else if self.dah_held {
                Some(Paddle::Dah)
            } else {
                None
            };
        }
        if !self.any_held() {
            self.lead = None;
        }
    }

    /// Classify a completed straight-key hold. The contact must already be up.
    pub fn take_straight(&mut self, now_ms: u64, dit_ms: u64) -> Option<Paddle> {
        if !self.mode.is_straight() || self.any_held() {
            return None;
        }
        let start = self.straight_down_at.take()?;
        let duration = now_ms.saturating_sub(start);
        Some(if duration < dit_ms.saturating_mul(STRAIGHT_DAH_DITS) {
            Paddle::Dit
        } else {
            Paddle::Dah
        })
    }

    /// A tap of the opposite paddle inserts one remembered element even
    /// while the other paddle is still held, in every mode, as a Curtis
    /// keyer, a WinKeyer or a K3 does it: that is how F, L, Y and Q are
    /// sent. It has to win over the "held paddle repeats" rule below.
    fn memory_override(&self) -> Option<Paddle> {
        if self.dit_held && self.dah_mem {
            Some(Paddle::Dah)
        } else if self.dah_held && self.dit_mem {
            Some(Paddle::Dit)
        } else {
            None
        }
    }

    /// The element to send at the next slot. None means the paddles are up and
    /// no memory is waiting.
    pub fn next_element(&mut self) -> Option<Paddle> {
        if self.mode.is_straight() {
            return None;
        }
        let pick = if self.dit_held && self.dah_held {
            match self.mode {
                KeyerMode::Ultimatic => self.last_pressed.or(self.lead).unwrap_or(Paddle::Dit),
                KeyerMode::IambicA | KeyerMode::IambicB => self
                    .last_sent
                    .map(Paddle::flipped)
                    .or(self.lead)
                    .unwrap_or(Paddle::Dit),
                KeyerMode::Straight => return None,
            }
        } else if let Some(paddle) = self.memory_override() {
            paddle
        } else if self.dit_held {
            Paddle::Dit
        } else if self.dah_held {
            Paddle::Dah
        } else if self.dit_mem {
            Paddle::Dit
        } else if self.dah_mem {
            Paddle::Dah
        } else {
            // Idle. The alternation belongs to one squeeze: the next one
            // starts from whichever paddle closes first, not from where this
            // one happened to leave off.
            self.sending = None;
            self.last_sent = None;
            return None;
        };
        self.set_mem(pick, false);
        self.last_sent = Some(pick);
        self.sending = Some(pick);
        if self.mode == KeyerMode::IambicB && self.held(pick.flipped()) {
            self.set_mem(pick.flipped(), true);
        }
        Some(pick)
    }

    pub fn reset(&mut self) {
        let mode = self.mode;
        *self = Self::with_mode(mode);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brackets_map_to_dit_and_dah() {
        assert_eq!(paddle_from_bracket('[', false), Some(Paddle::Dit));
        assert_eq!(paddle_from_bracket(']', false), Some(Paddle::Dah));
        assert_eq!(paddle_from_bracket('[', true), Some(Paddle::Dah));
        assert_eq!(paddle_from_bracket(']', true), Some(Paddle::Dit));
        assert_eq!(paddle_from_bracket('A', false), None);
    }

    /// A decoder with `paddles` keyed into it.
    fn keyed(paddles: &[Paddle]) -> PaddleDecoder {
        let mut decoder = PaddleDecoder::default();
        for paddle in paddles {
            decoder.push(*paddle);
        }
        decoder
    }

    #[test]
    fn a_letter_is_its_elements_and_then_a_clean_slate() {
        let mut decoder = keyed(&[Paddle::Dah, Paddle::Dit, Paddle::Dah]);
        assert_eq!(decoder.take_letter(), Some('K'));
        assert!(decoder.pattern().is_empty());
        assert_eq!(decoder.take_letter(), None, "nothing keyed is no letter");
    }

    /// A pattern that leaves the table is no letter. Dropping the element
    /// that left it used to turn the error sign into a 5, and -.-.-- into C.
    #[test]
    fn a_pattern_that_is_no_character_is_no_letter() {
        let mut error_sign = keyed(&[Paddle::Dit; 8]);
        assert!(!error_sign.pattern().is_empty());
        assert_eq!(error_sign.take_letter(), None);
        assert!(error_sign.pattern().is_empty());

        use Paddle::{Dah, Dit};
        let mut stray = keyed(&[Dah, Dit, Dah, Dit, Dah, Dah]);
        assert_eq!(stray.take_letter(), None);
        // And the next letter is decoded afresh.
        let mut next = stray;
        next.push(Dit);
        assert_eq!(next.take_letter(), Some('E'));
        assert_eq!(keyed(&[Dah, Dit, Dah, Dit]).take_letter(), Some('C'));
    }

    #[test]
    fn dit_ms_follows_paris() {
        assert_eq!(dit_ms_for_wpm(20.0), 60);
        assert_eq!(dit_ms_for_wpm(12.0), 100);
        assert!(dit_ms_for_wpm(0.0) >= 1);
    }

    #[test]
    fn holding_dah_keeps_producing_dahs() {
        let mut keyer = PaddleKeyer::default();
        keyer.press(Paddle::Dah, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.release(Paddle::Dah);
        assert_eq!(keyer.next_element(), None);
    }

    #[test]
    fn a_new_squeeze_starts_with_the_paddle_closed_first() {
        let mut keyer = PaddleKeyer::default();
        // One dit, sent and finished; the keyer goes idle.
        keyer.press(Paddle::Dit, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        keyer.release(Paddle::Dit);
        assert_eq!(keyer.next_element(), None);
        // A fresh squeeze, dit first. The old element must not decide it: it
        // used to be flipped into a dah, sending the squeeze backwards.
        keyer.press(Paddle::Dit, 0);
        keyer.press(Paddle::Dah, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
    }

    #[test]
    fn squeezing_both_paddles_alternates() {
        let mut keyer = PaddleKeyer::default();
        keyer.press(Paddle::Dit, 0);
        keyer.press(Paddle::Dah, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
    }

    #[test]
    fn iambic_a_stops_when_the_squeeze_is_released() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::IambicA);
        keyer.press(Paddle::Dah, 0);
        keyer.press(Paddle::Dit, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.release(Paddle::Dah);
        keyer.release(Paddle::Dit);
        assert_eq!(keyer.next_element(), None);
    }

    #[test]
    fn iambic_b_adds_the_opposite_after_a_squeeze_release() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::IambicB);
        keyer.press(Paddle::Dah, 0);
        keyer.press(Paddle::Dit, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.release(Paddle::Dah);
        keyer.release(Paddle::Dit);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), None);
    }

    #[test]
    fn iambic_a_remembers_a_tap_during_the_opposite_element() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::IambicA);
        keyer.press(Paddle::Dah, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.press(Paddle::Dit, 0);
        keyer.release(Paddle::Dit);
        keyer.release(Paddle::Dah);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), None);
    }

    /// Hold one paddle and tap the other during an element: the tap is sent
    /// next, then the held paddle carries on, in Iambic A and B alike. It
    /// used to wait for both paddles to open, at the end of the letter.
    #[test]
    fn iambic_sends_a_tap_next_while_the_other_paddle_is_held() {
        for mode in [KeyerMode::IambicA, KeyerMode::IambicB] {
            let mut keyer = PaddleKeyer::with_mode(mode);
            keyer.press(Paddle::Dit, 0);
            assert_eq!(keyer.next_element(), Some(Paddle::Dit), "{mode:?}");
            keyer.press(Paddle::Dah, 0);
            keyer.release(Paddle::Dah);
            assert_eq!(keyer.next_element(), Some(Paddle::Dah), "{mode:?}");
            assert_eq!(keyer.next_element(), Some(Paddle::Dit), "{mode:?}");

            let mut keyer = PaddleKeyer::with_mode(mode);
            keyer.press(Paddle::Dah, 0);
            assert_eq!(keyer.next_element(), Some(Paddle::Dah), "{mode:?}");
            keyer.press(Paddle::Dit, 0);
            keyer.release(Paddle::Dit);
            assert_eq!(keyer.next_element(), Some(Paddle::Dit), "{mode:?}");
            assert_eq!(keyer.next_element(), Some(Paddle::Dah), "{mode:?}");
        }
    }

    #[test]
    fn ultimatic_repeats_the_last_paddle_instead_of_alternating() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Ultimatic);
        keyer.press(Paddle::Dah, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.press(Paddle::Dit, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        keyer.release(Paddle::Dit);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.release(Paddle::Dah);
        assert_eq!(keyer.next_element(), None);
    }

    #[test]
    fn ultimatic_sends_x_by_squeezing_the_middle_dits() {
        // X is -..- : dah, squeeze dit for the two dits, release dit for the
        // last dah. Online tools that alternate on squeeze send C instead.
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Ultimatic);
        let mut decoder = PaddleDecoder::default();
        keyer.press(Paddle::Dah, 0);
        decoder.push(keyer.next_element().unwrap());
        keyer.press(Paddle::Dit, 0);
        decoder.push(keyer.next_element().unwrap());
        decoder.push(keyer.next_element().unwrap());
        keyer.release(Paddle::Dit);
        decoder.push(keyer.next_element().unwrap());
        keyer.release(Paddle::Dah);
        assert_eq!(decoder.take_letter(), Some('X'));
    }

    #[test]
    fn ultimatic_sends_p_by_squeezing_the_middle_dahs() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Ultimatic);
        let mut decoder = PaddleDecoder::default();
        keyer.press(Paddle::Dit, 0);
        decoder.push(keyer.next_element().unwrap());
        keyer.press(Paddle::Dah, 0);
        decoder.push(keyer.next_element().unwrap());
        decoder.push(keyer.next_element().unwrap());
        keyer.release(Paddle::Dah);
        decoder.push(keyer.next_element().unwrap());
        keyer.release(Paddle::Dit);
        assert_eq!(decoder.take_letter(), Some('P'));
    }

    #[test]
    fn ultimatic_a_tap_inserts_one_opposite_then_the_held_paddle_resumes() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Ultimatic);
        keyer.press(Paddle::Dah, 0);
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
        keyer.press(Paddle::Dit, 0);
        keyer.release(Paddle::Dit);
        assert_eq!(keyer.next_element(), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), Some(Paddle::Dah));
    }

    #[test]
    fn a_short_straight_press_is_a_dit() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Straight);
        keyer.press(Paddle::Dit, 0);
        keyer.release(Paddle::Dit);
        assert_eq!(keyer.take_straight(50, 60), Some(Paddle::Dit));
        assert_eq!(keyer.next_element(), None);
    }

    #[test]
    fn a_long_straight_press_is_a_dah() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Straight);
        keyer.press(Paddle::Dah, 10);
        keyer.release(Paddle::Dah);
        assert_eq!(keyer.take_straight(200, 60), Some(Paddle::Dah));
    }

    #[test]
    fn either_bracket_is_the_straight_key_contact() {
        let mut keyer = PaddleKeyer::with_mode(KeyerMode::Straight);
        keyer.press(Paddle::Dit, 0);
        keyer.press(Paddle::Dah, 20);
        keyer.release(Paddle::Dit);
        assert!(keyer.any_held());
        assert_eq!(keyer.take_straight(200, 60), None);
        keyer.release(Paddle::Dah);
        assert_eq!(keyer.take_straight(200, 60), Some(Paddle::Dah));
    }
}
