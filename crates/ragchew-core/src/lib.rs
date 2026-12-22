//! A ragchew in CW, as text: two bots talking, or you and a bot.
//!
//! Three layers, so that no writer can get a fact wrong:
//!
//! 1. A machine that holds what each operator has copied and decides what
//!    they say next, as [`Act`]s.
//! 2. A [`Composer`] that words those acts, writing [`Slot`]s where facts go.
//!    [`Templates`] does it from a phrase bank and needs no model.
//! 3. [`parse_over`], which reads what was sent. Bots read each other through
//!    it as well, so a bot knows only what it copied.
//!
//! The crate does no I/O and keeps no time, and it needs only `alloc`. The
//! host drives it, the same way on any platform:
//!
//! ```
//! use ragchew_core::{Next, Qso, Rng, Station, Step, Templates};
//!
//! let mut rng = Rng::new(7);
//! let (a, b) = (Station::random(&mut rng), Station::random(&mut rng));
//! let mut qso = Qso::listen(a, b, Templates::new(), 7);
//! loop {
//!     match qso.next() {
//!         Next::Compose => while qso.compose(32) == Step::More {},
//!         Next::Send { from, text } => {
//!             println!("{text}");
//!             qso.sent(from);
//!         }
//!         Next::YourOver => unreachable!("nobody here is you"),
//!         Next::Done => break,
//!     }
//! }
//! ```

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod act;
mod composer;
mod copy;
mod glossary;
mod parser;
mod phrases;
mod planner;
mod qso;
mod rng;
mod slot;
mod station;
mod tables;
mod templates;
mod topic;

pub use act::Act;
pub use composer::{
    Brief, Composer, Fault, MAX_OVER_CHARS, Step, check, check_form, check_part, sendable,
};
pub use copy::{char_of as morse_char, code_of as morse_code};
pub use glossary::{GLOSSARY, NOT_FOR_BOTS, fit_for_free_talk, free_talk_words, meaning};
pub use parser::{Over, chatter, looks_like_call, parse_over};
pub use phrases::bank_phrases;
pub use qso::{Line, Next, Qso, Side};
pub use rng::Rng;
pub use slot::{Piece, Slot, Slots, delexicalise, filled, pieces};
pub use station::{Station, Style, Talk};
pub use templates::{Part, Phrasings, Templates, is_wide_gap, join_parts};
pub use topic::{Facts, Topic, Topics};
