//! QSOs of a contest between other stations, for the Listen screen to play
//! ([`crate::overhear`]): a run as Hear a QSO works one, but by a station
//! drawn for it, a little way into its contest, and heard through the
//! receiver as its callers are, since neither end of it is you.

use super::bot::{HeardTurn, heard_turns, qso_numbers, worked_to_hear};
use super::machine::Before;
use super::source::CallSource;
use super::turn::{Fade, Turn, sending_sec};
use crate::band::{FADE_OFFSET_MAX_SEC, Qsb};
use crate::callsign::{CallSpec, Countries, GeneratedCall};
use crate::overheard::OverheardTurn;
use crate::rng::{Rng, SplitMix64};
use crate::rulebook::data::fd::{draw_class, draw_section};
use crate::rulebook::data::names::draw_name;
use crate::rulebook::data::places::draw_place;
use crate::rulebook::data::power::draw_power;
use crate::rulebook::rules::{ContestRules, Sender, Side};
use crate::rulebook::{ContestKind, MS_PER_MINUTE, SerialModel};
use crate::sampling::Sampler;
use crate::session::Answered;
use crate::settings::{CONTEST_MINUTES_MAX, CharSetMode, TrainingSettings};
use crate::timing::{StationVoice, resolve_station};

/// How many QSOs of one station's are heard before another's: enough to
/// hear one follow another.
const QSOS_A_STATION: u32 = 3;

/// How long the running station takes over its next message once the air is
/// quiet, in milliseconds, beyond what the run gives it: the operator Hear
/// a QSO works with keys at once, and nobody on the air does.
const KEYS_AFTER_MS: (f64, f64) = (200.0, 750.0);

/// How far through its contest a station is heard, as a share of it: never
/// at its very first QSOs, nor past its end.
const ALONG: (f64, f64) = (0.03, 0.97);

/// The most QSOs a station has logged before those heard, so its serials
/// stay within the four digits a serial has.
const LOGGED_MOST: u32 = 9_900;

/// How many stations are drawn to find one that can run the contest: one is
/// passed over only where Dust cannot say what of its exchange it sends.
const STATION_DRAWS: usize = 20;

/// Where the callers come from: the learner's own sampler, asked at their
/// own settings, and never taught. Nobody copied what is overheard.
struct Overhearing<'a> {
    sampler: &'a mut Sampler,
    settings: &'a TrainingSettings,
}

impl CallSource for Overhearing<'_> {
    fn next_call(
        &mut self,
        settings: &TrainingSettings,
        spec: CallSpec,
        avoid: &dyn Fn(&str) -> bool,
    ) -> GeneratedCall {
        self.sampler.next_call(settings, spec, avoid)
    }

    fn learn(&mut self, _: Answered<'_>) {}

    fn next_speed(&mut self, _: &TrainingSettings) -> Option<(f64, f64)> {
        CallSource::next_speed(self.sampler, self.settings)
    }
}

/// The station whose run is overheard: how it sounds, and where on the
/// band's fading it is.
struct Runner {
    voice: StationVoice,
    qsb: Option<Qsb>,
    path_sec: f64,
}

/// A few QSOs of `kind` between a station running it and those that answer,
/// from `seed`, under the learner's `settings`, greeting as at the local
/// `hour`: the call of each station by its number ([`Sender::Caller`]), the
/// one running first, and every turn.
pub(crate) fn overhear_contest(
    seed: u64,
    settings: &TrainingSettings,
    sampler: &mut Sampler,
    kind: ContestKind,
    hour: u32,
) -> (Vec<String>, Vec<OverheardTurn>) {
    let mut rng = SplitMix64::new(seed);
    let mut source = Overhearing { sampler, settings };
    let mut run = settings.clone();
    // As picking Contest does it, so a pile-up chosen there is one here.
    run.set_char_set_mode(CharSetMode::Contest);
    run.contest.contest_kind = kind;
    draw_station(&mut run, &mut source, &mut rng);
    let mut voice = resolve_station(settings, &mut rng);
    if let Some((char_wpm, effective_wpm)) = source.next_speed(settings) {
        voice.char_wpm = char_wpm;
        voice.effective_wpm = effective_wpm;
    }
    let runner = Runner {
        voice,
        qsb: Qsb::of(&settings.band),
        path_sec: rng.pick_in_range(0.0, FADE_OFFSET_MAX_SEC),
    };
    let before = midway(kind.rules(), &mut rng);
    let (runtime, heard, _) =
        worked_to_hear(rng.seed(), &run, source, QSOS_A_STATION, hour, before);
    let calls = std::iter::once(heard.contest.my_call.as_str())
        .chain(runtime.machine.callers_calls())
        .map(str::to_string)
        .collect();
    let turns = heard_turns(runtime.turns, &heard);
    let numbers = qso_numbers(&turns, kind.rules().signoff);
    let turns = turns
        .into_iter()
        .zip(numbers)
        .enumerate()
        .map(|(at, (HeardTurn { quiet_ms, turn }, qsos))| {
            let keys_after = if at == 0 {
                0
            } else {
                rng.pick_in_range(KEYS_AFTER_MS.0, KEYS_AFTER_MS.1) as u64
            };
            OverheardTurn {
                quiet_ms: quiet_ms + keys_after,
                turn: through_the_receiver(turn, &runner, settings),
                qsos,
            }
        })
        .collect();
    (calls, turns)
}

