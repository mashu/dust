//! Reading an over: what a station gets out of what it copied.
//!
//! Rules, not a model. Bots read each other through this too, so that a bot
//! knows only what it copied, and a word lost to fading is a word it can ask
//! for again.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::glossary::meaning;
use crate::topic::{Facts, Topic, Topics};

/// What one over said, as far as it could be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Over {
    /// The call before `DE`.
    pub to: Option<String>,
    /// The call after `DE`.
    pub from: Option<String>,
    /// Every call seen outside a fact.
    pub calls: Vec<String>,
    /// It holds a CQ.
    pub cq: bool,
    /// It holds a QRZ.
    pub qrz: bool,
    /// The sender's facts, and under [`Topic::Report`] the report it gives.
    pub facts: Facts,
    /// What the sender asks of the listener.
    pub asks: Topics,
    /// A bare request to send it all again.
    pub again: bool,
    /// It acknowledges the last over.
    pub roger: bool,
    /// It says goodbye.
    pub closing: bool,
    /// It says something beyond the facts and the frame of an over: free
    /// talk, which wants a word in answer.
    pub chatter: bool,
    /// How many words it holds.
    pub words: usize,
    /// How many of them were recognised.
    pub known: usize,
}

impl Over {
    /// Whether anything in it could be read. A few words that mean nothing
    /// to the parser are still somebody talking, and count.
    pub fn understood(&self) -> bool {
        !self.facts.is_empty()
            || !self.asks.is_empty()
            || self.again
            || self.roger
            || self.closing
            || self.cq
            || self.qrz
            || !self.calls.is_empty()
            || self.known > 0
            || self.words >= 3
    }
}

/// Words that end a value: whatever comes next is not part of it.
const STOPS: &[&str] = &[
    "=", "+", "K", "KN", "BK", "AR", "SK", "CL", "DE", "HW", "TNX", "TKS", "TU", "FB", "UFB",
    "PSE", "SRI", "CUAGN", "CUL", "BCNU", "BTU", "SO", "OK", "GM", "GA", "GE", "GN", "R", "RR",
    "HI", "HEE", "WHAT", "CQ", "CU", "CPY", "RPT", "QRL", "QRV", "AA", "AB", "BN", "WA", "WB",
];

/// Words around a value that are not part of it.
const FILLERS: &[&str] = &[
    "HR", "HERE", "IS", "UR", "MY", "ABT", "ABOUT", "THE", "AT", "IN", "NR", "NEAR", "OM", "VIA",
    "TODAY", "NW", "NOW", "THERE", "TRE", "USING", "LIC", "LICENSED", "BEEN", "HAM", "YRS",
    "YEARS", "AS", "ON", "AN", "A", "DR", "INFO", "RUNNING", "HV", "WID",
];

/// Words outside the glossary that still show the sender is talking CW.
const MORE_WORDS: &[&str] = &["=", "+", "RR", "SOLID", "ALL", "HELLO", "THANKS"];

/// Numbers that say goodbye, unless a unit shows they are a quantity.
const GOODBYE_NUMBERS: &[&str] = &["73", "72", "77", "88", "55", "44", "33", "99"];

/// What may follow a number to make it a quantity.
const UNITS: &[&str] = &["DEG", "C", "F", "W", "KW", "YRS", "YEARS", "MIN", "M", "MH"];

/// Whether a number at `at` cannot be part of the value before it. A count of
/// years never is: with a lost `AGE`, `JOB ENGR 55 YRS` is not a job of 55.
fn number_ends_value(words: &[&str], at: usize) -> bool {
    goodbye_number_at(words, at)
        || (GOODBYE_NUMBERS.contains(&words[at])
            && matches!(words.get(at + 1), Some(&("YRS" | "YEARS"))))
}

/// Whether `word` shows the sender is talking CW, whatever they say.
fn is_cw_word(word: &str) -> bool {
    meaning(word).is_some() || MORE_WORDS.contains(&word)
}

/// Whether the word at `at` is a number sent as a goodbye.
fn goodbye_number_at(words: &[&str], at: usize) -> bool {
    GOODBYE_NUMBERS.contains(&words[at])
        && !words.get(at + 1).is_some_and(|next| UNITS.contains(next))
}

