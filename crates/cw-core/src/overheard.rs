//! QSOs to listen in on: two other stations, neither of them you, talking
//! or working a contest, one conversation after another for as long as the
//! Listen screen plays them.
//!
//! Every station is drawn as a session draws one, from the speed, tone and
//! strength ranges in the settings, with a fist of its own, and both ends
//! are heard through the receiver, each fading along a path of its own.
//! A contest's QSOs are a run's, worked by a station drawn for them
//! ([`crate::contest`]); a ragchew is ragchew's, two of its operators
//! copying each other as they go.
//!
//! Nothing here is copied by the learner, so nothing is learned from it: the
//! sampler gives the calls it would like heard, and is taught nothing.

use ragchew_core::{Next, Qso, Station, Step, Talk, Templates};

use crate::band::{FADE_OFFSET_MAX_SEC, Qsb};
use crate::contest::{CallSource, Fade, Segment, Turn, overhear_contest, sending_sec};
use crate::rng::{Rng, SplitMix64};
use crate::rulebook::ContestKind;
use crate::rulebook::rules::Sender;
use crate::sampling::Sampler;
use crate::settings::{QsoChoice, RagchewLength, TrainingSettings};
use crate::timing::resolve_station;

/// How many words in a hundred an operator in a ragchew misses, so that now
/// and then one asks the other for a repeat, as on the air: about one long
/// ragchew in five has one.
const MISSED_PERCENT: u32 = 2;

/// How long an operator takes to answer in a ragchew, in milliseconds, and
/// to answer a CQ, where nobody has been called on yet.
const ANSWERS_AFTER_MS: (f64, f64) = (700.0, 2_200.0);

/// The most overs a ragchew is heard for. None comes near it, but a
/// conversation that never ended would be written for ever.
const OVERS_MOST: usize = 60;

/// How many characters a ragchew's writer is asked for at a time.
const WRITES: usize = 256;

/// What a QSO heard is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QsoKind {
    /// Two operators talking.
    Ragchew,
    /// A station running this contest, and those who answer it.
    Contest(ContestKind),
}

impl QsoKind {
    /// What the screens call it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ragchew => "Ragchew",
            Self::Contest(kind) => kind.label(),
        }
    }
}

/// One conversation overheard: a ragchew, or a few QSOs of one station's
/// contest.
#[derive(Clone, Debug, PartialEq)]
pub struct OverheardQsos {
    pub kind: QsoKind,
    /// The call of each station in it by its number ([`Sender::Caller`]),
    /// the one that called CQ first.
    pub calls: Vec<String>,
    /// Every turn that goes on the air, in order.
    pub turns: Vec<OverheardTurn>,
}

impl OverheardQsos {
    /// The call of `who`; none for QRM, which says no more of itself.
    pub fn call_of(&self, who: Sender) -> Option<&str> {
        match who {
            Sender::Caller(number) => self.calls.get(number as usize).map(String::as_str),
            Sender::You | Sender::Qrm => None,
        }
    }
}

/// One turn of QSOs overheard: a station's message, and any that answer it,
/// none of them you.
#[derive(Clone, Debug, PartialEq)]
pub struct OverheardTurn {
    /// The quiet before it, after the turn before had ended, in
    /// milliseconds.
    pub quiet_ms: u64,
    pub turn: Turn,
    /// Which of the conversation's QSOs each segment of the turn is part
    /// of, counted from 1.
    pub qsos: Vec<u32>,
}

impl QsoChoice {
    /// Whether a conversation of `kind` may come of it.
    pub fn includes(self, kind: QsoKind) -> bool {
        match self {
            Self::Mix => true,
            Self::Ragchew => kind == QsoKind::Ragchew,
            Self::AnyContest => kind != QsoKind::Ragchew,
            Self::Contest(only) => kind == QsoKind::Contest(only),
        }
    }

    /// What the next conversation is, `last` having been the one before: of
    /// contests, another than that; and of a mix, never a ragchew after a
    /// ragchew, and after a contest one as likely as another contest.
    pub fn next(self, last: Option<QsoKind>, rng: &mut impl Rng) -> QsoKind {
        match self {
            Self::Ragchew => QsoKind::Ragchew,
            Self::Contest(kind) => QsoKind::Contest(kind),
            Self::Mix if last != Some(QsoKind::Ragchew) && rng.f64() < 0.5 => QsoKind::Ragchew,
            Self::Mix | Self::AnyContest => {
                let others: Vec<QsoKind> = ContestKind::ALL
                    .into_iter()
                    .map(QsoKind::Contest)
                    .filter(|kind| Some(*kind) != last)
                    .collect();
                others[rng.usize_in(0, others.len() - 1)]
            }
        }
    }
}

