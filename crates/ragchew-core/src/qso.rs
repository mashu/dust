//! A QSO, as the host drives it.
//!
//! The machine does no I/O and keeps no time. The host asks [`Qso::next`] what
//! is wanted, does it however suits its platform, and says when it is done, so
//! that one piece of code serves a terminal, a desktop app and a browser.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use alloc::{format, vec};

use crate::act::Act;
use crate::composer::{Brief, Composer, MAX_OVER_CHARS, Step, check, check_form};
use crate::parser::parse_over;
use crate::planner::{Ending, Mind, Role, draw_report};
use crate::rng::Rng;
use crate::slot::Slot;
use crate::station::{Station, on_air};
use crate::templates::Templates;
use crate::topic::Facts;

/// One of the two stations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The first named.
    A,
    /// The second named.
    B,
}

impl Side {
    /// The station on the other end.
    pub const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }
}

/// What the host has to do now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Next {
    /// An over is being written: call [`Qso::compose`].
    Compose,
    /// This over is ready: play it, then call [`Qso::sent`].
    Send {
        /// Who is sending.
        from: Side,
        /// What goes on the air.
        text: String,
    },
    /// It is your turn: call [`Qso::heard`] with what you sent.
    YourOver,
    /// The QSO is over.
    Done,
}

/// One over that went on the air.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Who sent it.
    pub from: Side,
    /// What was sent.
    pub text: String,
    /// For each character of it, the slot it came from: the station's own
    /// call, a name, a report. None for the words around them, and for all
    /// of an over that you sent.
    pub slots: Vec<Option<Slot>>,
}

#[derive(Debug)]
struct Job {
    side: Side,
    acts: Vec<Act>,
    begun: bool,
    seed: u64,
}

#[derive(Debug)]
enum Stage {
    Compose(Job),
    Ready {
        side: Side,
        text: String,
        slots: Vec<Option<Slot>>,
    },
    You,
    Done,
}

/// A QSO between two stations, each a bot unless it is you.
#[derive(Debug)]
pub struct Qso<C> {
    composer: C,
    fallback: Templates,
    rng: Rng,
    seed: u64,
    stations: [Station; 2],
    minds: [Mind; 2],
    you: Option<Side>,
    stage: Stage,
    log: Vec<Line>,
    miss_percent: u32,
    garble_percent: u32,
    fallbacks: u32,
}

/// `text` cut to what one over can hold, [`MAX_OVER_CHARS`], at the last
/// whole word: no over on the air is longer, and whatever comes after would
/// only make every reader of it slower. `text` is as [`on_air`] leaves it, so
/// every character is one byte.
fn within_an_over(mut text: String) -> String {
    if text.len() > MAX_OVER_CHARS {
        let cut = text[..=MAX_OVER_CHARS].rfind(' ').unwrap_or(MAX_OVER_CHARS);
        text.truncate(cut);
    }
    text
}

impl<C: Composer> Qso<C> {
    fn build(
        a: Station,
        b: Station,
        caller: Side,
        you: Option<Side>,
        composer: C,
        seed: u64,
    ) -> Self {
        let mut rng = Rng::new(seed);
        let role = |side: Side| {
            if side == caller {
                Role::Caller
            } else {
                Role::Answerer
            }
        };
        let minds = [
            Mind::new(role(Side::A), &a, you == Some(Side::B), &mut rng),
            Mind::new(role(Side::B), &b, you == Some(Side::A), &mut rng),
        ];
        let stage = if you == Some(caller) {
            Stage::You
        } else {
            Stage::Compose(Job {
                side: caller,
                acts: vec![Act::Cq],
                begun: false,
                seed: 0,
            })
        };
        let mut qso = Self {
            composer,
            fallback: Templates::new(),
            rng,
            seed,
            stations: [a, b],
            minds,
            you,
            stage,
            log: Vec::new(),
            miss_percent: 0,
            garble_percent: 0,
            fallbacks: 0,
        };
        qso.draw_reports();
        qso
    }

    /// Two bots: `a` calls CQ and `b` answers.
    pub fn listen(a: Station, b: Station, composer: C, seed: u64) -> Self {
        Self::build(a, b, Side::A, None, composer, seed)
    }

    /// You and a bot: the bot calls CQ and you answer it. You are
    /// [`Side::A`].
    pub fn with_you(you: Station, bot: Station, composer: C, seed: u64) -> Self {
        Self::build(you, bot, Side::B, Some(Side::A), composer, seed)
    }

    /// You and a bot: you call CQ and the bot answers. You are [`Side::A`].
    pub fn with_you_calling(you: Station, bot: Station, composer: C, seed: u64) -> Self {
        Self::build(you, bot, Side::A, Some(Side::A), composer, seed)
    }

    /// With each word on the air lost `percent` times in a hundred, once the
    /// two have each other's calls. A bot that loses a name asks for it.
    #[must_use]
    pub fn with_miss(mut self, percent: u32) -> Self {
        self.miss_percent = percent.min(100);
        self.draw_reports();
        self
    }

    /// With each word on the air that is not lost miscopied `percent` times
    /// in a hundred, the way Morse is miscopied: a dit lost or heard as a
    /// dah, two characters run together, one fallen apart into two.
    #[must_use]
    pub fn with_garble(mut self, percent: u32) -> Self {
        self.garble_percent = percent.min(100);
        self
    }

    /// With `side` giving this report, in place of one drawn: for a host
    /// that knows how strong the signal is.
    #[must_use]
    pub fn with_report(mut self, side: Side, report: &str) -> Self {
        self.minds[side.index()].report = on_air(report);
        self
    }