/// A report as it was sent, with its cut numbers read: `5NN` is `599`.
fn rst_of(word: &str) -> Option<String> {
    let bytes = word.as_bytes();
    let &[r, s, t] = bytes else {
        return None;
    };
    if !(b'1'..=b'5').contains(&r) {
        return None;
    }
    let read = |b: u8| match b {
        b'1'..=b'9' => Some(char::from(b)),
        b'N' => Some('9'),
        b'A' => Some('1'),
        _ => None,
    };
    let mut report = String::new();
    report.push(char::from(r));
    report.push(read(s)?);
    report.push(read(t)?);
    Some(report)
}

/// Whether `word` has the shape of a callsign: a prefix holding a letter, a
/// digit, and a suffix of letters. `5NN`, `100W`, `KX3` and `IC7300` do not.
pub fn looks_like_call(word: &str) -> bool {
    if !(3..=12).contains(&word.len()) {
        return false;
    }
    let Some(main) = word.split('/').max_by_key(|part| part.len()) else {
        return false;
    };
    let Some(digit) = main.rfind(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let (head, tail) = (&main[..digit], &main[digit + 1..]);
    (1..=3).contains(&head.len())
        && head.chars().all(|c| c.is_ascii_alphanumeric())
        && head.chars().any(|c| c.is_ascii_alphabetic())
        && (1..=5).contains(&tail.len())
        && tail.chars().all(|c| c.is_ascii_alphabetic())
}

fn tokens(text: &str) -> Vec<String> {
    let upper = text.to_ascii_uppercase();
    let mut out = Vec::new();
    for chunk in upper.split_whitespace() {
        let mut word = String::new();
        for c in chunk.chars() {
            match c {
                '=' | '?' | '+' => {
                    if !word.is_empty() {
                        out.push(core::mem::take(&mut word));
                    }
                    out.push(c.to_string());
                }
                ',' | '.' | '!' | ';' | ':' | '<' | '>' => {}
                _ => word.push(c),
            }
        }
        if !word.is_empty() {
            out.push(word);
        }
    }
    // `II` only says the next word is a repeat of the last.
    out.retain(|token| token != "II");
    for token in &mut out {
        match token.as_str() {
            "BT" => *token = "=".to_string(),
            "YR" => *token = "UR".to_string(),
            "PLS" => *token = "PSE".to_string(),
            _ => {}
        }
    }
    out
}

/// The topic whose keyword stands at `at`, and how many words the keyword is.
fn field_at(words: &[&str], at: usize) -> Option<(Topic, usize)> {
    let next = words.get(at + 1).copied();
    let after = words.get(at + 2).copied();
    let found = match words[at] {
        "NAME" | "NM" | "OP" | "OPR" => (Topic::Name, 1),
        "QTH" | "LOC" => (Topic::Qth, 1),
        "RIG" | "TRX" | "TX" | "TXRX" | "XCVR" | "XMTR" => (Topic::Rig, 1),
        "PWR" | "POWER" | "RUNNING" => (Topic::Power, 1),
        "ANT" | "ANTENNA" => (Topic::Antenna, 1),
        "WX" | "WEATHER" => (Topic::Weather, 1),
        "AGE" => (Topic::Age, 1),
        "SINCE" => (Topic::Since, 1),
        "HAM" if next == Some("?") || (next == Some("OM") && after == Some("?")) => {
            (Topic::Since, 1)
        }
        "JOB" | "OCC" => (Topic::Job, 1),
        "KEY" => (Topic::Key, 1),
        "QSL" if matches!(next, Some("VIA" | "?" | "INFO")) => (Topic::Qsl, 1),
        "QSL" if next == Some("OK") && after == Some("VIA") => (Topic::Qsl, 2),
        "RST" | "RPRT" | "SIG" | "SIGS" => (Topic::Report, 1),
        _ => return None,
    };
    Some(found)
}

fn starts_something(words: &[&str], at: usize) -> bool {
    STOPS.contains(&words[at])
        || number_ends_value(words, at)
        || rst_of(words[at]).is_some()
        || field_at(words, at).is_some()
}

/// The topic a request to repeat at `at` names, as in `RPT UR QTH`, and where
/// the words after it start.
fn repeat_of(words: &[&str], at: usize) -> Option<(Topic, usize)> {
    let mut next = at + 1;
    while matches!(words.get(next), Some(&("UR" | "MY" | "THE"))) {
        next += 1;
    }
    if next >= words.len() {
        return None;
    }
    let (topic, length) = field_at(words, next)?;
    Some((topic, next + length))
}

/// Whether a value of `topic` being read ends before the word at `at`,
/// `started` saying whether any of it has been read yet.
///
/// CW's own words end a name or a town, and so does anything with a digit in
/// it: a lost `HW` must not make `CPY` part of one, nor a lost `RIG` a `FT891`.
/// A callsign ends a value too, unless the value is a thing that may
/// look like a call, a `K3S` or a `G5RV`, and then only if it is not the first
/// word of the value and `DE` comes next.
fn ends_value(words: &[&str], at: usize, topic: Topic, started: bool) -> bool {
    let word = words[at];
    let joins_next =
        matches!(word, "UR" | "ES") && (at + 1 >= words.len() || starts_something(words, at + 1));
    let plain_words = matches!(topic, Topic::Name | Topic::Qth | Topic::Job);
    let hardware = matches!(topic, Topic::Rig | Topic::Antenna | Topic::Key);
    joins_next
        || starts_something(words, at)
        || (plain_words && is_cw_word(word) && !FILLERS.contains(&word))
        || (plain_words && word.bytes().any(|b| b.is_ascii_digit()))
        || (looks_like_call(word) && (!hardware || (started && words.get(at + 1) == Some(&"DE"))))
}

enum Reading {
    Value(String),
    Asked,
    Nothing,
}

/// Read what follows a report keyword: a report within a few words, or a
/// question.
fn read_report(words: &[&str], start: usize) -> (Reading, usize) {
    let mut at = start;
    while let Some(&word) = words.get(at) {
        if let Some(report) = rst_of(word) {
            return (Reading::Value(report), at + 1);
        }
        match asked_at(words, at) {
            Some(next) => return (Reading::Asked, next),
            None if at >= start + 4 || starts_something(words, at) => {
                return (Reading::Nothing, at);
            }
            None => at += 1,
        }
    }
    (Reading::Nothing, at)
}

const YOURS: &[&str] = &["UR", "URS", "U", "YOU", "YOURS"];

/// Whether `ES UR?`, `ABT U?` or a bare `UR?` starts at `at`: and yours.
fn and_yours_at(words: &[&str], at: usize) -> bool {
    let pronoun = at + usize::from(matches!(words[at], "ES" | "ABT" | "AND"));
    words.get(pronoun).is_some_and(|word| YOURS.contains(word))
        && words.get(pronoun + 1) == Some(&"?")
}

/// A stretch between breaks this long, with this many plain words that are
/// not operators' shorthand, is somebody saying something.
const CHATTER_WORDS: usize = 3;
const CHATTER_PLAIN_WORDS: usize = 1;

/// Whether some stretch between breaks is free talk: no fact, question about
/// one, report or callsign in it, and plain words, not only the shorthand a
/// greeting or a thank-you is made of.
fn has_chatter(words: &[&str]) -> bool {
    words.split(|word| *word == "=").any(is_chatter)
}

/// `clause` as the phrase bank would write it: `?` back against its word.
fn written(clause: &[&str]) -> String {
    let mut text = String::new();
    for word in clause {
        if !text.is_empty() && *word != "?" {
            text.push(' ');
        }
        text.push_str(word);
    }
    text
}

/// Whether the words of one stretch between breaks are free talk: words
/// enough, a plain word among them, and nothing a listener reads in them as a
/// fact, a callsign, a question, a roger or a goodbye, nor a phrase the bank
/// frames an over with. `UR RIG IS VY WELL DONE` and `CONDX R VY POOR NW` are
/// free talk; `RIG IS K3`, `R R ALL OK` and `TNX FER INFO` are not.
fn is_chatter(clause: &[&str]) -> bool {
    let plain = clause
        .iter()
        .filter(|word| {
            word.len() > 1
                && word.bytes().all(|b| b.is_ascii_uppercase())
                && crate::glossary::meaning(word).is_none()
        })
        .count();
    if clause.len() < CHATTER_WORDS
        || plain < CHATTER_PLAIN_WORDS
        || clause
            .iter()
            .any(|word| looks_like_call(word) || rst_of(word).is_some())
    {
        return false;
    }
    let read = read_words(clause);
    read.facts.is_empty()
        && read.calls.is_empty()
        && read.asks.is_empty()
        && !read.roger
        && !read.closing
        && !clause.contains(&"?")
        && !crate::phrases::is_frame_phrase(&written(clause))
}

/// The stretches of `text` between breaks that are free talk, as they are
/// written: what somebody said that is not a fact, a question about one, a
/// report, a callsign or the shorthand an over is framed with. These are
/// what an answer would answer.
pub fn chatter(text: &str) -> Vec<&str> {
    text.split('=')
        .map(str::trim)
        .filter(|clause| {
            let owned = tokens(clause);
            let words: Vec<&str> = owned.iter().map(String::as_str).collect();
            is_chatter(&words)
        })
        .collect()
}

/// Where the words after a question at `at` start, if there is one there.
fn asked_at(words: &[&str], at: usize) -> Option<usize> {
    if words[at] == "?" {
        return Some(at + 1);
    }
    let repeats = |i: usize| match words.get(i) {
        Some(&"AGN") => true,
        Some(&"RPT") => repeat_of(words, i).is_none(),
        _ => false,
    };
    let word = if words[at] == "PSE" && repeats(at + 1) {
        at + 1
    } else if repeats(at) {
        at
    } else {
        return None;
    };
    Some(if words.get(word + 1) == Some(&"?") {
        word + 2
    } else {
        word + 1
    })
}

/// Whether the topic word at `at` names the listener's thing, not the
/// sender's: `UR RIG SOUNDS FB`, `THAT ANT WORKS WELL`, `UR NEW RIG`. What
/// follows is then a remark about it, and no fact of the sender's. A report is
/// the exception: `UR RST 579` is the sender giving one.
fn names_the_listeners(words: &[&str], at: usize, topic: Topic) -> bool {
    const THEIRS: &[&str] = &["UR", "YOUR", "URS", "THAT", "TT"];
    let before = |back: usize| at.checked_sub(back).map(|i| words[i]);
    topic != Topic::Report
        && (before(1).is_some_and(|w| THEIRS.contains(&w))
            || (matches!(before(1), Some("NEW" | "OLD"))
                && before(2).is_some_and(|w| THEIRS.contains(&w))))
}

/// Read the value of `topic` from `start`.
fn read_field(words: &[&str], start: usize, topic: Topic) -> (Reading, usize) {
    if topic == Topic::Report {
        return read_report(words, start);
    }
    let numeric = matches!(topic, Topic::Age | Topic::Since | Topic::Power);
    let mut at = start;
    let mut value: Vec<&str> = Vec::new();
    let mut asked = false;
    while let Some(&word) = words.get(at) {
        // `PWR 50W ES UR?`: the question is its own, after the value.
        if !value.is_empty() && and_yours_at(words, at) {
            break;
        }
        if let Some(next) = asked_at(words, at) {
            asked = true;
            at = next;
            break;
        }
        if word == "TEMP" {
            value.push(word);
            if let Some(&degrees) = words.get(at + 1) {
                value.push(degrees);
            }
            at += 2;
            continue;
        }
        // `AGE IS 73` is an age, whatever 73 means elsewhere.
        let number = numeric
            && value.iter().all(|w| FILLERS.contains(w))
            && word.bytes().all(|b| b.is_ascii_digit());
        if !number && ends_value(words, at, topic, !value.is_empty()) {
            break;
        }
        value.push(word);
        at += 1;
    }
    let reading = match shape(topic, &value) {
        Some(shaped) => Reading::Value(shaped),
        None if asked => Reading::Asked,
        None => Reading::Nothing,
    };
    (reading, at)
}

/// A value without the words around it and without its repeats: `KRAKOW
/// KRAKOW` is `KRAKOW`, and `NEW YORK NEW` what is left of a doubled `NEW YORK`.
fn core_of<'a>(value: &[&'a str]) -> Vec<&'a str> {
    let mut words = value;
    while let [first, rest @ ..] = words
        && FILLERS.contains(first)
    {
        words = rest;
    }
    while let [rest @ .., last] = words
        && FILLERS.contains(last)
    {
        words = rest;
    }
    let period = (1..=words.len())
        .find(|p| (0..words.len()).all(|i| words[i] == words[i % p]))
        .unwrap_or(words.len());
    words[..period].to_vec()
}