/// A conversation of `kind` to listen in on, from `seed`, under `settings`,
/// greeting as at the local `hour`. The calls of a contest's stations come
/// from `sampler`, which is taught nothing, and every station's speed too
/// where the settings have it follow your copy.
pub fn overhear(
    seed: u64,
    settings: &TrainingSettings,
    sampler: &mut Sampler,
    kind: QsoKind,
    hour: u32,
) -> OverheardQsos {
    let (calls, turns) = match kind {
        QsoKind::Ragchew => overhear_ragchew(seed, settings, sampler, hour),
        QsoKind::Contest(kind) => overhear_contest(seed, settings, sampler, kind, hour),
    };
    OverheardQsos { kind, calls, turns }
}

/// A ragchew between two stations as long as `settings` ask: ragchew's own
/// two operators, each hearing the other as well as anyone does
/// ([`MISSED_PERCENT`]), every over in the voice drawn for its station.
fn overhear_ragchew(
    seed: u64,
    settings: &TrainingSettings,
    sampler: &mut Sampler,
    hour: u32,
) -> (Vec<String>, Vec<OverheardTurn>) {
    let mut rng = SplitMix64::new(seed);
    let talk = match settings.playback.listen_ragchew {
        RagchewLength::Short => Talk::Terse,
        RagchewLength::Medium => Talk::Plain,
        RagchewLength::Long => Talk::Chatty,
    };
    let [one, two] = two_stations(&mut rng, hour, talk);
    let calls = vec![one.call.clone(), two.call.clone()];
    let mut qso = Qso::listen(one, two, Templates::new(), rng.seed()).with_miss(MISSED_PERCENT);
    let stations = [(); 2].map(|()| {
        let mut voice = resolve_station(settings, &mut rng);
        if let Some((char_wpm, effective_wpm)) = CallSource::next_speed(sampler, settings) {
            voice.char_wpm = char_wpm;
            voice.effective_wpm = effective_wpm;
        }
        (voice, rng.pick_in_range(0.0, FADE_OFFSET_MAX_SEC))
    });
    let qsb = Qsb::of(&settings.band);
    let mut turns: Vec<OverheardTurn> = Vec::new();
    let mut at_run_ms = 0;
    while turns.len() < OVERS_MOST {
        let (from, text) = match qso.next() {
            Next::Compose => {
                while qso.compose(WRITES) == Step::More {}
                continue;
            }
            Next::Send { from, text } => (from, text),
            // Nobody in it is you.
            Next::YourOver | Next::Done => break,
        };
        qso.sent(from);
        let number = match from {
            ragchew_core::Side::A => 0,
            ragchew_core::Side::B => 1,
        };
        let quiet_ms = if turns.is_empty() {
            0
        } else {
            rng.pick_in_range(ANSWERS_AFTER_MS.0, ANSWERS_AFTER_MS.1) as u64
        };
        at_run_ms += quiet_ms;
        let (voice, path_sec) = stations[number];
        let end_sec = sending_sec(&text, settings, &voice);
        turns.push(OverheardTurn {
            quiet_ms,
            turn: Turn {
                id: turns.len() as u64,
                at_run_ms,
                starts_at: None,
                segments: vec![Segment {
                    who: Sender::Caller(number as u32),
                    text,
                    voice,
                    start_sec: 0.0,
                    end_sec,
                    fade: Fade::along(qsb, None, path_sec, at_run_ms, 0.0),
                    skip_sec: 0.0,
                }],
            },
            qsos: vec![1],
        });
        at_run_ms += (end_sec * 1_000.0).ceil() as u64;
    }
    (calls, turns)
}

