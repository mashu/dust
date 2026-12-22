//! Slots: where a fact goes in an over.
//!
//! A writer never spells a callsign, a name or a report. It writes
//! `NAME {MY_NAME} {MY_NAME}` and the value goes in afterwards, from what the
//! station knows. So no writer can invent a fact, and a language model need
//! only learn where facts go.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::topic::{Facts, Topic};

/// A place in an over for something the station knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// `{MY_CALL}`.
    MyCall,
    /// `{HIS_CALL}`, as copied.
    HisCall,
    /// `{GREETING}`: `GM`, `GA` or `GE` by the station's own hour.
    Greeting,
    /// `{MY_NAME}` and the like: the station's own fact, and for
    /// [`Topic::Report`] the report it gives.
    Mine(Topic),
    /// `{HIS_NAME}` and the like: as copied, never as it really is.
    His(Topic),
}

impl Slot {
    /// Every slot, in a fixed order.
    pub fn all() -> impl Iterator<Item = Self> {
        [Self::MyCall, Self::HisCall, Self::Greeting]
            .into_iter()
            .chain(Topic::ALL.into_iter().map(Self::Mine))
            .chain(Topic::ALL.into_iter().map(Self::His))
    }

    /// The slot as it is written in an over: `{MY_NAME}`.
    pub fn written(self) -> String {
        match self {
            Self::MyCall => "{MY_CALL}".to_string(),
            Self::HisCall => "{HIS_CALL}".to_string(),
            Self::Greeting => "{GREETING}".to_string(),
            Self::Mine(topic) => format!("{{MY_{}}}", topic.slot_name()),
            Self::His(topic) => format!("{{HIS_{}}}", topic.slot_name()),
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "MY_CALL" => Some(Self::MyCall),
            "HIS_CALL" => Some(Self::HisCall),
            "GREETING" => Some(Self::Greeting),
            _ => {
                if let Some(topic) = name.strip_prefix("MY_") {
                    Topic::from_slot_name(topic).map(Self::Mine)
                } else {
                    let topic = name.strip_prefix("HIS_")?;
                    Topic::from_slot_name(topic).map(Self::His)
                }
            }
        }
    }
}

/// Everything a station can put in a slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slots {
    /// Its own call.
    pub my_call: String,
    /// The other station's call, once copied.
    pub his_call: Option<String>,
    /// The greeting of its hour.
    pub greeting: String,
    /// Its own facts, with the report it gives.
    pub mine: Facts,
    /// What it has copied of the other.
    pub his: Facts,
}

impl Slots {
    /// The value of `slot`, if the station has one.
    pub fn value(&self, slot: Slot) -> Option<&str> {
        match slot {
            Slot::MyCall => Some(&self.my_call),
            Slot::HisCall => self.his_call.as_deref(),
            Slot::Greeting => Some(&self.greeting),
            Slot::Mine(topic) => self.mine.get(topic),
            Slot::His(topic) => self.his.get(topic),
        }
    }
}

/// A run of an over: plain text, a slot, or a brace that names no slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    /// Plain text.
    Text(&'a str),
    /// A slot.
    Slot(Slot),
    /// A brace that names no slot.
    Broken,
}

/// An over, cut at its slots.
pub fn pieces(mut text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    while !text.is_empty() {
        let Some(open) = text.find('{') else {
            out.push(Piece::Text(text));
            break;
        };
        if open > 0 {
            out.push(Piece::Text(&text[..open]));
        }
        let rest = &text[open + 1..];
        let Some(close) = rest.find('}') else {
            out.push(Piece::Broken);
            break;
        };
        out.push(Slot::from_name(&rest[..close]).map_or(Piece::Broken, Piece::Slot));
        text = &rest[close + 1..];
    }
    out
}

/// `written`, an over in slot form, as it goes on the air: every slot
/// filled from `slots` and the words a space apart; and for each of its
/// characters the slot it came from, if it came from one. That is what a
/// listener would have to work out from the words around, and here it is
/// known. `None` if a slot has no value or a brace names no slot.
pub fn filled(written: &str, slots: &Slots) -> Option<(String, Vec<Option<Slot>>)> {
    let mut raw: Vec<(char, Option<Slot>)> = Vec::new();
    for piece in pieces(written) {
        match piece {
            Piece::Text(text) => raw.extend(text.chars().map(|c| (c, None))),
            Piece::Slot(slot) => {
                raw.extend(slots.value(slot)?.chars().map(|c| (c, Some(slot))));
            }
            Piece::Broken => return None,
        }
    }
    let (mut text, mut from) = (String::new(), Vec::new());
    let mut gap = false;
    for (c, slot) in raw {
        if c.is_whitespace() {
            gap = !text.is_empty();
            continue;
        }
        if gap {
            text.push(' ');
            from.push(None);
            gap = false;
        }
        text.push(c);
        from.push(slot);
    }
    Some((text, from))
}

/// The slots `text` uses.
pub(crate) fn slots_in(text: &str) -> impl Iterator<Item = Slot> + '_ {
    pieces(text).into_iter().filter_map(|piece| match piece {
        Piece::Slot(slot) => Some(slot),
        _ => None,
    })
}

/// `text` as a station copied it, with what it knows turned back into slots:
/// the form a model reads, so that it learns where facts go and never what
/// they are.
pub fn delexicalise(text: &str, slots: &Slots) -> String {
    let mut known: Vec<(Vec<&str>, Slot)> = Vec::new();
    let values = Slot::all().filter(|slot| *slot != Slot::Greeting);
    for slot in values {
        if let Some(value) = slots.value(slot) {
            let words: Vec<&str> = value.split_whitespace().collect();
            if !words.is_empty() {
                known.push((words, slot));
            }
        }
    }
    // The longest first, so `NEW YORK` is not read as `NEW`; theirs before
    // its own, since it is theirs that an over it heard is full of.
    known.sort_by_key(|(words, slot)| {
        (
            core::cmp::Reverse(words.len()),
            !matches!(slot, Slot::His(_) | Slot::HisCall),
        )
    });
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut at = 0;
    while at < words.len() {
        if let Some((value, slot)) = known.iter().find(|(v, _)| words[at..].starts_with(v)) {
            out.push(slot.written());
            at += value.len();
        } else {
            out.push(words[at].to_string());
            at += 1;
        }
    }
    out.join(" ")
}
