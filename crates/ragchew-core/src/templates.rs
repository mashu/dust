//! The writer that needs no model: a phrase from the bank for each act.

use alloc::string::String;
use alloc::vec::Vec;

use crate::act::Act;
use crate::composer::{Brief, Composer, Step};
use crate::phrases::{Bank, words_for};
use crate::rng::Rng;
use crate::slot::{Slot, Slots, slots_in};
use crate::station::Talk;
use crate::tables::YL_NAMES;
use crate::topic::Topic;

/// How many phrases back are not said again while another will do.
const RECENT: usize = 18;

/// How many gap lines back are not said again while another will do: more than
/// a QSO usually holds.
const SAID: usize = 18;

/// One stretch of an over, in slot form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Words that go out as they are: the frame.
    Fixed(String),
    /// Words a model may write instead.
    Gap {
        /// What the gap is for.
        act: Act,
        /// What the phrase bank would say there.
        phrase: String,
    },
}

/// The whole over, with its gaps filled by what the bank would say.
pub fn join_parts(parts: &[Part]) -> String {
    let mut over = String::new();
    for part in parts {
        match part {
            Part::Fixed(text) => over.push_str(text),
            Part::Gap { phrase, .. } => over.push_str(phrase),
        }
    }
    over
}

/// Which of the bank's phrases overs are worded from. A network that is to
/// learn what the words of a contact are from contacts made here has to be
/// measured on ways of saying things it was never shown: one phrase in five
/// is [`Self::Held`] for that, and the rest are [`Self::Taught`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phrasings {
    /// Every phrase of the bank.
    #[default]
    All,
    /// The four in five that are not held.
    Taught,
    /// The one in five that are held. Where the bank has no held phrase
    /// that fits, any that fits is said: nobody has another way of
    /// sending `DE`.
    Held,
}

