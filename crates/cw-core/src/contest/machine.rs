//! A contest run as a pure state machine, beside the group session's
//! [`crate::machine::SessionMachine`] and built the same way: `apply(event,
//! now)` hands back effects for the runtime to carry out, a timer is
//! cancelled by forgetting its id, and every draw comes from the run's seed,
//! through a generator of its own for each caller, so a seed and a list of
//! events always make the same run.
//!
//! Each thing you send is a [`Turn`]: your message and every reply to it,
//! decided when you key it. The runtime plays it and says when its sound
//! started, ended, was cancelled or failed. Callers wait for you as
//! MorseRunner's do ([`super::caller`]); one whose wait runs out while a
//! turn is on calls in it, planned with the turn, and on a quiet frequency
//! the machine's patience timer runs out and it calls again, in a turn of
//! its own.
//!
//! In a pile-up several call at once, as many as the Band card's stations
//! range draws after each CQ or TU. A caller still sending when you key over
//! it never hears you, and goes on sending over you; only the best match
//! answers a call or a partial; and now and then a caller misses your
//! exchange, or one worked before calls again.
//!
//! What you copy is kept as you keyed it, for the run's groups
//! ([`super::record`]): each call when you first sent it with your
//! exchange, each field as typed, and how often you asked for either.

use std::collections::BTreeSet;

use super::caller::{CallMatch, Caller, CallerState, Likeness, Says, exchange_at, match_call};
use super::check::{QsoCheck, QsoText, check_qso};
use super::clock::RunClock;
use super::esm::{
    EntryField, Fields, QsoState, call_copied, esm, loggable, message_text, unheard_hint,
};
use super::message::MessagePart;
use super::parse::{Reading, normalize_call, parse_exchange};
use super::place::{filter_capacity, place_contest_caller};
use super::qrm::Qrm;
use super::record::{ContestRun, LAYOUT, LOGGED, LOST, NIL, QsoRecord, tells_speed};
use super::score::rate_at;
use super::source::CallSource;
use super::turn::{
    Fade, Segment, Turn, char_spans, sending_sec, sounding_at, word_gap_sec, your_voice,
};
use crate::alignment::CopyTally;
use crate::band::Qsb;
use crate::callsign::parse_callsign;
use crate::machine::COUNTDOWN_STEP_MS;
use crate::mono::whole_ms;
use crate::recognition::{CharTimes, Keys};
use crate::rng::{Rng, SplitMix64};
use crate::rulebook::data::places::home_country;
use crate::rulebook::data::zones::home_continent;
use crate::rulebook::exchange::Field;
use crate::rulebook::rules::{
    ContestRules, FAREWELLS, Fill, GREETING_HOUR, Sender, Side, greeting,
};
use crate::rulebook::{CallerHabits, MS_PER_MINUTE, RunStyle};
use crate::score::MIN_RESPONSE_MS_PER_CHAR;
use crate::session::{
    Answered, GroupResult, MonoMs, PauseWhy, SessionResult, SessionTiming, Untimed,
};
use crate::settings::{STATIONS_MAX, STATIONS_MIN, TrainingSettings, WPM_MAX, WPM_MIN};
use crate::timing::CharSpan;
use crate::timing::{SEND_RELEASE_SEC, StationVoice};

/// Where a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContestPhase {
    /// Counting down to the first CQ, `left` seconds to go.
    Countdown {
        left: u32,
    },
    Running,
    /// Silent, the clock held, every timer forgotten.
    Paused {
        why: PauseWhy,
    },
    Finished,
    Aborted,
}

/// What you can do in a run, as keys and buttons (§4.5 of the design).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKey {
    /// Enter: what the QSO needs next ([`esm`]).
    Esm,
    Cq,
    /// Your exchange.
    Exchange,
    /// TU without logging, as MorseRunner's F3.
    Tu,
    MyCall,
    /// Their call as the Call field holds it.
    HisCall,
    HisCallAndExchange,
    B4,
    /// `?`: send it again.
    Again,
    Nil,
    NrQuery,
    /// TU, and log the QSO.
    TuAndLog,
    /// Log the QSO without sending anything.
    LogOnly,
    /// Clear both fields and start the QSO's keying again.
    Wipe,
    /// Esc: stop sending.
    StopTx,
}

impl OpKey {
    /// The key that sends `part` on its own: what Enter presses, part by
    /// part, as MorseRunner lights the keys Enter sends. Enter's TU logs, as
    /// TU and log does.
    pub fn sending(part: &MessagePart) -> Self {
        match part {
            MessagePart::Cq => Self::Cq,
            MessagePart::HisCall(_) => Self::HisCall,
            MessagePart::Exchange => Self::Exchange,
            MessagePart::Again => Self::Again,
            MessagePart::Tu => Self::TuAndLog,
            MessagePart::MyCall => Self::MyCall,
            MessagePart::B4 => Self::B4,
            MessagePart::Nil => Self::Nil,
            MessagePart::NrQuery => Self::NrQuery,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ContestEvent {
    /// A key, once any paddle letter in progress has finished, with the
    /// fields as they are then: boxed, as they are the most any event
    /// carries.
    Key {
        key: OpKey,
        fields: Box<Fields>,
    },
    /// A turn's sound has started, on each attempt, retries too:
    /// `output_from` is when it goes to the audio output, `heard_from` when
    /// it reaches the ear, as far as the device says.
    TurnStarted {
        id: u64,
        heard_from: MonoMs,
        output_from: MonoMs,
    },
    TurnEnded {
        id: u64,
    },
    /// A turn's sound was held up on its way, its audio parked or its clock
    /// fallen behind, however it ended: it went out later than planned, and
    /// nothing heard in it can be timed from.
    TurnHeldUp {
        id: u64,
    },
    /// Some of a turn's sound went unheard, `from_sec` to `until_sec` into
    /// it: the browser fell so far behind its audio clock that it skipped
    /// it. Said as soon as it is found, before the turn ends, and nothing
    /// heard in the turn is timed from, as nothing in one held up is. A
    /// caller's send any of which it skipped is heard no more than one sent
    /// under your message is.
    TurnMissed {
        id: u64,
        from_sec: f64,
        until_sec: f64,
    },
    /// A turn was stopped, or a newer one replaced it: always ignored.
    TurnCancelled {
        id: u64,
    },
    /// A turn's sound failed after every retry.
    TurnFailed {
        id: u64,
    },
    TimerFired {
        id: u64,
    },
    /// Pause, from `at`: a pause noticed late is stamped when it began.
    Pause {
        why: PauseWhy,
        at: MonoMs,
    },
    Resume,
    /// − / +: your speed, in WPM, from your next message on. The callers'
    /// speeds are the Speed card's.
    Speed {
        delta: i32,
    },
    FinishNow,
    Abort,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ContestEffect {
    /// Play this turn. Starting it releases whatever was playing.
    PlayTurn(Turn),
    StopAudio,
    /// Let go of the player altogether, so the band falls silent and the
    /// screen may sleep.
    ReleaseAudio,
    /// Send [`ContestEvent::TimerFired`] with this id once `ms` have passed.
    StartTimer {
        id: u64,
        ms: u32,
    },
    ClearFields,
    Focus(EntryField),
    /// Say this to a screen reader, once the air is quiet.
    Announce(String),
    PersistAndShowResults,
    /// "No stations worked — nothing kept".
    ShowNothingKept,
    AbortToHome,
}

/// What is on the air: when it reached the ear, your own message, and when
/// each station sends, without what they send.
#[derive(Clone, Debug, PartialEq)]
pub struct AirView {
    pub heard_from: MonoMs,
    pub my_text: String,
    /// Where each character of your message that sounds stops sounding, in
    /// seconds from the start of the turn, by its byte in `my_text`.
    pub my_chars: Vec<(usize, f64)>,
    pub spans: Vec<(Sender, f64, f64)>,
}

impl AirView {
    /// How far into the turn the ear is at `now`, in seconds; nothing has
    /// reached it before its sound does.
    fn heard_sec(&self, now: MonoMs) -> f64 {
        now.since(self.heard_from) as f64 / 1_000.0
    }

    /// What is still being sent of your message at `now`: from the
    /// character sounding then, as a key now would send it again. Empty
    /// once it has all gone out.
    pub fn still_sending(&self, now: MonoMs) -> &str {
        let at_sec = self.heard_sec(now);
        self.my_chars
            .iter()
            .find(|(_, end)| *end > at_sec)
            .map_or("", |(at, _)| &self.my_text[*at..])
    }

    /// How many callers are sending at `now`: a station on your frequency
    /// that is not calling you is none. What they send is never shown.
    pub fn calling(&self, now: MonoMs) -> usize {
        let at_sec = self.heard_sec(now);
        self.spans
            .iter()
            .filter(|(who, start, end)| who.is_caller() && *start <= at_sec && at_sec < *end)
            .count()
    }
}

/// With Show copy on, what a station on your frequency sent, and when it
/// shows on the screen: a second after its send has ended.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownText {
    pub at: MonoMs,
    /// What it sent, the whole of it, whatever of it a key of yours
    /// carried over into a turn of its own.
    pub text: String,
    /// It is a station on your frequency that is not calling you.
    pub qrm: bool,
}

/// Where a logged QSO's check stands.
#[derive(Clone, Debug, PartialEq)]
pub enum RowStatus {
    /// The station has not finished with you yet: `…`.
    Pending,
    Checked(QsoCheck),
}

/// One logged QSO, as the live log shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct LogRow {
    /// Its number in the log, from 1.
    pub n: u32,
    /// When it was logged, in run time.
    pub at_ms: u64,
    pub call: String,
    /// What you logged of its exchange, each field's value.
    pub fields: Vec<(Field, String)>,
    /// The station's speed, once its check is shown: the slower of what its
    /// call and its exchange are credited at. None for a QSO that owns no
    /// groups, a station logged again or one nobody was heard for.
    pub wpm: Option<f64>,
    /// How many repeats you asked for.
    pub asked: u32,
    pub status: RowStatus,
}

/// A run as the screen shows it. It holds nothing of what a station really
/// sent until that QSO's check is shown, but for what Show copy shows, each
/// with when it may.
#[derive(Clone, Debug, PartialEq)]
pub struct ContestView {
    pub phase: ContestPhase,
    /// The run's clock, once it has started: the run bar reads it itself.
    pub clock: Option<RunClock>,
    pub limit_ms: u64,
    /// The speed you send at: your speed as set, or the middle of the
    /// callers' range, as − / + have left it, a whole speed once moved.
    pub my_wpm: f64,
    /// What Enter reads: the call last sent, whether your exchange was
    /// taken, and whether the station corrected you.
    pub qso: QsoState,
    pub air: Option<AirView>,
    /// With Show copy on, what the stations sent in the turn on the air, or
    /// the turn last on it, each with when it shows; nothing with Show copy
    /// off. The screen shows each once its moment has come.
    pub shown: Vec<ShownText>,
    /// The log, oldest first.
    pub log: Vec<LogRow>,
    /// QSOs logged, dupes and NILs among them, and those checked clean.
    pub qsos: u32,
    pub clean: u32,
    /// Your serial for the next QSO, as your exchange sends it; 0 in a
    /// contest without one.
    pub serial: u32,
}

impl ContestView {
    /// Run time at `now`, as the run bar's clock shows it: never past the
    /// limit, and nothing before the clock has started. A look, which
    /// stamps nothing ([`RunClock::peek_ms`]).
    pub fn run_ms(&self, now: MonoMs) -> u64 {
        self.clock
            .map_or(0, |clock| clock.peek_ms(now))
            .min(self.limit_ms)
    }

    /// Minutes a QSO at `now`, over the run so far, the pace a contest
    /// without a score is told by; none before a QSO is logged.
    pub fn minutes_per_qso(&self, now: MonoMs) -> Option<f64> {
        (self.qsos > 0)
            .then(|| self.run_ms(now) as f64 / MS_PER_MINUTE as f64 / f64::from(self.qsos))
    }

    /// When a QSO with `call` was first logged clean, if one was, for the
    /// screen to say "B4 07:31" as it is typed again: working it again is a
    /// dupe. A QSO waiting for its check counts once it is checked.
    pub fn worked_before(&self, call: &str) -> Option<u64> {
        let call = normalize_call(call);
        self.log
            .iter()
            .find(|row| {
                row.call == call
                    && matches!(&row.status, RowStatus::Checked(check) if check.is_clean())
            })
            .map(|row| row.at_ms)
    }

    /// QSOs an hour at `now`, over the last five minutes of run time, once
    /// the run is a minute old ([`rate_at`]).
    pub fn rate(&self, now: MonoMs) -> Option<f64> {
        let times: Vec<u64> = self.log.iter().map(|row| row.at_ms).collect();
        rate_at(&times, self.run_ms(now))
    }
}

/// How long after Resume the callers come back: a moment to get the ear in.
const RESUME_DELAY_MS: u64 = 1_000;

/// With Show copy on, how long after a station's send ends its text shows:
/// room to type the character heard last, so that what you copied by ear is
/// in the fields when the text shows and your copy of it is kept (§9.1 of
/// the design).
const SHOWN_AFTER_MS: u64 = 1_000;

/// Once this many QSOs are logged, as many of the callers who join as you
/// set are stations worked before (§4.7 of the design,
/// [`crate::rulebook::CallerOdds::dupe`]).
const DUPES_AFTER: u32 = 5;

/// The stream, forked off the run's generator, that the run's own draws
/// come from: how many call, and who calls again. The callers' streams are
/// forked by their numbers, which never reach it.
const RUN_STREAM: u64 = u64::MAX;

/// The stream, forked off the run's generator, that the run's QRM draws
/// from under rough habits, apart from every other, so the rest of a run
/// draws the same whatever its habits.
const QRM_STREAM: u64 = u64::MAX - 1;

/// The stream, forked off the run's generator, that your farewells are
/// drawn from, `73` or now and then `73 44`, apart from every other, so the
/// rest of a run draws the same however often you sign off.
const FAREWELL_STREAM: u64 = u64::MAX - 2;

/// How many times the runtime tries a send, and how long past a turn's
/// length it waits for each attempt before it tries again (`player.rs:28`,
/// `wait.rs:18`).
const SEND_ATTEMPTS: u64 = 3;
const ATTEMPT_GRACE_MS: u64 = 2_000;
/// How much longer than that the runtime may wait on an attempt: for the
/// output's latency, and for a turn spliced on to wait out its lead
/// (`wait.rs`, where the grace has what the send is heard after added to
/// it). The machine is not told either, so it allows for the most of both:
/// a window that closed before the runtime's last attempt failed left the
/// run ended, and the time its retries took counted as run time.
const ATTEMPT_LATE_MS: u64 = LEAD_MOST_MS + 500;

/// The longest lead a splice waits out, in milliseconds: past any lead and
/// latency a player believes (half a second of latency at most, and a
/// fraction of one of lead), so a start held up longer, as by a device
/// opening, is not taken for the player's lead and does not hold up every
/// continuation after it.
const LEAD_MOST_MS: u64 = 1_000;

/// What you have heard of a station and asked of it: what its groups are
/// built from.
#[derive(Clone, Debug, Default, PartialEq)]
struct Heard {
    /// When it was first heard, in run time.
    first: Option<u64>,
    /// A send of its call has begun to reach you: one you ask for now is a
    /// repeat.
    call_begun: bool,
    /// The ends of the sends of its call heard whole that its copy may be
    /// timed from, in order: the first, and each a key of yours drew (CQ,
    /// TU, `?`, a partial), but not one sent on its timeout.
    call_ends: Vec<u64>,
    /// The sends of its call, and of its exchange, that began to reach you,
    /// those on its timeouts too.
    call_sends: Sends,
    exch_sends: Sends,
    /// Its call's first sending, and each field's token in its exchange's,
    /// heard once, whole and alone: what their characters are timed from.
    call_sounded: Option<Sounded>,
    exch_sounded: Vec<(Field, Sounded)>,
    /// The turn whose pause cut its call's first sending part way, and its
    /// exchange's, where heard whole they would have been timed from: no
    /// copy of them is, and their copies say the pause is why.
    call_cut: Option<u64>,
    exch_cut: Option<u64>,
    /// For each repeat of its call you asked for and heard, before you sent
    /// it with your exchange, the Call field as read at the key, without
    /// `?`.
    call_asks: Vec<String>,
    /// How long the copy of its call took as you last sent it, before you
    /// sent it with your exchange.
    call_ms: Option<u64>,
    /// The call you first sent it with your exchange, and how long its copy
    /// took: from the end of its call heard last before the Call field's
    /// last edit, to that edit.
    first_call: Option<(Typed, u64)>,
    /// Its exchange has begun to reach you: one you ask for now is a
    /// repeat, and what you log of it is a copy.
    exch_begun: bool,
    /// The ends of its exchanges heard whole that their copy may be timed
    /// from, in order: the first, and each a key of yours drew.
    exch_ends: Vec<u64>,
    /// For each repeat of its exchange a key of yours drew and you heard,
    /// the Exchange field as read at the key.
    exch_asks: Vec<Reading>,
    /// A call you sent was taken for its own, or it answered your partial.
    engaged: bool,
    /// It has its groups: its QSO was logged, or written off as lost, or a
    /// NIL's groups are against it.
    recorded: bool,
    /// The Call field as last seen while you worked it, without `?`.
    typed: Typed,
    /// The call last sent that it took for its own or answered, without
    /// `?`: what a message of yours with no call in it goes with.
    call_sent: String,
    /// The slowest a send of its call, and of its exchange, began to reach
    /// you at: a caller that slowed down for you (QRS, §4.3 of the design)
    /// credits each copy at the speed it may have come from, and one sent
    /// only at its own speed at that.
    call_voice: Option<StationVoice>,
    exch_voice: Option<StationVoice>,
    /// With Show copy on, when its call's text, and its exchange's, first
    /// showed on the screen.
    call_shown: Option<Shown>,
    exch_shown: Option<Shown>,
    /// What you had of its call, and of its exchange, when their text first
    /// showed, read at your next key ([`ContestMachine::freeze_shown`]):
    /// the copy its groups keep, later edits counting only for the log.
    /// Each with how many of the repeats asked of it came before.
    call_frozen: Option<(String, usize)>,
    exch_frozen: Option<(Reading, usize)>,
}

/// When a station's text shows on the screen with Show copy on: the moment,
/// and the run time then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shown {
    at: MonoMs,
    run: u64,
}

/// How many sends of a station's call, or of its exchange, began to reach
/// you, and from when on a key says nothing of how soon you recognised it,
/// in run time: its second sending began to go out, or the run paused.
/// Run time stands still while paused, so a key after a pause would leave
/// the pause out of its time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Sends {
    count: u32,
    /// When its second sending began to go out.
    again_from: Option<u64>,
    /// When the run first paused once any of it had reached you.
    paused_from: Option<u64>,
}

impl Sends {
    /// Another began to reach you, gone out at `out_run`.
    fn began(&mut self, out_run: u64) {
        self.count = self.count.saturating_add(1);
        if self.count == 2 {
            self.again_from = Some(out_run);
        }
    }

    /// The run paused at `run`, once any of it had reached you.
    fn paused(&mut self, run: u64) {
        if self.count > 0 {
            self.paused_from.get_or_insert(run);
        }
    }

    /// From when on a key says nothing of how soon you recognised it.
    fn until(&self) -> Option<u64> {
        match (self.again_from, self.paused_from) {
            (Some(again), Some(paused)) => Some(again.min(paused)),
            (again, paused) => again.or(paused),
        }
    }
}

/// A token's first sending, heard once, whole and alone, as it went to the
/// output: what its copy's characters are timed from (docs/recognition.md).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Sounded {
    /// The turn it went out in, which may yet turn out late or retried.
    turn: u64,
    /// When the send it is in began to go out, in run time.
    from: u64,
    /// Where each of its characters ended, in milliseconds after `from`.
    ends: Vec<u32>,
    /// The delay the device reports from its output to the ear.
    latency_ms: u32,
}

impl Sounded {
    /// Its copy `copy`'s times, its keys saying nothing from `until` on
    /// ([`Sends`]), if the rule could read any. The fields take keys all
    /// through a run.
    fn timed(&self, copy: &Typed, until: Option<u64>) -> Option<Timed> {
        let times = CharTimes::of(
            self.from,
            &self.ends,
            &copy.keys,
            until,
            self.latency_ms,
            true,
        );
        times.can_be_timed().then_some(Timed {
            turn: self.turn,
            times,
        })
    }

    /// Its copy `copy`'s times, its keys saying nothing from where `sends`
    /// cut them on ([`Self::timed`]); and, where it has none only for a
    /// pause, every key of it that would have counted coming after one,
    /// the turn it went out in.
    fn timed_by(&self, copy: &Typed, sends: Sends) -> (Option<Timed>, Option<u64>) {
        let timed = self.timed(copy, sends.until());
        let paused = timed.is_none()
            && sends.paused_from.is_some()
            && self.timed(copy, sends.again_from).is_some();
        (timed, paused.then_some(self.turn))
    }

    /// When the last of it reached you, in run time.
    fn heard_by(&self) -> u64 {
        let last = self.ends.last().copied().unwrap_or(0);
        self.from + u64::from(last) + u64::from(self.latency_ms)
    }
}

/// A copy as a key read it: its text, and its keys, in run time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Typed {
    text: String,
    keys: Keys<u64>,
}

impl Typed {
    /// This, as a copy of `text`: with its keys only if it is that text.
    fn as_copy(&self, text: &str) -> Self {
        Self {
            text: text.to_string(),
            keys: if self.text == text {
                self.keys.clone()
            } else {
                Keys::default()
            },
        }
    }
}

/// The Call field as a key read it, as copied, and when it was last
/// edited, in run time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CallRead {
    typed: Typed,
    edited_run: u64,
}

/// A group's recognition record, and the turn its sound went out in.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Timed {
    turn: u64,
    times: CharTimes,
}

/// A group a QSO keeps, and the turn its timing comes from, if it is timed:
/// a turn found late, skipped in part or retried takes that back, and says
/// why ([`Kept::stored`]).
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    group: GroupResult,
    timing: SessionTiming,
    heard_in: Option<u64>,
}

impl Kept {
    /// It has no times for a pause, and says so: every key of it came after
    /// one, its token's first sending going out in turn `after`, or the
    /// pause of turn `cut` cut that sending part way, the pause's reason
    /// the turn's. A reason found for the turn, as it is kept, is said
    /// first ([`Self::stored`]).
    fn paused(mut self, after: Option<u64>, cut: Option<u64>) -> Self {
        if after.is_some() {
            self.timing.untimed = Some(Untimed::Paused);
        }
        self.heard_in = self.heard_in.or(after).or(cut);
        self
    }

    /// As the run keeps it: untimed where its sound's turn is `untrusted`,
    /// saying why, as a session's group says it.
    fn stored(&self, untrusted: &[(u64, Untimed)]) -> (GroupResult, SessionTiming) {
        let mut timing = self.timing.clone();
        let why = self
            .heard_in
            .and_then(|turn| untrusted.iter().find(|(id, _)| *id == turn));
        if let Some((_, why)) = why {
            timing.char_times = None;
            timing.untimed = Some(*why);
        }
        (self.group.clone(), timing)
    }
}

impl Heard {
    fn note_typed(&mut self, typed: &Typed) {
        if !typed.text.is_empty() {
            self.typed.clone_from(typed);
        }
    }

    /// The repeats of its call among `asks` you asked for while the Call
    /// field read otherwise than `copy`: one asked with the call already
    /// typed as it was copied changes nothing, as for a field.
    fn call_repeats(asks: &[String], copy: &str) -> u32 {
        let asks = asks.iter().filter(|then| *then != copy).count();
        u32::try_from(asks).unwrap_or(u32::MAX)
    }

