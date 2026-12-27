//! A paddle that is a MIDI device: a key wired to a small USB adapter that
//! sends a note as each contact closes, and ends it as the contact opens.
//!
//! The adapter only says which contact moved. The elements are the keyer's
//! ([`super::Keyer`]), as they are for a paddle on the keyboard's keys.
//!
//! No standard says which notes a paddle sends, and each project picked its
//! own. Those published are read as they come ([`KNOWN_PADDLES`]); a paddle
//! on any other notes is taught, by pressing its dit and then its dah.

use serde::{Deserialize, Serialize};

use super::Paddle;

/// The highest note a MIDI message can name.
const NOTE_MAX: u8 = 127;

/// A paddle's contact moving, as a MIDI message says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiNote {
    pub note: u8,
    /// The contact closed, rather than opened.
    pub on: bool,
}

impl MidiNote {
    /// The note `message` starts or ends, on whatever channel; none for a
    /// message of any other kind. A note started at no velocity is one
    /// ended, as the MIDI standard has it and many devices send it.
    pub fn read(message: &[u8]) -> Option<Self> {
        let [status, note, velocity, ..] = *message else {
            return None;
        };
        if note > NOTE_MAX || velocity > NOTE_MAX {
            return None;
        }
        let on = match status & 0xf0 {
            0x90 => velocity > 0,
            0x80 => false,
            _ => return None,
        };
        Some(Self { note, on })
    }
}

/// The notes a paddle sends, one for each contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiNotes {
    pub dit: u8,
    pub dah: u8,
}

impl MidiNotes {
    /// Whether a paddle can send these: two notes there are, and not one
    /// for both contacts.
    pub fn valid(self) -> bool {
        self.dit != self.dah && self.dit <= NOTE_MAX && self.dah <= NOTE_MAX
    }

    /// The contact `note` is, if it is one of the two.
    fn contact(self, note: u8) -> Option<Paddle> {
        if note == self.dit {
            Some(Paddle::Dit)
        } else if note == self.dah {
            Some(Paddle::Dah)
        } else {
            None
        }
    }
}

/// The notes published paddles send, no note a dit in one and a dah in
/// another:
///
/// - 1 and 2: the Vail adapter passing its paddles through, and DF7CB's
///   Digispark keyer.
/// - 20 and 21: HaliKey MIDI, as its guide suggests.
/// - 69 and 70: the RP2350 interface by HAMHOBBY.PL, and whatever is built
///   to the notes it publishes.
const KNOWN_PADDLES: [MidiNotes; 3] = [
    MidiNotes { dit: 1, dah: 2 },
    MidiNotes { dit: 20, dah: 21 },
    MidiNotes { dit: 69, dah: 70 },
];

/// The note a Vail adapter sends for a straight key, the dit's contact here:
/// a straight key is either.
const STRAIGHT_KEY_NOTE: u8 = 0;

/// The contact `note` is: as `taught`, and nothing else then, or for a
/// paddle nobody has taught, as the published ones have it.
pub fn midi_contact(note: u8, taught: Option<MidiNotes>) -> Option<Paddle> {
    match taught {
        Some(notes) => notes.contact(note),
        None if note == STRAIGHT_KEY_NOTE => Some(Paddle::Dit),
        None => KNOWN_PADDLES
            .into_iter()
            .find_map(|notes| notes.contact(note)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(note: u8) -> Option<MidiNote> {
        Some(MidiNote { note, on: true })
    }

    fn off(note: u8) -> Option<MidiNote> {
        Some(MidiNote { note, on: false })
    }

    #[test]
    fn a_note_starts_and_ends_on_any_channel() {
        assert_eq!(MidiNote::read(&[0x90, 69, 100]), on(69));
        assert_eq!(MidiNote::read(&[0x80, 69, 0]), off(69));
        assert_eq!(MidiNote::read(&[0x9f, 1, 127]), on(1));
        assert_eq!(MidiNote::read(&[0x8f, 1, 64]), off(1));
    }

    /// Many devices end a note by starting it at no velocity: read as a
    /// start, the contact would never open and the keyer key on and on.
    #[test]
    fn a_note_started_at_no_velocity_is_ended() {
        assert_eq!(MidiNote::read(&[0x90, 70, 0]), off(70));
    }

    #[test]
    fn a_message_that_is_no_note_says_nothing() {
        for message in [
            &[][..],
            &[0x90],
            &[0x90, 69],
            // A controller, a program, the clock, and a system message.
            &[0xb0, 0, 0],
            &[0xc0, 0],
            &[0xf8],
            &[0xf0, 0x7e, 0x7f, 0xf7],
            // Not data bytes at all.
            &[0x90, 0x90, 1],
            &[0x90, 1, 0x90],
        ] {
            assert_eq!(MidiNote::read(message), None, "{message:?}");
        }
    }

    #[test]
    fn the_published_paddles_key_as_they_come() {
        for notes in KNOWN_PADDLES {
            assert!(notes.valid());
            assert_eq!(midi_contact(notes.dit, None), Some(Paddle::Dit));
            assert_eq!(midi_contact(notes.dah, None), Some(Paddle::Dah));
        }
        assert_eq!(midi_contact(0, None), Some(Paddle::Dit), "a straight key");
        assert_eq!(midi_contact(60, None), None);
    }

    /// Taught, only the notes taught key: a paddle that sends 1 for its dah
    /// is not also read as the one that sends it for its dit.
    #[test]
    fn a_paddle_taught_keys_by_its_own_notes_alone() {
        let taught = Some(MidiNotes { dit: 0, dah: 1 });
        assert_eq!(midi_contact(0, taught), Some(Paddle::Dit));
        assert_eq!(midi_contact(1, taught), Some(Paddle::Dah));
        for note in [2, 20, 21, 69, 70] {
            assert_eq!(midi_contact(note, taught), None, "{note}");
        }
    }

    #[test]
    fn one_note_is_not_two_contacts() {
        assert!(!MidiNotes { dit: 60, dah: 60 }.valid());
        assert!(!MidiNotes { dit: 128, dah: 1 }.valid());
        assert!(!MidiNotes { dit: 1, dah: 255 }.valid());
        assert!(MidiNotes { dit: 127, dah: 0 }.valid());
    }
}