impl Phrasings {
    /// Whether `phrase`, in slot form, is one of these. Which phrases are
    /// held is a count over their letters, the same wherever it is made.
    pub fn has(self, phrase: &str) -> bool {
        let count = phrase.bytes().fold(0x811c_9dc5u32, |count, byte| {
            (count ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        let held = (count >> 8).is_multiple_of(5);
        match self {
            Self::All => true,
            Self::Taught => !held,
            Self::Held => held,
        }
    }
}

/// Words each over from the phrase bank. It finishes in one go.
#[derive(Clone, Debug, Default)]
pub struct Templates {
    written: String,
    recent: Vec<&'static str>,
    said: Vec<String>,
    wide: bool,
    phrasings: Phrasings,
}

/// Whether `phrase`, the bank's words for `act`, is a model's to write when
/// gaps are wide: everything is but what holds a callsign and what opens,
/// hands over and closes an over, which the machine has to be able to rely on.
pub fn is_wide_gap(act: Act, phrase: &str) -> bool {
    if act.is_gap() {
        return true;
    }
    let framing = matches!(
        act,
        Act::Cq
            | Act::Qrz
            | Act::AnswerCq
            | Act::Header
            | Act::HandOver
            | Act::SignOff
            | Act::Final
            | Act::NilCopy
    );
    !framing && !slots_in(phrase).any(|slot| matches!(slot, Slot::MyCall | Slot::HisCall))
}

impl Templates {
    /// A writer that has said nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// With wide gaps: [`Self::parts`] then leaves to a model every act's
    /// words but the callsigns and what opens, hands over and closes an over.
    /// Facts are still slots, so a model still cannot make one up. The over
    /// this writer words by itself is the same either way but for its breaks.
    #[must_use]
    pub const fn wide(mut self) -> Self {
        self.wide = true;
        self
    }

    /// Wording overs from these phrases of the bank only, where it has one
    /// of them that fits.
    #[must_use]
    pub const fn saying(mut self, phrasings: Phrasings) -> Self {
        self.phrasings = phrasings;
        self
    }

    /// Whether gaps are wide.
    pub const fn is_wide(&self) -> bool {
        self.wide
    }

    /// Count `line`, a gap as it went out in slot form, as said, so that it is
    /// not chosen again while another will do. A writer that words gaps itself
    /// reports them here.
    pub fn mark_said(&mut self, line: &str) {
        if self.said.len() == SAID {
            self.said.remove(0);
        }
        self.said.push(line.into());
    }

    /// The gap lines said lately, oldest first.
    pub fn said(&self) -> &[String] {
        &self.said
    }

    /// A phrase for `act` from the first list with one fit to say. A gap's line
    /// that has been said sends it on to the next list, because some lists
    /// hold only one; if every list has been used up, a line comes back.
    fn choose(&mut self, act: Act, brief: &Brief<'_>, rng: &mut Rng) -> Option<&'static str> {
        let among = self.phrasings;
        let lists = tiers(words_for(act), brief.style.talk, rng);
        match self.choose_among(among, lists, act, brief, rng) {
            None if among != Phrasings::All => {
                self.choose_among(Phrasings::All, lists, act, brief, rng)
            }
            chosen => chosen,
        }
    }

    fn choose_among(
        &mut self,
        among: Phrasings,
        lists: [&'static [&'static str]; 3],
        act: Act,
        brief: &Brief<'_>,
        rng: &mut Rng,
    ) -> Option<&'static str> {
        let mut used_up = None;
        for tier in lists {
            let fits: Vec<&'static str> = tier
                .iter()
                .copied()
                .filter(|phrase| among.has(phrase))
                .filter(|phrase| slots_in(phrase).all(|s| brief.slots.value(s).is_some()))
                .filter(|phrase| suits(phrase, brief.slots))
                .collect();
            if fits.is_empty() {
                continue;
            }
            let unsaid: Vec<&'static str> = fits
                .iter()
                .copied()
                .filter(|phrase| !act.is_gap() || !self.said.iter().any(|line| line == phrase))
                .collect();
            if unsaid.is_empty() {
                used_up.get_or_insert(fits);
                continue;
            }
            let fresh: Vec<&'static str> = unsaid
                .iter()
                .copied()
                .filter(|phrase| !self.recent.contains(phrase))
                .collect();
            let from = if fresh.is_empty() { &unsaid } else { &fresh };
            return self.pick(from, rng);
        }
        self.pick(&used_up?, rng)
    }

    fn pick(&mut self, from: &[&'static str], rng: &mut Rng) -> Option<&'static str> {
        let phrase = *rng.pick(from)?;
        if self.recent.len() == RECENT {
            self.recent.remove(0);
        }
        self.recent.push(phrase);
        Some(phrase)
    }
}

/// Whether the words of `phrase` fit who is talking, to whom, and when: `72` is
/// for low power, `GN` for the evening, `XYL` and `OM` for men, `YL` for women.
/// Until a name is copied nobody is known to be a YL, as on the air.
fn suits(phrase: &str, slots: &Slots) -> bool {
    let yl = |slot: Slot| slots.value(slot).is_some_and(|n| YL_NAMES.contains(&n));
    let morning = slots.greeting == "GM";
    let evening = slots.greeting == "GE";
    phrase.split(' ').all(|word| match word {
        "72" => is_qrp(slots.value(Slot::Mine(Topic::Power))),
        "GN" | "TONIGHT" => evening,
        "AFTERNOON" | "DINNER" => !morning,
        "XYL" | "YF" => !yl(Slot::Mine(Topic::Name)),
        "OM" | "OB" | "OC" | "OT" => !yl(Slot::His(Topic::Name)),
        "YL" => yl(Slot::His(Topic::Name)),
        _ => true,
    })
}

/// Whether `power` is five watts or less.
fn is_qrp(power: Option<&str>) -> bool {
    power.is_some_and(|p| {
        p.strip_suffix('W')
            .and_then(|watts| watts.parse::<u32>().ok())
            .is_some_and(|watts| watts <= 5)
    })
}

/// The bank's lists in the order an operator of `talk` reaches for them.
fn tiers(bank: Bank, talk: Talk, rng: &mut Rng) -> [&'static [&'static str]; 3] {
    let Bank {
        terse,
        plain,
        chatty,
    } = bank;
    match talk {
        Talk::Terse if rng.chance(800) => [terse, plain, chatty],
        Talk::Terse => [plain, terse, chatty],
        Talk::Plain => match rng.below(10) {
            0 => [terse, plain, chatty],
            1 => [chatty, plain, terse],
            _ => [plain, terse, chatty],
        },
        Talk::Chatty if rng.chance(700) => [chatty, plain, terse],
        Talk::Chatty => [plain, chatty, terse],
    }
}

/// What goes between two acts' words. A gap always has a break on each side,
/// whatever the operator's habit: nothing a model writes may read as the end
/// of a value before it, and nothing after it may read as the end of its words.
/// What goes between the words of two acts. Free talk is always set off by a
/// break, so that it cannot run into a fact; the rest is joined the way the
/// operator does it, with breaks or without, whether or not a model words it.
fn glue(previous: Act, next: Act, breaks: bool, rng: &mut Rng) -> &'static str {
    let clause = if breaks { " = " } else { " " };
    if previous.is_gap() || next.is_gap() {
        return " = ";
    }
    match (previous, next) {
        (
            Act::Roger | Act::RogerPart,
            Act::Greet | Act::GreetName | Act::ThanksCall | Act::ThanksReport,
        ) => " ",
        (Act::Greet | Act::GreetName, Act::ThanksCall | Act::ThanksReport) if rng.chance(600) => {
            " ES "
        }
        (Act::Tell(Topic::Rig), Act::Tell(Topic::Power)) => " ",
        _ => clause,
    }
}

impl Templates {
    /// The over `brief` asks for, cut into its fixed frame and its gaps, in
    /// slot form.
    pub fn parts(&mut self, brief: &Brief<'_>, seed: u64) -> Vec<Part> {
        let mut rng = Rng::new(seed);
        let mut parts: Vec<Part> = Vec::new();
        let mut frame = String::new();
        let mut previous = None;
        for act in brief.acts {
            let Some(phrase) = self.choose(*act, brief, &mut rng) else {
                continue;
            };
            let is_gap = if self.wide {
                is_wide_gap(*act, phrase)
            } else {
                act.is_gap()
            };
            if let Some(before) = previous {
                frame.push_str(glue(before, *act, brief.style.breaks, &mut rng));
            }
            if is_gap {
                if !frame.is_empty() {
                    parts.push(Part::Fixed(core::mem::take(&mut frame)));
                }
                parts.push(Part::Gap {
                    act: *act,
                    phrase: phrase.into(),
                });
            } else {
                frame.push_str(phrase);
            }
            previous = Some(*act);
        }
        if !frame.is_empty() {
            parts.push(Part::Fixed(frame));
        }
        parts
    }
}

impl Composer for Templates {
    fn begin(&mut self, brief: &Brief<'_>, seed: u64) {
        let parts = self.parts(brief, seed);
        // `R R FB` and a remark that opens with `FB` are one `FB`.
        self.written = join_parts(&parts)
            .replace("FB = FB", "FB =")
            .replace("FB FB", "FB");
    }

    fn write(&mut self, _chars: usize) -> Step {
        Step::Done
    }

    fn take(&mut self) -> String {
        core::mem::take(&mut self.written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots(power: &str, greeting: &str, me: &str, him: &str) -> Slots {
        let mut slots = Slots {
            greeting: greeting.into(),
            ..Slots::default()
        };
        slots.mine.set(Topic::Power, power);
        slots.mine.set(Topic::Name, me);
        if !him.is_empty() {
            slots.his.set(Topic::Name, him);
        }
        slots
    }

    /// What the bank words a lone `act` as, for a chatty operator.
    fn line_for(act: Act, templates: &mut Templates, seed: u64) -> String {
        let brief = Brief {
            acts: &[act],
            style: crate::station::Style {
                talk: Talk::Chatty,
                breaks: true,
            },
            heard: "",
            slots: &Slots::default(),
        };
        join_parts(&templates.parts(&brief, seed))
    }

    fn chat_line(templates: &mut Templates, seed: u64) -> String {
        line_for(Act::Chat, templates, seed)
    }

    #[test]
    fn a_list_of_one_line_passes_to_the_next_once_that_is_said() {
        let act = Act::Remark(Topic::Age);
        let lines = ["FB", "TNX FER INFO", "TNX FER INFO OM"];
        for seed in 0..500 {
            let mut templates = Templates::new();
            templates.mark_said("TNX FER INFO OM");
            assert_ne!(line_for(act, &mut templates, seed), "TNX FER INFO OM");
        }
        for seed in 0..500 {
            let mut templates = Templates::new();
            for line in lines {
                templates.mark_said(line);
            }
            let line = line_for(act, &mut templates, seed);
            assert!(lines.contains(&line.as_str()), "{line}");
        }
    }

    #[test]
    fn the_frame_ignores_what_the_gaps_have_said() {
        for seed in 0..200 {
            let (mut plain, mut marked) = (Templates::new(), Templates::new());
            marked.mark_said("R R");
            marked.mark_said("R R FB");
            assert_eq!(
                line_for(Act::Roger, &mut plain, seed),
                line_for(Act::Roger, &mut marked, seed),
                "seed {seed}"
            );
        }
    }

    #[test]
    fn a_line_already_said_is_not_chosen_while_another_will_do() {
        let line = chat_line(&mut Templates::new(), 1);
        let seeds = 0..2_000;
        let unmarked = seeds
            .clone()
            .filter(|seed| chat_line(&mut Templates::new(), *seed) == line)
            .count();
        assert!(unmarked > 0, "{line} never came up to begin with");
        for seed in seeds {
            let mut templates = Templates::new();
            templates.mark_said(&line);
            assert_ne!(chat_line(&mut templates, seed), line, "seed {seed}");
        }
    }

    #[test]
    fn only_the_latest_lines_are_remembered() {
        let mut templates = Templates::new();
        for number in 0..=SAID {
            templates.mark_said(&alloc::format!("LINE {number}"));
        }
        assert_eq!(templates.said().len(), SAID);
        assert_eq!(templates.said()[0], "LINE 1");
    }

    #[test]
    fn best_wishes_at_low_power_are_for_low_power() {
        assert!(suits("72 ES GL", &slots("5W", "GM", "JOHN", "")));
        assert!(!suits("72 ES GL", &slots("10W", "GM", "JOHN", "")));
        assert!(!suits("72 ES GL", &slots("100W", "GM", "JOHN", "")));
    }

    #[test]
    fn good_night_is_for_the_evening() {
        assert!(suits("GN ES 73", &slots("100W", "GE", "JOHN", "")));
        assert!(!suits("GN ES 73", &slots("100W", "GM", "JOHN", "")));
    }

    #[test]
    fn an_operator_is_addressed_as_who_they_are_once_that_is_known() {
        assert!(suits("GM DR OM", &slots("100W", "GM", "JOHN", "")));
        assert!(!suits("GM DR YL", &slots("100W", "GM", "JOHN", "")));
        assert!(suits("GM DR OM", &slots("100W", "GM", "JOHN", "TOM")));
        assert!(!suits("GM DR OM", &slots("100W", "GM", "JOHN", "EWA")));
        assert!(suits("GM DR YL", &slots("100W", "GM", "JOHN", "EWA")));
    }

    #[test]
    fn a_yl_has_no_xyl() {
        let phrase = "XYL SEZ DINNER RDY HI";
        assert!(suits(phrase, &slots("100W", "GE", "JOHN", "")));
        assert!(!suits(phrase, &slots("100W", "GE", "EWA", "")));
    }
}
