//! How hard one character is to send after another, going by their Morse:
//! what puts the characters of a group in an order that is work for the
//! hand, before anything is known of the hand itself.
//!
//! This is a judgement and not a measurement. It holds three things to
//! break the flow of a paddle, each as much as another:
//!
//! - the first character ends on the paddle the next begins with, so the
//!   same finger has to let go, wait and come back, and the longer the run
//!   of dits or dahs on both sides of the wait, the easier it is to lose
//!   count of: S and H, M and 0;
//! - the next is the one before turned about, back to front or dits for
//!   dahs: A and N, F and L, F and Q;
//! - the rhythm changes, from paddles that take turns to one that is held
//!   or back: C and H, K and 5.

use crate::morse::morse_for;

/// A run of this many of the same element, over the wait between two
/// characters, is as hard as one gets.
const RUN_HARDEST: f64 = 6.0;

/// How much more often the hard ones come: `e` to the power of this many
/// times the strain. With all the characters about 56 in 100 changes are
/// then of the hardest quarter, where an even pick makes it 30, and every
/// change there is still comes.
const HARDER: f64 = 6.0;

/// How much `to` after `from` strains the hand, from 0 to 1.
pub(super) fn strain(from: char, to: char) -> f64 {
    let (Some(from), Some(to)) = (morse_for(from), morse_for(to)) else {
        return 0.0;
    };
    (same_paddle(from, to) + turned_about(from, to) + change_of_rhythm(from, to)) / 3.0
}

/// How likely `to` is picked to follow `from`, beside the others.
pub(super) fn weight(from: char, to: char) -> f64 {
    (HARDER * strain(from, to)).exp()
}

fn same_paddle(from: &str, to: &str) -> f64 {
    let Some(last) = from.chars().last() else {
        return 0.0;
    };
    let after = to.chars().take_while(|mark| *mark == last).count();
    if after == 0 {
        return 0.0;
    }
    let before = from.chars().rev().take_while(|mark| *mark == last).count();
    ((before + after) as f64 / RUN_HARDEST).min(1.0)
}

fn turned_about(from: &str, to: &str) -> f64 {
    let swapped = |mark: char| if mark == '.' { '-' } else { '.' };
    // One held throughout is only held on the other side, as in SOS.
    let turned = from != to
        && turns(from) > Some(0.0)
        && (from.chars().rev().eq(to.chars()) || from.chars().map(swapped).eq(to.chars()));
    f64::from(u8::from(turned))
}

fn change_of_rhythm(from: &str, to: &str) -> f64 {
    match (turns(from), turns(to)) {
        (Some(from), Some(to)) => (from - to).abs(),
        _ => 0.0,
    }
}

/// How often the paddles take turns within a character: 1 where they always
/// do and 0 where one is held. None of a single element, which has no
/// rhythm to it.
fn turns(pattern: &str) -> Option<f64> {
    let between = pattern.len().checked_sub(1).filter(|count| *count > 0)?;
    let turned = pattern
        .chars()
        .zip(pattern.chars().skip(1))
        .filter(|(one, next)| one != next)
        .count();
    Some(turned as f64 / between as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::morse::LCWO_SEQUENCE;

    #[test]
    fn what_breaks_the_flow_strains_the_hand() {
        for (hard, easy) in [
            // The same finger again, and a long count of dits or dahs.
            ("SH", "SO"),
            ("M0", "MS"),
            // Turned about, back to front and dits for dahs.
            ("AN", "AK"),
            ("FL", "FP"),
            ("FQ", "FX"),
            // From taking turns to holding one.
            ("C5", "CK"),
            ("K0", "KC"),
        ] {
            let of = |pair: &str| {
                let mut each = pair.chars();
                strain(each.next().expect("one"), each.next().expect("another"))
            };
            assert!(of(hard) > of(easy) + 0.1, "{hard} {easy}");
        }
        assert_eq!(strain('S', 'O'), 0.0, "one paddle held, and the other");
        assert_eq!(strain('A', 'E'), 0.0);
        assert_eq!(strain('K', '~'), 0.0, "nothing Dust sends");
    }

    /// No change is so easy that it never comes, nor so hard that little
    /// else does.
    #[test]
    fn a_hard_change_comes_more_often_and_not_always() {
        for from in LCWO_SEQUENCE {
            let weights: Vec<f64> = (LCWO_SEQUENCE.iter())
                .filter(|to| *to != from)
                .map(|to| weight(*from, *to))
                .collect();
            let all: f64 = weights.iter().sum();
            for each in weights {
                assert!((1.0..60.0).contains(&each), "{from}: {each}");
                assert!(each / all < 0.4, "{from}: {each} of {all}");
            }
        }
    }
}