/// A value in the form it is kept in, if it is one at all.
fn shape(topic: Topic, value: &[&str]) -> Option<String> {
    let words = core_of(value);
    let first = *words.first()?;
    match topic {
        Topic::Name => (first.chars().all(|c| c.is_ascii_alphabetic())
            && (2..=14).contains(&first.len()))
        .then(|| first.to_string()),
        Topic::Age => first
            .parse::<u32>()
            .ok()
            .filter(|age| (1..=120).contains(age))
            .map(|age| age.to_string()),
        Topic::Since => (first.len() == 4 && first.bytes().all(|b| b.is_ascii_digit()))
            .then(|| first.to_string()),
        Topic::Power => first
            .starts_with(|c: char| c.is_ascii_digit() || c == 'Q')
            .then(|| match words.get(1) {
                Some(&unit) if matches!(unit, "W" | "KW") => {
                    let mut power = first.to_string();
                    power.push_str(unit);
                    power
                }
                _ => first.to_string(),
            }),
        _ => (words.len() <= 8).then(|| words.join(" ")),
    }
}

/// Read one over.
pub fn parse_over(text: &str) -> Over {
    let owned = tokens(text);
    let words: Vec<&str> = owned.iter().map(String::as_str).collect();
    let mut over = read_words(&words);
    over.chatter = has_chatter(&words);
    over
}