    /// Its call group, given the copy kept without Show copy: what you had
    /// when its text showed, if it showed before you copied it, with the
    /// showing a send of its own and only the repeats asked before it, and
    /// untimed; else the copy as kept, timed as `ms`, and its characters
    /// from its first sending, if that was heard so. One a pause left with
    /// no times says so ([`Kept::paused`]).
    fn call_group(&self, sent: &str, kept: &Typed, ms: u64, voice: &StationVoice) -> Kept {
        let (copy, ms, asks, shown) = match &self.call_frozen {
            Some((had, asked)) => (
                Typed {
                    text: had.clone(),
                    keys: Keys::default(),
                },
                0,
                &self.call_asks[..(*asked).min(self.call_asks.len())],
                1,
            ),
            None => (kept.clone(), ms, &self.call_asks[..], 0),
        };
        let sends = 1 + shown + Self::call_repeats(asks, &copy.text);
        let (timed, after) = self.call_sounded.as_ref().map_or((None, None), |sounded| {
            sounded.timed_by(&copy, self.call_sends)
        });
        group(sent, &copy.text, ms, sends, voice, timed).paused(after, self.call_cut)
    }

    /// A send of `says` began to reach you in `voice`: of a call put right
    /// with an exchange after it, the call, its exchange noted apart once
    /// that begins too.
    fn note_voice(&mut self, says: Says, voice: StationVoice) {
        let slowest = |kept: &mut Option<StationVoice>| {
            if kept.is_none_or(|kept| slower(voice, kept)) {
                *kept = Some(voice);
            }
        };
        match says {
            Says::Call | Says::Correction | Says::CorrectionAndExchange => {
                slowest(&mut self.call_voice);
            }
            Says::Exchange => slowest(&mut self.exch_voice),
            Says::Query | Says::Signoff => {}
        }
    }

    /// What its call, and its exchange, are credited at: the slowest a send
    /// of each began to reach you at, or `own` where none did.
    fn voices(&self, own: StationVoice) -> (StationVoice, StationVoice) {
        (
            self.call_voice.unwrap_or(own),
            self.exch_voice.unwrap_or(own),
        )
    }

    /// What reached you of it, as `now` has it, kept over this, the
    /// station as it was before a message Esc took back: Esc takes your
    /// message back from the callers, not what they sent from you. What it
    /// took from you, and whether it has its groups, stay as they were.
    fn keep_heard(&mut self, now: &Self) {
        self.first = now.first;
        self.call_begun = now.call_begun;
        self.call_ends.clone_from(&now.call_ends);
        self.call_sends = now.call_sends;
        self.exch_sends = now.exch_sends;
        self.call_sounded.clone_from(&now.call_sounded);
        self.exch_sounded.clone_from(&now.exch_sounded);
        self.call_cut = now.call_cut;
        self.exch_cut = now.exch_cut;
        self.call_asks.clone_from(&now.call_asks);
        self.exch_begun = now.exch_begun;
        self.exch_ends.clone_from(&now.exch_ends);
        self.exch_asks.clone_from(&now.exch_asks);
        self.call_voice = now.call_voice;
        self.exch_voice = now.exch_voice;
        self.call_shown = now.call_shown;
        self.exch_shown = now.exch_shown;
        // What you had of it when its text showed, read at a key since: no
        // later key reads it again, the fields that key wiped holding
        // nothing of what they held then.
        if self.call_frozen.is_none() {
            self.call_frozen.clone_from(&now.call_frozen);
        }
        if self.exch_frozen.is_none() {
            self.exch_frozen.clone_from(&now.exch_frozen);
        }
    }

    /// Forget what was heard of it after run time `run`, where the run's
    /// clock holds: a turn whose sound failed gives the time since it first
    /// started back as paused, and nothing heard may lie ahead of the
    /// clock, or a copy would be timed from a moment yet to come.
    fn forget_after(&mut self, run: u64) {
        self.first = self.first.filter(|first| *first <= run);
        self.call_ends.retain(|end| *end <= run);
        self.exch_ends.retain(|end| *end <= run);
        self.call_sounded = self
            .call_sounded
            .take()
            .filter(|sounded| sounded.heard_by() <= run);
        self.exch_sounded
            .retain(|(_, sounded)| sounded.heard_by() <= run);
    }

    /// The repeats of its call and of its exchange you asked for and heard.
    fn asked(&self) -> u32 {
        u32::try_from(self.call_asks.len() + self.exch_asks.len()).unwrap_or(u32::MAX)
    }

    /// A group for each field of `sent`, as `read` at the key that logs:
    /// as keyed, once its exchange has begun to reach you, and a miss
    /// before that, as a guess is no copy. With Show copy, an exchange
    /// whose text showed before you logged it keeps the fields as they read
    /// then, the showing a send of its own, and only the repeats asked
    /// before it. `rules` say what values are the same. A field typed as
    /// it was sent is timed from its token's first sending, if that was
    /// heard so; one a pause left with no times says so ([`Kept::paused`]).
    fn field_groups(
        &self,
        rules: &ContestRules,
        sent: &[(Field, String)],
        read: &LogRead,
        voice: &StationVoice,
    ) -> Vec<Kept> {
        if !self.exch_begun {
            return misses(sent, voice);
        }
        let (reading, asks, shown) = match &self.exch_frozen {
            Some((had, asked)) => (
                had,
                &self.exch_asks[..(*asked).min(self.exch_asks.len())],
                1,
            ),
            None => (&read.reading, &self.exch_asks[..], 0),
        };
        // The exchange is timed from the end of the last one heard that the
        // clock runs from, before the field first read complete, shared
        // among the fields by length; one kept from when its text showed
        // was done by then.
        let exch_ms = if shown > 0 {
            0
        } else {
            copy_ms(&self.exch_ends, read.done_run)
        };
        let length = sent
            .iter()
            .map(|(_, token)| token.chars().count())
            .sum::<usize>()
            .max(1) as u64;
        sent.iter()
            .map(|(field, token)| {
                let typed = reading
                    .fields
                    .iter()
                    .find(|read| read.field == *field)
                    .map_or("", |read| read.token.as_str());
                let value = reading.value(*field);
                // A repeat counts for a field empty, or read differently,
                // after it.
                let asks = asks
                    .iter()
                    .filter(|asked| asked.value(*field).is_none_or(|then| Some(then) != value))
                    .count();
                let share = exch_ms * token.chars().count() as u64 / length;
                let copy = rules.keyed_token(*field, token, typed);
                // Its keys are its characters' only as typed, and only as
                // read at the key that logs.
                let keyed = read
                    .exch
                    .iter()
                    .find(|(read, _)| read == field)
                    .map(|(_, keyed)| keyed.as_copy(&copy))
                    .filter(|_| shown == 0 && copy == typed);
                let (timed, after) = keyed
                    .zip(self.sounded(*field))
                    .map_or((None, None), |(keyed, sounded)| {
                        sounded.timed_by(&keyed, self.exch_sends)
                    });
                group(
                    token,
                    &copy,
                    share,
                    1 + shown + u32::try_from(asks).unwrap_or(u32::MAX),
                    voice,
                    timed,
                )
                .paused(after, self.exch_cut)
            })
            .collect()
    }

    /// Its exchange's first sending of `field`'s token, if it was heard
    /// once, whole and alone.
    fn sounded(&self, field: Field) -> Option<&Sounded> {
        self.exch_sounded
            .iter()
            .find(|(sounded, _)| *sounded == field)
            .map(|(_, sounded)| sounded)
    }
}

/// What of a contest went before a run of it: how long, and the QSOs you
/// had logged ([`ContestMachine::join_midway`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Before {
    pub(super) ms: u64,
    pub(super) qsos: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct Station {
    caller: Caller,
    heard: Heard,
}

/// The ids of the timers that are running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Timers {
    countdown: Option<u64>,
    run_end: Option<u64>,
    patience: Option<u64>,
    resume: Option<u64>,
    /// The next moment the turn on the air reaches you that Enter and the
    /// screen are to hear of ([`ContestMachine::arm_heard`]).
    heard: Option<u64>,
}

/// The fields as the key that logs read them, in run time: what the QSO's
/// groups are copied from.
#[derive(Clone, Debug, PartialEq)]
struct LogRead {
    /// The QSO as logged.
    logged: QsoText,
    reading: Reading,
    /// Each field read, as keyed.
    exch: Vec<(Field, Typed)>,
    call: CallRead,
    /// When the exchange first read complete, or else when it was logged.
    done_run: u64,
}

/// The fields as a key read them: what a reply it drew is charged by.
#[derive(Clone, Debug, PartialEq)]
struct Keyed {
    /// The Call field, without `?`.
    call: String,
    exch: Reading,
}

/// A caller that sends in the next turn.
#[derive(Clone, Debug, PartialEq)]
struct Replying {
    station: usize,
    /// It answers your asking for it again: `?`, `NR?`, a partial, or a
    /// CQ or TU that brings a call you heard begin again.
    asked: bool,
    /// It answers your `?` or `NR?`, which ask for what it owes: an
    /// exchange it sends with its call put right is a repeat you asked for
    /// only then.
    again: bool,
    /// It answers your exchange, which it took for the first time: the
    /// exchange it sends is owed, no repeat, though a careless operator
    /// sent it early with its call put right.
    first_exchange: bool,
    /// A key of yours drew it, with the fields as read then; none for a
    /// send on its timeout, or one sent again after Resume that had begun
    /// to reach you.
    keyed: Option<Keyed>,
    /// It calls on its timeout, its wait for you run out while the turn
    /// is on ([`ContestMachine::time_outs`]): what the timeout costs it is
    /// spent once the call begins to reach you, so one your key cuts before
    /// then costs nothing.
    on_time_out: bool,
}

impl Replying {
    /// A send of `station` that no key of yours drew.
    fn unasked(station: usize) -> Self {
        Self {
            station,
            asked: false,
            again: false,
            first_exchange: false,
            keyed: None,
            on_time_out: false,
        }
    }

    /// A call of `station` on its timeout, while the turn is on.
    fn on_time_out(station: usize) -> Self {
        Self {
            on_time_out: true,
            ..Self::unasked(station)
        }
    }
}

/// How much of a reply on the air has been counted: nothing yet, its start
/// (what it is charged, and that it began to reach you), all of it, or, for
/// one sent while the receiver was muted, its cost alone. A call put right
/// with the station's exchange after it has the exchange's start counted
/// apart, once that reaches you: what you log of the exchange is a copy
/// only then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Counted {
    Nothing,
    /// Its call put right has begun to reach you, and the exchange after
    /// it, from the byte `exchange_from` of its text on, not yet.
    CallBegun {
        exchange_from: usize,
    },
    Begun,
    Whole,
    /// It went out while you sent, the receiver muted (§5.3 of the design):
    /// nothing of it reached you, nor will. What it costs its caller is
    /// spent all the same, as it was sent.
    Muted,
}

/// The callers as they were before they heard the message keyed last, so
/// that Esc can take back what of it had not gone out whole. A message that
/// logs has none: a logged QSO is final.
#[derive(Clone, Debug, PartialEq)]
struct Unheard {
    /// Each station still on the frequency then, and the one your TU
    /// closed, by its place: no other hears anything, nor loses its QSO.
    stations: Vec<(usize, Station)>,
    /// How many stations there were: one the message brought goes with it.
    count: usize,
    working: Option<usize>,
    thanked: Option<usize>,
    /// What Enter read; none once Wipe, or an empty Call field, has started
    /// the QSO's keying again since.
    qso: Option<QsoState>,
    /// Where the message starts among the turn's parts: those before it
    /// carry on from one keyed earlier, which the callers heard then.
    from: usize,
    /// The callers it was keyed over, still sending, who never heard it.
    deaf: Vec<usize>,
    /// Whether it was the message that told you a station missed it: taken
    /// back, it told of nothing, and the next one missed says so.
    told_unheard: bool,
    /// The fields it was keyed with, and the Call field as it read them.
    fields: Fields,
    call: CallRead,
    /// Where the QSOs the message itself lost begin in the log, and where
    /// the log ended after it. Those it lost go with it; a QSO logged or
    /// lost by a key since is final, and the callers stay as they are.
    lost_from: usize,
    entries: usize,
}

/// The turn on the air.
#[derive(Clone, Debug, PartialEq)]
struct Air {
    turn: Turn,
    /// The moment it starts: when it was keyed, or, for a continuation,
    /// when it takes over from the turn before. The turn holds its run time.
    keyed_at: MonoMs,
    /// When its sound reached the ear, as last stamped.
    heard_from: MonoMs,
    /// When its sound went to the audio output, as last stamped: what its
    /// characters are timed from.
    output_from: MonoMs,
    /// When its first attempt started.
    first_start: Option<MonoMs>,
    /// Your message's parts, each with the byte in your text it ends before.
    parts: Vec<(MessagePart, usize)>,
    /// Where each character of your message stops sounding, for the screen
    /// to show what is still to go.
    my_chars: Vec<(usize, f64)>,
    /// Its callers' segments, in order, and what each says.
    replies: Vec<(Replying, Says)>,
    /// How many of `replies`, the first, go on from a turn keyed over:
    /// what they send began to go out there.
    carried: usize,
    /// What each of its segments sends, the whole of it, by its place among
    /// them: a rest carried on from an earlier turn is the rest of this,
    /// what Show copy shows once it ends.
    texts: Vec<String>,
    /// How much of each reply has been counted: a key that logs without
    /// sending counts what has reached you so far.
    counted: Vec<Counted>,
    /// The places among its segments of QRM no send heard, though it
    /// sounds, as a caller's so is ([`Counted::Muted`]): one carried on from
    /// a turn taken off the air, some of which went out under your message
    /// there, the receiver muted, and any the browser skipped some of
    /// ([`ContestMachine::missed`]).
    qrm_muted: Vec<usize>,
    /// Log rows whose check shows once their TU is out
    /// ([`Self::checks_at_sec`]), or once it is off the air.
    pending: Vec<usize>,
    /// When the rows waiting on it show their checks, in seconds into the
    /// turn: once your TU has gone out, and the sign-off it brought.
    checks_at_sec: f64,
    unheard: Option<Unheard>,
    /// Each caller's wait for you once it is over, as the turn planned
    /// it with the timeouts in it ([`ContestMachine::time_outs`]), in
    /// milliseconds from its start.
    waits: Vec<(usize, u64)>,
}

impl Air {
    /// Run time when its sound reached the ear. No pause can come between
    /// its key and its start without taking it off the air.
    fn heard_run(&self) -> u64 {
        self.turn.at_run_ms + self.heard_from.since(self.keyed_at)
    }

    /// The delay the device reports from its output to the ear.
    fn latency_ms(&self) -> u32 {
        u32::try_from(self.heard_from.since(self.output_from)).unwrap_or(u32::MAX)
    }

    /// Run time when its sound went to the output: what its characters are
    /// timed from.
    fn output_run(&self) -> u64 {
        self.heard_run()
            .saturating_sub(u64::from(self.latency_ms()))
    }

    /// The callers a pause `why` at `run_now` cuts short, to send again
    /// after Resume. A send that had not begun to reach you goes as it was
    /// keyed, so a repeat you asked for is charged once you hear it. One
    /// that had begun goes as no send you asked for, unless you chose the
    /// pause: then, as one heard whole, it is owed on its timeout, so a
    /// pause is no free `?`.
    ///
    /// A pile-up caller carried on from an earlier turn had begun already,
    /// even when its rest had not reached the ear yet.
    fn cut_short(&self, run_now: u64, why: PauseWhy) -> Vec<Replying> {
        let heard_run = self.heard_run();
        let callers = self
            .turn
            .segments
            .iter()
            .filter(|segment| segment.who.is_caller());
        callers
            .zip(self.replies.iter().zip(&self.counted))
            .filter_map(|(segment, ((reply, _), counted))| {
                let start = heard_run + whole_ms(segment.start_sec);
                let end = heard_run + whole_ms(segment.end_sec);
                if start >= run_now && *counted == Counted::Nothing {
                    // A call on its timeout yet to come waits afresh, as
                    // everyone does after Resume.
                    (!reply.on_time_out).then(|| reply.clone())
                } else if end <= run_now || why == PauseWhy::You {
                    None
                } else {
                    Some(Replying::unasked(reply.station))
                }
            })
            .collect()
    }

    /// Each caller that sent in it by `run_now`, with when that send ended,
    /// or `run_now` for one still sending: when its wait for you starts.
    fn sent_by(&self, run_now: u64) -> Vec<(usize, u64)> {
        let heard_run = self.heard_run();
        let callers = self
            .turn
            .segments
            .iter()
            .filter(|segment| segment.who.is_caller());
        callers
            .zip(&self.replies)
            .filter(|(segment, _)| heard_run + whole_ms(segment.start_sec) < run_now)
            .map(|(segment, (reply, _))| {
                let end = heard_run + whole_ms(segment.end_sec);
                (reply.station, end.min(run_now))
            })
            .collect()
    }

    /// While the runtime may be trying its sound again at `now`, when its
    /// last attempt would have failed: an attempt after the first has
    /// started, or the one playing has run past its length and grace. Till
    /// then a failure may still give the time since its first start back
    /// as paused.
    fn retrying_until(&self, now: MonoMs) -> Option<MonoMs> {
        let attempt_ms = whole_ms(self.turn.duration_sec()) + ATTEMPT_GRACE_MS;
        let first = self.first_start.unwrap_or(self.keyed_at);
        let retried = self.heard_from > first;
        let overdue = now.since(self.heard_from) > attempt_ms;
        let until = first.plus(SEND_ATTEMPTS * (attempt_ms + ATTEMPT_LATE_MS));
        ((retried || overdue) && now < until).then_some(until)
    }
}

/// What a turn taken off the air leaves to send: the rest of your message
/// and its parts, the log rows that wait on it, the callers still sending,
/// and any QRM still sending, which never stops for you; and, for a
/// continuation, where the next turn takes over from it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Carried {
    text: String,
    parts: Vec<(MessagePart, usize)>,
    pending: Vec<usize>,
    callers: Vec<Overlapping>,
    qrm: Option<QrmRest>,
    splice: Option<Splice>,
}

/// What is left of the QRM still sending as a turn is taken off the air
/// ([`ContestMachine::qrm_going_on`]).
#[derive(Clone, Debug, PartialEq)]
struct QrmRest {
    /// The rest of it, from the character sounding then.
    rest: Segment,
    /// The whole of what it sends, which Show copy shows once it ends.
    whole: String,
    /// Some of it went out under your message, the receiver muted without
    /// full break-in: it is no send heard, though its rest sounds after an
    /// Esc, as a caller's so is ([`Counted::Muted`]).
    muted: bool,
}

/// Where a key splices its continuation onto the turn on the air, your
/// message in it still going out (§5.2 of the design): at the start of the
/// first of its characters that the player can still start the
/// continuation at, its lead after the key and the turn on the air ridden
/// down by then, so the turn on the air sends every character before that
/// to its end, the continuation sends the rest from there, and no character
/// goes out twice nor waits. With none of them left to start so, the turn
/// on the air finishes your message and the continuation takes over in the
/// word space after it, your next message starting a word space after the
/// last, as though the two were one message, or as soon after as the
/// player can.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Splice {
    /// Run time when the continuation takes over.
    run: u64,
    /// The byte of your message the rest goes on from; none where only its
    /// last character was left, finished by the turn on the air.
    from: Option<usize>,
    /// Where your message starts in the continuation, in seconds: what is
    /// left of the word space where the turn on the air finished your
    /// message, none where the rest goes on.
    lead_sec: f64,
}

/// A caller still sending when you key over it: it goes on from the
/// character sounding then, sent again whole, as your own message does, so
/// the two of you are heard over each other.
#[derive(Clone, Debug, PartialEq)]
struct Overlapping {
    reply: Replying,
    says: Says,
    /// How much of it has been counted, its start at least.
    counted: Counted,
    text: String,
    /// The whole of what it sends, of which `text` is the rest.
    whole: String,
    /// How far into `text` it goes on from ([`Segment::skip_sec`]).
    skip_sec: f64,
    /// How it was sending: a caller that slowed down for you since goes on
    /// at the speed its send began at.
    voice: StationVoice,
}

/// A logged QSO, as the log shows it.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    call: String,
    fields: Vec<(Field, String)>,
    wpm: Option<f64>,
    asked: u32,
    check: QsoCheck,
    /// Its check waits until the turn carrying its TU is off the air.
    pending: bool,
}

/// One QSO of the run's log, with its groups; logged ones have a row.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    record: QsoRecord,
    groups: Vec<Kept>,
    row: Option<Row>,
    /// The station it was with, or its groups are against.
    station: Option<usize>,
}

/// What a key does: what it sends, whether it logs or wipes, and where the
/// cursor goes.
#[derive(Clone, Debug, Default, PartialEq)]
struct Action {
    message: Vec<MessagePart>,
    logs: bool,
    wipe: bool,
    focus: Option<EntryField>,
}

#[derive(Clone, Debug)]
pub struct ContestMachine<S> {
    /// The settings the run started with.
    settings: TrainingSettings,
    rules: &'static ContestRules,
    side: Side,
    my_call: String,
    /// Your name, for a contest whose exchange sends it.
    my_name: String,
    /// Your state, province or territory, or DX, for a contest whose
    /// exchange sends it.
    my_state: String,
    /// Your CQ zone, for a contest whose exchange sends it; 0 where none
    /// is known.
    my_zone: u32,
    /// Your power, for a contest whose exchange sends it.
    my_power: String,
    /// Your Field Day class and your section, or DX, for a contest whose
    /// exchange sends them.
    my_class: String,
    my_section: String,
    /// The greeting of the time of day your exchange holds, where it holds
    /// one: by the local hour the runtime gives ([`Self::set_local_hour`]).
    greeting: &'static str,
    /// Where your farewells are drawn from, for a TU that holds one.
    farewells: SplitMix64,
    /// One caller at a time, or a pile-up.
    style: RunStyle,
    /// The band's fading, which each caller follows from a point of its
    /// own; none with the Band card's QSB off.
    qsb: Option<Qsb>,
    source: S,
    /// Each caller draws from a generator forked off this one by its number.
    rng: SplitMix64,
    /// The run's own draws: how many call, and who calls again.
    draws: SplitMix64,
    /// The stations on your frequency that are not calling you, under
    /// rough habits; none under easier ones.
    qrm: Option<Qrm>,
    phase: ContestPhase,
    /// None until the countdown is over.
    clock: Option<RunClock>,
    /// Each pause that is over: when it ended, and how long it lasted.
    pauses: Vec<(MonoMs, u64)>,
    limit_ms: u64,
    /// One counter for every id handed out: turns and timers.
    next_id: u64,
    timers: Timers,
    air: Option<Air>,
    qso: QsoState,
    /// The station your last call or partial reached, by its place in
    /// `stations`; the station you work once it is in a QSO with you
    /// ([`Self::qso_station`]).
    working: Option<usize>,
    stations: Vec<Station>,
    /// The callers a pause or a failed send cut short, who send again after
    /// Resume.
    cut_short: Vec<Replying>,
    /// The station your TU without logging closed, its QSO waiting to be
    /// logged until another is, or you work another station.
    thanked: Option<usize>,
    entries: Vec<Entry>,
    /// How many of the QSOs the call source has been taught.
    taught: usize,
    /// Your next serial: QSOs logged, plus one.
    serial: u32,
    /// What of its contest went before the run: nothing but for a run taken
    /// as a stretch of a longer one ([`Self::join_midway`]).
    before: Before,
    /// The speed you send at, in WPM: your speed as set, moved by − / +.
    my_wpm: f64,
    /// The speed of each message you sent.
    sent_wpm: Vec<f64>,
    /// How long after a key its turn's sound reaches the ear, in
    /// milliseconds, as the last turn started at once found it: the
    /// player's lead and latency, and the moment it took to start. No
    /// continuation can take over from the turn on the air any sooner
    /// ([`Self::splice`]).
    lead_ms: u64,
    /// Run time and time paused, once the run is over.
    ended: Option<(u64, u64)>,
    /// With Show copy on, what the stations sent in the turn last on the
    /// air, kept once it ends naturally, till the next turn or a pause.
    shown_last: Vec<ShownText>,
    /// The turns whose sound nothing can be timed from, each with why:
    /// tried again, played late or skipped in part, or cut short by a
    /// pause. The first reason found is the one kept, as a session's group
    /// keeps it.
    untrusted: Vec<(u64, Untimed)>,
    /// The hint has said this run that a station still sending never heard
    /// you ([`QsoState::unheard_by`]): it says so once.
    told_unheard: bool,
}

