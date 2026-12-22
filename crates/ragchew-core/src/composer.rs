//! The writer's contract, and the check every over passes on its way out.

use alloc::string::String;
use alloc::vec::Vec;

use crate::act::Act;
use crate::parser::parse_over;
use crate::slot::{Piece, Slot, Slots, pieces, slots_in};
use crate::station::Style;
use crate::topic::{Topic, Topics};

/// The longest over that goes on the air, in characters.
pub const MAX_OVER_CHARS: usize = 900;

/// How an over may end.
const ENDINGS: &[&str] = &["K", "KN", "BK", "AR", "+", "SK", "TU", "E", "CL"];

/// Whether Morse has a code for `c`, or it is a space. The same alphabet as
/// Dust's `morse_for`.
pub const fn sendable(c: char) -> bool {
    matches!(c, 'A'..='Z' | '0'..='9' | '/' | '=' | '+' | '?' | ',' | '.' | ' ')
}

/// Whether writing has finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// There is more to write: call again.
    More,
    /// The over is written.
    Done,
}

/// What a writer is asked to word.
#[derive(Clone, Copy, Debug)]
pub struct Brief<'a> {
    /// What the over is to do, in order.
    pub acts: &'a [Act],
    /// How the station sends.
    pub style: Style,
    /// The last over this station copied, as it copied it.
    pub heard: &'a str,
    /// What the station has to fill slots with: a writer uses one only if
    /// it holds a value.
    pub slots: &'a Slots,
}

/// A writer. The machine calls [`Self::begin`] once for each over, then
/// [`Self::write`] until it says [`Step::Done`], then [`Self::take`], so that
/// a slow writer can be run a little at a time.
pub trait Composer {
    /// Start an over. `seed` decides everything the writer leaves to chance.
    fn begin(&mut self, brief: &Brief<'_>, seed: u64);
    /// Write up to `chars` more characters.
    fn write(&mut self, chars: usize) -> Step;
    /// The over as written, slots unfilled.
    fn take(&mut self) -> String;
}

/// Why an over was turned back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Nothing was written.
    Empty,
    /// More than [`MAX_OVER_CHARS`].
    TooLong,
    /// A brace that names no slot.
    BrokenSlot,
    /// A slot the station has no value for.
    Unfilled(Slot),
    /// A character with no Morse code.
    Unsendable(char),
    /// An act that was to be said and was not.
    Dropped(Act),
    /// It does not end the way an over ends.
    NoEnding,
    /// It states this topic and was not asked to, or states it wrongly.
    Claims(Topic),
    /// It asks about this topic and was not asked to.
    Asks(Topic),
    /// It says goodbye and was not asked to.
    Closes,
    /// It calls CQ or QRZ and was not asked to.
    Calls,
    /// It holds a callsign that is neither station's.
    StrayCall,
}

/// Check `written` against `brief` and fill its slots: the over as it goes on
/// the air, or what is wrong with it. An over has to be well formed, and it may
/// say only what the machine asked for: the parser reads it the way a listener
/// would, and any fact, question, goodbye or callsign it finds that was not
/// asked for turns it back.
pub fn check(written: &str, brief: &Brief<'_>) -> Result<String, Fault> {
    let over = check_form(written, brief)?;
    check_claims(&over, brief)?;
    Ok(over)
}

/// Whether every word of `read` is in `real`, so that a value a parser cut
/// short still counts and one it made longer does not. `100 W` and `100W` are
/// one value.
fn same_value(read: &str, real: &str) -> bool {
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    squeezed(read) == squeezed(real)
        || read
            .split_whitespace()
            .all(|word| real.split_whitespace().any(|w| w == word))
}