/// Put a station that can run the contest of `run` in the place of yours,
/// its call from `source` and what it sends from `rng`: from where the
/// contest's callers are, on either side of it, but for Field Day, whose
/// callers from abroad only answer.
fn draw_station(run: &mut TrainingSettings, source: &mut Overhearing<'_>, rng: &mut SplitMix64) {
    let rules = run.contest.contest_kind.rules();
    for _ in 0..STATION_DRAWS {
        let side = if rng.f64() < 0.5 { Side::WVe } else { Side::Dx };
        let mut spec = rules
            .callers(side)
            .with_dx(run.contest.hunter_dx_percent)
            .with_odds(&run.contest.caller_odds);
        if spec.countries == Countries::FieldDay {
            spec.countries = Countries::NorthAmerica;
        }
        let call = source.next_call(run, spec, &|_| false);
        let station = &mut run.contest;
        station.set_my_call(&call.text);
        station.set_my_name(draw_name(call.country, rng));
        station.set_my_state(draw_place(&call.text, true, rng).unwrap_or_default());
        // By where its call and its state put it.
        station.my_zone = 0;
        station.set_my_power(draw_power(rng));
        station.set_my_class(draw_class(rng));
        station.set_my_section(draw_section(&call.text, rng));
        if station.my_call == call.text && station.missing().is_none() {
            return;
        }
    }
}

/// How far into its contest a station is heard, and what it has logged by
/// then, as its callers' logs grow.
fn midway(rules: &ContestRules, rng: &mut SplitMix64) -> Before {
    let along = rng.pick_in_range(ALONG.0, ALONG.1);
    let minutes = CONTEST_MINUTES_MAX;
    let ms = (along * f64::from(minutes) * MS_PER_MINUTE as f64) as u64;
    let next = rules
        .serials
        .map_or(1, |fit| SerialModel::draw(fit, minutes, rng).serial_at(ms));
    Before {
        ms,
        qsos: next.saturating_sub(1).min(LOGGED_MOST),
    }
}

/// `turn`, worked as yours, with your messages sent by `runner` instead:
/// heard through the receiver, in its own voice and its own time, and those
/// who answer as long after them as they were. It is caller 0 in it, and
/// each caller one further on.
fn through_the_receiver(mut turn: Turn, runner: &Runner, settings: &TrainingSettings) -> Turn {
    let mut messages: Vec<Message> = Vec::new();
    for segment in &turn.segments {
        if segment.who == Sender::You {
            let start_sec = moved(&messages, segment.start_sec);
            let lasts = sending_sec(&segment.text, settings, &runner.voice);
            messages.push(Message {
                from: (segment.start_sec, segment.end_sec),
                to: (start_sec, start_sec + lasts),
            });
        }
    }
    let mut runs = messages.iter().map(|message| message.to);
    let at_run_ms = turn.at_run_ms;
    for segment in &mut turn.segments {
        match segment.who {
            Sender::You => {
                segment.who = Sender::Caller(0);
                segment.voice = runner.voice;
                if let Some(to) = runs.next() {
                    (segment.start_sec, segment.end_sec) = to;
                }
                let start_sec = segment.start_sec;
                segment.fade = Fade::along(runner.qsb, None, runner.path_sec, at_run_ms, start_sec);
            }
            Sender::Caller(_) | Sender::Qrm => {
                if let Sender::Caller(number) = segment.who {
                    segment.who = Sender::Caller(number + 1);
                }
                let lasts = segment.end_sec - segment.start_sec;
                segment.start_sec = moved(&messages, segment.start_sec);
                segment.end_sec = segment.start_sec + lasts;
            }
        }
    }
    turn
}

/// When a message of the runner's started and ended in the turn as worked,
/// and when it does in the runner's own voice, in seconds into the turn.
struct Message {
    from: (f64, f64),
    to: (f64, f64),
}

/// The moment `at_sec` of a turn as worked, with its `messages` moved: as
/// long after a message as it was, or as far through one.
fn moved(messages: &[Message], at_sec: f64) -> f64 {
    let Some(Message { from, to }) = messages
        .iter()
        .rev()
        .find(|message| at_sec >= message.from.0)
    else {
        return at_sec;
    };
    if at_sec >= from.1 {
        to.1 + (at_sec - from.1)
    } else {
        to.0 + (at_sec - from.0) / (from.1 - from.0) * (to.1 - to.0)
    }
}