impl<S: CallSource> ContestMachine<S> {
    /// Start a run of `settings`, its callers drawn from `seed` and their
    /// calls from `source`: the first CQ goes out once the countdown the
    /// settings ask for has run, at once if they ask for none.
    pub fn start(
        seed: u64,
        now: MonoMs,
        settings: TrainingSettings,
        source: S,
    ) -> (Self, Vec<ContestEffect>) {
        let rules = settings.contest.contest_kind.rules();
        let my_call = settings.contest.my_call.clone();
        let my_name = settings.contest.my_name.clone();
        let my_state = settings.contest.state_sent().to_string();
        let my_zone = settings.contest.zone().unwrap_or(0);
        let my_power = settings.contest.my_power.clone();
        let my_class = settings.contest.my_class.clone();
        let my_section = settings.contest.section_sent().to_string();
        let countdown = settings.playback.countdown_sec;
        let my_wpm = settings.my_wpm();
        let pileup = settings.contest.contest_style == RunStyle::Pileup;
        let rng = SplitMix64::new(seed);
        let side = rules.side_of(&my_call);
        let qrm = (settings.contest.contest_habits == CallerHabits::Rough)
            .then(|| Qrm::new(&settings, rules, side, &my_call, rng.fork(QRM_STREAM)));
        let mut machine = Self {
            side,
            qrm,
            limit_ms: u64::from(settings.contest.limit_minutes()) * MS_PER_MINUTE,
            style: settings.contest.contest_style,
            qsb: Qsb::of(&settings.band),
            settings,
            rules,
            my_call,
            my_name,
            my_state,
            my_zone,
            my_power,
            my_class,
            my_section,
            greeting: greeting(GREETING_HOUR),
            farewells: rng.fork(FAREWELL_STREAM),
            source,
            draws: rng.fork(RUN_STREAM),
            rng,
            phase: ContestPhase::Countdown { left: countdown },
            clock: None,
            pauses: Vec::new(),
            next_id: 1,
            timers: Timers::default(),
            air: None,
            qso: QsoState {
                pileup,
                ..QsoState::default()
            },
            working: None,
            stations: Vec::new(),
            cut_short: Vec::new(),
            thanked: None,
            entries: Vec::new(),
            taught: 0,
            serial: 1,
            before: Before::default(),
            my_wpm,
            sent_wpm: Vec::new(),
            lead_ms: 0,
            ended: None,
            shown_last: Vec::new(),
            untrusted: Vec::new(),
            told_unheard: false,
        };
        let effects = if countdown == 0 {
            machine.begin_run(now)
        } else {
            vec![machine.countdown_step()]
        };
        machine.note_callers();
        (machine, effects)
    }

