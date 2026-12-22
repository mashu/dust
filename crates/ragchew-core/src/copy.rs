//! What a station actually copies of an over.
//!
//! Two things go wrong on the air. A word is lost in fading or noise. Or a
//! word is miscopied, and then it goes wrong the way Morse goes wrong: a dit
//! is lost or heard as a dah, two characters run together, one falls apart
//! into two. So a miscopy is made on the dits and dahs and read back as
//! letters, which gives `NANE` for `NAME` and `5` for `H` without a list of
//! mistakes.

use alloc::string::String;
use alloc::vec::Vec;

use crate::rng::Rng;

const CODES: &[(char, &str)] = &[
    ('A', ".-"),
    ('B', "-..."),
    ('C', "-.-."),
    ('D', "-.."),
    ('E', "."),
    ('F', "..-."),
    ('G', "--."),
    ('H', "...."),
    ('I', ".."),
    ('J', ".---"),
    ('K', "-.-"),
    ('L', ".-.."),
    ('M', "--"),
    ('N', "-."),
    ('O', "---"),
    ('P', ".--."),
    ('Q', "--.-"),
    ('R', ".-."),
    ('S', "..."),
    ('T', "-"),
    ('U', "..-"),
    ('V', "...-"),
    ('W', ".--"),
    ('X', "-..-"),
    ('Y', "-.--"),
    ('Z', "--.."),
    ('0', "-----"),
    ('1', ".----"),
    ('2', "..---"),
    ('3', "...--"),
    ('4', "....-"),
    ('5', "....."),
    ('6', "-...."),
    ('7', "--..."),
    ('8', "---.."),
    ('9', "----."),
    ('/', "-..-."),
    ('=', "-...-"),
    ('+', ".-.-."),
    ('?', "..--.."),
    (',', "--..--"),
    ('.', ".-.-.-"),
];

/// The dits and dahs of `c`, as `.` and `-`, if Morse has a code for it.
pub fn code_of(c: char) -> Option<&'static str> {
    CODES
        .iter()
        .find(|(known, _)| *known == c)
        .map(|(_, code)| *code)
}

/// The character whose dits and dahs are `code`, if there is one.
pub fn char_of(code: &str) -> Option<char> {
    CODES
        .iter()
        .find(|(_, known)| *known == code)
        .map(|(c, _)| *c)
}

/// `word` with one mistake made in its dits and dahs, if that mistake still
/// reads as characters.
fn one_mistake(word: &str, rng: &mut Rng) -> Option<String> {
    let mut codes: Vec<String> = word
        .chars()
        .map(|c| code_of(c).map(String::from))
        .collect::<Option<_>>()?;
    let at = rng.below(codes.len());
    let element = rng.below(codes[at].len());
    match rng.below(5) {
        // A dit heard as a dah, or the other way.
        0 => {
            let turned = if codes[at].as_bytes()[element] == b'.' {
                "-"
            } else {
                "."
            };
            codes[at].replace_range(element..=element, turned);
        }
        // An element lost.
        1 => {
            codes[at].remove(element);
        }
        // An element too many.
        2 => {
            let extra = if rng.below(2) == 0 { '.' } else { '-' };
            let place = rng.below(codes[at].len() + 1);
            codes[at].insert(place, extra);
        }
        // Two characters run together.
        3 => {
            if at + 1 >= codes.len() {
                return None;
            }
            let next = codes.remove(at + 1);
            codes[at].push_str(&next);
        }
        // One character falls apart into two.
        _ => {
            if element == 0 {
                return None;
            }
            let rest = codes[at].split_off(element);
            codes.insert(at + 1, rest);
        }
    }
    let heard: String = codes
        .iter()
        .map(|code| char_of(code))
        .collect::<Option<_>>()?;
    (!heard.is_empty() && heard != word).then_some(heard)
}

/// `word` as it might be miscopied. A mistake that reads as nothing is tried
/// again a few times, and then the word is left as it was.
pub(crate) fn miscopy(word: &str, rng: &mut Rng) -> String {
    (0..6)
        .find_map(|_| one_mistake(word, rng))
        .unwrap_or_else(|| word.into())
}

/// `text` with each word lost `miss_percent` times in a hundred, and of those
/// that are not, miscopied `garble_percent` times in a hundred.
pub(crate) fn copy_over(
    text: &str,
    miss_percent: u32,
    garble_percent: u32,
    rng: &mut Rng,
) -> String {
    if miss_percent == 0 && garble_percent == 0 {
        return text.into();
    }
    let mut heard: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        if miss_percent > 0 && rng.chance(miss_percent * 10) {
            continue;
        }
        if garble_percent > 0 && rng.chance(garble_percent * 10) {
            heard.push(miscopy(word, rng));
        } else {
            heard.push(word.into());
        }
    }
    heard.join(" ")
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeSet;

    use super::*;
    use crate::composer::sendable;

    #[test]
    fn every_character_morse_can_send_has_one_code() {
        for c in (0u8..128).map(char::from) {
            if c != ' ' {
                assert_eq!(code_of(c).is_some(), sendable(c), "{c}");
            }
        }
        let codes: BTreeSet<&str> = CODES.iter().map(|(_, code)| *code).collect();
        assert_eq!(codes.len(), CODES.len());
        for (c, code) in CODES {
            assert_eq!(char_of(code), Some(*c));
        }
    }

    #[test]
    fn a_miscopy_is_a_different_word_that_can_still_be_sent() {
        let mut rng = Rng::new(1);
        let mut changed = 0;
        for _ in 0..2_000 {
            for word in ["NAME", "QTH", "599", "SO5KM", "K", "=", "CONDX"] {
                let heard = miscopy(word, &mut rng);
                assert!(heard.chars().all(sendable), "{word} -> {heard}");
                assert!(!heard.contains(' '));
                changed += usize::from(heard != word);
            }
        }
        assert!(changed > 13_000, "{changed}");
    }

    #[test]
    fn mistakes_are_the_ones_morse_makes() {
        let mut rng = Rng::new(2);
        let heard: BTreeSet<String> = (0..4_000).map(|_| miscopy("NAME", &mut rng)).collect();
        // M is two dahs and N a dah and a dit: one element apart.
        for likely in ["NANE", "NAMI", "NAMA", "TEAME", "NJE", "GAME"] {
            assert!(heard.contains(likely), "{likely} not in {heard:?}");
        }
        // Nothing two mistakes away.
        for unlikely in ["NOSE", "JANE", "XXXX"] {
            assert!(!heard.contains(unlikely));
        }
    }

    #[test]
    fn nothing_is_drawn_when_nothing_can_go_wrong() {
        let (mut used, mut fresh) = (Rng::new(3), Rng::new(3));
        assert_eq!(
            copy_over("GM OM = NAME JAN", 0, 0, &mut used),
            "GM OM = NAME JAN"
        );
        assert_eq!(used.next_u64(), fresh.next_u64());
    }

    #[test]
    fn about_the_asked_share_of_words_is_miscopied() {
        let mut rng = Rng::new(4);
        let text = "NAME JAN QTH GDANSK RIG KX3 ANT DIPOLE WX SUNNY";
        let mut wrong = 0;
        for _ in 0..2_000 {
            let heard = copy_over(text, 0, 10, &mut rng);
            assert_eq!(heard.split(' ').count(), 10);
            wrong += heard
                .split(' ')
                .zip(text.split(' '))
                .filter(|(a, b)| a != b)
                .count();
        }
        assert!((1_700..2_300).contains(&wrong), "{wrong} of 20000");
    }
}