/// Whether a parser's reading of the filled over `over` stays inside `brief`.
fn check_claims(over: &str, brief: &Brief<'_>) -> Result<(), Fault> {
    let (mut told, mut asked) = (Topics::default(), Topics::default());
    let (mut cq, mut qrz, mut goodbye) = (false, false, false);
    for act in brief.acts {
        match act {
            Act::Tell(topic) | Act::Again(topic) => told.insert(*topic),
            Act::Ask(topic) | Act::Wonder(topic) => asked.insert(*topic),
            Act::Cq => cq = true,
            Act::Qrz => qrz = true,
            Act::Excuse | Act::Farewell | Act::SignOff | Act::Final => goodbye = true,
            _ => {}
        }
    }
    let read = parse_over(over);
    for (topic, value) in read.facts.iter() {
        let real = brief.slots.mine.get(topic).unwrap_or("");
        if !told.contains(topic) || !same_value(value, real) {
            return Err(Fault::Claims(topic));
        }
    }
    if let Some(topic) = read.asks.iter().find(|t| !asked.contains(*t)) {
        return Err(Fault::Asks(topic));
    }
    if read.closing && !goodbye {
        return Err(Fault::Closes);
    }
    if (read.cq && !cq) || (read.qrz && !qrz) {
        return Err(Fault::Calls);
    }
    let is_known = |word: &str| {
        word == brief.slots.my_call
            || brief.slots.his_call.as_deref() == Some(word)
            || brief
                .slots
                .mine
                .iter()
                .chain(brief.slots.his.iter())
                .any(|(_, value)| value.split_whitespace().any(|w| w == word))
    };
    if read
        .calls
        .iter()
        .chain(&read.to)
        .chain(&read.from)
        .any(|call| !is_known(call))
    {
        return Err(Fault::StrayCall);
    }
    Ok(())
}

/// Check `written`, the words of one `act` in slot form, on its own: every
/// slot has a value, the fact the act is for is there, and a listener reads
/// nothing in it but what the act is for. What a writer can check of a gap
/// before the whole over is put together and goes through [`check`].
pub fn check_part(written: &str, act: Act, slots: &Slots) -> Result<(), Fault> {
    let mut filled = String::with_capacity(written.len());
    for piece in pieces(written) {
        match piece {
            Piece::Text(text) => filled.push_str(text),
            Piece::Slot(slot) => filled.push_str(slots.value(slot).ok_or(Fault::Unfilled(slot))?),
            Piece::Broken => return Err(Fault::BrokenSlot),
        }
    }
    if filled.trim().is_empty() {
        return Err(Fault::Empty);
    }
    if let Some(slot) = act.needs()
        && !slots_in(written).any(|used| used == slot)
    {
        return Err(Fault::Dropped(act));
    }
    let brief = Brief {
        acts: &[act],
        style: Style::default(),
        heard: "",
        slots,
    };
    check_claims(&filled, &brief)
}

/// The part of [`check`] that looks only at the form of an over: its alphabet,
/// its slots, the acts that need a fact, its ending and its length.
pub fn check_form(written: &str, brief: &Brief<'_>) -> Result<String, Fault> {
    let mut filled = String::with_capacity(written.len());
    for piece in pieces(written) {
        match piece {
            Piece::Text(text) => {
                if let Some(bad) = text.chars().find(|c| !sendable(*c)) {
                    return Err(Fault::Unsendable(bad));
                }
                filled.push_str(text);
            }
            Piece::Slot(slot) => {
                filled.push_str(brief.slots.value(slot).ok_or(Fault::Unfilled(slot))?);
            }
            Piece::Broken => return Err(Fault::BrokenSlot),
        }
    }
    let over = filled.split_whitespace().collect::<Vec<_>>().join(" ");
    if over.is_empty() {
        return Err(Fault::Empty);
    }
    if over.len() > MAX_OVER_CHARS {
        return Err(Fault::TooLong);
    }
    for act in brief.acts {
        if let Some(slot) = act.needs()
            && !slots_in(written).any(|used| used == slot)
        {
            return Err(Fault::Dropped(*act));
        }
    }
    let last = over.rsplit(' ').next().unwrap_or("");
    if !ENDINGS.contains(&last) {
        return Err(Fault::NoEnding);
    }
    Ok(over)
}