    pub fn phase(&self) -> ContestPhase {
        self.phase
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self.phase, ContestPhase::Finished | ContestPhase::Aborted)
    }

    #[must_use = "the effects are the run's instructions to the runtime"]
    pub fn apply(&mut self, event: ContestEvent, now: MonoMs) -> Vec<ContestEffect> {
        if self.is_terminal() {
            return Vec::new();
        }
        let effects = self.handle(event, now);
        self.teach();
        self.note_callers();
        effects
    }

    /// Enter's QSO is over: nothing sent, taken or corrected, in a run of
    /// the same style. A call whose station has gone stays one.
    fn end_qso(&mut self) {
        self.qso = QsoState {
            pileup: self.qso.pileup,
            gone: std::mem::take(&mut self.qso.gone),
            heard_gone: std::mem::take(&mut self.qso.heard_gone),
            ..QsoState::default()
        };
    }

    /// Enter's QSO is over, its station `index` gone: every call the Call
    /// field could still hold for it is one Enter no longer sends, as nobody
    /// would answer it ([`QsoState::gone`]). Its own call is among them once
    /// it has reached you, as you may have put the field right since
    /// without a key: it has left, and its copy is closed, so that tells
    /// nothing a score could still use. The name the station goes by: its
    /// own call once it put yours right, as you heard it say; else the call
    /// you had for it, while that is whole and no partial; else "The
    /// station".
    fn station_gone(&mut self, index: usize) -> String {
        let partial = self.qso.call_sent.contains('?');
        let corrected = self.qso.corrected;
        self.end_qso();
        let station = &self.stations[index];
        let heard = &station.heard;
        let own = &station.caller.call.text;
        let mut gone = vec![heard.typed.text.clone(), heard.call_sent.clone()];
        if heard.call_begun {
            gone.push(own.clone());
        }
        gone.retain(|call| !call.is_empty());
        gone.sort();
        gone.dedup();
        let name = if corrected {
            own.clone()
        } else if parse_callsign(&heard.typed.text).is_some() && !partial {
            heard.typed.text.clone()
        } else {
            "The station".to_string()
        };
        self.qso.gone = gone;
        name
    }

    /// Note for Enter whether anyone is calling you or working with you. In
    /// a pile-up a caller waiting for a QSO to end never calls by itself, so
    /// once the station you work has gone, nobody calls until you CQ. With
    /// it, the calls of the stations that have gone that nobody would
    /// answer ([`Self::note_heard_gone`]).
    fn note_callers(&mut self) {
        self.qso.nobody_calling = !self
            .stations
            .iter()
            .any(|s| s.caller.state.active() && !s.caller.waits());
        self.note_heard_gone();
    }

    /// Note for Enter the call of every station that has gone once its call
    /// had reached you, a caller that gave up before you worked it among
    /// them, that no station still on the frequency would take for its own
    /// ([`QsoState::heard_gone`]): nobody would answer it. A station that
    /// calls with it again, a new caller drawn with that call, takes it.
    /// And whether the call last sent, a partial or a slip among them, fits
    /// one of those stations and none on the frequency
    /// ([`QsoState::sent_fits_gone`]).
    fn note_heard_gone(&mut self) {
        let taken = |call: &str| {
            self.stations
                .iter()
                .filter(|station| station.caller.state.active())
                .any(|station| station.caller.likeness(call).is_some())
        };
        let gone: Vec<&Caller> = self
            .stations
            .iter()
            .filter(|station| station.caller.state == CallerState::Gone && station.heard.call_begun)
            .map(|station| &station.caller)
            .collect();
        let mut heard_gone: Vec<String> = gone
            .iter()
            .map(|caller| caller.call.text.clone())
            .filter(|call| !taken(call))
            .collect();
        heard_gone.sort();
        heard_gone.dedup();
        // A call with no character but `?` in it is nobody's.
        let sent = &self.qso.call_sent;
        let sent_fits_gone = sent.chars().any(|c| c != '?')
            && !taken(sent)
            && gone.iter().any(|caller| caller.likeness(sent).is_some());
        self.qso.heard_gone = heard_gone;
        self.qso.sent_fits_gone = sent_fits_gone;
    }

    fn handle(&mut self, event: ContestEvent, now: MonoMs) -> Vec<ContestEffect> {
        match event {
            // A start says only when the sound reached the ear; checking the
            // limit on it would end a run on a retry's stamp.
            ContestEvent::TurnStarted {
                id,
                heard_from,
                output_from,
            } => {
                if let Some(air) = self.air.as_mut().filter(|air| air.turn.id == id) {
                    // A turn started at once, on its first try, says how
                    // far behind the key the player's sound is. One tried
                    // again went out twice, or in part: nothing in it can be
                    // timed.
                    let retried = air.first_start.is_some();
                    if !retried && air.turn.starts_at.is_none() {
                        let lead = heard_from.0.saturating_sub(air.keyed_at.0);
                        self.lead_ms = lead.min(LEAD_MOST_MS);
                    }
                    air.heard_from = heard_from;
                    air.output_from = output_from;
                    air.first_start.get_or_insert(heard_from);
                    if retried {
                        self.untrust(id, Untimed::SentAgain);
                    }
                }
                return Vec::new();
            }
            ContestEvent::Abort => return self.abort(),
            // Both are credited as paused before the limit is looked at, so
            // time that was not run time cannot end the run.
            ContestEvent::TurnFailed { id } if self.on_air(id) => return self.sound_failed(now),
            ContestEvent::Pause { why, at } => return self.pause(why, at, now),
            // On the air or not, its QSOs logged or not: the run's groups
            // are read once it is kept.
            ContestEvent::TurnHeldUp { id } => {
                self.untrust(id, Untimed::HeldUp);
                return Vec::new();
            }
            ContestEvent::TurnMissed {
                id,
                from_sec,
                until_sec,
            } => {
                // A skip is held up, as a session hears one.
                self.untrust(id, Untimed::HeldUp);
                if self.on_air(id) {
                    self.missed(from_sec, until_sec);
                }
                return Vec::new();
            }
            _ => {}
        }
        // While the sound on the air may be being tried again, the limit is
        // only looked at: a failure would give the retries back as paused,
        // so then only what keeps its reading ends the run.
        if self.time_up(now) && (self.keeps_reading(&event) || self.retrying_until(now).is_none()) {
            return self.finish(now);
        }
        match event {
            ContestEvent::Key { key, fields } => self.key(key, &fields, now),
            ContestEvent::TurnEnded { id } if self.on_air(id) => self.turn_ended(now),
            ContestEvent::TimerFired { id } => self.timer_fired(id, now),
            ContestEvent::Resume => self.resume(now),
            ContestEvent::Speed { delta } => {
                self.shift_speed(delta);
                Vec::new()
            }
            ContestEvent::FinishNow => self.finish(now),
            // Another turn's news, or a cancel: a stopped or replaced send.
            _ => Vec::new(),
        }
    }

    /// Greet the stations you work by the time of day at `hour`, local
    /// time ([`greeting`]), where your exchange holds a greeting, as a POTA
    /// activator's does: the runtime knows the hour, and the machine keeps
    /// to its own clock. Until it is set, a run greets as in the afternoon.
    pub fn set_local_hour(&mut self, hour: u32) {
        self.greeting = greeting(hour);
    }

    /// Take the run for a stretch of a longer one, `before` having gone
    /// already: your serials go on from the QSOs logged then, and callers
    /// send theirs from as far along their logs. For QSOs overheard, which
    /// are a station's in the midst of its contest: a run of yours starts
    /// at its first QSO. Said before any exchange goes out, as one sent
    /// keeps its serial.
    pub(super) fn join_midway(&mut self, before: Before) {
        self.before = before;
        for station in &mut self.stations {
            station.caller.join_midway(before.ms);
        }
    }

    /// The call of each station that has called, by its number
    /// ([`Sender::Caller`]).
    pub(super) fn callers_calls(&self) -> impl Iterator<Item = &str> {
        self.stations
            .iter()
            .map(|station| station.caller.call.text.as_str())
    }

    /// The run as the screen shows it. Nothing in it moves with the time
    /// alone: the screen reads the clock and the rate off it as it ticks.
    pub fn view(&self) -> ContestView {
        let log: Vec<LogRow> = self
            .entries
            .iter()
            .filter_map(|entry| Some((entry, entry.row.as_ref()?)))
            .zip(1..)
            .map(|((entry, row), n)| LogRow {
                n,
                at_ms: entry.record.t,
                call: row.call.clone(),
                fields: row.fields.clone(),
                wpm: row.wpm.filter(|_| !row.pending),
                asked: row.asked,
                status: if row.pending {
                    RowStatus::Pending
                } else {
                    RowStatus::Checked(row.check.clone())
                },
            })
            .collect();
        let clean = log
            .iter()
            .filter(|row| matches!(&row.status, RowStatus::Checked(check) if check.is_clean()))
            .count();
        ContestView {
            phase: self.phase,
            clock: self.clock,
            limit_ms: self.limit_ms,
            my_wpm: self.my_wpm,
            qso: self.qso.clone(),
            air: self.air.as_ref().map(|air| AirView {
                heard_from: air.heard_from,
                my_text: air
                    .turn
                    .segments
                    .iter()
                    .find(|segment| segment.who == Sender::You)
                    .map(|segment| segment.text.clone())
                    .unwrap_or_default(),
                my_chars: air.my_chars.clone(),
                spans: self.heard_spans(&air.turn),
            }),
            shown: match &self.air {
                Some(air) => self.shown_of(air),
                None => self.shown_last.clone(),
            },
            qsos: u32::try_from(log.len()).unwrap_or(u32::MAX),
            clean: u32::try_from(clean).unwrap_or(u32::MAX),
            serial: self.serial_sent(),
            log,
        }
    }

    /// When each station sends in `turn`, as far as you can hear it:
    /// without full break-in, from the end of your message on, the receiver
    /// muted till then, so RX counts nobody you cannot hear.
    fn heard_spans(&self, turn: &Turn) -> Vec<(Sender, f64, f64)> {
        let open_from = turn
            .muted_until(self.settings.contest.contest_qsk)
            .unwrap_or(0.0);
        turn.segments
            .iter()
            .map(|segment| {
                let start = if segment.who == Sender::You {
                    segment.start_sec
                } else {
                    segment.start_sec.max(open_from)
                };
                (segment.who, start, segment.end_sec)
            })
            .filter(|(_, start, end)| start < end)
            .collect()
    }

    /// The finished run, as it is stored: `finished_at` is wall time, the
    /// moment it ended; `date` the local day it counts towards.
    pub fn result(&self, finished_at: u64, date: String) -> SessionResult {
        let (run_ms, paused_ms) = self.ended.unwrap_or_default();
        let my_wpm = if self.sent_wpm.is_empty() {
            self.my_wpm
        } else {
            self.sent_wpm.iter().sum::<f64>() / self.sent_wpm.len() as f64
        };
        let run = ContestRun {
            v: LAYOUT,
            kind: self.rules.kind.name().to_string(),
            style: self.style.name().to_string(),
            callers: match self.style {
                RunStyle::Single => [1, 1],
                RunStyle::Pileup => {
                    let (fewest, most) = self.stations_range();
                    [fewest, most]
                }
            },
            side: if self.rules.sided() {
                self.side.name().to_string()
            } else {
                String::new()
            },
            my_country: home_country(&self.my_call).unwrap_or_default().to_string(),
            my_continent: home_continent(&self.my_call)
                .unwrap_or_default()
                .to_string(),
            my_zone: self.my_zone,
            fields: self
                .rules
                .copied(self.side)
                .iter()
                .map(|field| field.name().to_string())
                .collect(),
            limit_s: u32::try_from(self.limit_ms / 1_000).unwrap_or(u32::MAX),
            run_ms,
            paused_ms,
            my_wpm: tenth(my_wpm),
            assisted: self.settings.contest.contest_show_copy,
            qsos: self
                .entries
                .iter()
                .map(|entry| entry.record.clone())
                .collect(),
        };
        let groups = self
            .entries
            .iter()
            .flat_map(|entry| &entry.groups)
            .map(|kept| kept.stored(&self.untrusted))
            .collect();
        run.result(groups, &self.settings, finished_at, date)
    }

    /// For each station you worked, or that a QSO of the run is with, how
    /// many of the run's QSOs own groups for it: one station, one copy, so
    /// exactly one once the run is over.
    #[cfg(test)]
    pub(crate) fn copies_by_station(&self) -> std::collections::BTreeMap<usize, usize> {
        let mut copies: std::collections::BTreeMap<usize, usize> = (0..self.stations.len())
            .filter(|index| self.stations[*index].heard.engaged)
            .map(|index| (index, 0))
            .collect();
        for entry in &self.entries {
            if let Some(station) = entry.station {
                *copies.entry(station).or_insert(0) += usize::from(!entry.groups.is_empty());
            }
        }
        copies
    }

    /// Whether `who` is a careless operator waiting for its call put right
    /// and for your exchange, which puts the call right with its own
    /// exchange: what it sends as its state stands is an exchange sent
    /// early.
    #[cfg(test)]
    pub(crate) fn sends_exchange_early(&self, who: Sender) -> bool {
        let Sender::Caller(index) = who else {
            return false;
        };
        self.stations.get(index as usize).is_some_and(|station| {
            station.caller.sends_early() && station.caller.state == CallerState::NeedCallNr
        })
    }

    /// Each copy lost or charged as a NIL, with its station, as the call it
    /// holds.
    #[cfg(test)]
    pub(crate) fn nil_and_lost_copies(&self) -> Vec<(usize, String)> {
        self.nil_and_lost()
            .map(|(station, received)| (station, received.to_string()))
            .collect()
    }

    /// Each copy lost or charged as a NIL, with its station, as the call it
    /// holds.
    #[cfg(test)]
    fn nil_and_lost(&self) -> impl Iterator<Item = (usize, &str)> {
        self.entries
            .iter()
            .filter(|entry| entry.record.k == LOST || entry.record.k == NIL)
            .filter_map(|entry| {
                Some((
                    entry.station?,
                    entry.groups.first()?.group.received.as_str(),
                ))
            })
    }

    /// In a pile-up, the copies lost or charged as a NIL since the run held
    /// `before` (as [`Self::nil_and_lost_copies`] had them) whose call
    /// another station took from you for its own, when this one never took
    /// it and it is not this one's own: the call you last sent that
    /// station, or first sent it with your exchange, or its own call once
    /// it had heard one from you. That would be the call typed for the next
    /// station, or logged for the one you left, kept as the copy of
    /// another. Looked at as each copy is lost or charged, so a station
    /// that joins, or takes that call, later is no witness against a
    /// reading made before. The soak finds none.
    #[cfg(test)]
    pub(crate) fn crossed_since(&self, before: &[(usize, String)]) -> Vec<(usize, String)> {
        if self.style != RunStyle::Pileup {
            return Vec::new();
        }
        let mut before: Vec<(usize, &str)> = before
            .iter()
            .map(|(station, received)| (*station, received.as_str()))
            .collect();
        let mut crossed = Vec::new();
        for (index, received) in self.nil_and_lost() {
            if let Some(at) = before.iter().position(|old| *old == (index, received)) {
                before.swap_remove(at);
                continue;
            }
            // Nothing copied, as Show copy keeps of a call you had none of
            // when it showed, is no call at all.
            if received.is_empty() {
                continue;
            }
            let took = |heard: &Heard| {
                heard.call_sent == received
                    || heard
                        .first_call
                        .as_ref()
                        .is_some_and(|(call, _)| call.text == received)
            };
            let theirs = self.stations.iter().enumerate().any(|(other, station)| {
                other != index
                    && (took(&station.heard)
                        || (station.heard.engaged && station.caller.call.text == received))
            });
            let station = &self.stations[index];
            if theirs && !took(&station.heard) && station.caller.call.text != received {
                crossed.push((index, received.to_string()));
            }
        }
        crossed
    }

    fn on_air(&self, id: u64) -> bool {
        self.air.as_ref().is_some_and(|air| air.turn.id == id)
    }

    /// Whether `event` keeps the run time it reads: a key, End run, or the
    /// end of the turn on the air. Anything else only looks (6.3).
    fn keeps_reading(&self, event: &ContestEvent) -> bool {
        match event {
            ContestEvent::Key { .. } | ContestEvent::FinishNow => true,
            ContestEvent::TurnEnded { id } => self.on_air(*id),
            _ => false,
        }
    }

    /// While the runtime may be trying the sound on the air again at `now`,
    /// when its last attempt would have failed.
    fn retrying_until(&self, now: MonoMs) -> Option<MonoMs> {
        self.air.as_ref().and_then(|air| air.retrying_until(now))
    }

    /// Turn `id`'s sound went out otherwise than planned, as `why` says:
    /// nothing heard in it is timed, and its copies say why. The first
    /// reason found is the one kept.
    fn untrust(&mut self, id: u64, why: Untimed) {
        if !self.untrusted.iter().any(|(turn, _)| *turn == id) {
            self.untrusted.push((id, why));
        }
    }

    /// What of the turn on the air was skipped, `from_sec` to `until_sec`
    /// into it, never reached you: a caller's send any of which it was is
    /// not heard, nor will be, as one sent under your message is not
    /// ([`Counted::Muted`]), a call or an exchange heard in part being none
    /// heard. Nothing more of it counts, for Enter or a copy, Show copy
    /// never shows it, and its station sends it again, when asked, as one
    /// you never heard; what it costs its caller is spent all the same, as
    /// it was sent. QRM any of which it skipped is no send heard either.
    /// The news comes at the player's first look after the stall, which
    /// the heard timer for anything in it, and the turn's end, come after;
    /// what a key pressed in that moment counted stands.
    fn missed(&mut self, from_sec: f64, until_sec: f64) {
        let Some(air) = self.air.as_mut() else {
            return;
        };
        let skipped =
            |segment: &Segment| segment.end_sec > from_sec && segment.start_sec < until_sec;
        for (at, segment) in air.turn.segments.iter().enumerate() {
            if segment.who == Sender::Qrm && skipped(segment) && !air.qrm_muted.contains(&at) {
                air.qrm_muted.push(at);
            }
        }
        let callers = air
            .turn
            .segments
            .iter()
            .filter(|segment| segment.who.is_caller());
        for ((segment, (reply, _)), counted) in callers.zip(&air.replies).zip(&mut air.counted) {
            if !skipped(segment) {
                continue;
            }
            // A call on its timeout costs it the try once it is on its way,
            // heard or not, as counting it would have.
            if *counted == Counted::Nothing && reply.on_time_out {
                self.stations[reply.station].caller.wait_over();
            }
            *counted = Counted::Muted;
        }
    }

    fn fresh_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn start_timer(&mut self, ms: u64) -> (u64, ContestEffect) {
        let id = self.fresh_id();
        let ms = u32::try_from(ms).unwrap_or(u32::MAX).max(1);
        (id, ContestEffect::StartTimer { id, ms })
    }

    fn countdown_step(&mut self) -> ContestEffect {
        let (id, effect) = self.start_timer(u64::from(COUNTDOWN_STEP_MS));
        self.timers.countdown = Some(id);
        effect
    }

    /// Run time at `now`, pauses left out; none before the run starts.
    fn run_ms(&mut self, now: MonoMs) -> u64 {
        self.clock.as_mut().map_or(0, |clock| clock.elapsed_ms(now))
    }

    /// Run time at `stamp`, a moment before `now` the fields were stamped
    /// at: the time between them, less the pauses in it. The fields are
    /// locked while paused, but what was typed before a pause can be sent
    /// after it.
    fn run_at(&mut self, stamp: MonoMs, now: MonoMs) -> u64 {
        let paused: u64 = self
            .pauses
            .iter()
            .map(|(ended, length)| {
                let began = MonoMs(ended.0.saturating_sub(*length));
                (*ended).min(now).since(began.max(stamp))
            })
            .sum();
        self.run_ms(now)
            .saturating_sub(now.since(stamp).saturating_sub(paused))
    }

    /// Whether the limit has passed at `now`. Only a look at the clock: an
    /// event that stamps nothing (a forgotten timer waking, a stale send's
    /// news) leaves a failed send free to give back its retries.
    fn time_up(&self, now: MonoMs) -> bool {
        self.clock
            .is_some_and(|clock| clock.peek_ms(now) >= self.limit_ms)
    }

    /// Move your speed by `delta` WPM, from the whole speed nearest it,
    /// within the Speed card's bounds. The callers' speeds stay the Speed
    /// card's: your speed is kept from run to run, and a shift of theirs
    /// would last only the run.
    fn shift_speed(&mut self, delta: i32) {
        self.my_wpm = (self.my_wpm.round() + f64::from(delta)).clamp(WPM_MIN, WPM_MAX);
    }

    /// The clock starts, the run's end is set, and your first CQ goes out.
    fn begin_run(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        self.clock = Some(RunClock::start(now));
        self.phase = ContestPhase::Running;
        let (id, end) = self.start_timer(self.limit_ms);
        self.timers.run_end = Some(id);
        let mut effects = vec![end];
        let call = CallRead::default();
        effects.extend(self.send(vec![MessagePart::Cq], &Fields::default(), &call, now, false));
        effects
    }

    fn timer_fired(&mut self, id: u64, now: MonoMs) -> Vec<ContestEffect> {
        let timers = self.timers;
        if timers.countdown == Some(id) {
            self.timers.countdown = None;
            return match self.phase {
                ContestPhase::Countdown { left } if left > 1 => {
                    self.phase = ContestPhase::Countdown { left: left - 1 };
                    vec![self.countdown_step()]
                }
                ContestPhase::Countdown { .. } => self.begin_run(now),
                _ => Vec::new(),
            };
        }
        if timers.run_end == Some(id) {
            // The sound may yet fail and give its retries back: the run
            // waits for the turn to end or fail, or for its last attempt.
            if let Some(until) = self.retrying_until(now) {
                let (id, end) = self.start_timer(until.since(now));
                self.timers.run_end = Some(id);
                return vec![end];
            }
            // A timer that woke early, as a browser's may by a millisecond:
            // the run goes on for what is left of it.
            if self.phase == ContestPhase::Running && !self.time_up(now) {
                let left = self.limit_ms.saturating_sub(self.run_ms(now)).max(1);
                let (id, end) = self.start_timer(left);
                self.timers.run_end = Some(id);
                return vec![end];
            }
            return self.finish(now);
        }
        if timers.heard == Some(id) {
            self.timers.heard = None;
            if self.phase == ContestPhase::Running {
                return self.heard_so_far(now);
            }
        }
        let quiet = self.phase == ContestPhase::Running && self.air.is_none();
        if timers.patience == Some(id) {
            self.timers.patience = None;
            if quiet {
                return self.patience_ran_out(now);
            }
        }
        if timers.resume == Some(id) {
            self.timers.resume = None;
            if quiet {
                return self.callers_again(now);
            }
        }
        Vec::new()
    }

    fn key(&mut self, key: OpKey, fields: &Fields, now: MonoMs) -> Vec<ContestEffect> {
        if self.phase != ContestPhase::Running {
            return Vec::new();
        }
        if key == OpKey::StopTx {
            return self.stop_sending(now);
        }
        // The hint's word on the message before goes with the next key.
        self.qso.unheard_by.clear();
        let mut effects = Vec::new();
        // What of the turn on the air has reached you counts first: Enter
        // decides on what you have heard, whether or not another caller is
        // still sounding.
        let run_ms = self.run_ms(now);
        if let Some(mut air) = self.air.take() {
            self.count_heard(&mut air, Some(run_ms), run_ms, &mut effects);
            self.air = Some(air);
        }
        if self.settings.contest.contest_show_copy {
            self.freeze_shown(fields, now);
        }
        // The Call field emptied starts the QSO's keying again, as
        // MorseRunner's `Edit1Change` resets C and N (`Main.pas:2063-2068`).
        let call = normalize_call(&fields.call);
        if call.is_empty() {
            self.forget_qso();
        }
        let action = self.action(key, fields);
        // Enter clears the fields for a station gone that was not with
        // Enter's QSO as it left: a caller that gave up before you worked
        // it, typed late, or the one a partial or a slip you sent to nobody
        // fits. Nothing may have said it leaving, so it is said now, in the
        // hint's words. The station Enter's QSO was with was said as it
        // left ([`QsoState::gone`]), unless your own B4, NIL or CQ sent it
        // away.
        if key == OpKey::Esm && action.wipe && !self.qso.gone.contains(&call.replace('?', "")) {
            let who = if self.qso.heard_gone.contains(&call) {
                call.as_str()
            } else {
                "The station"
            };
            effects.push(ContestEffect::Announce(format!("{who} has gone")));
        }
        // A key that sends nothing reads the Call field as a copy of the
        // station you work, a wipe before it clears it; one that sends has
        // it read once the callers have heard who you work ([`Self::went_on`]),
        // and one that logs reads it for the QSO it logs.
        let call = self.read_call(fields, now);
        if action.message.is_empty()
            && !action.logs
            && let Some(working) = self.working
        {
            self.note_typed(working, &call.typed);
        }
        if action.wipe {
            self.forget_qso();
            effects.push(ContestEffect::ClearFields);
        }
        if !action.message.is_empty() {
            effects.extend(self.send(action.message, fields, &call, now, action.logs));
        } else if action.logs {
            // Logged without sending, once what has reached you has
            // counted: the check shows at once.
            let row = self.log(fields, &call, run_ms, now);
            self.resolve(&[row], &mut effects);
        }
        if action.logs {
            effects.push(ContestEffect::ClearFields);
            effects.push(ContestEffect::Focus(EntryField::Call));
        } else if let Some(field) = action.focus {
            effects.push(ContestEffect::Focus(field));
        }
        effects
    }

    /// Enter starts the QSO afresh: no call sent, no exchange taken,
    /// nothing corrected, and no call kept for the station it was with,
    /// gone ([`QsoState::gone`]), though the calls heard of stations gone
    /// stay ([`QsoState::heard_gone`]); and Esc does not bring back what it
    /// read.
    fn forget_qso(&mut self) {
        self.end_qso();
        self.qso.gone.clear();
        if let Some(unheard) = self.air.as_mut().and_then(|air| air.unheard.as_mut()) {
            unheard.qso = None;
        }
    }

    /// What `key` does with the fields as `fields` hold them.
    fn action(&self, key: OpKey, fields: &Fields) -> Action {
        let call = normalize_call(&fields.call);
        let whole = parse_callsign(&call).is_some();
        let loggable = loggable(fields, self.rules, self.side);
        let only = |part: MessagePart| Action {
            message: vec![part],
            ..Action::default()
        };
        match key {
            OpKey::Esm => {
                let enter = esm(&self.qso, fields, self.rules, self.side);
                Action {
                    logs: enter.logs(),
                    focus: enter.focus,
                    message: enter.message,
                    wipe: enter.clears,
                }
            }
            OpKey::Cq => only(MessagePart::Cq),
            OpKey::Exchange => only(MessagePart::Exchange),
            OpKey::Tu => only(MessagePart::Tu),
            OpKey::MyCall => only(MessagePart::MyCall),
            // A dupe calling has not heard its call from you yet: B4 sends
            // the call typed first, as TU and log does, so it knows it is
            // meant. So it does when the call went out and the station you
            // work never took it: a dupe still calling as it went out never
            // heard it, and would take the B4 alone for the rest of the
            // pile-up's cue to call again.
            OpKey::B4 => {
                let taken = self
                    .qso_station()
                    .is_some_and(|index| self.stations[index].heard.call_sent == call);
                let mut message = Vec::new();
                if whole && (call != self.qso.call_sent || !taken) {
                    message.push(MessagePart::HisCall(call));
                }
                message.push(MessagePart::B4);
                Action {
                    message,
                    ..Action::default()
                }
            }
            OpKey::Again => only(MessagePart::Again),
            OpKey::Nil => only(MessagePart::Nil),
            OpKey::NrQuery => only(MessagePart::NrQuery),
            OpKey::HisCall if call.is_empty() => Action::default(),
            OpKey::HisCall => only(MessagePart::HisCall(call)),
            OpKey::HisCallAndExchange => {
                let mut message = Vec::new();
                if !call.is_empty() {
                    message.push(MessagePart::HisCall(call));
                }
                message.push(MessagePart::Exchange);
                Action {
                    message,
                    focus: whole.then_some(EntryField::Exchange),
                    ..Action::default()
                }
            }
            // TU and log sends the call again first when it has changed
            // since it went out, as Enter does; after F3 its TU went to this
            // call, which MorseRunner still counts as sent.
            OpKey::TuAndLog if loggable => {
                let mut message = Vec::new();
                if call != self.qso.call_sent && call != self.qso.thanked {
                    message.push(MessagePart::HisCall(call));
                }
                message.push(MessagePart::Tu);
                Action {
                    message,
                    logs: true,
                    ..Action::default()
                }
            }
            OpKey::LogOnly if loggable => Action {
                logs: true,
                ..Action::default()
            },
            OpKey::Wipe => Action {
                wipe: true,
                focus: Some(EntryField::Call),
                ..Action::default()
            },
            OpKey::TuAndLog | OpKey::LogOnly | OpKey::StopTx => Action::default(),
        }
    }

    /// Send `message`: the callers hear it, a QSO is logged if it `logs`,
    /// and the turn with their replies goes out. A turn on the air gives
    /// way to it: your message carries on from the character sounding at
    /// the key. A caller still sending, single or in a pile-up, goes on
    /// over you and never hears it, but for a CQ, a
    /// TU or a NIL, which it hears from a fragment once it stops before
    /// your message ends ([`Self::deaf`]).
    fn send(
        &mut self,
        message: Vec<MessagePart>,
        fields: &Fields,
        call: &CallRead,
        now: MonoMs,
        logs: bool,
    ) -> Vec<ContestEffect> {
        let run_ms = self.run_ms(now);
        // Your exchange carries this QSO's serial, taken before a TU in the
        // same message logs it, and so does the number of the QSO its TU
        // closes.
        let serial = self.serial_sent();
        let number = self.serial;
        let mut effects = Vec::new();
        // A caller you talk over, single or in a pile-up, goes on with what
        // it is sending and hears your message only as `deaf` says, as
        // MorseRunner's callers do (`DxStn.pas:240-253`).
        let carried = match self.air.take() {
            Some(air) => self.cut(air, run_ms, true, &mut effects),
            None => Carried::default(),
        };
        // Where the message keyed now starts among the turn's parts, after
        // the rest of one keyed earlier.
        let from = carried.parts.len();
        let (mut text, mut parts) = (carried.text, carried.parts);
        // A TU that greets the station by name greets it as you copied it,
        // and one that sends its state back sends it as you copied it.
        let reading = parse_exchange(self.rules, self.side, &fields.exch);
        let his_name = reading.value(Field::Name).unwrap_or_default().to_string();
        let his_state = reading.value(Field::St).unwrap_or_default().to_string();
        // A TU that signs off with a farewell, `73` or now and then `73 44`.
        let farewell = if message.contains(&MessagePart::Tu)
            && self.rules.tu.on(self.side).contains("{bye}")
            && self.farewells.f64() < self.settings.contest.caller_odds.farewell_44
        {
            FAREWELLS[1]
        } else {
            FAREWELLS[0]
        };
        let me = Fill {
            my_call: &self.my_call,
            my_name: &self.my_name,
            my_state: &self.my_state,
            my_zone: &self.my_zone.to_string(),
            my_power: &self.my_power,
            my_class: &self.my_class,
            my_section: &self.my_section,
            serial,
            his_name: &his_name,
            his_state: &his_state,
            greeting: self.greeting,
            farewell,
            // A TU signs with your call as often as you choose, every QSO
            // unless you choose otherwise, where the contest's TU does not
            // sign by its own rules.
            tu_signed: self
                .rules
                .tu_adds_call(self.settings.contest.contest_tu_call, number),
        };
        for part in &message {
            let said = message_text(std::slice::from_ref(part), self.rules, self.side, &me);
            if said.is_empty() {
                continue;
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&said);
            parts.push((part.clone(), text.len()));
        }
        let lead_sec = carried.splice.map_or(0.0, |splice| splice.lead_sec);
        let your_end = self.your_end_sec(&text, lead_sec);
        let deaf = self.deaf(&message, &carried.callers, your_end);
        // What you send is heard instead of the callers coming back after
        // a Resume, and they wait for you afresh: nobody's timeout runs while
        // you send, and each starts its next once it has sent, or heard you
        // (`DxStn.pas:204-208, 292-301`).
        self.timers.patience = None;
        self.timers.resume = None;
        self.cut_short.clear();
        for station in &mut self.stations {
            station.caller.deadline = None;
        }
        // The one your TU closed is kept too: a message that works another
        // station loses its QSO, which Esc takes back.
        let mut before = Unheard {
            stations: self
                .stations
                .iter()
                .enumerate()
                .filter(|(index, station)| {
                    station.caller.state.active() || self.thanked == Some(*index)
                })
                .map(|(index, station)| (index, station.clone()))
                .collect(),
            count: self.stations.len(),
            working: self.working,
            thanked: self.thanked,
            qso: Some(self.qso.clone()),
            from,
            deaf: deaf.clone(),
            told_unheard: false,
            fields: fields.clone(),
            call: call.clone(),
            lost_from: 0,
            entries: 0,
        };
        // A `?` with the Call field empty is for anyone still calling.
        let asks = message
            .iter()
            .any(|part| matches!(part, MessagePart::Again | MessagePart::NrQuery));
        if asks && normalize_call(&fields.call).is_empty() {
            for station in &mut self.stations {
                station.caller.forget_other_qso();
            }
        }
        let worked = self.working;
        self.note_sent(&message, &deaf);
        let (mut replying, took) = self.hear(&message, fields, call, &deaf, logs);
        self.went_on(worked, took, &call.typed, true);
        let garbled = self.keyed_over(&carried.callers, your_end, &deaf);
        // The station you worked, or one you called in this message, sent
        // away by what you sent (B4, NIL, a CQ before its exchange, or its
        // last try spent), ends the QSO as its leaving on its timeouts does.
        // One still calling, that had only answered your partial, left on
        // its last try, as on a timeout, and is said as it would be then; a
        // station in a QSO with you leaves only on your B4, NIL or CQ, which
        // you know you sent.
        let gone = |index: &usize| self.stations[*index].caller.state == CallerState::Gone;
        if let Some(index) = [self.working, worked].into_iter().flatten().find(gone) {
            let calling = before
                .stations
                .iter()
                .any(|(at, station)| *at == index && station.caller.state == CallerState::NeedQso);
            let who = self.station_gone(index);
            if calling {
                effects.push(ContestEffect::Announce(format!("{who} has gone")));
            }
        }
        if !logs {
            self.thank(worked, &message, fields, true);
        }
        let mut pending = carried.pending;
        if logs {
            pending.push(self.log(fields, call, run_ms, now));
        }
        // The first time in a run that the station a message was for never
        // heard it, still sending, the hint says so: on the air only its
        // sending again tells you, and waiting for a station to finish is
        // the habit a run teaches.
        if !self.told_unheard
            && let Some(name) = self.unheard_by(&message, &fields.call, worked, &deaf)
        {
            self.told_unheard = true;
            before.told_unheard = true;
            let (hint, more) = unheard_hint(&name);
            effects.push(ContestEffect::Announce(hint + &more));
            self.qso.unheard_by = name;
        }
        if self.brings_callers(&message) {
            // Their first call: nothing to time it from, nothing asked. They
            // keep clear of a station still sending as it leaves: one you
            // keyed over, and one signing off after the TU that closed its
            // QSO, as a POTA hunter does, so that its `EE` and the next
            // call are never heard as one station.
            let sounding: Vec<usize> = carried
                .callers
                .iter()
                .map(|over| over.reply.station)
                .chain(
                    replying
                        .iter()
                        .map(|replying| replying.station)
                        .filter(|index| !self.stations[*index].caller.state.active()),
                )
                .collect();
            let joined = self.arrivals(&mut before.stations, &sounding, run_ms);
            replying.extend(joined.into_iter().map(Replying::unasked));
        }
        before.lost_from = self.entries.len();
        self.close_finished(run_ms);
        before.entries = self.entries.len();
        let mine = Carried {
            text,
            parts,
            pending,
            callers: carried.callers,
            qrm: carried.qrm,
            splice: carried.splice,
        };
        let unheard = (!logs).then_some(before);
        effects.extend(self.play(mine, unheard, replying, garbled, run_ms, now));
        effects
    }

    /// Where your message `text` ends in a turn it starts `lead_sec` into,
    /// in seconds from the turn's start; at its start with none.
    fn your_end_sec(&self, text: &str, lead_sec: f64) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        let voice = your_voice(&self.settings, self.my_wpm);
        lead_sec + sending_sec(text, &self.settings, &voice)
    }

    /// Where the rest a caller you keyed over goes on with ends, in seconds
    /// from the start of the turn it goes on in.
    fn rest_end_sec(&self, over: &Overlapping) -> f64 {
        sending_sec(&over.text, &self.settings, &over.voice) - over.skip_sec
    }

    /// The callers you keyed over, `callers`, that never hear `message`,
    /// ending `your_end` into its turn: a station sending pays no heed to
    /// your message, as MorseRunner's does not (`DxStn.pas:240-253`). One
    /// that stops sending before your message ends copies a CQ, a TU or a
    /// NIL from the fragment it heard, and anything else as garbage
    /// ([`Self::keyed_over`]); one still sending when it ends hears
    /// nothing of it, and calls again only on its timeout, but for a
    /// station putting its call right, which takes your TU all the same
    /// (`DxStn.pas:277-289`).
    fn deaf(&self, message: &[MessagePart], callers: &[Overlapping], your_end: f64) -> Vec<usize> {
        let fragment = message
            .iter()
            .any(|part| matches!(part, MessagePart::Cq | MessagePart::Tu | MessagePart::Nil));
        let thanks = message.contains(&MessagePart::Tu);
        callers
            .iter()
            .filter(|over| !(fragment && self.rest_end_sec(over) < your_end))
            .filter(|over| {
                !(thanks && self.stations[over.reply.station].caller.state == CallerState::NeedCall)
            })
            .map(|over| over.reply.station)
            .collect()
    }

    /// The station `message` was for that never heard it, being one of the
    /// `deaf` still sending, and still on the frequency: the station you
    /// worked as you keyed it, `worked`, a single caller, or one whose call
    /// the message or the Call field, `typed`, holds, a slip and all. None
    /// for a pile-up caller only calling, as your message was for another.
    /// Named by the call you had for it, whole; else "the station", as the
    /// hint names it mid-line.
    fn unheard_by(
        &self,
        message: &[MessagePart],
        typed: &str,
        worked: Option<usize>,
        deaf: &[usize],
    ) -> Option<String> {
        let typed = normalize_call(typed);
        let calls: Vec<&str> = message
            .iter()
            .filter_map(|part| match part {
                MessagePart::HisCall(call) => Some(call.as_str()),
                _ => None,
            })
            .chain(std::iter::once(typed.as_str()))
            .filter(|call| !call.contains('?') && parse_callsign(call).is_some())
            .collect();
        let named = |index: usize| {
            let own = &self.stations[index].caller.call.text;
            calls
                .iter()
                .find(|call| matches!(match_call(call, own), CallMatch::Exact | CallMatch::Close))
        };
        let index = deaf.iter().copied().find(|index| {
            self.stations[*index].caller.state.active()
                && (self.style == RunStyle::Single
                    || worked == Some(*index)
                    || named(*index).is_some())
        })?;
        Some(named(index).map_or_else(|| "the station".to_string(), |call| (*call).to_string()))
    }

    /// The callers you keyed over, `callers`, that never heard
    /// your message, ending `your_end` into its turn, being `deaf` to it,
    /// and are done before it is: having heard only its tail, each takes
    /// more patience and spends a try, as MorseRunner's callers do on
    /// hearing garbage (`DxStn.pas:249-253`), and calls again a moment
    /// after you. The station you work stays, as you are keying.
    fn keyed_over(
        &mut self,
        callers: &[Overlapping],
        your_end: f64,
        deaf: &[usize],
    ) -> Vec<Replying> {
        let done_first: Vec<usize> = callers
            .iter()
            .filter(|over| deaf.contains(&over.reply.station))
            .filter(|over| self.rest_end_sec(over) < your_end)
            .map(|over| over.reply.station)
            .collect();
        done_first
            .into_iter()
            .filter(|station| self.stations[*station].caller.heard_garbage())
            .map(Replying::unasked)
            .collect()
    }

    /// The station you work: the one your last call or partial reached,
    /// once it is in a QSO with you. In a pile-up a caller that only
    /// answered your partial is no QSO yet (§4.7 of the design), as several
    /// may answer and you work one; a single caller is the only one there.
    fn qso_station(&self) -> Option<usize> {
        self.working.filter(|index| {
            self.style == RunStyle::Single
                || self.stations[*index].caller.state != CallerState::NeedQso
        })
    }

    /// After the callers heard a message keyed with the Call field `call`: if the
    /// station your call reached is not the one it reached before,
    /// `worked`, you went on to another station, or in a pile-up left it
    /// for a call that fits nobody, and Enter's QSO is the new one's: your
    /// exchange is taken only if it took it, `took`. That is noted for
    /// Enter only if `notes`, as Wipe, or the Call field emptied, has not
    /// started the QSO's keying again since. The Call field is read as a
    /// copy of the station you still work, but never of one the message
    /// left: the call you typed for the next station is no copy of the
    /// last.
    fn went_on(&mut self, worked: Option<usize>, took: bool, call: &Typed, notes: bool) {
        if self.working == worked {
            if let Some(index) = worked {
                self.note_typed(index, call);
            }
            if notes && took {
                self.qso.exchange_sent = true;
            }
        } else if notes {
            self.qso.exchange_sent = took;
        }
    }

    /// Read the Call field, as `call` holds it, as a copy of station
    /// `index`, the one you work. In a pile-up a call another station
    /// signs, or took from you for its own, was typed for that station, and
    /// is no copy of this one: you are about to go on to it, or have just
    /// been working it. A single caller is the only station there.
    fn note_typed(&mut self, index: usize, call: &Typed) {
        if self.typed_for_another(index, &call.text) {
            return;
        }
        self.stations[index].heard.note_typed(call);
    }

    /// The Call field as `fields` hold it at `now`: the call as copied, its
    /// keys and its last edit in run time, as nothing that comes later can
    /// convert them (an Esc hears the message again after a pause).
    fn read_call(&mut self, fields: &Fields, now: MonoMs) -> CallRead {
        let keys = fields.call_keys.keys().map(|key| self.run_at(key, now));
        CallRead {
            typed: Typed {
                text: call_copied(&fields.call),
                keys,
            },
            edited_run: self.run_at(fields.call_edited, now),
        }
    }

    /// Whether `typed`, a call without `?`, is one another station than
    /// `index` signs, or took from you for its own, in a pile-up: typed for
    /// that station, it is no copy of this one. A single caller is the only
    /// station calling.
    fn typed_for_another(&self, index: usize, typed: &str) -> bool {
        self.style == RunStyle::Pileup && self.signed_by_another(index, typed)
    }

    /// Whether `typed`, a call without `?`, is one another station than
    /// `index` signs, or took from you for its own.
    fn signed_by_another(&self, index: usize, typed: &str) -> bool {
        self.stations.iter().enumerate().any(|(other, station)| {
            other != index
                && (station.caller.call.text == typed || station.heard.call_sent == typed)
        })
    }

    /// With Show copy on, what you had of each station's call and exchange
    /// when its text first showed, read at your key at `now` from `fields`,
    /// which keep what each field held then: the copy its groups keep, as
    /// the text was there to read after it, and later edits count only for
    /// the log. A call you sent with your exchange, or a QSO you logged,
    /// before its text showed was copied by ear, and keeps that copy.
    ///
    /// A call in the Call field then that another station signs or took
    /// from you, or that a station gone left there, was typed for that
    /// one, and of this one you had nothing, whatever the style: a call
    /// stays in the field past its QSO (one F3 thanked and not yet logged,
    /// one gone till Enter clears it) as the next caller's text shows. A
    /// single caller, the only one calling, keeps any other call as you had
    /// it, as its copy does without Show copy ([`Self::note_typed`]), but
    /// for one you had typed for a station worked before. In a pile-up, a
    /// call neither this station's nor close to it was typed for another
    /// caller.
    fn freeze_shown(&mut self, fields: &Fields, now: MonoMs) {
        let (rules, side) = (self.rules, self.side);
        for index in 0..self.stations.len() {
            let station = &self.stations[index];
            let heard = &station.heard;
            if heard.recorded {
                continue;
            }
            let shown = |shown: Option<Shown>| shown.filter(|shown| shown.at <= now);
            let call = shown(heard.call_shown)
                .filter(|_| heard.call_frozen.is_none() && heard.first_call.is_none())
                .map(|shown| {
                    let typed = call_copied(fields.text_at(EntryField::Call, shown.at));
                    let another =
                        self.signed_by_another(index, &typed) || self.qso.gone.contains(&typed);
                    let not_this = match self.style {
                        RunStyle::Single => {
                            self.stations.iter().enumerate().any(|(other, station)| {
                                other != index && station.heard.typed.text == typed
                            })
                        }
                        RunStyle::Pileup => !matches!(
                            match_call(&typed, &station.caller.call.text),
                            CallMatch::Exact | CallMatch::Close
                        ),
                    };
                    if another || not_this {
                        String::new()
                    } else {
                        typed
                    }
                });
            let exch = shown(heard.exch_shown)
                .filter(|_| heard.exch_frozen.is_none())
                .map(|shown| {
                    let typed = fields.text_at(EntryField::Exchange, shown.at);
                    parse_exchange(rules, side, typed)
                });
            let heard = &mut self.stations[index].heard;
            if let Some(call) = call {
                heard.call_frozen = Some((call, heard.call_asks.len()));
            }
            if let Some(exch) = exch {
                heard.exch_frozen = Some((exch, heard.exch_asks.len()));
            }
        }
    }

    /// Station `index`'s call as Show copy kept it, settled as its copy is
    /// made: in a pile-up, a call another station has taken from you since,
    /// or signs having heard it from you, and this one never took, was
    /// typed for that one, and of this one you had nothing.
    fn settle_frozen(&mut self, index: usize) {
        let crossed = self.stations[index]
            .heard
            .call_frozen
            .as_ref()
            .is_some_and(|(had, _)| self.taken_by_another(index, had));
        if crossed && let Some((had, _)) = &mut self.stations[index].heard.call_frozen {
            had.clear();
        }
    }

    /// Station `index`'s Call field as last read while you worked it
    /// ([`Self::note_typed`]), settled as its copy is made: in a pile-up, a
    /// call another station took from you for its own, whenever it did, or
    /// signs having heard it from you, and this one never took, was typed
    /// for that one, as the next caller's call, or a slip of it, read before
    /// it went out is; and this one keeps the call you last sent it.
    fn settle_typed(&mut self, index: usize) {
        if self.taken_by_another(index, &self.stations[index].heard.typed.text) {
            let heard = &mut self.stations[index].heard;
            heard.typed = heard.typed.as_copy(&heard.call_sent);
        }
    }

    /// Whether `call`, a copy of station `index`, is in a pile-up a call
    /// another station took from you for its own (the call you last sent
    /// that station, or first sent it with your exchange, or its own call
    /// once it had heard one from you), when this one never took it and it
    /// is not this one's own: one typed for that station.
    fn taken_by_another(&self, index: usize, call: &str) -> bool {
        if call.is_empty() || self.style != RunStyle::Pileup {
            return false;
        }
        let took = |heard: &Heard| {
            heard.call_sent == call
                || heard
                    .first_call
                    .as_ref()
                    .is_some_and(|(first, _)| first.text == call)
        };
        let station = &self.stations[index];
        let own = took(&station.heard) || station.caller.call.text == call;
        let theirs = self.stations.iter().enumerate().any(|(other, station)| {
            other != index
                && (took(&station.heard)
                    || (station.heard.engaged && station.caller.call.text == call))
        });
        theirs && !own
    }

    /// With Show copy on, what each station sent in `air`, the whole of it,
    /// and when it shows: a moment after its send ends, in the order they
    /// show. Nothing with Show copy off, nor of a send that went out under
    /// your message, the receiver muted, as nothing of it reached you, a
    /// caller's or QRM's rest going on after an Esc among them.
    fn shown_of(&self, air: &Air) -> Vec<ShownText> {
        if !self.settings.contest.contest_show_copy {
            return Vec::new();
        }
        let qsk = self.settings.contest.contest_qsk;
        // A caller's rest, or QRM's, that went out in part under your
        // message before an Esc is never heard, though it sounds after it,
        // nor is a send the browser skipped some of.
        let mut counted = air.counted.iter();
        let mut shown: Vec<ShownText> = air
            .turn
            .segments
            .iter()
            .zip(&air.texts)
            .enumerate()
            .filter(|(at, (segment, _))| {
                let unheard = (segment.who.is_caller() && counted.next() == Some(&Counted::Muted))
                    || air.qrm_muted.contains(at);
                segment.who != Sender::You && !air.turn.muted(segment, qsk) && !unheard
            })
            .map(|(_, (segment, text))| ShownText {
                at: air
                    .heard_from
                    .plus(whole_ms(segment.end_sec) + SHOWN_AFTER_MS),
                text: text.clone(),
                qrm: segment.who == Sender::Qrm,
            })
            .collect();
        shown.sort_by_key(|text| text.at);
        shown
    }

    /// The texts Show copy shows of the turn last on the air give way to
    /// the next turn's, or to a pause, at `run_now`: one yet to show never
    /// will, so it is no copy's cut-off, and its station's next send shows
    /// it.
    fn give_way(&mut self, run_now: u64) {
        self.shown_last.clear();
        let unshown = |shown: &mut Option<Shown>| {
            if shown.is_some_and(|shown| shown.run > run_now) {
                *shown = None;
            }
        };
        for station in &mut self.stations {
            unshown(&mut station.heard.call_shown);
            unshown(&mut station.heard.exch_shown);
        }
    }

    /// Whether `message` calls for the next caller: a CQ, or a TU in a
    /// contest, where it works as one.
    fn calls(&self, message: &[MessagePart]) -> bool {
        message.iter().any(|part| match part {
            MessagePart::Cq => true,
            MessagePart::Tu => self.rules.tu_calls,
            _ => false,
        })
    }

    /// Whether new callers join after `message`: after a CQ, and a TU where
    /// it works as one, and in a pile-up after your call alone once a QSO
    /// is in the log, as MorseRunner's do (`Contest.pas:1001-1025`).
    fn brings_callers(&self, message: &[MessagePart]) -> bool {
        let my_call = self.style == RunStyle::Pileup
            && self.serial > 1
            && message.contains(&MessagePart::MyCall);
        self.calls(message) || my_call
    }

    /// What Enter reads after `message`: a CQ or TU ends the QSO, as
    /// logging does, but for a TU the station you work never heard, being
    /// one of the `deaf` still sending, which closed nothing: Enter's TU
    /// and log is still to come, as MorseRunner's C and N hold after F3. A
    /// call is the call last sent, and not corrected yet, and once a call
    /// goes out that is none of a gone station's, Enter sends that
    /// station's calls again. Whether your exchange was taken is for the
    /// callers to say.
    fn note_sent(&mut self, message: &[MessagePart], deaf: &[usize]) {
        let unheard = self
            .qso_station()
            .is_some_and(|index| deaf.contains(&index));
        for part in message {
            match part {
                MessagePart::Tu if unheard => {}
                MessagePart::Cq | MessagePart::Tu => self.end_qso(),
                MessagePart::HisCall(call) => {
                    self.qso.call_sent = call.clone();
                    self.qso.corrected = false;
                    self.qso.call_taken = false;
                    self.qso.thanked.clear();
                    // Sent again (B4 once more, or F5), the call is still
                    // that of a station that has gone.
                    if !self.qso.gone.contains(&call.replace('?', "")) {
                        self.qso.gone.clear();
                    }
                }
                _ => {}
            }
        }
    }

    /// The callers hear `message`, keyed with `fields`, the call last edited
    /// at `edited_run`, all but the `deaf`, who were still sending: who you
    /// work now, the call each took with your exchange, and who replies;
    /// and whether the station you work now took your exchange, as one
    /// that also took it in a tie, or the station just logged, is no QSO of
    /// Enter's. A call goes only to the stations it fits best
    /// ([`Likeness`]), among all on the frequency, those still sending too,
    /// as MorseRunner ranks them (`StnColl.pas:171-194`): a call keyed over
    /// its own station is no near call's. A message that `logs` asks no
    /// caller to call again.
    fn hear(
        &mut self,
        message: &[MessagePart],
        fields: &Fields,
        call: &CallRead,
        deaf: &[usize],
        logs: bool,
    ) -> (Vec<Replying>, bool) {
        let keyed = Keyed {
            call: call.typed.text.clone(),
            exch: parse_exchange(self.rules, self.side, &fields.exch),
        };
        let call_sent = message.iter().rev().find_map(|part| match part {
            MessagePart::HisCall(call) => Some(call.replace('?', "")),
            _ => None,
        });
        // A single caller still calling that answers your CQ or TU, or
        // your call alone, brings its call again, as a `?` would; pile-up
        // callers, calling anyway, do not. The TU of a key that logs is
        // there to log: after your TU without logging (F3), Enter's TU and
        // log brings the caller that TU brought again, which you did not
        // ask for, so it costs only time (§4.6 of the design).
        let calls = self.style == RunStyle::Single
            && !logs
            && (self.calls(message) || message.contains(&MessagePart::MyCall));
        let hears = |index: &usize| !deaf.contains(index);
        // In a pile-up a call that is not the station you work's own ends
        // its QSO with you (`DxOper.pas:744-748`): you work it no more, and
        // the call goes to whoever takes it, or to nobody.
        let single = self.style == RunStyle::Single;
        let names_someone = message.iter().any(
            |part| matches!(part, MessagePart::HisCall(sent) if sent.chars().any(|c| c != '?')),
        );
        let worked = self.working;
        let mut left = false;
        let best: Vec<Option<Likeness>> = message
            .iter()
            .map(|part| match part {
                MessagePart::HisCall(sent) => self
                    .stations
                    .iter()
                    .map(|station| &station.caller)
                    .filter(|caller| caller.state.active())
                    .filter_map(|caller| caller.likeness(sent))
                    .reduce(|best, next| if next > best { next } else { best }),
                _ => None,
            })
            .collect();
        let mut replying = Vec::new();
        let mut took = Vec::new();
        for index in (0..self.stations.len()).filter(hears) {
            let station = &mut self.stations[index];
            let reaction = station.caller.hear(message, &best);
            let calls_again = calls && station.caller.state == CallerState::NeedQso;
            left |= Some(index) == worked && !single && names_someone && !reaction.matched;
            let heard = &mut station.heard;
            // A single caller is engaged once it answers anything of its
            // call. In a pile-up several may answer a partial and you work
            // one: a station is engaged once it hears its call from you, or
            // takes your exchange.
            heard.engaged |=
                reaction.took_exchange || (reaction.matched && (single || reaction.called));
            if reaction.matched {
                heard.note_typed(&call.typed);
                if let Some(call) = &call_sent {
                    heard.call_sent.clone_from(call);
                }
                self.working = Some(index);
                // Its call went out: how long the copy took, should it go
                // no further.
                if heard.first_call.is_none() {
                    heard.call_ms = Some(copy_ms(&heard.call_ends, call.edited_run));
                }
            }
            if reaction.took_exchange {
                took.push(index);
            }
            // The call it took with your exchange is its copy, or the one
            // that went with an exchange it missed: the one last sent to
            // it, should the message hold none.
            let with_exchange = reaction.took_exchange || reaction.missed_exchange;
            if with_exchange && self.working == Some(index) && heard.first_call.is_none() {
                let took_ms = copy_ms(&heard.call_ends, call.edited_run);
                let copy = if heard.call_sent.is_empty() {
                    heard.typed.clone()
                } else {
                    call.typed.as_copy(&heard.call_sent)
                };
                heard.first_call = Some((copy, took_ms));
            }
            if reaction.replies {
                replying.push(Replying {
                    station: index,
                    asked: reaction.asked || calls_again,
                    again: reaction.again,
                    first_exchange: reaction.first_exchange,
                    keyed: Some(keyed.clone()),
                    on_time_out: false,
                });
            }
        }
        if left && self.working == worked {
            self.working = None;
        }
        let took = self.working.is_some_and(|working| took.contains(&working));
        (replying, took)
    }

    /// After `message`, keyed with `fields`, which logs nothing: if its TU
    /// closed the QSO with the station you worked, `worked`, that QSO waits
    /// to be logged, as MorseRunner's log looks for a station done with you
    /// (`Log.pas:745-755`); and if `notes`, Enter logs it on its call.
    fn thank(
        &mut self,
        worked: Option<usize>,
        message: &[MessagePart],
        fields: &Fields,
        notes: bool,
    ) {
        let done = |index: &usize| self.stations[*index].caller.state == CallerState::Done;
        let Some(index) = worked
            .filter(done)
            .filter(|_| message.contains(&MessagePart::Tu))
        else {
            return;
        };
        self.thanked = Some(index);
        if notes {
            let call = normalize_call(&fields.call);
            self.qso.thanked = if call.is_empty() {
                self.stations[index].heard.call_sent.clone()
            } else {
                call
            };
        }
    }

    /// Your serial as your exchange sends it; none in a contest without one.
    fn serial_sent(&self) -> u32 {
        if self.rules.serial {
            self.before.qsos + self.serial
        } else {
            0
        }
    }

    /// Put a turn on the air: `mine`, then each of `replying` after its
    /// delay, and each caller `garbled` by your message
    /// ([`Self::keyed_over`]) after its rest, and the calls of those whose
    /// wait runs out before it is over ([`Self::time_outs`]); `unheard`, the
    /// callers before they heard the message keyed last. A turn with
    /// nothing in it is not sent. Keyed at `run_ms`, it starts then, or, a
    /// continuation spliced onto the turn before, where that one leaves
    /// off ([`Splice`]).
    fn play(
        &mut self,
        mine: Carried,
        unheard: Option<Unheard>,
        replying: Vec<Replying>,
        garbled: Vec<Replying>,
        run_ms: u64,
        now: MonoMs,
    ) -> Vec<ContestEffect> {
        // When it starts, in run time, and where your message starts in it.
        let start_run = mine.splice.map_or(run_ms, |splice| splice.run);
        let lead_sec = mine.splice.map_or(0.0, |splice| splice.lead_sec);
        self.give_way(start_run);
        let mut segments = Vec::new();
        // What each segment sends, the whole of it, for Show copy.
        let mut texts = Vec::new();
        let mut your_end = 0.0;
        let mut my_chars = Vec::new();
        let heard_you = !mine.text.is_empty();
        if heard_you {
            let voice = your_voice(&self.settings, self.my_wpm);
            your_end = lead_sec + sending_sec(&mine.text, &self.settings, &voice);
            my_chars = char_spans(&mine.text, &self.settings, &voice)
                .into_iter()
                .map(|span| (span.at, lead_sec + span.end_sec))
                .collect();
            self.sent_wpm.push(voice.char_wpm);
            segments.push(Segment {
                who: Sender::You,
                text: mine.text,
                voice,
                start_sec: lead_sec,
                end_sec: your_end,
                fade: None,
                skip_sec: 0.0,
            });
            texts.push(String::new());
        }
        let mut replies = Vec::new();
        let mut counted = Vec::new();
        // Callers you keyed over go on from where they were, heard over you,
        // their start charged already, and send nothing more till they are
        // done.
        let mut busy = Vec::new();
        let carried = mine.callers.len();
        for over in mine.callers {
            let station = over.reply.station;
            let caller = &self.stations[station].caller;
            let end_sec = sending_sec(&over.text, &self.settings, &over.voice) - over.skip_sec;
            segments.push(Segment {
                who: sender(station),
                text: over.text,
                voice: over.voice,
                start_sec: 0.0,
                end_sec,
                fade: self.fade(caller, start_run, 0.0),
                skip_sec: over.skip_sec,
            });
            texts.push(over.whole);
            replies.push((over.reply, over.says));
            counted.push(over.counted);
            busy.push((station, end_sec));
        }
        // A station leaving the frequency, your message sending it on its
        // way while it was still sending, is heard out before anyone calls:
        // the rest it goes on with, and its sign-off. Calling across it,
        // the next caller made one more station at once than the Band card
        // lets call.
        let leaving: Vec<bool> = self
            .stations
            .iter()
            .map(|station| !station.caller.state.active())
            .collect();
        let mut left_sec = busy
            .iter()
            .filter(|(station, _)| leaving[*station])
            .fold(0.0, |left, (_, end)| f64::max(left, *end));
        let (gone, staying): (Vec<Replying>, Vec<Replying>) = replying
            .into_iter()
            .chain(garbled)
            .partition(|replying| leaving[replying.station]);
        for replying in gone.into_iter().chain(staying) {
            let goes = leaving[replying.station];
            let caller = &mut self.stations[replying.station].caller;
            let Some((said, says)) = caller.reply(self.rules, self.side, &self.my_call, start_run)
            else {
                continue;
            };
            let free_sec = busy
                .iter()
                .filter(|(station, _)| *station == replying.station)
                .fold(your_end, |free, (_, end)| free.max(*end));
            let free_sec = if goes {
                free_sec
            } else {
                free_sec.max(left_sec)
            };
            let start_sec = free_sec + caller.draw_delay_sec();
            let voice = caller.sending_voice();
            let end_sec = start_sec + sending_sec(&said, &self.settings, &voice);
            if goes {
                left_sec = left_sec.max(end_sec);
            }
            let caller = &self.stations[replying.station].caller;
            texts.push(said.clone());
            segments.push(Segment {
                who: sender(replying.station),
                text: said,
                voice,
                start_sec,
                end_sec,
                fade: self.fade(caller, start_run, start_sec),
                skip_sec: 0.0,
            });
            replies.push((replying, says));
            counted.push(Counted::Nothing);
        }
        let mut effects = Vec::new();
        // QRM going on alone, past an Esc, is a turn too.
        if segments.is_empty() && mine.qrm.is_none() {
            self.timers.heard = None;
            self.resolve(&mine.pending, &mut effects);
            effects.extend(self.arm_patience(run_ms, &[]));
            return effects;
        }
        // QRM sends in the turn as it comes due, over whoever is sending,
        // and runs on to its end, as it never stops for you; the callers'
        // waits are planned with it, so it never cuts the turn short. A rest
        // of it carried over your key goes on first, and nothing more of it
        // sends over that rest.
        let mut qrm_muted = Vec::new();
        if let Some(qrm) = self.qrm.as_mut() {
            if let Some(going_on) = mine.qrm {
                qrm.carried(start_run, going_on.rest.end_sec);
                qrm_muted.extend(going_on.muted.then_some(segments.len()));
                segments.push(going_on.rest);
                texts.push(going_on.whole);
            }
            let length_sec = segments
                .iter()
                .map(|segment| segment.end_sec)
                .fold(0.0, f64::max);
            segments.extend(qrm.sends(start_run, length_sec, &self.settings));
        }
        let message_end = heard_you.then_some(your_end);
        let waits = self.time_outs(
            &mut segments,
            &mut replies,
            &mut counted,
            start_run,
            message_end,
        );
        // The QRM it sends and the calls on timeouts send the whole of
        // their text.
        let planned = texts.len();
        texts.extend(
            segments[planned..]
                .iter()
                .map(|segment| segment.text.clone()),
        );
        // The checks of the rows waiting on the turn show once your TU has
        // gone out and the station it closed has signed off, as MorseRunner
        // shows one once the station is done (`Contest.pas:855-895`): not
        // once every caller after it has fallen quiet.
        let checks_at_sec = checks_at_sec(&mine.parts, &my_chars, your_end, &segments, &replies);
        // A continuation starts where the turn before leaves off, its sound
        // reaching the ear then: the player starts it at that moment.
        let starts = now.plus(start_run - run_ms);
        let turn = Turn {
            id: self.fresh_id(),
            at_run_ms: start_run,
            starts_at: mine.splice.map(|_| starts),
            segments,
        };
        self.air = Some(Air {
            turn: turn.clone(),
            keyed_at: starts,
            heard_from: starts,
            output_from: starts,
            first_start: None,
            parts: mine.parts,
            my_chars,
            counted,
            qrm_muted,
            replies,
            carried,
            texts,
            pending: mine.pending,
            checks_at_sec,
            unheard,
            waits,
        });
        effects.push(ContestEffect::PlayTurn(turn));
        effects.extend(self.arm_heard(run_ms));
        effects
    }

    /// The heard timer, to the next moment after `run_now` the turn on the
    /// air reaches you that Enter and the screen are to hear of: the end of
    /// a send of the station you work, whose answer or correction moves
    /// Enter, or the moment the checks waiting on the turn show. Timed from
    /// when the turn was keyed, it may fire before the player's lead has
    /// passed, and then counts what has reached you and waits again.
    fn arm_heard(&mut self, run_now: u64) -> Option<ContestEffect> {
        self.timers.heard = None;
        let air = self.air.as_ref()?;
        let heard_run = air.heard_run();
        let working = self.working.map(sender);
        let qsk = self.settings.contest.contest_qsk;
        // A send under your message, the receiver muted, tells you nothing.
        let ends = air
            .turn
            .segments
            .iter()
            .filter(|segment| Some(segment.who) == working && !air.turn.muted(segment, qsk))
            .map(|segment| heard_run + whole_ms(segment.end_sec));
        let checks = (!air.pending.is_empty()).then(|| heard_run + whole_ms(air.checks_at_sec));
        let next = ends.chain(checks).filter(|at| *at > run_now).min()?;
        let (id, effect) = self.start_timer(next - run_now);
        self.timers.heard = Some(id);
        Some(effect)
    }

    /// The turn on the air has reached you as far as `now`: what of it has
    /// counts, for Enter and the screen, and the checks whose TU is out
    /// show. Only a look at the clock, as a timer's is (6.3 of the design).
    fn heard_so_far(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let Some(mut air) = self.air.take() else {
            return Vec::new();
        };
        let run_now = self.clock.map_or(0, |clock| clock.peek_ms(now));
        let mut effects = Vec::new();
        self.count_heard(&mut air, Some(run_now), run_now, &mut effects);
        self.air = Some(air);
        effects.extend(self.arm_heard(run_now));
        effects
    }

    /// The waits of the callers on the frequency in a turn keyed at
    /// `run_ms`, `segments` with `replies`, and the calls of those whose wait
    /// runs out before it is over. A caller that sends in it waits for you
    /// from the end of its last send; one that heard your message, ending
    /// at `message_end`, and sends nothing, from its end; in a turn of
    /// callers alone, one that sends nothing keeps the wait it has. One
    /// whose wait runs out while the turn is still going calls in it then,
    /// over whoever is sending, as MorseRunner's stations each count down
    /// their own timeouts (`DxStn.pas:210-238`): so no turn has to give way
    /// to a timeout, which would send again a character already sounding.
    /// A timeout that would send its caller away sends nothing, and comes
    /// once the turn is over. Returns each wait the turn sets, as it stands
    /// at the turn's end, in milliseconds from its start.
    fn time_outs(
        &mut self,
        segments: &mut Vec<Segment>,
        replies: &mut Vec<(Replying, Says)>,
        counted: &mut Vec<Counted>,
        run_ms: u64,
        message_end: Option<f64>,
    ) -> Vec<(usize, u64)> {
        let count = self.stations.len();
        // When each caller's wait runs out, in milliseconds into the turn,
        // and whether the turn sets it.
        let mut due: Vec<Option<u64>> = vec![None; count];
        let mut sets = vec![false; count];
        for index in 0..count {
            let sent = segments
                .iter()
                .filter(|segment| segment.who == sender(index))
                .map(|segment| segment.end_sec)
                .reduce(f64::max);
            let caller = &mut self.stations[index].caller;
            if !caller.times_out() {
                continue;
            }
            match sent.or(message_end) {
                Some(from_sec) => {
                    due[index] = Some(whole_ms(from_sec) + caller.draw_timeout_ms());
                    sets[index] = true;
                }
                None => due[index] = caller.deadline.map(|at| at.saturating_sub(run_ms)),
            }
        }
        // Its calls on its timeout in the turn, each yet to cost it a try.
        let mut pending = vec![0; count];
        loop {
            let end = whole_ms(
                segments
                    .iter()
                    .map(|segment| segment.end_sec)
                    .fold(0.0, f64::max),
            );
            let next = (0..count)
                .filter_map(|index| Some((due[index]?, index)))
                .filter(|(at, index)| {
                    *at < end
                        && self.stations[*index]
                            .caller
                            .calls_on_time_out(pending[*index])
                })
                .min();
            let Some((at, index)) = next else {
                break;
            };
            let caller = &mut self.stations[index].caller;
            let Some((said, says)) = caller.reply(self.rules, self.side, &self.my_call, run_ms)
            else {
                break;
            };
            let start_sec = at as f64 / 1_000.0 + caller.draw_delay_sec();
            let voice = caller.sending_voice();
            let end_sec = start_sec + sending_sec(&said, &self.settings, &voice);
            due[index] = Some(whole_ms(end_sec) + caller.draw_timeout_ms());
            sets[index] = true;
            pending[index] += 1;
            let caller = &self.stations[index].caller;
            segments.push(Segment {
                who: sender(index),
                text: said,
                voice,
                start_sec,
                end_sec,
                fade: self.fade(caller, run_ms, start_sec),
                skip_sec: 0.0,
            });
            replies.push((Replying::on_time_out(index), says));
            counted.push(Counted::Nothing);
        }
        (0..count)
            .filter(|index| sets[*index])
            .filter_map(|index| Some((index, due[index]?)))
            .collect()
    }

    /// Take a turn off the air at `run_now`, or, for a key that `splices`
    /// its continuation onto it while your message in it is still going
    /// out, where the continuation takes over ([`Self::splice`]): what was
    /// heard of it by then counts. What is left of your message carries on
    /// with its parts, and so do the log rows waiting on it while it still
    /// holds their TU; otherwise their checks show now.
    ///
    /// A splice leaves the turn on the air to play out the character
    /// sounding at the key, and any the player can no longer take from it,
    /// and the rest goes on from the next, at the very moment it would have,
    /// as the player starts the continuation there ([`Turn::starts_at`]).
    /// What the turn plays till then counts at the key, as planned:
    /// everything is decided when you key, so an Esc or a pause before the
    /// splice leaves counted what the turn would have played up to it.
    /// Anything else takes the turn off the air at once, and what is left
    /// of your message goes on from the character sounding then, sent again
    /// whole. The callers still sending then are carried too
    /// ([`Self::overlapping`]): over a key, or past an Esc, they go on, in
    /// any run ([`Self::send`]).
    fn cut(
        &mut self,
        mut air: Air,
        run_now: u64,
        splices: bool,
        effects: &mut Vec<ContestEffect>,
    ) -> Carried {
        let splice = splices.then(|| self.splice(&air, run_now)).flatten();
        let at = splice.map_or(run_now, |splice| splice.run);
        self.count_heard(&mut air, Some(at), at, effects);
        self.give_way(at);
        // A reply yet to begin goes no further: nothing in it was sent.
        for ((reply, says), counted) in air.replies.iter().zip(&air.counted) {
            if *counted == Counted::Nothing {
                self.stations[reply.station].caller.unsent(*says);
            }
        }
        let heard_run = air.heard_run();
        // Whether it has sounded by then: the player has said it started,
        // or it plays on to the splice, as planned. Till the player says so
        // it is timed from its key, but nothing of it has reached you, so
        // nothing of it went out under your message.
        let sounded = splice.is_some() || air.first_start.is_some();
        let callers = self.overlapping(&air, at, sounded);
        let qrm = self.qrm_going_on(&air, at, sounded);
        let Air {
            turn,
            parts,
            pending,
            ..
        } = air;
        let rest = turn
            .segments
            .into_iter()
            .find(|segment| segment.who == Sender::You)
            .and_then(|yours| {
                let from = match splice {
                    Some(splice) => splice.from?,
                    None => {
                        let spans = char_spans(&yours.text, &self.settings, &yours.voice);
                        let at_sec =
                            (run_now as f64 - heard_run as f64) / 1_000.0 - yours.start_sec;
                        sounding_at(&spans, at_sec)?
                    }
                };
                let parts = parts
                    .into_iter()
                    .filter(|(_, end)| *end > from)
                    .map(|(part, end)| (part, end - from))
                    .collect();
                Some((yours.text[from..].to_string(), parts))
            });
        let (text, parts): (String, Vec<(MessagePart, usize)>) = rest.unwrap_or_default();
        let pending = if parts.iter().any(|(part, _)| *part == MessagePart::Tu) {
            pending
        } else {
            self.resolve(&pending, effects);
            Vec::new()
        };
        Carried {
            text,
            parts,
            pending,
            callers,
            qrm,
            splice,
        }
    }

    /// Where a key at `run_now` splices its continuation onto `air`
    /// ([`Splice`]). The player's sound is [`Self::lead_ms`] behind the key,
    /// and the turn on the air has to be ridden down before the next starts
    /// ([`SEND_RELEASE_SEC`]), so the continuation takes over no sooner than
    /// both after the key: at the start of the first character of your
    /// message that late or later, which the turn on the air has not begun
    /// to play; with none, in the word space after your message, half of it
    /// in at the soonest, so the turn on the air is ridden down in silence.
    /// None once your message has reached you whole, or with none in the
    /// turn: the next turn starts as soon as it can.
    fn splice(&self, air: &Air, run_now: u64) -> Option<Splice> {
        let yours = air
            .turn
            .segments
            .iter()
            .find(|segment| segment.who == Sender::You)?;
        let heard_run = air.heard_run();
        let spans = char_spans(&yours.text, &self.settings, &yours.voice);
        let at_sec = (run_now as f64 - heard_run as f64) / 1_000.0 - yours.start_sec;
        let soonest = at_sec + self.lead_ms as f64 / 1_000.0 + SEND_RELEASE_SEC;
        let run_at = |sec: f64| (heard_run + whole_ms(yours.start_sec + sec)).max(run_now);
        if let Some(next) = spans.iter().find(|span| span.start_sec >= soonest) {
            return Some(Splice {
                run: run_at(next.start_sec),
                from: Some(next.at),
                lead_sec: 0.0,
            });
        }
        let end = spans.last()?.end_sec;
        if end <= at_sec {
            return None;
        }
        let gap = word_gap_sec(&self.settings, &yours.voice);
        let run = run_at(soonest.max(end + gap / 2.0));
        // Your next message starts as one message would have it, or as
        // soon as the player can start it.
        let takes_over_sec = (run - heard_run) as f64 / 1_000.0 - yours.start_sec;
        Some(Splice {
            run,
            from: None,
            lead_sec: (end + gap - takes_over_sec).max(0.0),
        })
    }

    /// What is left at `run_now` of the QRM sending in `air`, from the
    /// character sounding then, sent again whole, as a pile-up caller's
    /// rest is: a station on your frequency that is not calling you does
    /// not stop for you. One at the start of the turn whose sound has not
    /// reached the ear yet goes on as it was, and one whose first character
    /// is still sounding from where it is ([`Self::going_on_from`]); one
    /// that had not begun is gone with the turn. Without full break-in, one
    /// some of which went out under your message, the turn having `sounded`
    /// by `run_now`, goes on unheard, as a caller's rest does
    /// ([`Self::overlapping`]), and so does one that went on so already, or
    /// that the browser skipped some of ([`Self::missed`]).
    fn qrm_going_on(&self, air: &Air, run_now: u64, sounded: bool) -> Option<QrmRest> {
        let heard_run = air.heard_run();
        let (at, (segment, whole)) =
            air.turn
                .segments
                .iter()
                .zip(&air.texts)
                .enumerate()
                .find(|(_, (segment, _))| {
                    segment.who == Sender::Qrm && {
                        let start = heard_run + whole_ms(segment.start_sec);
                        let end = heard_run + whole_ms(segment.end_sec);
                        end > run_now && (start < run_now || segment.start_sec == 0.0)
                    }
                })?;
        let start = heard_run + whole_ms(segment.start_sec);
        let qsk = self.settings.contest.contest_qsk;
        let muted = air.qrm_muted.contains(&at)
            || (sounded && start < run_now && air.turn.muted(segment, qsk));
        let elapsed = run_now.saturating_sub(start) as f64 / 1_000.0;
        let (from, skip_sec) = self.going_on_from(segment, elapsed)?;
        let text = segment.text[from..].to_string();
        let rest = Segment {
            who: Sender::Qrm,
            end_sec: sending_sec(&text, &self.settings, &segment.voice) - skip_sec,
            text,
            voice: segment.voice,
            start_sec: 0.0,
            fade: segment.fade.map(|fade| Fade {
                from_sec: fade.from_sec + elapsed,
                ..fade
            }),
            skip_sec,
        };
        Some(QrmRest {
            rest,
            whole: whole.clone(),
            muted,
        })
    }

    /// Where a caller's or QRM's `segment` goes on from, carried on
    /// `elapsed` seconds after its sound began to reach you: the byte of its
    /// text the rest starts at, and how far into that rest it starts
    /// ([`Segment::skip_sec`]). The character sounding then goes again
    /// whole; but a rest the turn began with, whose first character a key
    /// sent again whole already, carried on while that character is still
    /// going goes on from where it is. Keys over a station sending a
    /// character slower than yours would otherwise start that character
    /// over at every splice, and never let it get any further. None once
    /// all of it has been sent.
    fn going_on_from(&self, segment: &Segment, elapsed: f64) -> Option<(usize, f64)> {
        let spans = char_spans(&segment.text, &self.settings, &segment.voice);
        let at_sec = elapsed.max(0.0) + segment.skip_sec;
        let from = sounding_at(&spans, at_sec)?;
        let first = spans.first().map(|span| span.at);
        if segment.start_sec == 0.0 && Some(from) == first {
            Some((0, at_sec))
        } else {
            Some((from, 0.0))
        }
    }

    /// The callers in `air` still sending at `run_now`, each with what is
    /// left of its message from the character sounding then, or, still on
    /// the character a splice before sent again, from where it is
    /// ([`Self::going_on_from`]). One carried on from an earlier turn whose
    /// rest has not reached the ear yet goes on as it was: it began before,
    /// and the player's lead is no gap in it. No other send that has not
    /// reached the ear goes on, though counted: one the browser skipped
    /// ahead of the ear ([`Self::missed`]) never began, and is heard no
    /// more than one that went out under your message. A
    /// station goes on with one send: a later one, counted as begun before
    /// a retry of the sound moved the ear back, is no second voice of it.
    /// A send some of which went out under your message, the receiver
    /// muted without full break-in, goes on unheard ([`Counted::Muted`]): a
    /// send heard in part is no send heard, even once its rest sounds with
    /// nothing of yours going out, after an Esc; none did of a turn that
    /// has not `sounded` by `run_now` ([`Self::cut`]).
    fn overlapping(&self, air: &Air, run_now: u64, sounded: bool) -> Vec<Overlapping> {
        let heard_run = air.heard_run();
        let qsk = self.settings.contest.contest_qsk;
        let callers = air
            .turn
            .segments
            .iter()
            .zip(&air.texts)
            .filter(|(segment, _)| segment.who.is_caller());
        let mut going_on = BTreeSet::new();
        callers
            .zip(air.replies.iter().zip(&air.counted))
            .enumerate()
            .filter_map(|(place, ((segment, whole), ((reply, says), counted)))| {
                let start = heard_run + whole_ms(segment.start_sec);
                let end = heard_run + whole_ms(segment.end_sec);
                let rest = place < air.carried;
                if start >= run_now && rest && *counted != Counted::Nothing {
                    return Some(Overlapping {
                        reply: reply.clone(),
                        says: *says,
                        counted: *counted,
                        text: segment.text.clone(),
                        whole: whole.clone(),
                        skip_sec: segment.skip_sec,
                        voice: segment.voice,
                    });
                }
                if start >= run_now || end <= run_now {
                    return None;
                }
                let elapsed = (run_now - start) as f64 / 1_000.0;
                let (from, skip_sec) = self.going_on_from(segment, elapsed)?;
                // An exchange yet to reach you starts as far into what is
                // left.
                let counted = match *counted {
                    _ if sounded && air.turn.muted(segment, qsk) => Counted::Muted,
                    Counted::CallBegun { exchange_from } => Counted::CallBegun {
                        exchange_from: exchange_from.saturating_sub(from),
                    },
                    counted => counted,
                };
                Some(Overlapping {
                    reply: reply.clone(),
                    says: *says,
                    counted,
                    text: segment.text[from..].to_string(),
                    whole: whole.clone(),
                    skip_sec,
                    voice: segment.voice,
                })
            })
            .filter(|over| going_on.insert(over.reply.station))
            .collect()
    }

    /// The fading of a segment of `caller`'s starting `start_sec` into a
    /// turn starting at `run_ms`: the band's, and its own flutter, read
    /// from the caller's own point in them.
    fn fade(&self, caller: &Caller, run_ms: u64, start_sec: f64) -> Option<Fade> {
        Fade::along(
            self.qsb,
            caller.flutter,
            caller.fade_from_sec,
            run_ms,
            start_sec,
        )
    }

    /// Count what was heard of the callers in `air` and not counted yet:
    /// every segment, or what of each had reached the ear by `upto`. A
    /// repeat is paid for once it has begun to reach you, even if you key
    /// over the rest of it, and only if a send of the same had begun to
    /// reach you before: a call you asked for again, or an exchange a key
    /// of yours drew again. The checks of the rows waiting on it show once
    /// their TU has reached you.
    ///
    /// Without full break-in, a send any of which went out while you sent,
    /// the receiver muted, is not heard at all ([`Turn::muted`]): nothing of
    /// it counts, for Enter, the copies or Show copy, though what it costs
    /// its caller is spent once it is on its way, as it was sent.
    fn count_heard(
        &mut self,
        air: &mut Air,
        upto: Option<u64>,
        run_now: u64,
        effects: &mut Vec<ContestEffect>,
    ) {
        let heard_run = air.heard_run();
        let output_run = air.output_run();
        let latency_ms = air.latency_ms();
        let heard_from = air.heard_from;
        let show_copy = self.settings.contest.contest_show_copy;
        let qsk = self.settings.contest.contest_qsk;
        // What Show copy shows is read off the screen: it times no copy. A
        // turn tried again, played late or skipped in part, which may be
        // found so only after it is counted, times none either, but that
        // is weighed as the run is kept, so its copies say why
        // ([`Kept::stored`]).
        let timeable = !show_copy;
        if upto.is_none_or(|upto| heard_run + whole_ms(air.checks_at_sec) <= upto) {
            let pending = std::mem::take(&mut air.pending);
            self.resolve(&pending, effects);
        }
        let Air {
            turn,
            replies,
            counted,
            texts,
            ..
        } = air;
        let callers = turn
            .segments
            .iter()
            .enumerate()
            .filter(|(_, segment)| segment.who.is_caller());
        for (((at, segment), (reply, says)), counted) in callers.zip(replies.iter()).zip(counted) {
            let start = heard_run + whole_ms(segment.start_sec);
            let end = heard_run + whole_ms(segment.end_sec);
            // When it began to go out to the output.
            let out_start = output_run + whole_ms(segment.start_sec);
            let muted = turn.muted(segment, qsk);
            let station = &mut self.stations[reply.station];
            let heard = &mut station.heard;
            if *counted == Counted::Nothing {
                if upto.is_some_and(|upto| start >= upto) {
                    continue;
                }
                // A call on its timeout costs it the try, or the silence,
                // once it is on its way, heard or not.
                if reply.on_time_out {
                    station.caller.wait_over();
                }
                if muted {
                    *counted = Counted::Muted;
                    continue;
                }
                *counted = Counted::Begun;
                if let Some(keyed) = &reply.keyed {
                    // Its call, alone or putting yours right, as you asked.
                    let call = matches!(
                        says,
                        Says::Call | Says::Correction | Says::CorrectionAndExchange
                    );
                    if call && reply.asked && heard.call_begun && heard.first_call.is_none() {
                        heard.call_asks.push(keyed.call.clone());
                    }
                    // Its exchange, whatever key drew it, but the one your
                    // exchange drew as it first took it, which it owes, a
                    // careless operator's sent early before it; one sent
                    // with the call put right counts once it begins, below.
                    if *says == Says::Exchange && heard.exch_begun && !reply.first_exchange {
                        heard.exch_asks.push(keyed.exch.clone());
                    }
                }
                heard.note_voice(*says, segment.voice);
                match says {
                    Says::Call | Says::Correction => {
                        heard.call_begun = true;
                        heard.call_sends.began(out_start);
                    }
                    Says::Exchange => {
                        heard.exch_begun = true;
                        heard.exch_sends.began(out_start);
                    }
                    // Its call, and its exchange once that begins too.
                    Says::CorrectionAndExchange => {
                        heard.call_begun = true;
                        heard.call_sends.began(out_start);
                        if let Some(exchange_from) = exchange_at(&segment.text) {
                            *counted = Counted::CallBegun { exchange_from };
                        }
                    }
                    Says::Query | Says::Signoff => {}
                }
                // The station you work sending its exchange, or asking for
                // yours, took the call last sent for its own, as you hear:
                // a slip it would have put right.
                let answers = matches!(says, Says::Exchange | Says::Query);
                if answers
                    && self.working == Some(reply.station)
                    && heard.call_sent == self.qso.call_sent
                {
                    self.qso.call_taken = true;
                }
            }
            // The rest of a send carried on under your message, its start
            // heard before you keyed over it, never reaches you whole.
            if muted || *counted == Counted::Muted {
                continue;
            }
            // The exchange sent with the call put right, once it begins to
            // reach you: what you log of it is a copy, and it is a repeat
            // you asked for only when your `?` or `NR?` drew it, as a
            // partial or a slip asks for the call alone.
            if let Counted::CallBegun { exchange_from } = *counted {
                let spans = char_spans(&segment.text, &self.settings, &segment.voice);
                let begins_sec = spans
                    .iter()
                    .find(|span| span.at >= exchange_from)
                    .map_or(segment.end_sec - segment.start_sec, |span| {
                        (span.start_sec - segment.skip_sec).max(0.0)
                    });
                if upto.is_none_or(|upto| start + whole_ms(begins_sec) < upto) {
                    *counted = Counted::Begun;
                    if let Some(keyed) = &reply.keyed
                        && reply.again
                        && heard.exch_begun
                    {
                        heard.exch_asks.push(keyed.exch.clone());
                    }
                    heard.note_voice(Says::Exchange, segment.voice);
                    heard.exch_begun = true;
                    heard.exch_sends.began(out_start + whole_ms(begins_sec));
                }
            }
            if *counted == Counted::Whole || upto.is_some_and(|upto| end > upto) {
                continue;
            }
            *counted = Counted::Whole;
            heard.first.get_or_insert(start.min(run_now));
            // The first sending of its call, and of its exchange, heard
            // once, whole and alone, is what their copies' characters are
            // timed from: not a rest carried on from a turn you keyed over.
            if timeable && segment.skip_sec == 0.0 && texts.get(at) == Some(&segment.text) {
                let spans = char_spans(&segment.text, &self.settings, &segment.voice);
                let sounded = |within: std::ops::Range<usize>, token: &str| {
                    let ends = sounded_alone(turn, at, &spans, within, token)?;
                    Some(Sounded {
                        turn: turn.id,
                        from: out_start,
                        ends,
                        latency_ms,
                    })
                };
                let (call, exchange) = call_and_exchange(*says, &segment.text);
                if let Some(call) = call
                    && heard.call_sends.count == 1
                    && heard.call_sounded.is_none()
                {
                    heard.call_sounded = sounded(call, &station.caller.call.text);
                }
                if let Some(exchange) = exchange
                    && heard.exch_sends.count == 1
                    && heard.exch_sounded.is_empty()
                    && let Some(tokens) = station.caller.sent_exchange()
                {
                    heard.exch_sounded = tokens
                        .iter()
                        .filter_map(|(field, token)| {
                            Some((*field, sounded(exchange.clone(), token)?))
                        })
                        .collect();
                }
            }
            // With Show copy on, its text shows a moment after it ends:
            // what you had of its call, or its exchange, by then is the
            // copy its groups keep.
            if show_copy {
                let shown = Shown {
                    at: heard_from.plus(whole_ms(segment.end_sec) + SHOWN_AFTER_MS),
                    run: end + SHOWN_AFTER_MS,
                };
                if matches!(
                    says,
                    Says::Call | Says::Correction | Says::CorrectionAndExchange
                ) {
                    heard.call_shown.get_or_insert(shown);
                }
                if matches!(says, Says::Exchange | Says::CorrectionAndExchange) {
                    heard.exch_shown.get_or_insert(shown);
                }
            }
            let end = end.min(run_now);
            // A copy is timed from the first send heard, or from one a key
            // of yours drew; one it sent on its timeout is waiting, which
            // costs its time.
            let restarts = reply.keyed.is_some();
            match says {
                Says::Call if restarts || heard.call_ends.is_empty() => heard.call_ends.push(end),
                Says::Exchange if restarts || heard.exch_ends.is_empty() => {
                    heard.exch_ends.push(end);
                }
                Says::Correction | Says::CorrectionAndExchange => {
                    if reply.asked && restarts {
                        heard.call_ends.push(end);
                    }
                    // Its exchange, sent with the call put right, is timed
                    // as one sent alone.
                    let exchange = *says == Says::CorrectionAndExchange;
                    if exchange && (restarts || heard.exch_ends.is_empty()) {
                        heard.exch_ends.push(end);
                    }
                    let it_took = heard.call_sent.clone();
                    // It puts right a whole call you sent, even in answer to
                    // a `?`; its call answering your partial, or a piece of
                    // its call, puts nothing right.
                    let sent = &self.qso.call_sent;
                    let own = &self.stations[reply.station].caller.call.text;
                    let missed_fix = sent == own;
                    let wrong = parse_callsign(sent).is_some() && !missed_fix;
                    let working = self.working == Some(reply.station);
                    // Said once: the correction again, on its timeout or
                    // over a fix it never heard, is no news.
                    let news = !self.qso.corrected;
                    if working && missed_fix {
                        // It corrects you though you sent its call right: it
                        // never heard the call you put right, sent over its
                        // correction. Enter's QSO is as it was before you
                        // sent that call, so Enter sends it again rather than
                        // wait for a fix already made.
                        self.qso.call_sent = it_took;
                        self.qso.corrected = true;
                        self.qso.call_taken = false;
                    } else if working && (wrong || !reply.asked) {
                        self.qso.corrected = true;
                        self.qso.call_taken = false;
                        if news {
                            effects.push(ContestEffect::Announce(
                                "They corrected you: fix the call, then Enter".to_string(),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Esc: the sound stops at once, and a call or exchange of yours that
    /// had not gone out whole counts as not sent (`Main.pas:884-891`). The
    /// callers hear only what of the message keyed last went out whole,
    /// unless a QSO has been logged since it was keyed, or lost by a key
    /// since: what the message itself lost, and a caller it brought, go
    /// with it. Your message cut short, the callers listening copy the rest
    /// as garbage and answer it at once ([`Self::garbled`]).
    ///
    /// Esc stops your station alone, as MorseRunner's `AbortSend` does
    /// (`MyStn.pas:108-116`): the callers still sending, a single caller
    /// among them, and any QRM go on from where they were, as over a key
    /// ([`Self::cut`]), in a turn with nothing of yours in it, and each
    /// waits from the end of its send.
    ///
    /// With nothing of yours left to go out, your station is sending
    /// nothing, and Esc stops nothing: the turn plays on as it is, the
    /// sends in it never cut and every reply still to come on time, as
    /// `AbortSend` touches no other station's send. MorseRunner's has the
    /// callers listening answer garbage then too, of a message that never
    /// sounded; Dust's do not (§15.1 of the design).
    fn stop_sending(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let run_ms = self.run_ms(now);
        let sending = self
            .air
            .as_ref()
            .is_some_and(|air| self.yours_to_go(air, run_ms));
        if !sending {
            return Vec::new();
        }
        let Some(mut air) = self.air.take() else {
            return Vec::new();
        };
        let mut effects = vec![ContestEffect::StopAudio];
        let unheard = air.unheard.take();
        // Where the message keyed last starts: parts carried on from an
        // earlier one were heard at its key, and are not taken back.
        let keyed_from = unheard.as_ref().map_or(0, |unheard| unheard.from);
        let parts: Vec<MessagePart> = air.parts.iter().map(|(part, _)| part.clone()).collect();
        let sent_by = air.sent_by(run_ms);
        let mut carried = self.cut(air, run_ms, false, &mut effects);
        // What is carried is the tail of the parts; the rest went out whole.
        let sent = parts.len() - carried.parts.len();
        let unheard =
            unheard.filter(|unheard| sent < parts.len() && unheard.entries == self.entries.len());
        if let Some(unheard) = unheard {
            let from = unheard.from.min(sent);
            self.unhear(unheard, &parts[from..sent], run_ms);
            // A caller the message brought went with it: nothing of what it
            // was sending goes on.
            let stations = self.stations.len();
            carried.callers.retain(|over| over.reply.station < stations);
        }
        for (at, (part, _)) in carried.parts.iter().enumerate() {
            if sent + at < keyed_from {
                continue;
            }
            match part {
                MessagePart::HisCall(_) => self.qso.call_sent.clear(),
                MessagePart::Exchange => self.qso.exchange_sent = false,
                _ => {}
            }
        }
        self.resolve(&carried.pending, &mut effects);
        let garbled = if sent < parts.len() {
            self.garbled(&carried.callers)
        } else {
            Vec::new()
        };
        self.start_waits(run_ms, &sent_by);
        let going_on = Carried {
            callers: carried.callers,
            qrm: carried.qrm,
            ..Carried::default()
        };
        if garbled.is_empty() && going_on.callers.is_empty() && going_on.qrm.is_none() {
            effects.extend(self.rearm_patience(run_ms));
        } else {
            effects.extend(self.play(going_on, None, Vec::new(), garbled, run_ms, now));
        }
        effects
    }

    /// Whether some of your message in `air` is still to go out at
    /// `run_now`: a character of it sounding then, or yet to. None of a
    /// turn of callers alone is.
    fn yours_to_go(&self, air: &Air, run_now: u64) -> bool {
        let Some(yours) = air
            .turn
            .segments
            .iter()
            .find(|segment| segment.who == Sender::You)
        else {
            return false;
        };
        let spans = char_spans(&yours.text, &self.settings, &yours.voice);
        let at_sec = (run_now as f64 - air.heard_run() as f64) / 1_000.0 - yours.start_sec;
        sounding_at(&spans, at_sec).is_some()
    }

    /// Esc cut your message short: each caller on the frequency that was
    /// listening, not `sounding` still, nor waiting out your QSO with
    /// someone else, copies what it heard as garbage, as MorseRunner's
    /// callers copy an aborted send (`MyStn.pas:108-116` makes it
    /// `msgGarbage` and says the send is over), and answers it a moment
    /// after (`DxOper.pas:805-817`, `DxStn.pas:240-275`): a caller takes
    /// more patience, spends a try and calls again, as when you key over
    /// it, and the station you work sends again what it owes. Nobody asked
    /// for it, so it costs only time.
    fn garbled(&mut self, sounding: &[Overlapping]) -> Vec<Replying> {
        let listening: Vec<usize> = (0..self.stations.len())
            .filter(|index| !sounding.iter().any(|over| over.reply.station == *index))
            .filter(|index| {
                let caller = &self.stations[*index].caller;
                caller.state.active() && !caller.waits()
            })
            .collect();
        listening
            .into_iter()
            .filter(|station| self.stations[*station].caller.heard_garbage())
            .map(Replying::unasked)
            .collect()
    }

    /// The callers as `unheard` holds them, before they heard a message Esc
    /// stopped, then hearing only the parts of it that went out whole,
    /// `sent`. What reached you since of the stations on the frequency at
    /// the key, from a caller you keyed over that went on over your message,
    /// stays heard, and so does what it told Enter: that the station you
    /// work took the call, or corrected it. A dupe the message brought back
    /// goes back as it was, whole: what it had of you is its old QSO's.
    fn unhear(&mut self, unheard: Unheard, sent: &[MessagePart], run_ms: u64) {
        self.entries.truncate(unheard.lost_from);
        self.taught = self.taught.min(self.entries.len());
        self.stations.truncate(unheard.count);
        for (index, mut station) in unheard.stations {
            let there = station.caller.state.active() || unheard.thanked == Some(index);
            if there {
                station.heard.keep_heard(&self.stations[index].heard);
            }
            self.stations[index] = station;
        }
        self.working = unheard.working;
        self.thanked = unheard.thanked;
        if unheard.told_unheard {
            self.told_unheard = false;
        }
        let notes = unheard.qso.is_some();
        if let Some(qso) = unheard.qso {
            let (taken, corrected) = (self.qso.call_taken, self.qso.corrected);
            self.qso = QsoState {
                call_taken: qso.call_taken || taken,
                corrected: qso.corrected || corrected,
                ..qso
            };
            self.note_sent(sent, &unheard.deaf);
        }
        // Esc takes back only a message that logged nothing.
        let (_, took) = self.hear(sent, &unheard.fields, &unheard.call, &unheard.deaf, false);
        self.went_on(unheard.working, took, &unheard.call.typed, notes);
        self.thank(unheard.working, sent, &unheard.fields, notes);
        self.close_finished(run_ms);
    }

    fn turn_ended(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let Some(mut air) = self.air.take() else {
            return Vec::new();
        };
        let run_ms = self.run_ms(now);
        let mut effects = Vec::new();
        // All of it counts, and the checks still waiting on it show.
        self.count_heard(&mut air, None, run_ms, &mut effects);
        // What Show copy shows of it stays till the next turn.
        self.shown_last = self.shown_of(&air);
        // Each caller waits as the turn planned it, from the end of its
        // last send in it, or of your message, as its sound reached you.
        let heard_run = air.heard_run();
        for (station, after) in air.waits {
            self.stations[station].caller.deadline = Some(heard_run + after);
        }
        effects.extend(self.arm_patience(run_ms, &[]));
        effects
    }

    /// Everyone still on the frequency waits for you, each its own time,
    /// and the timer runs to the first of them to give up waiting
    /// ([`Self::start_waits`]).
    fn arm_patience(&mut self, run_ms: u64, sent: &[(usize, u64)]) -> Option<ContestEffect> {
        self.start_waits(run_ms, sent);
        self.rearm_patience(run_ms)
    }

    /// Everyone still on the frequency waits for you, each its own time, as
    /// MorseRunner's callers do (`DxStn.pas:204-208`): one that sent, as
    /// `sent` has it, from the end of its send; one that heard you and has
    /// no wait running, from now; any other keeps the wait it had, as
    /// another caller's send is nothing to it. A pile-up caller that heard
    /// you work someone else waits for that QSO to end, with no timeout,
    /// and so does the station you work once it stays silent for your
    /// exchange.
    fn start_waits(&mut self, run_ms: u64, sent: &[(usize, u64)]) {
        for (index, station) in self.stations.iter_mut().enumerate() {
            let caller = &mut station.caller;
            if !caller.times_out() {
                caller.deadline = None;
                continue;
            }
            let ended = sent
                .iter()
                .filter(|(who, _)| *who == index)
                .map(|(_, end)| *end)
                .max();
            match ended {
                Some(end) => caller.deadline = Some(end + caller.draw_timeout_ms()),
                None if caller.deadline.is_none() => {
                    caller.deadline = Some(run_ms + caller.draw_timeout_ms());
                }
                None => {}
            }
        }
    }

    /// The patience timer, to the soonest deadline still running.
    fn rearm_patience(&mut self, run_ms: u64) -> Option<ContestEffect> {
        let soonest = self
            .stations
            .iter()
            .filter(|station| station.caller.state.active())
            .filter_map(|station| station.caller.deadline)
            .min()?;
        let (id, effect) = self.start_timer(soonest.saturating_sub(run_ms));
        self.timers.patience = Some(id);
        Some(effect)
    }

    /// Callers whose wait is over try again, or give up. The station you
    /// worked leaving is said, and Enter starts afresh, as after a CQ.
    fn patience_ran_out(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let run_ms = self.run_ms(now);
        let mut replying = Vec::new();
        for (index, station) in self.stations.iter_mut().enumerate() {
            let caller = &mut station.caller;
            let due = caller.deadline.is_some_and(|deadline| deadline <= run_ms);
            if caller.state.active() && due && caller.time_out() {
                replying.push(Replying::unasked(index));
            }
        }
        let worked = self.working;
        self.close_finished(run_ms);
        let mut effects = Vec::new();
        let gone = |index: &usize| self.stations[*index].caller.state == CallerState::Gone;
        if let Some(index) = worked.filter(gone) {
            let who = self.station_gone(index);
            effects.push(ContestEffect::Announce(format!("{who} has gone")));
        }
        if replying.is_empty() {
            effects.extend(self.rearm_patience(run_ms));
        } else {
            effects.extend(self.play(Carried::default(), None, replying, Vec::new(), run_ms, now));
        }
        effects
    }

    /// After Resume: the callers a pause or a failed send cut short send
    /// again what they owe, each as [`Air::cut_short`] or
    /// [`Self::sound_failed`] left it. The others wait for you afresh, as
    /// after a turn: one heard whole is sent again only on its timeout, or
    /// at your asking, so a pause is no free `?`.
    fn callers_again(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let run_ms = self.run_ms(now);
        for station in &mut self.stations {
            station.caller.deadline = None;
        }
        let mut cut_short = std::mem::take(&mut self.cut_short);
        cut_short.sort_by_key(|reply| reply.station);
        cut_short.dedup_by_key(|reply| reply.station);
        let replying: Vec<Replying> = cut_short
            .into_iter()
            .filter(|reply| self.stations[reply.station].caller.state.active())
            .collect();
        if replying.is_empty() {
            return self.arm_patience(run_ms, &[]).into_iter().collect();
        }
        self.play(Carried::default(), None, replying, Vec::new(), run_ms, now)
    }

    /// The callers who join after a CQ, or a TU that works as one: one when
    /// nobody is on the frequency, in a run of single callers; in a pile-up,
    /// as many as bring the number calling up to a fresh draw from the Band
    /// card's stations range, as far as the filter has room, the rest
    /// waiting, and clear of the callers `sounding` on from before your
    /// key. A station worked before that calls again at `run_ms` is kept in
    /// `before` as it was, for Esc to put back.
    fn arrivals(
        &mut self,
        before: &mut Vec<(usize, Station)>,
        sounding: &[usize],
        run_ms: u64,
    ) -> Vec<usize> {
        let calling = self
            .stations
            .iter()
            .filter(|station| station.caller.state.active())
            .count();
        let wanted = match self.style {
            RunStyle::Single => usize::from(calling == 0),
            RunStyle::Pileup => {
                let (fewest, most) = self.stations_range();
                let drawn = self.draws.usize_in(fewest as usize, most as usize);
                drawn
                    .min(filter_capacity(&self.settings))
                    .saturating_sub(calling)
            }
        };
        let mut joined = Vec::new();
        for _ in 0..wanted {
            match self.join(before, sounding, run_ms) {
                Some(index) => joined.push(index),
                None => break,
            }
        }
        joined
    }

    /// The pitches of the callers on the frequency, calling or worked, and
    /// of those `sounding` still, which a newcomer keeps clear of too.
    fn taken(&self, sounding: &[usize]) -> Vec<f64> {
        (0..self.stations.len())
            .filter(|index| self.stations[*index].caller.state.active() || sounding.contains(index))
            .map(|index| self.stations[index].caller.voice.tone_hz)
            .collect()
    }

    /// Station `index`, worked before, calls again at `run_ms`, where the
    /// filter has room for it beside the callers on the frequency or
    /// `sounding`: a dupe, kept in `before` as it was. Its copy
    /// is kept already, in the QSO it was logged in, so whatever comes of
    /// this one owns no groups.
    fn rejoin(
        &mut self,
        index: usize,
        before: &mut Vec<(usize, Station)>,
        sounding: &[usize],
        run_ms: u64,
    ) -> Option<usize> {
        let taken = self.taken(sounding);
        let placed = place_contest_caller(&self.settings, self.style, &taken, &mut self.draws)?;
        before.push((index, self.stations[index].clone()));
        let station = &mut self.stations[index];
        station.caller.call_again(placed.tone_hz, run_ms);
        station.heard = Heard {
            engaged: true,
            recorded: true,
            ..Heard::default()
        };
        Some(index)
    }

    /// How many call at once in a pile-up: the Band card's stations range.
    fn stations_range(&self) -> (u32, u32) {
        let band = &self.settings.band;
        let most = band.stations_max.clamp(STATIONS_MIN, STATIONS_MAX);
        (band.stations_min.clamp(STATIONS_MIN, most), most)
    }

    /// One caller joins at `run_ms` where the filter has room for it beside
    /// the callers on the frequency or `sounding`, or none when it has none:
    /// in a contest that scores, once five QSOs are
    /// logged, now and then a station worked before, a dupe, kept in
    /// `before` as it was; otherwise a new one, its call drawn from the
    /// source, none already on the frequency or in the log as far as a few
    /// draws go. Simple QSO, which is no contest, has no dupes.
    fn join(
        &mut self,
        before: &mut Vec<(usize, Station)>,
        sounding: &[usize],
        run_ms: u64,
    ) -> Option<usize> {
        let logged = self.serial - 1;
        let dupes = self.rules.scoring.is_some() && logged >= DUPES_AFTER;
        if dupes && self.draws.f64() < self.settings.contest.caller_odds.dupe {
            // Stations done with you and logged with a QSO, but none that was
            // on the frequency at your key or your TU closed: a station you
            // have just thanked does not call straight back.
            let keyed: Vec<usize> = before.iter().map(|(index, _)| *index).collect();
            let worked: Vec<usize> = (0..self.stations.len())
                .filter(|index| !keyed.contains(index))
                .filter(|index| self.stations[*index].caller.state == CallerState::Done)
                .filter(|index| {
                    self.entries.iter().any(|entry| {
                        entry.station == Some(*index)
                            && entry.row.is_some()
                            && entry.record.k.is_empty()
                    })
                })
                .collect();
            if !worked.is_empty() {
                let index = worked[self.draws.usize_in(0, worked.len() - 1)];
                return self.rejoin(index, before, sounding, run_ms);
            }
        }
        let index = self.stations.len();
        let mut rng = self.rng.fork(index as u64);
        let taken = self.taken(sounding);
        let placed = place_contest_caller(&self.settings, self.style, &taken, &mut rng)?;
        let calls: Vec<String> = self
            .stations
            .iter()
            .filter(|station| station.caller.state.active())
            .map(|station| station.caller.call.text.clone())
            .chain(self.entries.iter().flat_map(|entry| {
                let station = entry
                    .station
                    .map(|index| self.stations[index].caller.call.text.clone());
                station
                    .into_iter()
                    .chain(entry.row.iter().map(|row| row.call.clone()))
            }))
            .collect();
        let avoid = |call: &str| calls.iter().any(|taken| taken == call);
        let call = self.source.next_call(
            &self.settings,
            self.rules
                .callers(self.side)
                .with_dx(self.settings.contest.hunter_dx_percent)
                .with_odds(&self.settings.contest.caller_odds),
            &avoid,
        );
        let mut caller = Caller::arrive(
            call,
            &self.settings,
            self.rules,
            self.settings.contest.limit_minutes(),
            self.style,
            placed,
            rng,
        );
        // A newcomer's speed, where the callers' speed follows your copy;
        // those already calling keep theirs.
        if let Some(speed) = self.source.next_speed(&self.settings) {
            caller.send_at(speed);
        }
        caller.join_midway(self.before.ms);
        self.stations.push(Station {
            caller,
            heard: Heard::default(),
        });
        Some(index)
    }

    /// A station you worked that is done or gone without its QSO in the log
    /// is a lost copy, but for one your TU closed until you work another
    /// (not one that only answered your partial, in a pile-up); the one you
    /// work, once it leaves, is no longer it, and its QSO is over.
    fn close_finished(&mut self, run_ms: u64) {
        if self
            .qso_station()
            .is_some_and(|station| Some(station) != self.thanked)
        {
            self.thanked = None;
        }
        for index in 0..self.stations.len() {
            let station = &self.stations[index];
            if station.caller.state.active() {
                continue;
            }
            let engaged = station.heard.engaged;
            if engaged && !station.heard.recorded && self.thanked != Some(index) {
                self.lose(index, run_ms);
            }
            if self.working == Some(index) {
                self.working = None;
                if engaged {
                    self.next_round(Some(index));
                }
            }
        }
    }

    /// The QSO with station `with`, or a QSO logged with nobody, is over: in
    /// a pile-up the callers still calling forget the repeats of their
    /// calls you asked for before it, as the call each sends after it is
    /// no repeat you asked for, and is the one you copy. A `?` to the whole
    /// pile-up is charged to the QSO it was asked in, not to every one
    /// after.
    fn next_round(&mut self, with: Option<usize>) {
        if self.style != RunStyle::Pileup {
            return;
        }
        for (index, station) in self.stations.iter_mut().enumerate() {
            let calling = station.caller.state == CallerState::NeedQso;
            if calling && Some(index) != with && station.heard.first_call.is_none() {
                station.heard.call_asks.clear();
            }
        }
    }

    /// Log the QSO in the fields at `run_ms`, checked against the station
    /// you work, or else the one your TU closed, if the call is its own or
    /// close to it; otherwise not in its log. Returns its entry.
    fn log(&mut self, fields: &Fields, call: &CallRead, run_ms: u64, now: MonoMs) -> usize {
        let reading = parse_exchange(self.rules, self.side, &fields.exch);
        let logged = QsoText {
            call: normalize_call(&fields.call),
            fields: reading
                .fields
                .iter()
                .map(|read| (read.field, read.token.clone()))
                .collect(),
        };
        let theirs = |index: &usize| {
            let call = &self.stations[*index].caller.call.text;
            matches!(
                match_call(&logged.call, call),
                CallMatch::Exact | CallMatch::Close
            )
        };
        let worked = self
            .qso_station()
            .filter(theirs)
            .or_else(|| self.thanked.filter(theirs));
        // Another QSO logged: the one your TU closed is lost.
        if let Some(thanked) = self.thanked.take().filter(|index| worked != Some(*index))
            && !self.stations[thanked].heard.recorded
        {
            self.lose(thanked, run_ms);
        }
        let done_run = fields
            .exch_complete
            .map_or(run_ms, |at| self.run_at(at, now));
        let exch = reading
            .fields
            .iter()
            .map(|read| {
                let keys = fields
                    .exch_word_keys(read.word)
                    .map(|key| self.run_at(key, now));
                let text = read.token.clone();
                (read.field, Typed { text, keys })
            })
            .collect();
        let read = LogRead {
            logged,
            reading,
            exch,
            call: call.clone(),
            done_run,
        };
        let entry = match worked {
            Some(index) => self.worked_entry(index, &read, run_ms),
            None => self.nil_entry(&read, run_ms),
        };
        let with = entry.station;
        self.entries.push(entry);
        // A QSO logged is final, and so is every one before it.
        self.teach();
        self.serial += 1;
        self.end_qso();
        self.working = None;
        self.next_round(with);
        self.entries.len() - 1
    }

    /// Teach the call source every group of the QSOs that are final: all
    /// but those the message on the air lost, which Esc can take back. Its
    /// calls and numbers teach it your copy speed too, as the copy-speed
    /// series will read them once the run is stored, so the callers who
    /// come next are drawn from what the run has shown so far.
    fn teach(&mut self) {
        let upto = match self.air.as_ref().and_then(|air| air.unheard.as_ref()) {
            Some(unheard) if unheard.entries == self.entries.len() => unheard.lost_from,
            _ => self.entries.len(),
        };
        let copied = self.rules.copied(self.side);
        let source = &mut self.source;
        for entry in self.entries.get(self.taught..upto).unwrap_or_default() {
            let copies = entry.record.group_copies(|at| copied.get(at).copied());
            for (kept, copy) in entry.groups.iter().zip(copies) {
                learn(source, &kept.group, &kept.timing, tells_speed(copy));
            }
        }
        self.taught = self.taught.max(upto);
    }

    /// The calls already logged clean, by the station's own call.
    fn logged_clean(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| entry.record.k != NIL)
            .filter(|entry| entry.row.as_ref().is_some_and(|row| row.check.is_clean()))
            .filter_map(|entry| entry.station)
            .map(|index| self.stations[index].caller.call.text.clone())
            .collect()
    }

    /// A QSO logged with station `index`: a group for the call, as first
    /// sent with your exchange, and one for each field: as keyed, once its
    /// exchange has begun to reach you, and a miss before that, as a guess
    /// is no copy. A station logged before, or charged with a NIL, has its
    /// copy kept already: one station, one copy. What no group holds, the
    /// record does, for the check, and what you logged where the groups
    /// keep it otherwise, for the results to show.
    fn worked_entry(&mut self, index: usize, read: &LogRead, run_ms: u64) -> Entry {
        let (logged, reading) = (&read.logged, &read.reading);
        let clean = self.logged_clean();
        let nr = self.serial_sent();
        let (rules, side) = (self.rules, self.side);
        let copied = rules.copied(side);
        self.settle_frozen(index);
        let station = &mut self.stations[index];
        let again = station.heard.recorded;
        station.heard.recorded = true;
        let sent = QsoText {
            call: station.caller.call.text.clone(),
            fields: station.caller.exchange(rules, side, run_ms).to_vec(),
        };
        let check = check_qso(rules, logged, Some(&sent), |call| {
            clean.iter().any(|c| c == call)
        });
        let heard = &station.heard;
        let (call_voice, exch_voice) = heard.voices(station.caller.voice);
        // Never sent with your exchange: the call as logged, timed as last
        // sent, or as typed for the log.
        let (first_call, call_ms) = heard.first_call.clone().unwrap_or_else(|| {
            let ms = heard
                .call_ms
                .unwrap_or_else(|| copy_ms(&heard.call_ends, read.call.edited_run));
            (read.call.typed.as_copy(&logged.call), ms)
        });
        let call = heard.call_group(&sent.call, &first_call, call_ms, &call_voice);
        let call_copy = call.group.received.clone();
        let mut groups = Vec::new();
        if !again {
            groups.push(call);
            groups.extend(heard.field_groups(rules, &sent.fields, read, &exch_voice));
        }
        // The field groups hold the exchange as logged, unless Show copy
        // kept them as they read when its text showed: then the record
        // holds what was logged, and what was sent beside it, for the check.
        let copies_fields = !again && heard.exch_begun && heard.exch_frozen.is_none();
        let by_field = |text: &QsoText| -> Vec<String> {
            copied
                .iter()
                .map(|field| text.value(*field).unwrap_or_default().to_string())
                .collect()
        };
        let (l, s) = if copies_fields {
            // A field group keeps what you typed as keyed, the token sent
            // where it reads the same, its digits cut where that one's
            // were: what you logged goes beside it, unless that is it.
            let typed = by_field(logged);
            let kept = groups[1..].iter().map(|kept| &kept.group.received);
            let l = if typed.iter().eq(kept) {
                Vec::new()
            } else {
                typed
            };
            (l, Vec::new())
        } else {
            (by_field(logged), by_field(&sent))
        };
        let lc = if !again && logged.call == call_copy {
            String::new()
        } else {
            logged.call.clone()
        };
        Entry {
            record: QsoRecord {
                c: station.caller.call.country.to_string(),
                lp: QsoRecord::place_of(&logged.call),
                l,
                lc,
                s,
                sc: if again { sent.call } else { String::new() },
                a: heard.asked(),
                ..QsoRecord::ended(LOGGED, run_ms, heard.first, groups.len(), nr)
            },
            row: Some(Row {
                call: logged.call.clone(),
                fields: values(reading),
                // A station logged again shows no speed: its copy, and the
                // speed that is credited at, are the earlier QSO's.
                wpm: (!again).then(|| row_wpm(call_voice, exch_voice)),
                asked: heard.asked(),
                check,
                pending: true,
            }),
            groups,
            station: Some(index),
        }
    }

    /// The station a NIL logged as `call` is against: the one that took
    /// that call from you for its own; else the heard station whose call it
    /// is, or is close to, whoever you work now, as a QSO logged for a
    /// station you left, a slip and all, is no copy of the next; else the
    /// one you work ([`Self::qso_station`]), whose own call [`Self::log`]
    /// found it is not; else, in a run of single callers, the single
    /// caller: the one on the frequency, or else the newest heard, never an
    /// older one. None when the first of these found has its copy kept
    /// already, or no station was heard; in a pile-up, a call like nobody's
    /// is charged to nobody, as the newest caller is no likelier its
    /// station than any other.
    fn nil_target(&self, call: &str) -> Option<usize> {
        let fresh = |index: &usize| !self.stations[*index].heard.recorded;
        let heard: Vec<usize> = (0..self.stations.len())
            .filter(|index| self.stations[*index].heard.first.is_some())
            .collect();
        let took = |index: &usize| {
            let heard = &self.stations[*index].heard;
            heard.call_sent == call
                || heard
                    .first_call
                    .as_ref()
                    .is_some_and(|(first, _)| first.text == call)
                || (heard.engaged && self.stations[*index].caller.call.text == call)
        };
        if let Some(owner) = (0..self.stations.len()).find(took) {
            return Some(owner).filter(fresh);
        }
        let likeness = |index: usize| match match_call(call, &self.stations[index].caller.call.text)
        {
            CallMatch::Exact => 2,
            CallMatch::Close => 1,
            CallMatch::Partial { .. } | CallMatch::No => 0,
        };
        let best = heard
            .iter()
            .map(|index| (likeness(*index), fresh(index), *index))
            .filter(|(likeness, ..)| *likeness > 0)
            .max();
        if let Some((_, fresh, index)) = best {
            return fresh.then_some(index);
        }
        if let Some(station) = self.qso_station() {
            return Some(station).filter(fresh);
        }
        match self.style {
            // A dupe calls again at its old place: the newest heard is the
            // one heard last, not the one that joined last.
            RunStyle::Single => {
                let on_frequency = (0..self.stations.len())
                    .find(|index| self.stations[*index].caller.state.active());
                let newest = heard
                    .iter()
                    .copied()
                    .max_by_key(|index| self.stations[*index].heard.first);
                on_frequency
                    .or(newest)
                    .filter(|index| heard.contains(index))
                    .filter(fresh)
            }
            RunStyle::Pileup => None,
        }
    }

    /// A QSO logged with nobody matching worked: not in their log. The
    /// station [`Self::nil_target`] finds owns its call group, as copied by
    /// the call logged, and a group for each field as a QSO logged with it
    /// has them: as keyed once its exchange has begun to reach you, and a
    /// miss before that. With none, `lc` holds the call.
    fn nil_entry(&mut self, read: &LogRead, run_ms: u64) -> Entry {
        let (logged, reading) = (&read.logged, &read.reading);
        let check = check_qso(self.rules, logged, None, |_| false);
        let against = self.nil_target(&logged.call);
        let nr = self.serial_sent();
        let (rules, side) = (self.rules, self.side);
        let (groups, first, wpm) = match against {
            Some(index) => {
                self.settle_frozen(index);
                let station = &mut self.stations[index];
                station.heard.recorded = true;
                let exchange = station.caller.exchange(rules, side, run_ms).to_vec();
                let heard = &station.heard;
                let took = copy_ms(&heard.call_ends, read.call.edited_run);
                let (call_voice, exch_voice) = heard.voices(station.caller.voice);
                let copy = read.call.typed.as_copy(&logged.call);
                let mut groups =
                    vec![heard.call_group(&station.caller.call.text, &copy, took, &call_voice)];
                groups.extend(heard.field_groups(rules, &exchange, read, &exch_voice));
                (groups, heard.first, Some(row_wpm(call_voice, exch_voice)))
            }
            None => (Vec::new(), None, None),
        };
        Entry {
            record: QsoRecord {
                lp: QsoRecord::place_of(&logged.call),
                l: rules
                    .copied(side)
                    .iter()
                    .map(|field| logged.value(*field).unwrap_or_default().to_string())
                    .collect(),
                // With no group to hold it, the record does, and so it does
                // where Show copy kept another copy in its call group.
                lc: if groups
                    .first()
                    .is_none_or(|call| call.group.received != logged.call)
                {
                    logged.call.clone()
                } else {
                    String::new()
                },
                // No QSO with the station it is against: nothing asked of
                // it was for this one.
                a: 0,
                ..QsoRecord::ended(NIL, run_ms, first, groups.len(), nr)
            },
            row: Some(Row {
                call: logged.call.clone(),
                fields: values(reading),
                wpm,
                asked: 0,
                check,
                pending: true,
            }),
            groups,
            station: against,
        }
    }

    /// Station `index`'s QSO ended unlogged: one call group, copied as the
    /// call first sent with your exchange, as a logged QSO keeps it, or
    /// else as the Call field last read while you worked it, unless another
    /// station took that call from you for its own ([`Self::settle_typed`]),
    /// timed as last sent; and a miss for each field, heard or not, as a
    /// QSO logged before its exchange came has. Walking away pays no better
    /// than finishing, and hides no copy.
    fn lose(&mut self, index: usize, run_ms: u64) {
        let nr = self.serial_sent();
        let (rules, side) = (self.rules, self.side);
        self.settle_frozen(index);
        self.settle_typed(index);
        let station = &mut self.stations[index];
        station.heard.recorded = true;
        let exchange = station.caller.exchange(rules, side, run_ms).to_vec();
        let heard = &station.heard;
        let (received, call_ms) = match &heard.first_call {
            Some((call, ms)) => (call, *ms),
            None => (&heard.typed, heard.call_ms.unwrap_or(0)),
        };
        let (call_voice, exch_voice) = heard.voices(station.caller.voice);
        let mut groups =
            vec![heard.call_group(&station.caller.call.text, received, call_ms, &call_voice)];
        groups.extend(misses(&exchange, &exch_voice));
        self.entries.push(Entry {
            record: QsoRecord {
                c: station.caller.call.country.to_string(),
                a: heard.asked(),
                ..QsoRecord::ended(LOST, run_ms, heard.first, groups.len(), nr)
            },
            groups,
            row: None,
            station: Some(index),
        });
    }

    /// Show the checks of the log rows `rows`.
    fn resolve(&mut self, rows: &[usize], effects: &mut Vec<ContestEffect>) {
        for index in rows {
            let Some(row) = self
                .entries
                .get_mut(*index)
                .and_then(|entry| entry.row.as_mut())
                .filter(|row| row.pending)
            else {
                continue;
            };
            row.pending = false;
            effects.push(ContestEffect::Announce(format!(
                "{} logged, {}",
                row.call,
                row.check.words()
            )));
        }
    }

    /// The sound failed after every retry: the run pauses, the retries
    /// counted as paused rather than as run time.
    fn sound_failed(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let Some(air) = self.air.take() else {
            return Vec::new();
        };
        let from = air.first_start.unwrap_or(air.keyed_at).min(now);
        if let Some(clock) = &mut self.clock {
            clock.pause(from);
        }
        // What Show copy was to show of it never showed, as nothing of it
        // was heard: no copy's cut-off, the station's next send shows it.
        let run_ms = self.run_ms(now);
        self.give_way(run_ms);
        // Nothing of it was heard: every caller in it sends again, as it
        // was keyed, so a repeat you asked for is charged once you hear it;
        // as no send you asked for if a key that logged counted it already.
        // A call on its timeout that never began waits afresh, as everyone
        // does after Resume.
        let again = air
            .replies
            .iter()
            .zip(&air.counted)
            .filter_map(|((reply, _), counted)| match counted {
                Counted::Nothing if reply.on_time_out => None,
                Counted::Nothing => Some(reply.clone()),
                Counted::CallBegun { .. } | Counted::Begun | Counted::Whole | Counted::Muted => {
                    Some(Replying::unasked(reply.station))
                }
            });
        self.cut_short.extend(again);
        // Nor did anything it planned go out; a send carried on from a turn
        // keyed over began there.
        for (reply, says) in air.replies.iter().skip(air.carried) {
            self.stations[reply.station].caller.unsent(*says);
        }
        let mut effects = Vec::new();
        // Nothing of a send that failed was heard; the QSOs it logged stand.
        self.resolve(&air.pending, &mut effects);
        self.hold(PauseWhy::Sound, run_ms);
        if self.time_up(now) {
            effects.extend(self.finish(now));
            return effects;
        }
        effects.insert(0, ContestEffect::ReleaseAudio);
        effects.push(ContestEffect::Announce(
            "Sound stopped — Resume to carry on".to_string(),
        ));
        effects
    }

    /// The run pauses for `why`, its clock held at run time `run_ms` and the
    /// turn that was on the air dealt with: nothing heard lies after it, a
    /// key after it says nothing of a sound heard before it ([`Sends`]),
    /// and no timer runs. Pause and a failed sound both come here.
    fn hold(&mut self, why: PauseWhy, run_ms: u64) {
        for station in &mut self.stations {
            let heard = &mut station.heard;
            heard.forget_after(run_ms);
            heard.call_sends.paused(run_ms);
            heard.exch_sends.paused(run_ms);
        }
        self.timers = Timers::default();
        self.phase = ContestPhase::Paused { why };
    }

    /// The first sendings of a call or an exchange that a pause cut part
    /// way, `air` counted up to it: begun to reach you, not heard whole,
    /// where heard whole, fresh and alone they would have been timed from
    /// ([`Sounded`]). No copy of them is, and their copies say the pause is
    /// why ([`Heard::call_cut`]). Show copy times nothing.
    fn note_cut(&mut self, air: &Air) {
        if self.settings.contest.contest_show_copy {
            return;
        }
        let turn = &air.turn;
        let callers = turn
            .segments
            .iter()
            .enumerate()
            .filter(|(_, segment)| segment.who.is_caller());
        for (((at, segment), (reply, says)), counted) in callers.zip(&air.replies).zip(&air.counted)
        {
            let begun = matches!(counted, Counted::Begun | Counted::CallBegun { .. });
            if !begun || segment.skip_sec != 0.0 || air.texts.get(at) != Some(&segment.text) {
                continue;
            }
            let spans = char_spans(&segment.text, &self.settings, &segment.voice);
            let alone = |within: std::ops::Range<usize>, token: &str| {
                sounded_alone(turn, at, &spans, within, token).is_some()
            };
            let (call, exchange) = call_and_exchange(*says, &segment.text);
            let station = &mut self.stations[reply.station];
            let heard = &mut station.heard;
            if let Some(call) = call
                && heard.call_sends.count == 1
                && heard.call_sounded.is_none()
                && alone(call, &station.caller.call.text)
            {
                heard.call_cut = Some(turn.id);
            }
            // A call put right begun, its exchange not yet, cut no exchange.
            if let Some(exchange) = exchange
                && *counted == Counted::Begun
                && heard.exch_sends.count == 1
                && heard.exch_sounded.is_empty()
                && station.caller.sent_exchange().is_some_and(|tokens| {
                    tokens
                        .iter()
                        .any(|(_, token)| alone(exchange.clone(), token))
                })
            {
                heard.exch_cut = Some(turn.id);
            }
        }
    }

    /// Pause for `why`, from `at`, as [`ContestEvent::Pause`] says: the turn
    /// on the air is cut short, and nothing heard in it is timed, its
    /// copies saying the pause is why; so do the copies of a call or an
    /// exchange whose first sending it cut part way ([`Self::note_cut`]).
    /// A copy keyed in full before the pause is no exception, where a
    /// session's group whose answer was complete when a pause cut its send
    /// stands timed: a run keeps no times from a turn a pause interrupted.
    /// A run whose limit passed before `at` finishes instead.
    fn pause(&mut self, why: PauseWhy, at: MonoMs, now: MonoMs) -> Vec<ContestEffect> {
        match self.phase {
            ContestPhase::Countdown { .. } => {
                self.timers = Timers::default();
                self.phase = ContestPhase::Paused { why };
                vec![
                    ContestEffect::ReleaseAudio,
                    ContestEffect::Announce("Paused".to_string()),
                ]
            }
            ContestPhase::Running => {
                if let Some(clock) = &mut self.clock {
                    clock.pause(at);
                }
                if self.time_up(now) {
                    return self.finish(now);
                }
                // Held now: the run time the pause began at.
                let run_ms = self.run_ms(now);
                // What Show copy showed of the turn last on the air gives
                // way to the pause, the air quiet or not.
                self.give_way(run_ms);
                let mut effects = vec![ContestEffect::StopAudio, ContestEffect::ReleaseAudio];
                // A pause with nothing on the air, in the moment after
                // Resume, keeps who the last one cut short.
                if let Some(mut air) = self.air.take() {
                    self.untrust(air.turn.id, Untimed::Paused);
                    self.cut_short.extend(air.cut_short(run_ms, why));
                    // What reached you by the pause counts first, as the cut
                    // counts it, counting nothing twice: what it cut part way
                    // is known then.
                    self.count_heard(&mut air, Some(run_ms), run_ms, &mut effects);
                    self.note_cut(&air);
                    let carried = self.cut(air, run_ms, false, &mut effects);
                    self.resolve(&carried.pending, &mut effects);
                }
                self.hold(why, run_ms);
                effects.push(ContestEffect::Announce("Paused".to_string()));
                effects
            }
            _ => Vec::new(),
        }
    }

    fn resume(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        if !matches!(self.phase, ContestPhase::Paused { .. }) {
            return Vec::new();
        }
        let Some(clock) = &mut self.clock else {
            // Paused in the countdown: it starts again.
            self.phase = ContestPhase::Countdown {
                left: self.settings.playback.countdown_sec.max(1),
            };
            return vec![
                self.countdown_step(),
                ContestEffect::Announce("Resumed".to_string()),
            ];
        };
        // The pause it ends, for a copy typed before it and sent after.
        let paused_before = clock.paused_before_ms();
        clock.resume(now);
        let length = clock.paused_before_ms() - paused_before;
        if length > 0 {
            self.pauses.push((now, length));
        }
        self.phase = ContestPhase::Running;
        let left = self.limit_ms.saturating_sub(self.run_ms(now));
        let (id, end) = self.start_timer(left);
        self.timers.run_end = Some(id);
        let (id, wake) = self.start_timer(RESUME_DELAY_MS);
        self.timers.resume = Some(id);
        vec![end, wake, ContestEffect::Announce("Resumed".to_string())]
    }

    fn abort(&mut self) -> Vec<ContestEffect> {
        self.air = None;
        self.timers = Timers::default();
        self.phase = ContestPhase::Aborted;
        vec![ContestEffect::StopAudio, ContestEffect::AbortToHome]
    }

    /// The run is over: at its limit, as soon as anything notices it has
    /// passed, or when you end it. A QSO whose TU went out is in the log
    /// already; every other open QSO is a lost copy, as a real log does not
    /// count a QSO nobody finished.
    fn finish(&mut self, now: MonoMs) -> Vec<ContestEffect> {
        let elapsed = self.run_ms(now);
        let time_up = self.clock.is_some() && elapsed >= self.limit_ms;
        // Time up, the run ended at its limit, whenever it was noticed.
        let run_ms = elapsed.min(self.limit_ms);
        let mut effects = vec![ContestEffect::StopAudio];
        if let Some(air) = self.air.take() {
            let carried = self.cut(air, run_ms, false, &mut effects);
            self.resolve(&carried.pending, &mut effects);
        }
        for index in 0..self.stations.len() {
            let heard = &self.stations[index].heard;
            if heard.engaged && !heard.recorded {
                self.lose(index, run_ms);
            }
        }
        // Run time and time paused add up to the time from the start to the
        // end: at the limit, a pause going on began after it.
        let paused_ms = match &self.clock {
            Some(clock) if time_up => clock.paused_before_ms(),
            Some(clock) => clock.paused_ms(now),
            None => 0,
        };
        self.ended = Some((run_ms, paused_ms));
        self.timers = Timers::default();
        self.phase = ContestPhase::Finished;
        if time_up {
            effects.push(ContestEffect::Announce("Time's up".to_string()));
        }
        // A run that copied nothing has nothing for any stat: a NIL logged
        // with no station heard is no station worked.
        let kept = self.entries.iter().any(|entry| !entry.groups.is_empty());
        effects.push(if kept {
            ContestEffect::PersistAndShowResults
        } else {
            ContestEffect::ShowNothingKept
        });
        effects
    }
}

/// One group of the run, with its timing: never quicker than a person
/// types, at the station's speeds to a tenth of a WPM.
fn group(
    sent: &str,
    received: &str,
    ms: u64,
    sends: u32,
    voice: &StationVoice,
    timed: Option<Timed>,
) -> Kept {
    let floor = MIN_RESPONSE_MS_PER_CHAR * sent.chars().count().max(1) as f64;
    let (heard_in, char_times) = timed.map(|timed| (timed.turn, timed.times)).unzip();
    Kept {
        group: GroupResult {
            sent: sent.to_string(),
            received: received.to_string(),
            correct: sent == received,
        },
        timing: SessionTiming {
            time_to_complete_ms: (ms as f64).max(floor),
            char_wpm: Some(tenth(voice.char_wpm)),
            effective_wpm: Some(tenth(voice.effective_wpm)),
            sends,
            char_times,
            untimed: None,
        },
        heard_in,
    }
}

/// Whether `voice` sends slower than `than`.
fn slower(voice: StationVoice, than: StationVoice) -> bool {
    (voice.char_wpm, voice.effective_wpm) < (than.char_wpm, than.effective_wpm)
}

/// A log row's speed, to 0.1 WPM: the slower of what its call and its
/// exchange are credited at.
fn row_wpm(call: StationVoice, exch: StationVoice) -> f64 {
    tenth(if slower(exch, call) { exch } else { call }.char_wpm)
}

/// A missed group for each field of `exchange`, sent at `voice`: what a
/// station's copy holds of an exchange logged before it was heard, as a
/// guess is no copy, or never logged at all, as walking away is none.
fn misses(exchange: &[(Field, String)], voice: &StationVoice) -> Vec<Kept> {
    exchange
        .iter()
        .map(|(_, token)| group(token, "", 0, 1, voice, None))
        .collect()
}

/// The bytes of a caller's send of `says`, `text`, that carry its call, and
/// those that carry its exchange, where it sends them.
fn call_and_exchange(
    says: Says,
    text: &str,
) -> (
    Option<std::ops::Range<usize>>,
    Option<std::ops::Range<usize>>,
) {
    let length = text.len();
    let exchange_from = match says {
        Says::Exchange => Some(0),
        Says::CorrectionAndExchange => exchange_at(text),
        _ => None,
    };
    let call_to = match says {
        Says::Call | Says::Correction => Some(length),
        Says::CorrectionAndExchange => Some(exchange_from.unwrap_or(length)),
        _ => None,
    };
    (
        call_to.map(|to| 0..to),
        exchange_from.map(|from| from..length),
    )
}

/// Where each character of `token` ends in segment `at` of `turn`, whose
/// characters sound at `spans`, in milliseconds after the segment starts,
/// when it is there once as a word within the bytes `within` of its text,
/// and nothing else in the turn, a caller, QRM or your own message, sounds
/// while it does: a token heard twice in one send, or under another, is no
/// measure of hearing it.
fn sounded_alone(
    turn: &Turn,
    at: usize,
    spans: &[CharSpan],
    within: std::ops::Range<usize>,
    token: &str,
) -> Option<Vec<u32>> {
    let segment = turn.segments.get(at)?;
    let part = segment.text.get(within.clone())?;
    let word = |(from, _): &(usize, &str)| {
        let before = part[..*from].chars().next_back();
        let after = part[from + token.len()..].chars().next();
        before.is_none_or(char::is_whitespace) && after.is_none_or(char::is_whitespace)
    };
    let mut found = part.match_indices(token).filter(word);
    let (from, _) = found.next().filter(|_| !token.is_empty())?;
    if found.next().is_some() {
        return None;
    }
    let bytes = within.start + from..within.start + from + token.len();
    let spans: Vec<&CharSpan> = spans
        .iter()
        .filter(|span| bytes.contains(&span.at))
        .collect();
    let (first, last) = (spans.first()?, spans.last()?);
    if spans.len() != token.chars().count() {
        return None;
    }
    let (begins, ends) = (
        segment.start_sec + first.start_sec,
        segment.start_sec + last.end_sec,
    );
    let alone = turn
        .segments
        .iter()
        .enumerate()
        .all(|(other, over)| other == at || over.end_sec <= begins || over.start_sec >= ends);
    alone.then(|| {
        spans
            .iter()
            .map(|span| u32::try_from(whole_ms(span.end_sec)).unwrap_or(u32::MAX))
            .collect()
    })
}

/// How long a copy finished at `done` took: from the end of the last send
/// of it, among `ends`, heard by then, or from the first if none was.
fn copy_ms(ends: &[u64], done: u64) -> u64 {
    ends.iter()
        .rev()
        .find(|end| **end <= done)
        .or(ends.first())
        .map_or(0, |end| done.saturating_sub(*end))
}

/// Station `index` as the sender of its segments.
fn sender(index: usize) -> Sender {
    Sender::Caller(u32::try_from(index).unwrap_or(u32::MAX))
}

/// When the checks of the rows waiting on a turn show, in seconds into
/// it: once the last TU among your message's `parts` has gone out, by when
/// each of `my_chars` stops sounding, and every sign-off among the callers'
/// `segments`, as `replies` has them, has ended. With no TU, at
/// `your_end`.
fn checks_at_sec(
    parts: &[(MessagePart, usize)],
    my_chars: &[(usize, f64)],
    your_end: f64,
    segments: &[Segment],
    replies: &[(Replying, Says)],
) -> f64 {
    let tu_end = parts
        .iter()
        .filter(|(part, _)| *part == MessagePart::Tu)
        .map(|(_, before)| *before)
        .max()
        .and_then(|tu_before| {
            my_chars
                .iter()
                .filter(|(at, _)| *at < tu_before)
                .map(|(_, end)| *end)
                .reduce(f64::max)
        })
        .unwrap_or(your_end);
    segments
        .iter()
        .filter(|segment| segment.who.is_caller())
        .zip(replies)
        .filter(|(_, (_, says))| *says == Says::Signoff)
        .map(|(segment, _)| segment.end_sec)
        .fold(tu_end, f64::max)
}

/// Each field `reading` reads, with its value: what the log shows.
fn values(reading: &Reading) -> Vec<(Field, String)> {
    reading
        .fields
        .iter()
        .map(|read| (read.field, read.value.clone()))
        .collect()
}

/// Teach `source` what was copied of a group, and, where it tells, how fast
/// you copy.
fn learn(source: &mut impl CallSource, group: &GroupResult, timing: &SessionTiming, speed: bool) {
    let copied = CopyTally::of(&group.sent, &group.received);
    let answered = Answered {
        sent: &group.sent,
        received: &group.received,
        copied: &copied,
        played: timing.char_wpm.zip(timing.effective_wpm),
    };
    source.learn(answered);
    if speed {
        source.learn_speed(answered);
    }
}

/// To a tenth.
fn tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests;