    fn draw_reports(&mut self) {
        // From the seed alone, so a later `with_miss` moves nothing else.
        let mut rng = Rng::new(self.seed ^ 0x5245_504F_5254);
        for mind in &mut self.minds {
            mind.report = draw_report(self.miss_percent, &mut rng);
        }
    }

    /// What the host has to do now. It changes only through
    /// [`Self::compose`], [`Self::sent`] and [`Self::heard`].
    pub fn next(&self) -> Next {
        match &self.stage {
            Stage::Compose(_) => Next::Compose,
            Stage::Ready { side, text, .. } => Next::Send {
                from: *side,
                text: text.clone(),
            },
            Stage::You => Next::YourOver,
            Stage::Done => Next::Done,
        }
    }

    /// Write up to `chars` more characters of the over being written. In a
    /// browser, give the page a turn between calls.
    pub fn compose(&mut self, chars: usize) -> Step {
        let Self {
            stage,
            composer,
            fallback,
            rng,
            stations,
            minds,
            fallbacks,
            ..
        } = self;
        let Stage::Compose(job) = stage else {
            return Step::Done;
        };
        let at = job.side.index();
        let slots = minds[at].slots(&stations[at]);
        let brief = Brief {
            acts: &job.acts,
            style: stations[at].style,
            heard: &minds[at].last_over,
            slots: &slots,
        };
        if !job.begun {
            job.seed = rng.next_u64();
            composer.begin(&brief, job.seed);
            job.begun = true;
        }
        if composer.write(chars) == Step::More {
            return Step::More;
        }
        let written = composer.take();
        let (text, form) = match check(&written, &brief) {
            Ok(text) => (text, written),
            Err(_) => {
                *fallbacks += 1;
                fallback.begin(&brief, job.seed);
                // The bank says only what it was asked to; if a host's
                // values happen to read as something else, form is all
                // that is left.
                let words = fallback.take();
                match check(&words, &brief).or_else(|_| check_form(&words, &brief)) {
                    Ok(text) => (text, words),
                    Err(_) => (
                        format!("DE {} K", brief.slots.my_call),
                        "DE {MY_CALL} K".to_string(),
                    ),
                }
            }
        };
        // Which slot each character came from: the form filled again, which
        // is the over that goes out.
        let slots = crate::slot::filled(&form, brief.slots)
            .filter(|(again, _)| *again == text)
            .map_or_else(|| vec![None; text.chars().count()], |(_, from)| from);
        let side = job.side;
        *stage = Stage::Ready { side, text, slots };
        Step::Done
    }

    /// `from`'s over has been played. A call for anybody else, or at any
    /// other time, does nothing.
    pub fn sent(&mut self, from: Side) {
        if !matches!(&self.stage, Stage::Ready { side, .. } if *side == from) {
            return;
        }
        let Stage::Ready { side, text, slots } = core::mem::replace(&mut self.stage, Stage::Done)
        else {
            return;
        };
        let listener = side.other();
        if self.you == Some(listener) {
            let said_last = matches!(
                self.minds[side.index()].ending,
                Ending::ClosedSecond | Ending::Finished
            );
            self.log.push(Line {
                from: side,
                text,
                slots,
            });
            self.stage = if said_last { Stage::Done } else { Stage::You };
            return;
        }
        self.hear(listener, &text);
        self.log.push(Line {
            from: side,
            text,
            slots,
        });
        self.turn(listener);
    }

    /// What you sent, one over at a time. Anything else than your turn does
    /// nothing.
    pub fn heard(&mut self, text: &str) {
        if !matches!(self.stage, Stage::You) {
            return;
        }
        let Some(you) = self.you else {
            return;
        };
        let text = within_an_over(on_air(text));
        let bot = you.other();
        self.hear(bot, &text);
        let slots = vec![None; text.chars().count()];
        self.log.push(Line {
            from: you,
            text,
            slots,
        });
        self.turn(bot);
    }

    fn hear(&mut self, listener: Side, text: &str) {
        let at = listener.index();
        // A call is what a QSO is made of: nobody fades out before it starts.
        let copied = if self.minds[at].peer.is_some() {
            crate::copy::copy_over(text, self.miss_percent, self.garble_percent, &mut self.rng)
        } else {
            text.to_string()
        };
        let over = parse_over(&copied);
        self.minds[at].absorb(&over, &self.stations[at].call, &copied);
    }

    fn turn(&mut self, side: Side) {
        let at = side.index();
        let overs = u32::try_from(self.log.len()).unwrap_or(u32::MAX);
        self.stage = match self.minds[at].decide(&self.stations[at], overs, &mut self.rng) {
            Some(acts) => Stage::Compose(Job {
                side,
                acts,
                begun: false,
                seed: 0,
            }),
            None => Stage::Done,
        };
    }

    /// The writer, to look at while it works.
    pub const fn composer(&self) -> &C {
        &self.composer
    }

    /// The writer back, once the QSO is done with it.
    pub fn into_composer(self) -> C {
        self.composer
    }

    /// Every over so far.
    pub fn log(&self) -> &[Line] {
        &self.log
    }

    /// One of the stations.
    pub fn station(&self, side: Side) -> &Station {
        &self.stations[side.index()]
    }

    /// What `side` has copied of the other, and the report it was given.
    pub fn copied(&self, side: Side) -> &Facts {
        &self.minds[side.index()].heard
    }

    /// The other's call as `side` copied it.
    pub fn copied_call(&self, side: Side) -> Option<&str> {
        self.minds[side.index()].peer.as_deref()
    }

    /// Which side is you, if either is.
    pub const fn you(&self) -> Option<Side> {
        self.you
    }

    /// How many overs a writer got wrong and the phrase bank wrote instead.
    pub const fn fallbacks(&self) -> u32 {
        self.fallbacks
    }
}