/// Read one over's words, all but whether it holds free talk.
fn read_words(words: &[&str]) -> Over {
    let mut over = Over {
        words: words.len(),
        ..Over::default()
    };
    let mut at = 0;
    // The sender's fact last told, for `ES UR?` to ask after.
    let mut told = None;
    while at < words.len() {
        let word = words[at];
        if let Some((topic, length)) = field_at(words, at) {
            let (reading, next) = read_field(words, at + length, topic);
            match reading {
                Reading::Value(_) if names_the_listeners(words, at, topic) => {}
                Reading::Value(value) => {
                    over.facts.set(topic, value);
                    told = Some(topic);
                }
                Reading::Asked => over.asks.insert(topic),
                Reading::Nothing => {}
            }
            over.known += 1;
            at = next.max(at + length);
            continue;
        }
        if let Some(report) = rst_of(word) {
            over.facts.set(Topic::Report, report);
            over.known += 1;
            at += 1;
            continue;
        }
        let previous = at.checked_sub(1).map(|i| words[i]);
        match word {
            "CQ" => over.cq = true,
            // Bare, `QRZ` is a website: `QSL VIA QRZ`.
            "QRZ" | "CALL" | "CS" if words.get(at + 1) == Some(&"?") => over.qrz = true,
            "DE" => {
                if let Some(before) = at.checked_sub(1).map(|i| words[i])
                    && looks_like_call(before)
                {
                    over.to = Some(before.to_string());
                }
                if let Some(after) = words.get(at + 1).filter(|w| looks_like_call(w)) {
                    over.from = Some((*after).to_string());
                }
            }
            // `HW R U`: this R is "are".
            "R" if matches!(previous, Some("U" | "HW")) => {}
            // `12 C` is a temperature.
            "C" if previous.is_some_and(|w| w.bytes().all(|b| b.is_ascii_digit())) => {}
            "R" | "RR" | "ROGER" | "QSL" | "CFM" | "SOLID" | "C" => over.roger = true,
            "AGN" => over.again = true,
            // `QTH IS STOCKHOLM ES UR?`, `PWR 50W HW ABT U?`: and yours. `HW R
            // U?` asks after the operator, not a fact.
            _ if YOURS.contains(&word)
                && words.get(at + 1) == Some(&"?")
                && previous != Some("R") =>
            {
                if let Some(topic) = told {
                    over.asks.insert(topic);
                    over.known += 1;
                }
            }
            // All after, all before and so on only ask anything with a `?`:
            // bare, `WA` and `AB` are as likely to be somebody's state.
            "RPT" | "AA" | "AB" | "BN" | "WA" | "WB" if word == "RPT" || words.contains(&"?") => {
                if let Some((topic, next)) = repeat_of(words, at) {
                    over.asks.insert(topic);
                    over.known += 1;
                    at = next + usize::from(words.get(next) == Some(&"?"));
                    continue;
                }
                let report_follows = words.get(at + 1).is_some_and(|w| rst_of(w).is_some());
                let thanked_for = matches!(previous, Some("FER" | "TNX" | "TKS"));
                over.again |= !report_follows && !thanked_for;
            }
            "CU" if words.get(at + 1) == Some(&"AGN") => {
                over.closing = true;
                at += 1;
            }
            "SK" | "CUAGN" | "CUL" | "BCNU" | "QRT" | "GB" | "GN" | "CL" => over.closing = true,
            _ if goodbye_number_at(words, at) => over.closing = true,
            _ => {
                if looks_like_call(word) {
                    over.calls.push(word.to_string());
                }
            }
        }
        if is_cw_word(word) {
            over.known += 1;
        }
        at += 1;
    }
    if !words.is_empty() && words.iter().all(|w| *w == "?") {
        over.again = true;
    }
    over
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::COUNTRIES;

    #[test]
    fn the_short_forms_read_as_the_long_ones() {
        let over = parse_over("YR RST 579 BT TXRX HR KX3 = PLS QTH AGN");
        assert_eq!(over.facts.get(Topic::Report), Some("579"));
        assert_eq!(over.facts.get(Topic::Rig), Some("KX3"));
        assert!(over.asks.contains(Topic::Qth));
        for rig in ["XCVR IC7300", "XMTR IC7300", "TXRX IC7300"] {
            assert_eq!(parse_over(rig).facts.get(Topic::Rig), Some("IC7300"));
        }
        assert_eq!(
            parse_over("UR SIGS 559 559").facts.get(Topic::Report),
            Some("559")
        );
    }

    #[test]
    fn i_say_again_is_not_part_of_the_value() {
        let over = parse_over("NAME JOHN II JOHN");
        assert_eq!(over.facts.get(Topic::Name), Some("JOHN"));
    }

    #[test]
    fn a_repeat_asks_for_the_thing_it_names_or_for_all_of_it() {
        for text in ["PSE RPT QTH", "PLS RPT UR QTH", "RPT UR QTH?"] {
            let over = parse_over(text);
            assert!(over.asks.contains(Topic::Qth), "{text}");
            assert!(!over.again, "{text}");
        }
        for text in ["PSE RPT", "SRI PLS RPT ALL", "AB?", "BN NAME ES QTH?"] {
            let over = parse_over(text);
            assert!(over.again || !over.asks.is_empty(), "{text}");
        }
        assert!(!parse_over("TNX FER RPT").again);
        assert_eq!(
            parse_over("UR RPT 579").facts.get(Topic::Report),
            Some("579")
        );
        assert!(!parse_over("UR RPT 579").again);
    }

    #[test]
    fn the_free_talk_of_an_over_is_picked_out() {
        let over = "{MY_CALL} DE {HIS_CALL} = R R = MY DOG IS BARKING AT THE POSTMAN HI = \
                    NAME {HIS_NAME} = UR RIG? = SNOW HR ALL DAY TODAY = HW? {MY_CALL} DE \
                    {HIS_CALL} KN";
        assert_eq!(
            chatter(over),
            [
                "MY DOG IS BARKING AT THE POSTMAN HI",
                "SNOW HR ALL DAY TODAY"
            ]
        );
        assert!(chatter("SP1AAA DE DL2BBB = GE OM ES TNX FER CALL = UR 599 = HW? K").is_empty());
        assert!(chatter("").is_empty());
    }

    #[test]
    fn and_yours_asks_for_what_was_just_told() {
        for text in [
            "MY QTH IS STOCKHOLM ES UR? K",
            "QTH STOCKHOLM STOCKHOLM = UR?",
            "QTH HR STOCKHOLM HW ABT U?",
            "QTH STOCKHOLM ES URS?",
        ] {
            let over = parse_over(text);
            assert_eq!(over.facts.get(Topic::Qth), Some("STOCKHOLM"), "{text}");
            assert!(over.asks.contains(Topic::Qth), "{text}");
        }
        let over = parse_over("RIG IS K3 = PWR 50W ES UR?");
        assert!(over.asks.contains(Topic::Power) && !over.asks.contains(Topic::Rig));
        // With nothing told there is nothing it could mean, and how are you
        // is not about a fact.
        assert!(parse_over("FB OM ES UR?").asks.is_empty());
        assert!(parse_over("QTH STOCKHOLM = HW R U?").asks.is_empty());
    }

    #[test]
    fn a_repeat_after_a_fact_still_asks() {
        let over = parse_over("NAME JOHN PSE RPT QTH");
        assert_eq!(over.facts.get(Topic::Name), Some("JOHN"));
        assert!(over.asks.contains(Topic::Qth));
    }

    #[test]
    fn asking_for_a_call_is_a_qrz() {
        assert!(parse_over("UR CS?").qrz);
        assert!(parse_over("CALL?").qrz);
        assert!(!parse_over("TNX FER CALL").qrz);
    }

    #[test]
    fn numbers_say_goodbye_unless_they_are_quantities() {
        for text in ["73", "72 ES GL", "77 ES GL", "55", "GL 73"] {
            assert!(parse_over(text).closing, "{text}");
        }
        let over = parse_over("WX COLD 33 F");
        assert_eq!(over.facts.get(Topic::Weather), Some("COLD 33 F"));
        assert!(!over.closing);
        let over = parse_over("PWR 55 W");
        assert_eq!(over.facts.get(Topic::Power), Some("55W"));
        assert!(!over.closing);
        let over = parse_over("PWR 73");
        assert_eq!(over.facts.get(Topic::Power), Some("73"));
        assert!(!over.closing);
        assert!(!parse_over("ANT WIRE 33 M LONG").closing);
    }

    #[test]
    fn a_count_of_years_does_not_join_the_value_before_it() {
        let over = parse_over("JOB ENGR 55 YRS");
        assert_eq!(over.facts.get(Topic::Job), Some("ENGR"));
        assert!(!over.closing);
        let over = parse_over("RIG KX3 73 YRS");
        assert_eq!(over.facts.get(Topic::Rig), Some("KX3"));
        assert!(!over.closing);
    }

    #[test]
    fn are_and_a_temperature_are_not_acknowledgements() {
        assert!(!parse_over("HW R U CPY?").roger);
        assert!(!parse_over("U R LOUD").roger);
        assert!(!parse_over("TEMP 12 C").roger);
        assert!(parse_over("C C").roger);
    }

    #[test]
    fn goodbyes_in_other_words() {
        for text in ["BCNU OM", "GN OM", "SK CL", "CUL", "CU AGN"] {
            assert!(parse_over(text).closing, "{text}");
        }
    }

    #[test]
    fn a_remark_on_the_listeners_things_is_no_fact_of_the_senders() {
        for text in [
            "UR RIG SOUNDS GD THRU QSB",
            "YR RIG SEEMS TO HAVE A GOOD CLEAN SIGNL",
            "THAT JOB SOUNDS TIRING ES REWARDING",
            "HPE UR NEW RIG IS GIVING GOOD SIGS OM",
            "GLAD UR ANT WORKS WELL NR TRE",
            "HPE UR WX SETTLES DOWN SN",
            "TT RIG NOISE WAS ANNOYING",
        ] {
            let over = parse_over(text);
            assert!(over.facts.is_empty(), "{text}: {:?}", over.facts);
            assert!(over.asks.is_empty(), "{text}");
        }
    }

    #[test]
    fn the_senders_own_facts_and_questions_still_read() {
        assert_eq!(
            parse_over("MY RIG IS KX3").facts.get(Topic::Rig),
            Some("KX3")
        );
        assert_eq!(parse_over("RIG HR KX3").facts.get(Topic::Rig), Some("KX3"));
        assert_eq!(
            parse_over("TNX FER UR CALL = RIG HR KX3")
                .facts
                .get(Topic::Rig),
            Some("KX3")
        );
        assert_eq!(
            parse_over("UR RST 579 579").facts.get(Topic::Report),
            Some("579")
        );
        assert_eq!(
            parse_over("UR SIGS 559").facts.get(Topic::Report),
            Some("559")
        );
        for (text, topic) in [
            ("UR RIG?", Topic::Rig),
            ("HW IS UR WX?", Topic::Weather),
            ("WHAT IS UR JOB?", Topic::Job),
            ("UR QTH?", Topic::Qth),
        ] {
            assert!(parse_over(text).asks.contains(topic), "{text}");
        }
    }

    #[test]
    fn a_state_after_a_town_asks_for_nothing() {
        let over = parse_over("QTH SEATTLE WA");
        assert!(!over.again);
        assert!(over.asks.is_empty());
    }

    #[test]
    fn no_name_or_town_is_taken_for_a_cw_word() {
        for country in COUNTRIES {
            for name in country.names {
                let text = alloc::format!("NAME {name} {name}");
                assert_eq!(parse_over(&text).facts.get(Topic::Name), Some(*name));
            }
            for town in country.towns {
                let text = alloc::format!("QTH {town} {town}");
                assert_eq!(parse_over(&text).facts.get(Topic::Qth), Some(*town));
            }
        }
    }
}