/// Two stations for a ragchew at `hour`, their calls apart, each saying as
/// much as `talk` has them.
fn two_stations(rng: &mut SplitMix64, hour: u32, talk: Talk) -> [Station; 2] {
    let mut facts = ragchew_core::Rng::new(rng.seed());
    let mut station = || {
        let mut station = Station::random_at(hour, &mut facts);
        station.style.talk = talk;
        station
    };
    let one = station();
    let mut two = station();
    // One in millions: the same call drawn twice is drawn again.
    while two.call == one.call {
        two = station();
    }
    [one, two]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::callsign::parse_callsign;
    use crate::contest::{CallerHabits, GREETING_HOUR, RunStyle, plan_turn};
    use crate::morse::morse_for;
    use crate::settings::CharSetMode;

    fn sampler(settings: &TrainingSettings) -> Sampler {
        Sampler::new(&[], settings, 7)
    }

    fn overheard(seed: u64, settings: &TrainingSettings, kind: QsoKind) -> OverheardQsos {
        overhear(seed, settings, &mut sampler(settings), kind, GREETING_HOUR)
    }

    /// Every kind of QSO there is to hear.
    fn kinds() -> impl Iterator<Item = QsoKind> {
        [QsoKind::Ragchew]
            .into_iter()
            .chain(ContestKind::ALL.map(QsoKind::Contest))
    }

    /// How long a conversation lasts, in seconds, its pauses in it.
    fn lasts(heard: &OverheardQsos, settings: &TrainingSettings) -> f64 {
        heard
            .turns
            .iter()
            .map(|heard| {
                heard.quiet_ms as f64 / 1_000.0
                    + plan_turn(&heard.turn, settings).wanted.duration_sec
            })
            .sum()
    }

    /// Whatever the QSOs are of, and however the contest's callers are set
    /// to call, none of what is heard is you: each send is a station's with
    /// a call of its own, or QRM, through the receiver, in a voice from the
    /// ranges the settings hold, of characters Morse has.
    #[test]
    fn nobody_overheard_is_you() {
        for (style, habits) in [
            (RunStyle::Single, CallerHabits::Easy),
            (RunStyle::Pileup, CallerHabits::Rough),
        ] {
            let mut settings = TrainingSettings::default();
            settings.contest.contest_style = style;
            settings.contest.contest_habits = habits;
            settings.contest.my_call = "SO5KM".to_string();
            let settings = settings.clamp();
            for kind in kinds() {
                for seed in 0..12 {
                    let case = format!("{kind:?} {style:?} seed {seed}");
                    let heard = overheard(seed, &settings, kind);
                    assert_eq!(heard.kind, kind);
                    assert!(heard.turns.len() >= 4, "{case}");
                    assert!(
                        heard
                            .calls
                            .iter()
                            .all(|call| parse_callsign(call).is_some()),
                        "{case}: {:?}",
                        heard.calls
                    );
                    assert!(!heard.calls.contains(&"SO5KM".to_string()), "{case}");
                    let opens = &heard.turns[0].turn.segments[0];
                    assert_eq!(opens.who, Sender::Caller(0), "{case}");
                    assert!(opens.text.starts_with("CQ "), "{case}: {}", opens.text);
                    assert!(opens.text.contains(&heard.calls[0]), "{case}");
                    for OverheardTurn { turn, qsos, .. } in &heard.turns {
                        assert_eq!(turn.segments.len(), qsos.len(), "{case}");
                        assert_eq!(turn.starts_at, None, "{case}: each on its own");
                        for segment in &turn.segments {
                            let known = heard.call_of(segment.who).is_some();
                            assert!(known || segment.who == Sender::Qrm, "{case}");
                            let sends = segment.text.chars().filter(|c| *c != ' ');
                            assert!(sends.clone().count() > 0, "{case}");
                            for ch in sends {
                                assert!(morse_for(ch).is_some(), "{case}: {ch}");
                            }
                            let p = &settings.playback;
                            let speeds = p.char_wpm_min * 0.75..=p.char_wpm_max;
                            // QRM keeps to speeds of its own.
                            assert!(
                                !known || speeds.contains(&segment.voice.char_wpm),
                                "{case}: {:?}",
                                segment.voice
                            );
                        }
                        let planned = plan_turn(turn, &settings);
                        assert!(planned.wanted.events.is_empty(), "{case}: nothing dry");
                        assert_eq!(planned.muted_until, None, "{case}: nothing muted");
                        assert_eq!(planned.others.len(), turn.segments.len(), "{case}");
                        assert!(
                            (planned.wanted.duration_sec - turn.duration_sec()).abs() < 1e-6,
                            "{case}: {} against {}",
                            planned.wanted.duration_sec,
                            turn.duration_sec()
                        );
                    }
                }
            }
        }
    }

    /// A contest's conversation is a few QSOs of one station's, whichever
    /// contest it is: they are counted one after another, and what the
    /// station sends of itself is whole, its serial going on by one from
    /// wherever in its contest it is.
    #[test]
    fn a_station_overheard_is_in_the_midst_of_its_contest() {
        let settings = TrainingSettings::default().clamp();
        let mut firsts = Vec::new();
        for kind in ContestKind::ALL {
            for seed in 0..20 {
                let case = format!("{kind:?} seed {seed}");
                let heard = overheard(seed, &settings, QsoKind::Contest(kind));
                let numbers = heard
                    .turns
                    .iter()
                    .flat_map(|heard| heard.qsos.iter().copied());
                assert_eq!(numbers.clone().next(), Some(1), "{case}");
                assert_eq!(numbers.max(), Some(3), "{case}");
                if kind != ContestKind::Wpx {
                    continue;
                }
                let serials: Vec<u32> = heard
                    .turns
                    .iter()
                    .flat_map(|heard| &heard.turn.segments)
                    .filter(|segment| segment.who == Sender::Caller(0))
                    .filter_map(|segment| segment.text.split_once(" 5NN "))
                    .filter_map(|(_, sent)| crate::contest::read_number(sent))
                    .collect();
                assert!(serials.len() >= 3, "{case}: {serials:?}");
                assert_eq!(serials[serials.len() - 1], serials[0] + 2, "{case}");
                firsts.push(serials[0]);
            }
        }
        let under_way = firsts.iter().filter(|first| **first > 3).count();
        assert!(under_way > 12, "most well under way: {firsts:?}");
    }

    /// Whoever answers starts after the station running has finished, in
    /// its own voice, however much slower or faster that is than the voice
    /// the run was worked in.
    #[test]
    fn an_answer_waits_for_the_message_it_answers() {
        for wpm in [10.0, 45.0] {
            let mut settings = TrainingSettings::default();
            settings.playback.char_wpm_min = wpm;
            settings.playback.char_wpm_max = wpm;
            settings.contest.my_wpm = 25;
            let settings = settings.clamp();
            for kind in ContestKind::ALL {
                let heard = overheard(3, &settings, QsoKind::Contest(kind));
                for OverheardTurn { turn, .. } in &heard.turns {
                    let (runs, answers): (Vec<&Segment>, Vec<&Segment>) = turn
                        .segments
                        .iter()
                        .partition(|segment| segment.who == Sender::Caller(0));
                    let done = runs.iter().map(|run| run.end_sec).fold(0.0, f64::max);
                    for answer in answers {
                        let after = answer.start_sec - done;
                        assert!(after > 0.0, "{kind:?} at {wpm}: {after} s");
                    }
                    for run in runs {
                        assert!((run.voice.char_wpm - wpm).abs() < 1e-9);
                    }
                }
            }
        }
    }

    /// Two stations, over and over: both identified, one after the other,
    /// the length asked for, and about as long as the screen says it is.
    #[test]
    fn a_ragchew_runs_as_long_as_asked() {
        let mut settings = TrainingSettings::default();
        settings.playback.char_wpm_min = 20.0;
        settings.playback.char_wpm_max = 20.0;
        settings.playback.fist_variation = 0.0;
        let mut settings = settings.clamp();
        for length in RagchewLength::ALL {
            settings.playback.listen_ragchew = length;
            let mut minutes: Vec<f64> = Vec::new();
            for seed in 0..60 {
                let heard = overheard(seed, &settings, QsoKind::Ragchew);
                assert_ne!(heard.calls[0], heard.calls[1]);
                assert!(heard.turns.len() < OVERS_MOST, "seed {seed} never ended");
                for pair in heard.turns.windows(2) {
                    assert_ne!(
                        pair[0].turn.segments[0].who, pair[1].turn.segments[0].who,
                        "seed {seed}: over to the other"
                    );
                    assert!(pair[1].quiet_ms >= 500, "nobody answers at once");
                }
                minutes.push(lasts(&heard, &settings) / 60.0);
            }
            minutes.sort_by(f64::total_cmp);
            let (median, said) = (minutes[minutes.len() / 2], length.minutes(&settings));
            assert!(
                (median / said - 1.0).abs() < 0.15,
                "{length:?}: {median:.1} minutes, said to be {said:.1}"
            );
        }
    }

    /// Both ends of every QSO fade, each along a path of its own, while the
    /// band does, and neither while it does not.
    #[test]
    fn each_station_overheard_fades_on_its_own() {
        let mut settings = TrainingSettings::default();
        settings.contest.contest_flutter = false;
        for on in [true, false] {
            settings.band.qsb_enabled = on;
            let settings = settings.clone().clamp();
            for kind in kinds() {
                let heard = overheard(5, &settings, kind);
                let mut paths = std::collections::BTreeMap::new();
                for segment in heard.turns.iter().flat_map(|heard| &heard.turn.segments) {
                    assert_eq!(segment.fade.is_some(), on, "{kind:?}: {segment:?}");
                    if let (Sender::Caller(number), Some(fade)) = (segment.who, segment.fade) {
                        paths.entry(number).or_insert(fade.from_sec);
                    }
                }
                if on {
                    let first = paths[&0];
                    assert!(paths.len() > 1, "{kind:?}");
                    assert!(paths.values().skip(1).all(|at| (at - first).abs() > 1e-3));
                }
            }
        }
    }

    /// Where the speed follows your copy, stations are heard at it, and
    /// hearing them never moves it: the operator who works a contest here
    /// copies every character, and none of that is yours.
    #[test]
    fn what_is_overheard_teaches_nothing() {
        for mode in [CharSetMode::Koch, CharSetMode::Contest] {
            let mut settings = TrainingSettings::default();
            settings.set_char_set_mode(mode);
            settings.playback.adaptive_speed = true;
            settings.contest.contest_adapt_speed = true;
            settings.playback.char_wpm_min = 10.0;
            settings.playback.char_wpm_max = 50.0;
            let settings = settings.clamp();
            let mut sampler = sampler(&settings);
            let mut heard_at = |seeds: std::ops::Range<u64>| {
                let mut speeds: Vec<f64> = Vec::new();
                for seed in seeds {
                    for kind in [QsoKind::Ragchew, QsoKind::Contest(ContestKind::Wpx)] {
                        let heard = overhear(seed, &settings, &mut sampler, kind, GREETING_HOUR);
                        let sent = heard.turns.iter().flat_map(|heard| &heard.turn.segments);
                        speeds.extend(sent.map(|segment| segment.voice.char_wpm));
                    }
                }
                speeds.iter().sum::<f64>() / speeds.len() as f64
            };
            let (early, late) = (heard_at(0..30), heard_at(30..60));
            assert!(
                (early - late).abs() < 2.5,
                "{mode:?}: {early:.1} WPM, then {late:.1}"
            );
        }
    }

    /// A mix has a ragchew about as often as a contest, and never two
    /// running; contests alone never the same one twice running; and one
    /// choice is that one, over and over.
    #[test]
    fn what_comes_next_is_as_chosen_and_never_the_same_twice_in_a_mix() {
        let mut rng = SplitMix64::new(11);
        let mut heard = |choice: QsoChoice| {
            let mut last = None;
            (0..400)
                .map(|_| {
                    let next = choice.next(last, &mut rng);
                    assert!(choice.includes(next), "{choice:?}: {next:?}");
                    last = Some(next);
                    next
                })
                .collect::<Vec<QsoKind>>()
        };
        let ragchews = |heard: &[QsoKind]| {
            heard
                .iter()
                .filter(|kind| **kind == QsoKind::Ragchew)
                .count()
        };
        let mix = heard(QsoChoice::Mix);
        assert!(mix.windows(2).all(|pair| pair[0] != pair[1]));
        assert!((90..180).contains(&ragchews(&mix)), "{}", ragchews(&mix));
        for kind in ContestKind::ALL {
            assert!(mix.contains(&QsoKind::Contest(kind)), "{kind:?}");
        }
        let contests = heard(QsoChoice::AnyContest);
        assert_eq!(ragchews(&contests), 0);
        assert!(contests.windows(2).all(|pair| pair[0] != pair[1]));
        assert_eq!(ragchews(&heard(QsoChoice::Ragchew)), 400);
        let pota = QsoKind::Contest(ContestKind::Pota);
        let only = heard(QsoChoice::Contest(ContestKind::Pota));
        assert!(!QsoChoice::Contest(ContestKind::Pota).includes(QsoKind::Ragchew));
        assert!(!QsoChoice::AnyContest.includes(QsoKind::Ragchew));
        assert!(!QsoChoice::Ragchew.includes(pota));
        assert!(only.iter().all(|kind| *kind == pota));
    }
}
