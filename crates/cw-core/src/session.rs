//! One training session: its groups, what was answered, and the result it
//! scores to. [`crate::machine::SessionMachine`] is the only thing that moves
//! it on; everyone else reads it.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::alignment::{CopyTally, LetterAccuracy, SKIPPED, judged_copy};
use crate::level::LEVEL_MIN;
use crate::recognition::{CharTimes, Keys, answer_chars, lenient_char_times};
use crate::score::{
    GroupCopy, MIN_RESPONSE_MS_PER_CHAR, calculate_effective_alphabet_size, calculate_total_chars,
    copied_whole, copy_speed, session_points,
};
use crate::settings::{CharSetMode, LevelAxis, TrainingSettings, length_floor, mode_on_disk};
use crate::unknown::{KeepingUnknown, WithKeys};

pub use crate::mono::MonoMs;

/// The longest an answer is kept, against the group it answers: twice its
/// length, or this many characters for a short one. Room for every honest
/// mistake, and none for a paste of a novel to be stored, scored and aligned
/// on every visit to the stats screen.
const LONGEST_ANSWER: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(u64);

impl SessionId {
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// A send as it starts: the speeds it goes at, and when its characters go to
/// the audio output, by the player's own reckoning.
#[derive(Clone, Debug, PartialEq)]
pub struct SendStart {
    pub char_wpm: f64,
    pub effective_wpm: f64,
    /// When its first sample goes to the output.
    pub output_at: MonoMs,
    /// Where each of its characters' last element ends, in milliseconds
    /// after `output_at`.
    pub char_ends_ms: Vec<u32>,
    /// Where its first character starts, in milliseconds after `output_at`:
    /// later than its first sample when callers in a pile-up start before
    /// the station copied.
    pub first_char_ms: u32,
    /// The delay the device reports from its output to the ear.
    pub latency_ms: u32,
}

impl SendStart {
    /// When its sound reaches the ear, as far as the device says.
    pub fn heard_at(&self) -> MonoMs {
        self.output_at.plus(u64::from(self.latency_ms))
    }

    /// Whether a skip of its sound from `from_sec` to `until_sec` after its
    /// first sample lost any of its characters: at least half a dit of the
    /// stretch from its first character's start to its last one's end. A
    /// skip in the quiet before or after them, or a sliver of an onset,
    /// loses no element. A send that does not say where its characters
    /// end, or at what speed, loses them to any skip.
    pub fn loses_characters(&self, from_sec: f64, until_sec: f64) -> bool {
        let Some(last) = self.char_ends_ms.iter().max() else {
            return true;
        };
        let chars_from = f64::from(self.first_char_ms) / 1_000.0;
        let chars_until = f64::from(*last) / 1_000.0;
        let lost = until_sec.min(chars_until) - from_sec.max(chars_from);
        if self.char_wpm > 0.0 {
            lost >= crate::morse::dot_seconds(self.char_wpm) / 2.0
        } else {
            lost > 0.0
        }
    }
}

/// How a group's first send went to the output: what its characters are
/// timed from.
#[derive(Clone, Debug, PartialEq)]
struct Sounding {
    origin: MonoMs,
    char_ends_ms: Vec<u32>,
    latency_ms: u32,
    /// Why it cannot be timed from, if it cannot: it was held up, tried
    /// again, or paused with its answer open or part way through it. None
    /// while it played on time and once.
    untimed: Option<Untimed>,
    /// When a later send of the group began to go out: a key from then on
    /// came after hearing it twice.
    resent: Option<MonoMs>,
}

impl Sounding {
    /// It cannot be timed from, for `why`, unless it was found so already:
    /// the first reason found is the one kept.
    fn distrust(&mut self, why: Untimed) {
        self.untimed.get_or_insert(why);
    }
}

/// Why a group's characters went untimed, as it is kept with the group:
/// its first send could not be timed from. What the results say, rather
/// than guess, when a session timed little.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Untimed {
    /// The audio held it up on its way, so its characters went out later
    /// than planned.
    HeldUp,
    /// It went out again from the start, heard in part already: as when
    /// some of it went unheard, or the attempt failed.
    SentAgain,
    /// The session was paused with its answer open, or part way through
    /// its send: keys either side of a pause, or along a send it cut,
    /// cannot be timed against one send. Found as the pause begins, before
    /// any news of the send it cut. A run's copy says so when a pause cut
    /// short the turn it was heard in, cut part way the first sending it
    /// would have been timed from, or came before every key of it.
    Paused,
}

/// A group's [`Untimed`] as a save holds it, read so that a reason this
/// build does not know reads as none: never as a session lost.
fn lenient_untimed<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Untimed>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Read {
        Known(Untimed),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Read::deserialize(deserializer)? {
        Read::Known(why) => Some(why),
        Read::Other(_) => None,
    })
}

/// An answer complete, and what had been heard of its group by then.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Completed {
    /// The moment its length first matched, or the confirm.
    at: MonoMs,
    /// How many times the group had been heard by then.
    heard: u32,
    /// When the latest send heard to its end had ended by then, if one had:
    /// what the answer is timed from.
    after: Option<MonoMs>,
}

/// Why a run, or a session of groups, is paused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseWhy {
    /// You paused it: a run with its Pause or the system's Back, a session
    /// of groups, which has no Pause of its own, with Back.
    You,
    /// The page was hidden or the phone locked. It never resumes by itself.
    Hidden,
    /// The sound failed after every retry.
    Sound,
}

/// Where a session is. Every phase that is about a group names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionPhase {
    /// Counting down to the first group, or after Resume to the group the
    /// session goes on with, `remaining` seconds to go. Nothing is sent and
    /// nothing can be typed meanwhile.
    Countdown {
        remaining: u32,
    },
    Playing {
        index: usize,
    },
    /// Word-space pause between two sends of the same group.
    RepeatGap {
        index: usize,
    },
    InterGroupGap {
        next: usize,
    },
    /// Group `index` was answered with a mistake: what was sent is shown
    /// over what was typed, and the group sent once more, `sounding` once it
    /// goes out, before the session goes on. Nothing is typed or scored
    /// meanwhile.
    Review {
        index: usize,
        sounding: bool,
    },
    AwaitingAnswer {
        index: usize,
    },
    /// Put on hold while nobody can hear it — the page out of sight, or its
    /// sound stopped, `why` — until it is resumed, with group `index` the
    /// one it goes on with. Nothing is sent, nothing can be typed and no
    /// answer window runs meanwhile.
    Paused {
        index: usize,
        why: PauseWhy,
    },
    Finished,
    Aborted,
}

/// A group just answered, as its source learns from it: what was sent and
/// typed, what was copied of it, and the character and effective speed it
/// was played at, once measured.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Answered<'a> {
    pub sent: &'a str,
    pub received: &'a str,
    pub copied: &'a CopyTally,
    pub played: Option<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    sent: String,
    input: String,
    /// What was copied, once the group is answered. Answered is exactly
    /// when there is one.
    tally: Option<CopyTally>,
    start_at: MonoMs,
    /// When the latest send of the group heard to its end ended, since the
    /// group last began from the start; none before one has.
    end_at: Option<MonoMs>,
    /// The answer, once it is complete.
    answer: Option<Completed>,
    /// The character and effective speed it was sent at, once its first
    /// send starts.
    played_wpm: Option<(f64, f64)>,
    /// How its first send went to the output, once it starts.
    sounding: Option<Sounding>,
    /// When each position of the answer was first keyed, as the box keyed
    /// it, and which hold a correction. As long as the answer.
    keys: Keys<MonoMs>,
    /// The character and effective speed the source chose for it, when it
    /// chooses one: adaptive speed does.
    planned_wpm: Option<(f64, f64)>,
    /// How many times this group is sent before the answer window opens.
    repeats: u32,
    /// Sends finished since the group last began from the start.
    plays_done: u32,
    /// How many times the group has been heard, the send going out aside:
    /// every send finished, and every one a pause cut short once its first
    /// character had sounded. A send some of which went unheard is none.
    heard: u32,
    /// When the send going out has its first character heard: from then on
    /// it has given something away, and counts as heard. None for a send
    /// some of which went unheard.
    sending: Option<MonoMs>,
    /// Its answer was complete when the session was paused. It stands as
    /// it was timed, unless it is changed after the pause: keys either
    /// side of a pause cannot be timed against one send.
    paused_complete: bool,
    /// How many times it has been sent again for a send some of whose
    /// characters went unheard.
    sent_again: u32,
    /// It is being sent again for that, until a send of it is heard to its
    /// end, it is answered, or the session is paused.
    again: bool,
}

impl Group {
    fn blank() -> Self {
        Self {
            sent: String::new(),
            input: String::new(),
            tally: None,
            start_at: MonoMs::default(),
            end_at: None,
            answer: None,
            played_wpm: None,
            sounding: None,
            keys: Keys::default(),
            planned_wpm: None,
            repeats: 1,
            plays_done: 0,
            heard: 0,
            sending: None,
            paused_complete: false,
            sent_again: 0,
            again: false,
        }
    }

    pub fn sent(&self) -> &str {
        &self.sent
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn confirmed(&self) -> bool {
        self.tally.is_some()
    }

    /// The group as it was answered, once it is.
    pub fn answered(&self) -> Option<Answered<'_>> {
        Some(Answered {
            sent: &self.sent,
            received: &self.input,
            copied: self.tally.as_ref()?,
            played: self.played_wpm,
        })
    }

    /// The answer complete at `now`, with what had been heard by then: the
    /// send going out counts once its first character has sounded.
    fn completed(&self, now: MonoMs) -> Completed {
        let sounding = self.sending.is_some_and(|heard| heard <= now);
        Completed {
            at: now,
            heard: self.heard.saturating_add(u32::from(sounding)),
            after: self.end_at,
        }
    }

    /// How long the answer took, from the end of the latest send heard to
    /// its end before it — never quicker than a person types — how many
    /// times the group was heard by then, and what its characters'
    /// recognition or copy times are read from ([`CharTimes`]), where its first send can be
    /// timed, or why it cannot. `box_open` is whether the box took keys
    /// while the group was sent.
    fn timing(&self, box_open: bool) -> SessionTiming {
        let chars = self.sent.chars().count().max(1) as f64;
        let (measured, sends) = self.answer.map_or((0, 1), |answer| {
            // No send heard to its end before it, typed along the first:
            // as fast as it gets.
            let measured = answer.after.map_or(0, |end| answer.at.since(end));
            (measured, answer.heard)
        });
        SessionTiming {
            time_to_complete_ms: (measured as f64).max(MIN_RESPONSE_MS_PER_CHAR * chars),
            char_wpm: self.played_wpm.map(|(char_wpm, _)| char_wpm),
            effective_wpm: self.played_wpm.map(|(_, effective_wpm)| effective_wpm),
            // Every hearing before the answer costs, the send it was typed
            // along included; a group answered before its last send was
            // heard is scored for the sends it was.
            sends: sends.max(1),
            char_times: self
                .sounding
                .as_ref()
                .filter(|sounding| sounding.untimed.is_none())
                .map(|sounding| {
                    CharTimes::of(
                        sounding.origin.0,
                        &sounding.char_ends_ms,
                        &self.keys.map(|key| key.0),
                        sounding.resent.map(|resent| resent.0),
                        sounding.latency_ms,
                        box_open,
                    )
                })
                .filter(CharTimes::can_be_timed),
            untimed: self.sounding.as_ref().and_then(|sounding| sounding.untimed),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionView {
    pub current: usize,
    pub focused: usize,
    pub sent: Vec<String>,
    pub inputs: Vec<String>,
    pub confirmed: Vec<bool>,
    /// The current group is being sent, or is between two of its sends.
    pub playing: bool,
    /// The current group, answered with a mistake, is shown and sent once
    /// more before the session goes on.
    pub reviewing: bool,
    pub locked: bool,
    /// Seconds left before the next group is sent, while the session counts
    /// down to it.
    pub countdown: Option<u32>,
    /// Which group a count down leads to.
    pub countdown_to: CountdownTo,
    /// The session is on hold until it is resumed.
    pub paused: bool,
    /// It is on hold because its sound stopped, not because the page went
    /// out of sight.
    pub sound_stopped: bool,
    /// It is on hold because you asked it to, with the system's Back.
    pub held: bool,
    /// Planned sends for the group being played, and how many are done.
    pub repeat_total: u32,
    pub repeat_done: u32,
    /// The current group is being sent again, some of a send of it having
    /// gone unheard.
    pub again: bool,
    /// The speed the session chose for the current group, when it chooses
    /// one: adaptive speed does.
    pub speed: Option<ChosenSpeed>,
}

/// Which group a count down leads to, as the training screen says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountdownTo {
    /// The session's first group.
    First,
    /// A group not heard yet, after a pause between two groups.
    Next,
    /// A group heard in part before a pause, sent again.
    Again,
}

/// The speed the session chose for a group, as the training screen shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChosenSpeed {
    pub char_wpm: f64,
    pub effective_wpm: f64,
    /// Faster than the group before it (1), slower (-1), or about the same
    /// (0): a change under two percent is the same.
    pub change: i8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GroupSession {
    session_id: SessionId,
    phase: SessionPhase,
    groups: Vec<Group>,
    current_group: usize,
    focused_group: usize,
    /// The group a count down leads to: the first, or the one a paused
    /// session goes on with.
    countdown_to: usize,
    settings: TrainingSettings,
}

impl GroupSession {
    pub(crate) fn new(
        session_id: SessionId,
        num_groups: usize,
        settings: TrainingSettings,
    ) -> Self {
        Self {
            session_id,
            phase: SessionPhase::Playing { index: 0 },
            groups: vec![Group::blank(); num_groups.max(1)],
            current_group: 0,
            focused_group: 0,
            countdown_to: 0,
            settings,
        }
    }

    pub fn session_id(&self) -> SessionId {
        self.session_id
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase
    }

    pub fn current_group(&self) -> usize {
        self.current_group
    }

    /// The settings the session was started with. Every group is built from
    /// these, not from whatever the settings screen holds now.
    pub fn settings(&self) -> &TrainingSettings {
        &self.settings
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    pub fn group(&self, index: usize) -> Option<&Group> {
        self.groups.get(index)
    }

    pub fn any_confirmed(&self) -> bool {
        self.groups.iter().any(Group::confirmed)
    }

    /// Whether typing into `index` is refused: while its group is being sent,
    /// sent again included, if the settings lock the box for that; while the
    /// session counts down, before the first group or after Resume; and
    /// while it is paused.
    pub fn input_locked(&self, index: usize) -> bool {
        let sending = self.settings.playback.lock_input_during_group_playback && self.playing();
        (sending || self.countdown().is_some() || self.paused()) && index == self.current_group
    }

    /// Whether the session is on hold until it is resumed.
    pub fn paused(&self) -> bool {
        matches!(self.phase, SessionPhase::Paused { .. })
    }

    /// Seconds left before the next group is sent, while the session counts
    /// down: before the first group, or after Resume.
    pub fn countdown(&self) -> Option<u32> {
        match self.phase {
            SessionPhase::Countdown { remaining } => Some(remaining),
            _ => None,
        }
    }

    fn playing(&self) -> bool {
        matches!(
            self.phase,
            SessionPhase::Playing { .. } | SessionPhase::RepeatGap { .. }
        )
    }

    pub fn view(&self) -> SessionView {
        let current = self.groups.get(self.current_group);
        SessionView {
            current: self.current_group,
            focused: self.focused_group,
            sent: self.groups.iter().map(|g| g.sent.clone()).collect(),
            inputs: self.groups.iter().map(|g| g.input.clone()).collect(),
            confirmed: self.groups.iter().map(Group::confirmed).collect(),
            playing: self.playing(),
            reviewing: matches!(self.phase, SessionPhase::Review { .. }),
            locked: self.input_locked(self.current_group),
            countdown: self.countdown(),
            countdown_to: self.countdown_to(),
            paused: self.paused(),
            sound_stopped: matches!(
                self.phase,
                SessionPhase::Paused {
                    why: PauseWhy::Sound,
                    ..
                }
            ),
            held: matches!(
                self.phase,
                SessionPhase::Paused {
                    why: PauseWhy::You,
                    ..
                }
            ),
            repeat_total: current.map_or(1, |g| g.repeats.max(1)),
            repeat_done: current.map_or(0, |g| g.plays_done),
            again: current.is_some_and(|g| g.again),
            speed: self.chosen_speed(self.current_group),
        }
    }

    /// The speed chosen for group `index`, and how it moved from the one
    /// before it.
    fn chosen_speed(&self, index: usize) -> Option<ChosenSpeed> {
        let (char_wpm, effective_wpm) = self.planned_wpm(index)?;
        let copy = |(c, e): (f64, f64)| crate::score::copy_speed(c, e);
        let change = index
            .checked_sub(1)
            .and_then(|before| self.planned_wpm(before))
            .map_or(0, |before| {
                let ratio = copy((char_wpm, effective_wpm)) / copy(before);
                if ratio > 1.02 {
                    1
                } else if ratio < 0.98 {
                    -1
                } else {
                    0
                }
            });
        Some(ChosenSpeed {
            char_wpm,
            effective_wpm,
            change,
        })
    }

    pub(crate) fn set_phase(&mut self, phase: SessionPhase) {
        self.phase = phase;
    }

    /// Whether group `index` was answered with a mistake in it.
    pub(crate) fn answered_wrong(&self, index: usize) -> bool {
        self.groups.get(index).is_some_and(|group| {
            group.confirmed() && !group.input.eq_ignore_ascii_case(&group.sent)
        })
    }

    pub(crate) fn group_repeats(&self, index: usize) -> u32 {
        self.groups.get(index).map_or(1, |g| g.repeats.max(1))
    }

    /// Sends of `index` heard to their end since it last began from the
    /// start.
    pub(crate) fn plays_done(&self, index: usize) -> u32 {
        self.groups.get(index).map_or(0, |g| g.plays_done)
    }

    /// How many times `index` has been sent again for a send some of whose
    /// characters went unheard.
    pub(crate) fn sent_again(&self, index: usize) -> u32 {
        self.groups.get(index).map_or(0, |g| g.sent_again)
    }

    /// The character and effective speeds `index` was sent at, as its
    /// sends said; before any did, the settings' slowest.
    pub(crate) fn sent_wpm(&self, index: usize) -> (f64, f64) {
        self.groups
            .get(index)
            .and_then(|group| group.played_wpm)
            .unwrap_or_else(|| self.slowest_wpm())
    }

    /// The slowest the settings send at, the spacing no faster than the
    /// characters.
    fn slowest_wpm(&self) -> (f64, f64) {
        let playback = &self.settings.playback;
        (
            playback.char_wpm_min,
            playback.effective_wpm_min.min(playback.char_wpm_min),
        )
    }

    pub(crate) fn group_start(&self, index: usize) -> Option<MonoMs> {
        self.groups.get(index).map(|g| g.start_at)
    }

    /// Fill in what `index` sends, and how many times.
    pub(crate) fn set_group(&mut self, index: usize, text: String, repeats: u32) {
        if let Some(group) = self.groups.get_mut(index)
            && !group.confirmed()
        {
            group.sent = text;
            group.input.clear();
            group.repeats = repeats.max(1);
            group.sent_again = 0;
            group.again = false;
        }
    }

    /// The speed the source chose for group `index`, if it chose one.
    pub(crate) fn set_group_speed(&mut self, index: usize, speed: Option<(f64, f64)>) {
        if let Some(group) = self.groups.get_mut(index)
            && !group.confirmed()
        {
            group.planned_wpm = speed;
        }
    }

    /// The character and effective speed to send group `index` at, when the
    /// session chose them; otherwise the station sending it decides.
    pub fn planned_wpm(&self, index: usize) -> Option<(f64, f64)> {
        self.groups.get(index)?.planned_wpm
    }

    /// A count down now leads to group `index`.
    pub(crate) fn set_countdown_to(&mut self, index: usize) {
        self.countdown_to = index;
    }

    /// Which group the count down leads to: one heard in part before a pause
    /// is sent again.
    fn countdown_to(&self) -> CountdownTo {
        match self.groups.get(self.countdown_to) {
            Some(group) if group.sounding.is_some() => CountdownTo::Again,
            _ if self.countdown_to == 0 => CountdownTo::First,
            _ => CountdownTo::Next,
        }
    }

    /// Group `index` was paused for `ms` with its answer open, to be answered
    /// or sent again: the answer is timed from the end of its send as if the
    /// pause had not been, and keys typed either side of the pause cannot be
    /// timed against its characters. An answer already complete when it
    /// paused is timed as it stands. Noted as the pause begins, for none of
    /// it yet, and again as it ends, for all of it.
    pub(crate) fn note_paused(&mut self, index: usize, ms: u64) {
        let Some(group) = self.groups.get_mut(index) else {
            return;
        };
        if group.confirmed() {
            return;
        }
        // Complete already, it stands as timed, and one corrected after the
        // pause is timed from the end of the send less the pause, as one
        // not complete is.
        group.end_at = group.end_at.map(|end| end.plus(ms));
        if group.answer.is_some() {
            group.paused_complete = true;
        } else if let Some(sounding) = &mut group.sounding {
            sounding.distrust(Untimed::Paused);
        }
    }

    /// Group `index` goes out from the start at `now`: an answer from here
    /// on is timed from its sends from here on. What was heard of it before
    /// still counts.
    pub(crate) fn begin_group(&mut self, index: usize, now: MonoMs) {
        let Some(group) = self.groups.get_mut(index) else {
            return;
        };
        group.start_at = now;
        group.plays_done = 0;
        group.end_at = None;
        self.current_group = index;
        self.focused_group = index;
    }

    /// A send of `index` started, as `start` says: its speeds, when it is
    /// first heard, and for its first send, what its characters are timed
    /// from. The first send tried again cannot be timed: it was heard in
    /// part already. A later send marks where keys stop being timed.
    pub(crate) fn start_playback(&mut self, index: usize, start: &SendStart) {
        let Some(group) = self.groups.get_mut(index) else {
            return;
        };
        if start.char_wpm > 0.0 && start.effective_wpm > 0.0 {
            group.played_wpm = Some((start.char_wpm, start.effective_wpm));
        }
        // Heard once its first character has reached the ear: a send cut
        // before then gave nothing away.
        let first = start
            .char_ends_ms
            .first()
            .copied()
            .unwrap_or(start.first_char_ms);
        group.sending = Some(start.heard_at().plus(u64::from(first)));
        match (&mut group.sounding, group.plays_done) {
            (None, 0) => {
                group.sounding = Some(Sounding {
                    origin: start.output_at,
                    char_ends_ms: start.char_ends_ms.clone(),
                    latency_ms: start.latency_ms,
                    untimed: None,
                    resent: None,
                });
            }
            (Some(sounding), 0) => sounding.distrust(Untimed::SentAgain),
            (Some(sounding), _) => {
                // Sent again from where the station copied is heard again,
                // not from the callers starting ahead of it.
                let again = start.output_at.plus(u64::from(start.first_char_ms));
                sounding.resent.get_or_insert(again);
            }
            (None, _) => {}
        }
    }

    /// Count one finished send of `index`: heard, to its end, which ends
    /// any sending of it again for a send unheard.
    pub(crate) fn note_play_finished(&mut self, index: usize) {
        if let Some(group) = self.groups.get_mut(index) {
            group.plays_done = group.plays_done.saturating_add(1);
            group.heard = group.heard.saturating_add(1);
            group.sending = None;
            group.again = false;
        }
    }

    /// `index` is sent again, some of the characters of the send that just
    /// ended having gone unheard.
    pub(crate) fn note_sent_again(&mut self, index: usize) {
        if let Some(group) = self.groups.get_mut(index) {
            group.sent_again = group.sent_again.saturating_add(1);
            group.again = true;
        }
    }

    /// The send of `index` going out was cut short at `at` by a pause, and
    /// goes out again from the start: heard in part, it counts as heard
    /// once its first character had sounded. A group being sent again for
    /// some of it unheard is now sent again for the pause, as any is.
    pub(crate) fn cut_send(&mut self, index: usize, at: MonoMs) {
        let Some(group) = self.groups.get_mut(index) else {
            return;
        };
        group.again = false;
        if let Some(heard) = group.sending.take() {
            group.heard = group.heard.saturating_add(u32::from(heard <= at));
        }
    }

    /// Some of the characters of the send of `index` going out went unheard,
    /// the browser fallen behind its audio clock: it counts as no hearing,
    /// however it ends. Whether its first character was heard before the
    /// skip is not weighed, and a sound that failed is no choice of the
    /// learner's: it costs only the time of sending it again.
    pub(crate) fn drop_send(&mut self, index: usize) {
        if let Some(group) = self.groups.get_mut(index) {
            group.sending = None;
        }
    }

    /// A send of `index` was held up on its way, as it ended or was
    /// stopped: the first, which is said before it is counted finished,
    /// cannot be timed from. A later one marks nothing its keys are not
    /// already cut at.
    pub(crate) fn note_held_up(&mut self, index: usize) {
        if let Some(group) = self.groups.get_mut(index)
            && group.plays_done == 0
            && let Some(sounding) = &mut group.sounding
        {
            sounding.distrust(Untimed::HeldUp);
        }
    }

    /// A send of `index` heard to its end was seen to end at `now`: what an
    /// answer after it is timed from.
    pub(crate) fn end_playback(&mut self, index: usize, now: MonoMs) {
        if let Some(group) = self.groups.get_mut(index) {
            group.end_at = Some(now);
        }
    }

    /// Take what is typed into the current group, tidied ([`normalize_answer`]),
    /// with when each of its characters went in.
    pub(crate) fn set_input(&mut self, index: usize, typed: &str, keys: &Keys<MonoMs>) {
        if index != self.current_group {
            return;
        }
        if let Some(group) = self.groups.get_mut(index)
            && !group.confirmed()
        {
            let input = normalize_answer(&group.sent, typed);
            if group.paused_complete
                && input != group.input
                && let Some(sounding) = &mut group.sounding
            {
                sounding.distrust(Untimed::Paused);
            }
            group.input = input;
            let length = group.input.chars().count();
            group.keys = keys.fitted(length);
        }
    }

    /// Stamp the moment the answer reached the group's length, the first
    /// time it does, with what had been heard of the group by then;
    /// withdraw the stamp when it no longer does.
    pub(crate) fn mark_answer_complete(&mut self, index: usize, complete: bool, now: MonoMs) {
        if let Some(group) = self.groups.get_mut(index)
            && !group.confirmed()
        {
            group.answer = if complete {
                group.answer.or_else(|| Some(group.completed(now)))
            } else {
                None
            };
        }
    }

    /// Answer the current group with what is in its box. Returns the group
    /// as answered, the first time only.
    pub(crate) fn confirm(&mut self, index: usize, now: MonoMs) -> Option<Answered<'_>> {
        if index != self.current_group {
            return None;
        }
        let last = self.groups.len().saturating_sub(1);
        let group = self.groups.get_mut(index)?;
        if group.confirmed() {
            return None;
        }
        group.answer = group.answer.or_else(|| Some(group.completed(now)));
        group.again = false;
        self.focused_group = (index + 1).min(last);
        group.tally = Some(CopyTally::of(&group.sent, &group.input));
        group.answered()
    }

    /// The finished session, scored, as it is stored. `finished_at` is wall
    /// time, the moment it ended; `date` the local day it counts towards.
    pub fn result(&self, finished_at: u64, date: String) -> SessionResult {
        let scored: Vec<&Group> = self
            .groups
            .iter()
            .filter(|group| group.confirmed() && !group.sent.is_empty())
            .collect();
        let mut tally = CopyTally::default();
        for copied in scored.iter().filter_map(|group| group.tally.as_ref()) {
            tally.merge(copied);
        }
        let accuracy = tally.accuracy();
        let sent: Vec<&str> = scored.iter().map(|g| g.sent.as_str()).collect();
        let typing_locked = self.settings.playback.lock_input_during_group_playback;
        let timings: Vec<SessionTiming> = scored.iter().map(|g| g.timing(!typing_locked)).collect();
        let groups: Vec<GroupResult> = scored
            .iter()
            .map(|group| GroupResult {
                sent: group.sent.clone(),
                received: group.input.clone(),
                correct: copied_whole(&group.sent, &group.input),
            })
            .collect();
        let avg_response_ms = compute_average_response_ms(&groups, &timings);
        let total_chars = calculate_total_chars(&sent);
        let played: Vec<(f64, f64)> = scored.iter().filter_map(|g| g.played_wpm).collect();
        let (char_wpm, effective_wpm) = if played.is_empty() {
            self.slowest_wpm()
        } else {
            let n = played.len() as f64;
            (
                played.iter().map(|(c, _)| c).sum::<f64>() / n,
                played.iter().map(|(_, e)| e).sum::<f64>() / n,
            )
        };

        // A contest run is recorded by its own machine, with its log, never
        // as groups.
        let mode = self.settings.curriculum.char_set_mode;
        debug_assert_ne!(
            mode,
            CharSetMode::Contest,
            "a contest run recorded as a group session"
        );
        let mut result = SessionResult {
            date,
            timestamp: finished_at,
            groups,
            group_timings: timings,
            accuracy,
            tally,
            avg_response_ms,
            total_chars,
            score: 0.0,
            // One level per mode, and `level` is the one this mode was run at —
            // callsigns need no second field the way Mixed needs `digits_level`.
            level: self.settings.active_level(),
            digits_level: self.settings.level(LevelAxis::Digits),
            char_set_mode: recorded_mode(mode),
            char_wpm,
            effective_wpm,
            alphabet_fingerprint: self.settings.alphabet_fingerprint(),
            contest: None,
            unread: UnreadKeys::default(),
            length_floor: length_floor(&self.settings).map(|floor| floor as u32),
            typing_locked,
        };
        result.score = result.points();
        result
    }
}

/// The mode a group session run in `mode` is recorded as: its own, except
/// that a contest run, which only its own machine records, is filed as the
/// callsign practice it was, not as a run with no log to show.
fn recorded_mode(mode: CharSetMode) -> CharSetMode {
    match mode {
        CharSetMode::Contest => CharSetMode::Callsign,
        mode => mode,
    }
}

/// An answer as it is kept: upper case, with no whitespace — a group never
/// has any, so a stray space is neither an error nor a reason the length
/// does not match — and no longer than [`LONGEST_ANSWER`] allows. A
/// character skipped is kept as [`crate::SKIPPED`], which holds its place.
fn normalize_answer(sent: &str, typed: &str) -> String {
    let longest = (2 * sent.chars().count()).max(LONGEST_ANSWER);
    answer_chars(typed).take(longest).collect()
}

/// Whether `received` is as long as `sent`, not counting whitespace: when an
/// answer is complete enough to confirm by itself. A character skipped
/// counts, so a group with one skipped moves on as soon as the rest is in.
pub fn answer_length_matches(sent: &str, received: &str) -> bool {
    !sent.is_empty() && answer_chars(received).count() == sent.chars().count()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupResult {
    pub sent: String,
    pub received: String,
    pub correct: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTiming {
    /// From the end of the latest send heard to its end before the answer,
    /// to the answer, never quicker than [`MIN_RESPONSE_MS_PER_CHAR`] a
    /// character.
    pub time_to_complete_ms: f64,
    #[serde(default)]
    pub char_wpm: Option<f64>,
    /// The pace the spacing set. Older saves have none, and are taken to
    /// have been sent with the session's spacing.
    #[serde(default)]
    pub effective_wpm: Option<f64>,
    /// How many times the group was heard before it was answered: each send
    /// once its first character had sounded. Older saves sent each group
    /// once.
    #[serde(default = "one_send")]
    pub sends: u32,
    /// What its characters' recognition or copy times are read from
    /// ([`crate::recognise`]): when each ended and when each was keyed.
    /// None for older saves, and where its sending cannot be timed.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_char_times"
    )]
    pub char_times: Option<CharTimes>,
    /// Why its characters could not be timed, its first send not to be
    /// timed from ([`Untimed`]). None where it could be, and for older
    /// saves: written only where there is one, which healthy audio never
    /// gives.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_untimed"
    )]
    pub untimed: Option<Untimed>,
}

impl Default for SessionTiming {
    /// No answer time, no speed recorded, sent once, untimed: a timing that
    /// sets only what it is about.
    fn default() -> Self {
        Self {
            time_to_complete_ms: 0.0,
            char_wpm: None,
            effective_wpm: None,
            sends: 1,
            char_times: None,
            untimed: None,
        }
    }
}

impl SessionTiming {
    /// The answer's time a character of `sent`: what the score charges and
    /// older builds show as the average time.
    pub fn ms_per_char(&self, sent: &str) -> f64 {
        self.time_to_complete_ms / sent.chars().count().max(1) as f64
    }

    /// Whether the timing holds a value of its own under `key`, one of the
    /// keys it reads leniently: a value it could not read there, kept as it
    /// was ([`UnreadKeys::timings`]), gives way to it as the session is
    /// written.
    pub fn holds(&self, key: &str) -> bool {
        match key {
            "charTimes" => self.char_times.is_some(),
            "untimed" => self.untimed.is_some(),
            _ => false,
        }
    }
}

/// The average answer of a session with none to average: a second a
/// character.
const NO_ANSWERS_MS: f64 = 1_000.0;

/// What a stored session with no average written reads as.
fn no_answers_ms() -> f64 {
    NO_ANSWERS_MS
}

/// The average of a session's answer times a character, its `groups` timed
/// as `timings` say, as older builds show it
/// ([`crate::SessionResult::avg_response_ms`]).
pub fn compute_average_response_ms(groups: &[GroupResult], timings: &[SessionTiming]) -> f64 {
    let (sum, count) = groups
        .iter()
        .zip(timings)
        .map(|(group, timing)| timing.ms_per_char(&group.sent))
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold((0.0, 0u32), |(sum, count), v| (sum + v, count + 1));
    if count == 0 {
        NO_ANSWERS_MS
    } else {
        sum / f64::from(count)
    }
}

fn one_send() -> u32 {
    1
}

fn session_level_default() -> u32 {
    LEVEL_MIN
}

fn session_mode_legacy() -> CharSetMode {
    CharSetMode::Koch
}

/// Sessions saved before the speed was recorded were sent at the default
/// then, 18 WPM: fixed, so that a later default never changes your history.
fn session_wpm_default() -> f64 {
    18.0
}

/// What a run's alphabet fingerprint starts with: `contest:wpx`. A build
/// older than contest mode drops the log on its next save but keeps the
/// fingerprint, so the mark is what still makes the run a run after that.
pub(crate) const CONTEST_MARK: &str = "contest:";

/// A run's log, exactly as it was read.
///
/// Kept as plain JSON rather than parsed into a struct, because a struct
/// that reads any layout leniently cannot write a newer layout back
/// unchanged: a field it does not know would be lost, a renamed one
/// defaulted. Held as a value, a log written by a later version goes back to
/// disk as it came, whatever this version makes of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ContestLog(pub serde_json::Value);

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(try_from = "StoredSession")]
pub struct SessionResult {
    pub date: String,
    /// Wall time the session finished, in milliseconds: what history is
    /// ordered by.
    pub timestamp: u64,
    pub groups: Vec<GroupResult>,
    pub group_timings: Vec<SessionTiming>,
    pub accuracy: f64,
    /// What was copied, character by character.
    pub tally: CopyTally,
    pub avg_response_ms: f64,
    pub total_chars: u32,
    pub score: f64,
    pub level: u32,
    pub digits_level: u32,
    /// Contest is written "callsign", so a build that knows no contests
    /// still reads the session.
    pub char_set_mode: CharSetMode,
    pub char_wpm: f64,
    pub effective_wpm: f64,
    /// Full progress alphabet at the time of the session, in its unlock
    /// order. Empty on legacy saves. A contest run's starts with
    /// [`CONTEST_MARK`] and names the contest: it outlives a lost log.
    pub alphabet_fingerprint: String,
    /// A contest run's log, as it was written.
    pub contest: Option<ContestLog>,
    /// While adaptive group size drew the lengths, the shortest group it
    /// drew: a longer group's lost end was the length's to answer for, and
    /// no miss of the characters lost ([`Self::letter_accuracy`]). None
    /// where the length did not adapt, and on older saves.
    pub length_floor: Option<u32>,
    /// Typing was locked while each group was sent, as the session's own
    /// settings had it: no group longer than one character could be timed.
    /// What the results say of it, whatever the settings say by then.
    /// False on older saves, which did not say.
    pub typing_locked: bool,
    /// What the stored session held that this build does not read.
    pub unread: UnreadKeys,
}

/// The format a stored session is written in: the oldest format a build
/// must know to read it as it was meant, written in every session as
/// `"format"` ([`SessionResult`]'s JSON). A session that says none was
/// stored before builds said one, and is of the first format, 1.
///
/// A build reads every format up to its own, and none after: a session
/// stored in a later one reads as no session, left as it is stored for a
/// build that reads it, and is told from one that is damaged by what it
/// says. So it is raised only by a change a build of the format before
/// would misread or fail to read. A key only added where earlier builds
/// carry it along keeps the format ([`UnreadKeys`]); one among the tally's
/// letters, which are keyed by character, is no such key. And `timestamp` and
/// `date` keep their shape in every format: a later build's session is
/// known by when, and on what day, it finished, by a build that reads no
/// more of it.
pub const SESSION_FORMAT: u32 = 1;

/// What a stored session holds that this build does not read: keys a later
/// build wrote on the session, on each of its groups and their timings,
/// inside a timing's times (`"charTimes"`), and inside each letter's entry
/// of its tally (`"letterAccuracy"`). They are kept as they were read and
/// written back with the session, so a copy of an older build left open
/// never strips them from the history.
///
/// The tally's own maps, `"letterAccuracy"` and `"inserted"`, are keyed by
/// one character each, and nothing else goes there: a key a later build
/// puts there that is no one character, a prosign's `"<AR>"` or a key that
/// sums the letters up, makes the whole session one this build cannot
/// read, told of as damaged. So a change that puts one there raises
/// [`SESSION_FORMAT`]. What a later build adds of a letter goes inside the
/// letter's entry, and anything else of the tally beside the tally, as a
/// key of the session.
///
/// So a key a later build renames is read beside its old name, as an older
/// build carries the new one along: the new name is to be read as the old
/// one's successor, not as an alias of it, which serde refuses to read
/// twice.
///
/// Keys inside an object are written back only while the object is: those
/// inside a timing's times while the timing holds times this build reads,
/// and those of a letter's entry while the tally holds the letter.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UnreadKeys {
    /// The session's own.
    pub session: Map<String, Value>,
    /// Each group's, by its place; none at all where no group has any.
    pub groups: Vec<Map<String, Value>>,
    /// Each timing's, by its place; none at all where no timing has any.
    /// Among them, under its own key, a value a timing held that this build
    /// could not read under a key it reads leniently, which reads as none:
    /// written back only while the timing holds no value of its own there.
    pub timings: Vec<Map<String, Value>>,
    /// Inside each timing's times (`"charTimes"`), by the timing's place;
    /// none at all where no timing's times have any.
    pub char_times: Vec<Map<String, Value>>,
    /// Inside each letter's entry of the tally (`"letterAccuracy"`), by the
    /// letter: only the letters whose entries have any.
    pub letters: BTreeMap<char, Map<String, Value>>,
}

/// Keys of a session earlier builds wrote and no build reads any more: let
/// go of as a session is read, rather than carried along.
const RETIRED_SESSION_KEYS: &[&str] = &[
    "alphabetSize",
    "effectiveAlphabetSize",
    "finishedAt",
    "startedAt",
];

/// The same, of a group's timing.
const RETIRED_TIMING_KEYS: &[&str] = &["perCharMs", "recognitionMs", "typedAlong"];

/// A session as it is written: every key this build reads, and after them
/// whatever it held that this build does not ([`UnreadKeys`]), each part's
/// where it was read.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionOnDisk<'a> {
    /// The format it is written in ([`SESSION_FORMAT`]), first.
    format: u32,
    date: &'a str,
    timestamp: u64,
    groups: Vec<WithUnread<'a, GroupResult>>,
    group_timings: TimingsOnDisk<'a>,
    accuracy: f64,
    /// The tally ([`CopyTally`]), as it writes itself.
    letter_accuracy: Letters<'a>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    inserted: &'a BTreeMap<char, u32>,
    avg_response_ms: f64,
    total_chars: u32,
    score: f64,
    level: u32,
    digits_level: u32,
    #[serde(serialize_with = "mode_on_disk")]
    char_set_mode: &'a CharSetMode,
    char_wpm: f64,
    effective_wpm: f64,
    alphabet_fingerprint: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    contest: Option<&'a ContestLog>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length_floor: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    typing_locked: bool,
    #[serde(flatten)]
    unread: &'a Map<String, Value>,
}

/// A part of a session as it is written, and what it held that this build
/// does not read.
#[derive(Serialize)]
#[serde(bound = "T: Serialize + Part")]
struct WithUnread<'a, T> {
    #[serde(flatten)]
    known: &'a T,
    #[serde(flatten)]
    unread: Unread<'a, T>,
}

/// What `part` held that this build does not read, as it is written beside
/// it: all of it, but for a key the part holds a value of its own under
/// ([`Part::holds`]).
struct Unread<'a, T> {
    part: &'a T,
    keys: &'a Map<String, Value>,
}

impl<T: Part> Serialize for Unread<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.keys.iter().filter(|(key, _)| !self.part.holds(key)))
    }
}

/// A group or a group's timing, as what it held that this build does not
/// read is written beside it.
trait Part {
    /// Whether the part holds a value of its own under `key`. A value this
    /// build could not read under a key it reads leniently is kept with
    /// what it does not read ([`ReadTiming`]) while the part holds none
    /// there, and gives way to the part's own once it does, as times a
    /// restore fills in: the value this build reads is what is written, and
    /// read back. Written both, the key would be read twice, and the session
    /// not at all.
    fn holds(&self, key: &str) -> bool;
}

impl Part for GroupResult {
    /// A group reads no key leniently.
    fn holds(&self, _: &str) -> bool {
        false
    }
}

impl Part for SessionTiming {
    fn holds(&self, key: &str) -> bool {
        SessionTiming::holds(self, key)
    }
}

/// Each of `parts`, with what it held that this build does not read: by
/// its place in `unread`, or `none`.
fn with_unread<'a, T>(
    parts: &'a [T],
    unread: &'a [Map<String, Value>],
    none: &'a Map<String, Value>,
) -> Vec<WithUnread<'a, T>> {
    parts
        .iter()
        .enumerate()
        .map(|(at, known)| WithUnread {
            known,
            unread: Unread {
                part: known,
                keys: unread.get(at).unwrap_or(none),
            },
        })
        .collect()
}

/// A session's timings as they are written: each as [`SessionTiming`]
/// writes itself, or, where it or its times held what this build does not
/// read, with that too ([`TimingOnDisk`]), each by its place in `unread`.
struct TimingsOnDisk<'a> {
    timings: &'a [SessionTiming],
    unread: &'a UnreadKeys,
}

impl Serialize for TimingsOnDisk<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq as _;
        let none = Map::new();
        let mut list = serializer.serialize_seq(Some(self.timings.len()))?;
        for (at, timing) in self.timings.iter().enumerate() {
            let keys = self.unread.timings.get(at).unwrap_or(&none);
            let inside = self.unread.char_times.get(at).unwrap_or(&none);
            if keys.is_empty() && inside.is_empty() {
                list.serialize_element(timing)?;
            } else {
                list.serialize_element(&TimingOnDisk::of(timing, keys, inside))?;
            }
        }
        list.end()
    }
}

/// A group's timing as it is written with what it held that this build
/// does not read: every key [`SessionTiming`] writes, as it writes them,
/// its times with what they held ([`UnreadKeys::char_times`]), and after
/// them what the timing held ([`UnreadKeys::timings`]).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TimingOnDisk<'a> {
    time_to_complete_ms: f64,
    char_wpm: Option<f64>,
    effective_wpm: Option<f64>,
    sends: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    char_times: Option<WithKeys<'a, CharTimes>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    untimed: Option<Untimed>,
    #[serde(flatten)]
    unread: Unread<'a, SessionTiming>,
}

impl<'a> TimingOnDisk<'a> {
    /// `timing`, with `keys` beside it and `inside` its times.
    fn of(
        timing: &'a SessionTiming,
        keys: &'a Map<String, Value>,
        inside: &'a Map<String, Value>,
    ) -> Self {
        // Every field, so that one added is written here too.
        let SessionTiming {
            time_to_complete_ms,
            char_wpm,
            effective_wpm,
            sends,
            char_times,
            untimed,
        } = timing;
        Self {
            time_to_complete_ms: *time_to_complete_ms,
            char_wpm: *char_wpm,
            effective_wpm: *effective_wpm,
            sends: *sends,
            char_times: char_times.as_ref().map(|known| WithKeys {
                known,
                unknown: inside,
            }),
            untimed: *untimed,
            unread: Unread { part: timing, keys },
        }
    }
}

/// The letters' tally as it is written ([`CopyTally::sent`]): each letter's
/// entry with what it held that this build does not read
/// ([`UnreadKeys::letters`]).
struct Letters<'a> {
    sent: &'a BTreeMap<char, LetterAccuracy>,
    unread: &'a BTreeMap<char, Map<String, Value>>,
}

impl Serialize for Letters<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.unread.is_empty() {
            return self.sent.serialize(serializer);
        }
        let none = Map::new();
        serializer.collect_map(self.sent.iter().map(|(letter, known)| {
            let unknown = self.unread.get(letter).unwrap_or(&none);
            (letter, WithKeys { known, unknown })
        }))
    }
}

impl Serialize for SessionResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let none = Map::new();
        // Every field, so that one added is written here too.
        let CopyTally { sent, inserted } = &self.tally;
        SessionOnDisk {
            format: SESSION_FORMAT,
            date: &self.date,
            timestamp: self.timestamp,
            groups: with_unread(&self.groups, &self.unread.groups, &none),
            group_timings: TimingsOnDisk {
                timings: &self.group_timings,
                unread: &self.unread,
            },
            accuracy: self.accuracy,
            letter_accuracy: Letters {
                sent,
                unread: &self.unread.letters,
            },
            inserted,
            avg_response_ms: self.avg_response_ms,
            total_chars: self.total_chars,
            score: self.score,
            level: self.level,
            digits_level: self.digits_level,
            char_set_mode: &self.char_set_mode,
            char_wpm: self.char_wpm,
            effective_wpm: self.effective_wpm,
            alphabet_fingerprint: &self.alphabet_fingerprint,
            contest: self.contest.as_ref(),
            length_floor: self.length_floor,
            typing_locked: self.typing_locked,
            unread: &self.unread.session,
        }
        .serialize(serializer)
    }
}

/// A session as it is read: the keys this version knows, with what older
/// saves lack filled in, and whatever else it holds, carried along
/// ([`UnreadKeys`]). The contest log is kept whole, by name.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSession {
    /// The format it says it is stored in ([`SESSION_FORMAT`]): none on
    /// what was stored before sessions said one. A key read, never carried
    /// along unread, as it is written again whatever a session held.
    #[serde(default)]
    format: Option<u32>,
    date: String,
    timestamp: u64,
    groups: Vec<ReadWithUnread<GroupResult>>,
    group_timings: Vec<ReadTiming>,
    accuracy: f64,
    /// The tally ([`CopyTally`]), as it reads itself, but for what each
    /// letter's entry holds that this build does not read, which is kept.
    #[serde(default)]
    letter_accuracy: LettersRead,
    #[serde(default)]
    inserted: BTreeMap<char, u32>,
    /// Nothing here reads it: a save with none is no session lost.
    #[serde(default = "no_answers_ms")]
    avg_response_ms: f64,
    total_chars: u32,
    /// Worked out again as a session is read ([`SessionResult::points`]),
    /// so a save with none to read is no session lost ([`lenient_score`]).
    #[serde(default, deserialize_with = "lenient_score")]
    score: f64,
    /// Saves from the first versions called it the Koch level.
    #[serde(alias = "kochLevel", default = "session_level_default")]
    level: u32,
    #[serde(default = "session_level_default")]
    digits_level: u32,
    #[serde(default = "session_mode_legacy")]
    char_set_mode: CharSetMode,
    #[serde(default = "session_wpm_default")]
    char_wpm: f64,
    #[serde(default = "session_wpm_default")]
    effective_wpm: f64,
    #[serde(default)]
    alphabet_fingerprint: String,
    #[serde(default)]
    contest: Option<ContestLog>,
    #[serde(default)]
    length_floor: Option<u32>,
    #[serde(default)]
    typing_locked: bool,
    #[serde(flatten)]
    unread: Map<String, Value>,
}

/// A session's score as a save holds it, read so that one that is no
/// number reads as none: as JSON writes a score that came to no number,
/// `null`, which older builds wrote for a save past all reason.
fn lenient_score<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or_default())
}

/// The letters' tally as it is read ([`CopyTally::sent`]): each letter's
/// entry, as the tally reads it, a letter given twice read as given last,
/// and what each held that this build does not read
/// ([`UnreadKeys::letters`]).
#[derive(Default)]
struct LettersRead {
    known: BTreeMap<char, LetterAccuracy>,
    unread: BTreeMap<char, Map<String, Value>>,
}

impl<'de> Deserialize<'de> for LettersRead {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// What reads the entries, one at a time.
        struct Entries;

        impl<'de> serde::de::Visitor<'de> for Entries {
            type Value = LettersRead;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a map")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut entries: A,
            ) -> Result<LettersRead, A::Error> {
                let mut letters = LettersRead::default();
                while let Some((letter, entry)) =
                    entries.next_entry::<char, KeepingUnknown<LetterAccuracy>>()?
                {
                    letters.known.insert(letter, entry.known);
                    if entry.unknown.is_empty() {
                        letters.unread.remove(&letter);
                    } else {
                        letters.unread.insert(letter, entry.unknown);
                    }
                }
                Ok(letters)
            }
        }

        deserializer.deserialize_map(Entries)
    }
}

/// A part of a session as it is read, and what it holds that this build
/// does not read.
#[derive(Deserialize)]
struct ReadWithUnread<T> {
    #[serde(flatten)]
    known: T,
    #[serde(flatten)]
    unread: Map<String, Value>,
}

/// A group's timing as it is read: what this build reads of it, and what
/// it holds that this build does not ([`ReadWithUnread`]). A value this
/// build cannot read under a key it reads leniently, a later build's reason
/// for a group going untimed, say, reads as none, as it does wherever a
/// timing is read ([`lenient_untimed`], [`lenient_char_times`]), and is kept
/// with what is not read, so that it is written back as it was, unless the
/// timing holds a value of its own there by then ([`Part::holds`]).
#[derive(Deserialize)]
struct ReadTiming {
    /// Read ahead of the rest, which then finds none of them.
    #[serde(flatten)]
    lenient: LenientKeys,
    #[serde(flatten)]
    known: SessionTiming,
    #[serde(flatten)]
    unread: Map<String, Value>,
}

/// The keys of a timing read leniently, each as it was read: its times
/// with what they hold that this build does not read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LenientKeys {
    #[serde(default)]
    char_times: Option<Lenient<KeepingUnknown<CharTimes>>>,
    #[serde(default)]
    untimed: Option<Lenient<Untimed>>,
}

/// A value read as a `T` where it reads as one, and as it was where not.
#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient<T> {
    Known(T),
    Other(Value),
}

impl ReadTiming {
    /// The timing as it is read, with what it holds that this build does
    /// not read; and beside it what its times hold that this build does not.
    fn split(self) -> (ReadWithUnread<SessionTiming>, Map<String, Value>) {
        let ReadTiming {
            lenient,
            mut known,
            mut unread,
        } = self;
        let mut inside = Map::new();
        match lenient.char_times {
            Some(Lenient::Known(times)) => {
                known.char_times = Some(times.known);
                inside = times.unknown;
            }
            Some(Lenient::Other(raw)) => {
                unread.insert("charTimes".to_string(), raw);
            }
            None => {}
        }
        match lenient.untimed {
            Some(Lenient::Known(why)) => known.untimed = Some(why),
            Some(Lenient::Other(raw)) => {
                unread.insert("untimed".to_string(), raw);
            }
            None => {}
        }
        (ReadWithUnread { known, unread }, inside)
    }
}

/// The parts read, and what each held that this build does not read but
/// `retired`: by place, or nothing at all where none held any.
fn split_unread<T>(
    read: Vec<ReadWithUnread<T>>,
    retired: &[&str],
) -> (Vec<T>, Vec<Map<String, Value>>) {
    let (parts, unread): (Vec<T>, Vec<Map<String, Value>>) = read
        .into_iter()
        .map(|part| {
            let mut unread = part.unread;
            unread.retain(|key, _| !retired.contains(&key.as_str()));
            (part.known, unread)
        })
        .unzip();
    (parts, by_place(unread))
}

/// What each part held that this build does not read, by its place: or
/// nothing at all, where none held any.
fn by_place(unread: Vec<Map<String, Value>>) -> Vec<Map<String, Value>> {
    if unread.iter().all(Map::is_empty) {
        Vec::new()
    } else {
        unread
    }
}

/// Why a stored session reads as none: it says a format later than this
/// build's ([`SESSION_FORMAT`]).
#[derive(Debug)]
struct LaterFormat(u32);

impl std::fmt::Display for LaterFormat {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            formatter,
            "a session stored in format {}, which this build, of format {SESSION_FORMAT}, does not read",
            self.0
        )
    }
}

impl TryFrom<StoredSession> for SessionResult {
    type Error = LaterFormat;

    /// No session at all of one stored in a later format than this
    /// build's ([`SESSION_FORMAT`]). A contest run is known by its log, or by its
    /// mark once a build that knew no contests has saved it without the
    /// log. A group answered with a skip that holds no character's place,
    /// kept by a build that took it for an error, is copied whole, as it is
    /// scored ([`copied_whole`]).
    fn try_from(stored: StoredSession) -> Result<Self, LaterFormat> {
        if let Some(format) = stored.format
            && format > SESSION_FORMAT
        {
            return Err(LaterFormat(format));
        }
        let run = stored.contest.is_some() || stored.alphabet_fingerprint.starts_with(CONTEST_MARK);
        let mut unread = stored.unread;
        unread.retain(|key, _| !RETIRED_SESSION_KEYS.contains(&key.as_str()));
        let (mut groups, unread_groups) = split_unread(stored.groups, &[]);
        for group in groups
            .iter_mut()
            .filter(|group| !group.correct && group.received.contains(SKIPPED))
        {
            group.correct = copied_whole(&group.sent, &group.received);
        }
        let (timings, inside_times): (Vec<_>, Vec<_>) = stored
            .group_timings
            .into_iter()
            .map(ReadTiming::split)
            .unzip();
        let (group_timings, unread_timings) = split_unread(timings, RETIRED_TIMING_KEYS);
        Ok(Self {
            date: stored.date,
            timestamp: stored.timestamp,
            groups,
            group_timings,
            accuracy: stored.accuracy,
            // Every field, so that one added is read here too.
            tally: CopyTally {
                sent: stored.letter_accuracy.known,
                inserted: stored.inserted,
            },
            avg_response_ms: stored.avg_response_ms,
            total_chars: stored.total_chars,
            score: stored.score,
            level: stored.level,
            digits_level: stored.digits_level,
            char_set_mode: if run {
                CharSetMode::Contest
            } else {
                stored.char_set_mode
            },
            char_wpm: stored.char_wpm,
            effective_wpm: stored.effective_wpm,
            alphabet_fingerprint: stored.alphabet_fingerprint,
            contest: stored.contest,
            unread: UnreadKeys {
                session: unread,
                groups: unread_groups,
                timings: unread_timings,
                char_times: by_place(inside_times),
                letters: stored.letter_accuracy.unread,
            },
            length_floor: stored.length_floor,
            typing_locked: stored.typing_locked,
        })
    }
}

impl SessionResult {
    /// What the session earns ([`crate::score`]): every group's points,
    /// added up. Worked out from what is stored, so a session saved before
    /// speed counted can be scored the same way as one finished today.
    ///
    /// Each group is scored at its own copy speed, worked out apart from
    /// `Self::group_speed`, which the speed belief and auto level read,
    /// because the two differ for older saves and one rule for both would
    /// change them: what they score, or how they move the speed belief and
    /// auto level. A group timed without its own effective speed is spaced
    /// here as the session was, its effective speed scaled with its
    /// character speed (25 WPM characters in a 20/20 session score at 25
    /// WPM, where `group_speed` reads 22.4), which can move the last bit
    /// even where the scaling is by one; and a group with no timing at all
    /// is left out of the points, where `group_speed` reads it at the
    /// session's speed. Wherever a group's effective speed was kept, the
    /// two agree.
    pub fn points(&self) -> f64 {
        let sent: Vec<&str> = self.groups.iter().map(|g| g.sent.as_str()).collect();
        let copies: Vec<GroupCopy> = self
            .groups
            .iter()
            .zip(&self.group_timings)
            .map(|(group, timing)| {
                let char_wpm = timing.char_wpm.unwrap_or(self.char_wpm);
                // Older saves have the session's spacing only: the group's
                // own character speed, spaced as the session was.
                let effective_wpm = timing.effective_wpm.unwrap_or_else(|| {
                    if self.char_wpm > 0.0 {
                        self.effective_wpm * char_wpm / self.char_wpm
                    } else {
                        self.effective_wpm
                    }
                });
                GroupCopy::of(
                    &group.sent,
                    &group.received,
                    copy_speed(char_wpm, effective_wpm),
                    timing.ms_per_char(&group.sent),
                    timing.sends,
                )
            })
            .collect();
        session_points(&copies, calculate_effective_alphabet_size(&sent))
    }

    /// The copy speed group `index` was sent at, in WPM: its own where it
    /// was measured, the session's otherwise. What the speed belief and
    /// auto level read a group's speed by; [`Self::points`] keeps its own
    /// rule for older saves.
    pub(crate) fn group_speed(&self, index: usize) -> f64 {
        let timing = self.group_timings.get(index);
        copy_speed(
            timing
                .and_then(|timing| timing.char_wpm)
                .unwrap_or(self.char_wpm),
            timing
                .and_then(|timing| timing.effective_wpm)
                .unwrap_or(self.effective_wpm),
        )
    }

    /// How each character sent was copied. Sessions saved before that was
    /// recorded have it worked out again from their groups, and so does one
    /// whose lengths adaptive group size drew: the characters lost off the
    /// end of a group it could still send shorter were the length's to
    /// answer for, and are no miss of theirs ([`judged_copy`]). What every
    /// character's belief, mastery and tally is read from.
    pub fn letter_accuracy(&self) -> Cow<'_, BTreeMap<char, LetterAccuracy>> {
        let floor = self.length_floor.map(|floor| floor as usize);
        if floor.is_none() && (!self.tally.sent.is_empty() || self.groups.is_empty()) {
            return Cow::Borrowed(&self.tally.sent);
        }
        let mut tally = CopyTally::default();
        for group in &self.groups {
            tally.merge(&judged_copy(&group.sent, &group.received, floor));
        }
        Cow::Owned(tally.sent)
    }

    /// A Koch session with nothing in it, for tests to fill in: the app's
    /// as well as this crate's, so a field added here is added to them all
    /// in one place.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn empty_for_test() -> Self {
        Self {
            date: "2026-09-01".into(),
            timestamp: 0,
            groups: Vec::new(),
            group_timings: Vec::new(),
            accuracy: 0.0,
            tally: CopyTally::default(),
            avg_response_ms: 0.0,
            total_chars: 1,
            score: 0.0,
            level: 1,
            digits_level: 1,
            char_set_mode: CharSetMode::Koch,
            char_wpm: 18.0,
            effective_wpm: 18.0,
            alphabet_fingerprint: String::new(),
            contest: None,
            unread: UnreadKeys::default(),
            length_floor: None,
            typing_locked: false,
        }
    }
}

/// Settle, for showing, the sessions of a history that were stamped later
/// than `now`: finished while the clock was set ahead. Shown as stamped, one
/// a year ahead would squeeze every real session into the left of the
/// Scores timeline, and sit on the calendar on a day still to come. So each
/// is taken as finished just after the latest session that was not, on that
/// session's day, in the order they were stamped. The history comes back
/// in the order of its stamps as settled: one kept in the order of its
/// stamps, as the app keeps it, has those stamped ahead last already and
/// keeps its order, so whatever goes by the order alone reads it the same
/// settled or not; one that was not is put in order. Once the clock passes
/// a session's stamp, it reads as stamped again.
///
/// It goes by a clock that may itself be wrong: set behind, every session
/// since would read as stamped ahead. So it is for showing only, never for
/// what is stored, and it trusts the clock only over a history most of
/// whose sessions agree with it: where as many are stamped ahead as not, it
/// is likelier the clock is behind, and the history is left as stamped. A
/// history with nothing stamped ahead is left as it is.
pub fn settle_clock_ahead(sessions: &mut [SessionResult], now: u64) {
    let ahead = sessions
        .iter()
        .filter(|session| session.timestamp > now)
        .count();
    if ahead == 0 || ahead * 2 >= sessions.len() {
        return;
    }
    let Some((at, day)) = sessions
        .iter()
        .filter(|session| session.timestamp <= now)
        .max_by_key(|session| session.timestamp)
        .map(|latest| (latest.timestamp, latest.date.clone()))
    else {
        return;
    };
    let mut ahead: Vec<&mut SessionResult> = sessions
        .iter_mut()
        .filter(|session| session.timestamp > now)
        .collect();
    ahead.sort_by_key(|session| session.timestamp);
    for (after, session) in (1..).zip(ahead) {
        session.timestamp = at.saturating_add(after);
        session.date.clone_from(&day);
    }
    sessions.sort_by_key(|session| session.timestamp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unknown::keys_read;

    /// A session of `copies`: each group sent, its send ending half a second
    /// in at 18 WPM, then answered as typed `ms` later.
    fn answered(settings: TrainingSettings, copies: &[(&str, &str, u64)]) -> GroupSession {
        let mut session = GroupSession::new(SessionId::new(1), copies.len(), settings);
        let mut now = MonoMs(1_000);
        for (index, (sent, typed, ms)) in copies.iter().enumerate() {
            session.set_group(index, (*sent).into(), 1);
            session.begin_group(index, now);
            now = now.plus(500);
            session.start_playback(index, &speeds(18.0, 18.0));
            session.end_playback(index, now);
            session.set_input(index, typed, &Keys::default());
            now = now.plus(*ms);
            session.confirm(index, now);
        }
        session
    }

    fn result(session: &GroupSession) -> SessionResult {
        session.result(3_000, "2026-09-01".into())
    }

    #[test]
    fn a_span_in_seconds_moves_a_moment_to_the_millisecond() {
        assert_eq!(MonoMs(1_000).plus_sec(0.3), MonoMs(1_300));
        assert_eq!(MonoMs(1_000).plus_sec(0.000_4), MonoMs(1_000));
        assert_eq!(MonoMs(1_000).plus_sec(-2.0), MonoMs(1_000));
        assert_eq!(MonoMs(1_000).plus_sec(f64::NAN), MonoMs(1_000));
    }

    #[test]
    fn perfect_copy_is_full_accuracy() {
        let session = answered(
            TrainingSettings::default(),
            &[("KM", "KM", 400), ("UK", "uk", 400)],
        );
        let result = result(&session);
        assert!((result.accuracy - 1.0).abs() < 1e-9);
        assert!(result.groups.iter().all(|g| g.correct));
        assert!((result.char_wpm - 18.0).abs() < 1e-9);
        assert_eq!(result.timestamp, 3_000);
    }

    /// Characters typed that were never sent cost accuracy. Without that a
    /// padded answer, or a doubled key, scored as a perfect copy — and the
    /// score and the level both follow this accuracy.
    #[test]
    fn padding_an_answer_is_not_a_perfect_copy() {
        let session = answered(
            TrainingSettings::default(),
            &[("KMURE", "KMUURE", 400), ("KM", "KMN", 400)],
        );
        let result = result(&session);
        assert!(
            (result.accuracy - 7.0 / 9.0).abs() < 1e-9,
            "{}",
            result.accuracy
        );
        assert_eq!(result.tally.inserted.values().sum::<u32>(), 2);
    }

    #[test]
    fn unconfirmed_and_empty_groups_are_not_scored() {
        let mut session = answered(TrainingSettings::default(), &[("KM", "KM", 400)]);
        session.groups.push(Group::blank());
        session.groups[1].sent = "RS".into();
        let scored = result(&session);
        assert_eq!(scored.groups.len(), 1);
        assert_eq!(scored.group_timings.len(), 1);

        // A confirmed group with nothing in it scores nothing at all.
        let silent = answered(TrainingSettings::default(), &[("", "", 400)]);
        assert!(result(&silent).groups.is_empty());
    }

    /// The same copy, sent at `wpm`, each group sent `sends` times.
    fn copied_at(wpm: f64, sends: u32) -> SessionResult {
        let copies = [("KMURE", "KMURE"), ("SNAPT", "SNAPT"), ("LWIJZ", "LWIXZ")];
        let mut session =
            GroupSession::new(SessionId::new(1), copies.len(), TrainingSettings::default());
        let mut now = MonoMs(1_000);
        for (index, (sent, typed)) in copies.iter().enumerate() {
            session.set_group(index, (*sent).into(), sends);
            session.begin_group(index, now);
            session.start_playback(index, &speeds(wpm, wpm));
            for _ in 0..sends {
                session.note_play_finished(index);
            }
            now = now.plus(2_000);
            session.end_playback(index, now);
            session.set_input(index, typed, &Keys::default());
            now = now.plus(600);
            session.confirm(index, now);
        }
        result(&session)
    }

    /// Thirty-five words a minute earns more than twenty for the same copy —
    /// it used to earn exactly the same.
    #[test]
    fn a_faster_session_earns_more() {
        let (slow, fast) = (copied_at(20.0, 1), copied_at(35.0, 1));
        assert_eq!(slow.accuracy, fast.accuracy);
        assert!(
            fast.score > 2.5 * slow.score,
            "{} at 35 WPM against {} at 20",
            fast.score,
            slow.score
        );
    }

    /// A group sent twice earns half: hearing it again is RufzXP's replay.
    #[test]
    fn a_group_heard_twice_earns_half() {
        let (once, twice) = (copied_at(25.0, 1), copied_at(25.0, 2));
        assert_eq!(twice.group_timings[0].sends, 2);
        assert!(
            (twice.score - once.score / 2.0).abs() < 0.05,
            "{} against {}",
            twice.score,
            once.score
        );
    }

    /// A session is scored from what is stored of it, so one saved before
    /// speed counted — no spacing or sends per group — is scored the same way
    /// as one finished today.
    #[test]
    fn a_stored_session_is_scored_from_what_is_stored() {
        let today = copied_at(30.0, 1);
        assert_eq!(today.points(), today.score);
        let mut json = serde_json::to_value(&today).expect("serializes");
        for timing in json["groupTimings"].as_array_mut().expect("timings") {
            let timing = timing.as_object_mut().expect("an object");
            timing.remove("effectiveWpm");
            timing.remove("sends");
        }
        json["score"] = serde_json::json!(1.0);
        let older: SessionResult = serde_json::from_value(json).expect("an older save reads");
        assert_eq!(older.group_timings[0].effective_wpm, None);
        assert_eq!(older.group_timings[0].sends, 1);
        assert!(
            (older.points() - today.score).abs() < 0.01,
            "{} against {}",
            older.points(),
            today.score
        );
    }

    /// Every stored session is scored again as it is read, and a save is
    /// not trusted to hold sane counts and speeds. A count of sends of 2³¹
    /// panicked there, and one just past it, or a speed past all reason,
    /// made the score infinite: written as null, which no save read back,
    /// so the session dropped out of the history.
    #[test]
    fn a_stored_session_past_all_reason_scores_and_reads_back() {
        let today = copied_at(30.0, 1);
        for (sends, wpm) in [(1u64 << 31, 30.0), ((1 << 31) + 1, 30.0), (1, 1e200)] {
            let mut json = serde_json::to_value(&today).expect("serializes");
            for timing in json["groupTimings"].as_array_mut().expect("timings") {
                timing["sends"] = serde_json::json!(sends);
                timing["charWpm"] = serde_json::json!(wpm);
                timing["effectiveWpm"] = serde_json::json!(wpm);
            }
            let mut read: SessionResult = serde_json::from_value(json).expect("a save reads");
            read.score = read.points();
            let case = format!("{sends} sends at {wpm} WPM: {}", read.score);
            assert!(read.score.is_finite(), "{case}");
            let written = serde_json::to_string(&read).expect("writes");
            let again: SessionResult = serde_json::from_str(&written).expect(&case);
            assert_eq!(again.score, read.score, "{case}");
        }
    }

    /// A save an older build wrote with a score past all reason holds it as
    /// null, as JSON writes a number it cannot, and it never read back, so
    /// the session stayed out of the history however often it was read
    /// again. Its score is worked out again as it is read, so a save with
    /// no score to read, null or left out, reads as any other.
    #[test]
    fn a_session_stored_with_no_score_reads_back() {
        let today = copied_at(30.0, 1);
        let mut json = serde_json::to_value(&today).expect("serializes");
        json["score"] = serde_json::Value::Null;
        let read: SessionResult = serde_json::from_value(json.clone()).expect("a null score reads");
        assert_eq!(read.groups, today.groups);
        assert_eq!(read.points(), today.score);
        json.as_object_mut().expect("a session").remove("score");
        let read: SessionResult = serde_json::from_value(json.clone()).expect("no score reads");
        assert_eq!(read.points(), today.score);
        // Nor is one with no average answer time, which nothing reads: the
        // whole session was taken for damaged without it.
        json.as_object_mut()
            .expect("a session")
            .remove("avgResponseMs");
        let read: SessionResult = serde_json::from_value(json).expect("no average reads");
        assert_eq!(read.groups, today.groups);
    }

    #[test]
    fn an_empty_answer_is_scored_wrong() {
        let result = result(&answered(TrainingSettings::default(), &[("KM", "", 400)]));
        assert_eq!(result.groups.len(), 1);
        assert!(!result.groups[0].correct);
        assert!(result.accuracy < 0.01);
    }

    /// A skip past a group's end holds no character's place: its alignment
    /// reads it as nothing, and now so does the rest. Space after the last
    /// letter, which the box takes, left the group at 100% but scored as an
    /// error, a quarter of its points, and kept as not copied whole, so the
    /// history counted it among the groups missed.
    #[test]
    fn a_skip_past_the_end_of_a_group_is_no_error() {
        let copied = |typed: &str| {
            result(&answered(
                TrainingSettings::default(),
                &[("KMRSU", typed, 400)],
            ))
        };
        let (clean, skipped) = (copied("KMRSU"), copied("KMRSU "));
        assert_eq!(skipped.groups[0].received, "KMRSU");
        let skipped = copied(&format!("KMRSU{}", crate::SKIPPED));
        assert_eq!(skipped.accuracy, 1.0);
        assert!(skipped.groups[0].correct);
        assert_eq!(skipped.score, clean.score);
        // One that holds a letter's place is that letter missed.
        let missed = copied(&format!("KMRS{}", crate::SKIPPED));
        assert!(!missed.groups[0].correct);
        assert!(missed.score < clean.score / 3.0);
    }

    /// A group kept by an earlier build with a skip past its end, and so
    /// as not copied whole, reads as copied whole, as it is now scored.
    #[test]
    fn a_group_kept_with_a_skip_past_its_end_reads_as_copied_whole() {
        let session = answered(
            TrainingSettings::default(),
            &[("KMRSU", "KMRSU_", 400), ("KMRSU", "K_RSU_", 400)],
        );
        let mut json = serde_json::to_value(result(&session)).expect("serializes");
        json["groups"][0]["correct"] = serde_json::json!(false);
        let read: SessionResult = serde_json::from_value(json).expect("a save reads");
        assert!(read.groups[0].correct);
        assert!(!read.groups[1].correct);
    }

    /// Answers typed while the group is still being sent used to be timed at
    /// a millisecond, and the speed term made them worth ten to twenty times
    /// an answer a second after the send. They are as fast as a person types.
    #[test]
    fn an_answer_that_beats_the_send_scores_as_a_fast_typist_not_as_instant() {
        let mut session = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
        session.set_group(0, "KMURE".into(), 1);
        session.begin_group(0, MonoMs(1_000));
        session.set_input(0, "KMURE", &Keys::default());
        session.confirm(0, MonoMs(1_400));
        let early = result(&session);
        assert_eq!(
            early.group_timings[0].time_to_complete_ms,
            5.0 * MIN_RESPONSE_MS_PER_CHAR
        );
        assert_eq!(early.avg_response_ms, MIN_RESPONSE_MS_PER_CHAR);

        let slower = result(&answered(
            TrainingSettings::default(),
            &[("KMURE", "KMURE", 1_500)],
        ));
        assert!(
            early.score <= slower.score * 2.0,
            "{} against {}",
            early.score,
            slower.score
        );
    }

    #[test]
    fn the_answer_is_timed_from_the_first_moment_it_was_complete() {
        let mut session = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
        session.set_group(0, "KMURE".into(), 1);
        session.begin_group(0, MonoMs(1_000));
        session.start_playback(0, &speeds(20.0, 18.0));
        session.end_playback(0, MonoMs(2_000));
        session.mark_answer_complete(0, true, MonoMs(3_000));
        session.mark_answer_complete(0, true, MonoMs(3_500));
        session.confirm(0, MonoMs(4_000));
        assert_eq!(
            result(&session).group_timings[0].time_to_complete_ms,
            1_000.0
        );

        // A stamp withdrawn by a backspace is gone; the confirm is the answer.
        let mut session = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
        session.set_group(0, "KMURE".into(), 1);
        session.start_playback(0, &speeds(20.0, 18.0));
        session.end_playback(0, MonoMs(2_000));
        session.mark_answer_complete(0, true, MonoMs(2_500));
        session.mark_answer_complete(0, false, MonoMs(2_600));
        session.confirm(0, MonoMs(4_000));
        let timing = &result(&session).group_timings[0];
        assert_eq!(timing.time_to_complete_ms, 2_000.0);
        assert_eq!(timing.char_wpm, Some(20.0));
    }

    /// A send at these speeds, with no character ends to time from.
    fn speeds(char_wpm: f64, effective_wpm: f64) -> SendStart {
        SendStart {
            char_wpm,
            effective_wpm,
            output_at: MonoMs(0),
            char_ends_ms: Vec::new(),
            first_char_ms: 0,
            latency_ms: 0,
        }
    }

    /// A send of `index` starting at `output_at`, at `wpm`, its characters
    /// ending `ends` ms after it, through a device reporting 40 ms.
    fn send_start(output_at: u64, wpm: f64, ends: &[u32]) -> SendStart {
        SendStart {
            char_wpm: wpm,
            effective_wpm: wpm,
            output_at: MonoMs(output_at),
            char_ends_ms: ends.to_vec(),
            first_char_ms: 0,
            latency_ms: 40,
        }
    }

    /// Keys at `at`, in milliseconds, nothing corrected.
    fn keyed(at: &[Option<u64>]) -> Keys<MonoMs> {
        Keys {
            at: at.iter().map(|at| at.map(MonoMs)).collect(),
            corrected: Vec::new(),
        }
    }

    /// "KMR" sent once from 1000 ms, its characters ending 300, 700 and 1000
    /// ms into it, typed at `keys` with the box `open` or not: what its
    /// timing keeps.
    fn kept(keys: &[Option<u64>], open: bool) -> Option<CharTimes> {
        let mut settings = TrainingSettings::default();
        settings.playback.lock_input_during_group_playback = !open;
        let mut session = GroupSession::new(SessionId::new(1), 1, settings);
        session.set_group(0, "KMR".into(), 1);
        session.begin_group(0, MonoMs(980));
        session.start_playback(0, &send_start(1_000, 20.0, &[300, 700, 1_000]));
        session.set_input(0, "KMR", &keyed(keys));
        session.note_play_finished(0);
        session.end_playback(0, MonoMs(2_050));
        session.confirm(0, MonoMs(3_000));
        result(&session).group_timings[0].char_times.clone()
    }

    /// A group keeps the raw facts its characters are timed from: when each
    /// ended after its first sample went out, when each was keyed on the
    /// same clock, the reported delay, and whether the box was open.
    #[test]
    fn a_group_keeps_when_its_characters_ended_and_were_keyed() {
        assert_eq!(
            kept(&[Some(1_550), Some(1_900), None], true),
            Some(CharTimes {
                ends: vec![300, 700, 1_000],
                keys: vec![Some(550), Some(900), None],
                corrected: Vec::new(),
                latency_ms: 40,
                box_open: true,
            })
        );
        // With the box shut, a group of more than one character keeps its
        // keys all the same: it has no recognition time, but has a copy
        // time. One with no key keeps nothing.
        assert_eq!(
            kept(&[Some(2_300)], false),
            Some(CharTimes {
                ends: vec![300, 700, 1_000],
                keys: vec![Some(1_300), None, None],
                corrected: Vec::new(),
                latency_ms: 40,
                box_open: false,
            })
        );
        assert_eq!(kept(&[None, None, None], true), None);
        // Keys for more than was typed are no character of it.
        assert_eq!(
            kept(&[Some(1_550), Some(1_900), Some(2_250), Some(2_400)], true)
                .map(|times| times.keys.len()),
            Some(3)
        );
    }

    /// With the lock on, a group of more than one character keyed once it
    /// has been sent keeps its keys, and each letter has a copy time: the
    /// first from the group's end as heard, each later from the key before.
    /// None of it is recognised.
    #[test]
    fn a_locked_group_keeps_its_keys_for_its_copy_time() {
        let times = kept(&[Some(2_300), Some(2_500), Some(2_700)], false).expect("its keys kept");
        assert_eq!(
            times,
            CharTimes {
                ends: vec![300, 700, 1_000],
                keys: vec![Some(1_300), Some(1_500), Some(1_700)],
                corrected: Vec::new(),
                latency_ms: 40,
                box_open: false,
            }
        );
        assert_eq!(
            crate::copy_times("KMR", "KMR", &times),
            [Some(260), Some(200), Some(200)]
        );
        assert_eq!(crate::recognise("KMR", "KMR", &times), [None, None, None]);
    }

    /// A first send tried again was heard in part already, and one held up
    /// on its way would time every character from the wrong moment: neither
    /// is timed, and the group keeps why, the first reason found. A key
    /// after a later send began came after hearing it twice.
    #[test]
    fn only_a_first_send_on_time_and_once_is_timed() {
        let session = |retried: bool, on_time: bool| {
            let mut session = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
            session.set_group(0, "K".into(), 1);
            session.begin_group(0, MonoMs(980));
            session.start_playback(0, &send_start(1_000, 20.0, &[300]));
            if retried {
                session.start_playback(0, &send_start(1_500, 20.0, &[300]));
            }
            if !on_time {
                session.note_held_up(0);
            }
            session.note_play_finished(0);
            session.end_playback(0, MonoMs(1_350));
            session.set_input(0, "K", &keyed(&[Some(1_700)]));
            session.confirm(0, MonoMs(2_000));
            let timing = &result(&session).group_timings[0];
            (timing.char_times.is_some(), timing.untimed)
        };
        assert_eq!(session(false, true), (true, None));
        assert_eq!(session(true, true), (false, Some(Untimed::SentAgain)));
        assert_eq!(session(false, false), (false, Some(Untimed::HeldUp)));
        assert_eq!(session(true, false), (false, Some(Untimed::SentAgain)));

        let mut open = TrainingSettings::default();
        open.playback.lock_input_during_group_playback = false;
        let mut twice = GroupSession::new(SessionId::new(1), 1, open);
        twice.set_group(0, "KM".into(), 2);
        twice.begin_group(0, MonoMs(980));
        twice.start_playback(0, &send_start(1_000, 20.0, &[300, 700]));
        twice.note_play_finished(0);
        twice.start_playback(0, &send_start(2_500, 20.0, &[300, 700]));
        twice.set_input(0, "KM", &keyed(&[Some(1_500), Some(2_600)]));
        twice.note_play_finished(0);
        twice.end_playback(0, MonoMs(3_200));
        twice.confirm(0, MonoMs(3_500));
        let timing = &result(&twice).group_timings[0];
        assert_eq!(
            timing.char_times.as_ref().map(|times| times.keys.clone()),
            Some(vec![Some(500), None])
        );
        assert_eq!(timing.sends, 2);
        assert_eq!(timing.untimed, None, "sent again as asked: no fault");
    }

    /// A session records whether typing was locked while its groups were
    /// sent, as its own settings had it: with the lock on, a group of more
    /// than one character keeps its keys for its copy time, and one of one
    /// character keeps them for its recognition time.
    #[test]
    fn a_session_records_whether_typing_was_locked_as_it_ran() {
        let run = |locked: bool| {
            let mut settings = TrainingSettings::default();
            settings.playback.lock_input_during_group_playback = locked;
            let mut session = GroupSession::new(SessionId::new(1), 2, settings);
            for (index, sent) in ["KM", "R"].into_iter().enumerate() {
                let from = 1_000 + 3_000 * index as u64;
                let ends: Vec<u32> = (1..=sent.len() as u32).map(|at| at * 300).collect();
                session.set_group(index, sent.into(), 1);
                session.begin_group(index, MonoMs(from - 20));
                session.start_playback(index, &send_start(from, 20.0, &ends));
                let keys: Vec<Option<u64>> = ends
                    .iter()
                    .map(|end| Some(from + u64::from(*end) + 250))
                    .collect();
                session.set_input(index, sent, &keyed(&keys));
                session.note_play_finished(index);
                session.end_playback(index, MonoMs(from + 700));
                session.confirm(index, MonoMs(from + 1_000));
            }
            result(&session)
        };
        let locked = run(true);
        assert!(locked.typing_locked);
        let kept: Vec<bool> = locked
            .group_timings
            .iter()
            .map(|timing| timing.char_times.is_some())
            .collect();
        assert_eq!(kept, [true, true]);
        assert!(
            locked.group_timings.iter().all(|t| t.untimed.is_none()),
            "the lock is the session's, no fault of a send"
        );
        let open = run(false);
        assert!(!open.typing_locked);
        assert!(open.group_timings.iter().all(|t| t.char_times.is_some()));
    }

    /// Whether typing was locked, and why a group went untimed, are kept
    /// under the keys a save names, and written only where they say
    /// something. A save without them reads as unlocked and nothing to say,
    /// and a reason this build does not know reads as none, never as a
    /// session lost.
    #[test]
    fn the_lock_and_why_a_group_went_untimed_round_trip() {
        let mut written = SessionResult::empty_for_test();
        written.groups = vec![GroupResult::default(); 2];
        written.group_timings = vec![
            SessionTiming {
                untimed: Some(Untimed::HeldUp),
                ..SessionTiming::default()
            },
            SessionTiming::default(),
        ];
        written.typing_locked = true;
        let json = serde_json::to_value(&written).unwrap();
        assert_eq!(json["typingLocked"], true);
        assert_eq!(json["groupTimings"][0]["untimed"], "heldUp");
        assert!(json["groupTimings"][1].get("untimed").is_none());
        let read: SessionResult = serde_json::from_value(json).unwrap();
        assert_eq!(read, written);
        assert_eq!(read.unread, UnreadKeys::default());
        for (why, key) in [
            (Untimed::SentAgain, "sentAgain"),
            (Untimed::Paused, "paused"),
        ] {
            assert_eq!(serde_json::to_value(why).unwrap(), key);
        }

        let mut plain = written.clone();
        plain.typing_locked = false;
        plain.group_timings[0].untimed = None;
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("typingLocked").is_none(), "{json}");
        assert!(json["groupTimings"][0].get("untimed").is_none(), "{json}");
        let read: SessionResult = serde_json::from_value(json).unwrap();
        assert!(!read.typing_locked);
        assert_eq!(read.group_timings[0].untimed, None);

        for odd in [
            serde_json::json!("lateNews"),
            serde_json::json!(7),
            serde_json::json!({ "heldUp": 1 }),
            serde_json::Value::Null,
        ] {
            let mut later = serde_json::to_value(&written).unwrap();
            later["groupTimings"][0]["untimed"] = odd.clone();
            let read: SessionResult = serde_json::from_value(later).expect("still loads");
            assert_eq!(read.group_timings[0].untimed, None, "{odd}");
            assert_eq!(read.groups.len(), 2);
        }
    }

    /// In a pile-up the callers can start before the station copied: a key
    /// made as the group is sent again, before that station is heard again,
    /// came of hearing it once and keeps its time; one after, not.
    #[test]
    fn a_key_before_the_station_is_heard_again_keeps_its_time() {
        let mut open = TrainingSettings::default();
        open.playback.lock_input_during_group_playback = false;
        let mut twice = GroupSession::new(SessionId::new(1), 1, open);
        twice.set_group(0, "KMR".into(), 2);
        twice.begin_group(0, MonoMs(980));
        twice.start_playback(0, &send_start(1_000, 20.0, &[300, 700, 1_000]));
        twice.note_play_finished(0);
        let callers_first = SendStart {
            first_char_ms: 400,
            ..send_start(2_500, 20.0, &[700, 1_100, 1_400])
        };
        twice.start_playback(0, &callers_first);
        twice.set_input(0, "KMR", &keyed(&[Some(1_500), Some(2_700), Some(3_000)]));
        twice.note_play_finished(0);
        twice.end_playback(0, MonoMs(4_000));
        twice.confirm(0, MonoMs(4_200));
        let timing = &result(&twice).group_timings[0];
        assert_eq!(
            timing.char_times.as_ref().map(|times| times.keys.clone()),
            Some(vec![Some(500), Some(1_700), None])
        );
    }

    /// A skip loses a send's characters once it takes half a dit or more of
    /// the stretch from its first character's start to its last one's end:
    /// 30 ms at 20 WPM. Less, or only the quiet either side, loses none. A
    /// send that does not say where its characters end, or at what speed,
    /// loses them to any skip.
    #[test]
    fn a_skip_loses_characters_from_half_a_dit_of_them() {
        let send = SendStart {
            first_char_ms: 200,
            ..send_start(0, 20.0, &[500, 900])
        };
        assert!(send.loses_characters(0.30, 0.331), "just over half a dit");
        assert!(!send.loses_characters(0.30, 0.329), "just under");
        assert!(send.loses_characters(0.17, 0.231), "over the first onset");
        assert!(!send.loses_characters(0.0, 0.229), "mostly before it");
        assert!(send.loses_characters(0.869, 2.0), "over the last end");
        assert!(!send.loses_characters(0.871, 2.0), "mostly after it");
        assert!(
            !send.loses_characters(0.0, 0.2),
            "before the first character"
        );
        assert!(!send.loses_characters(0.9, 1.5), "after the last");
        assert!(send.loses_characters(0.0, 5.0), "all of it");

        let unsaid = send_start(0, 20.0, &[]);
        assert!(
            unsaid.loses_characters(5.0, 5.001),
            "no character ends said"
        );
        let speedless = SendStart {
            char_wpm: 0.0,
            ..send
        };
        assert!(speedless.loses_characters(0.30, 0.3005), "no speed said");
        assert!(
            !speedless.loses_characters(0.0, 0.2),
            "nor any character skipped"
        );
    }

    /// A send's speeds are kept as it starts, so a group answered before its
    /// send was seen to end is scored at the speed it was sent at.
    #[test]
    fn a_group_answered_before_its_send_ends_keeps_its_speed() {
        let mut session = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
        session.set_group(0, "KM".into(), 1);
        session.begin_group(0, MonoMs(1_000));
        session.start_playback(0, &send_start(1_020, 27.0, &[200, 500]));
        session.set_input(0, "KM", &Keys::default());
        session.confirm(0, MonoMs(1_600));
        let timing = &result(&session).group_timings[0];
        assert_eq!(
            (timing.char_wpm, timing.effective_wpm),
            (Some(27.0), Some(27.0))
        );
    }

    /// Typing is kept the way a group is written: no spaces, upper case, and
    /// not without end.
    #[test]
    fn an_answer_is_tidied_and_capped_on_the_way_in() {
        let mut session = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
        session.set_group(0, "KM".into(), 1);
        session.set_input(0, " k m\t", &Keys::default());
        assert_eq!(session.group(0).map(Group::input), Some("KM"));
        session.set_input(0, &"E".repeat(100_000), &Keys::default());
        assert_eq!(
            session.group(0).map(|g| g.input().len()),
            Some(LONGEST_ANSWER)
        );
        let mut long = GroupSession::new(SessionId::new(1), 1, TrainingSettings::default());
        long.set_group(0, "KMUREKMUREKMUREKMURE".into(), 1);
        long.set_input(0, &"E".repeat(100), &Keys::default());
        assert_eq!(long.group(0).map(|g| g.input().len()), Some(40));
    }

    #[test]
    fn input_is_only_accepted_for_the_current_unconfirmed_group() {
        let mut session = GroupSession::new(SessionId::new(1), 2, TrainingSettings::default());
        session.set_group(0, "KM".into(), 1);
        session.set_group(1, "UR".into(), 1);
        session.set_input(1, "nope", &Keys::default());
        assert_eq!(session.group(1).map(Group::input), Some(""));
        session.set_input(0, "km", &Keys::default());
        assert_eq!(session.group(0).map(Group::input), Some("KM"));
        assert!(session.confirm(0, MonoMs(1_200)).is_some());
        assert!(session.confirm(0, MonoMs(1_300)).is_none(), "only once");
        session.set_input(0, "later", &Keys::default());
        assert_eq!(session.group(0).map(Group::input), Some("KM"));
        // A confirmed group keeps its text too.
        session.set_group(0, "XX".into(), 1);
        assert_eq!(session.group(0).map(Group::sent), Some("KM"));
    }

    #[test]
    fn confirming_only_takes_the_current_group_and_moves_the_focus_on() {
        let mut session = GroupSession::new(SessionId::new(1), 2, TrainingSettings::default());
        session.set_group(0, "KM".into(), 1);
        assert!(session.confirm(1, MonoMs(1_100)).is_none());
        assert!(session.confirm(9, MonoMs(1_100)).is_none());
        assert!(session.confirm(0, MonoMs(1_100)).is_some());
        assert!(session.any_confirmed());
        assert_eq!(session.view().focused, 1);

        // The last group keeps the focus.
        session.begin_group(1, MonoMs(2_000));
        assert!(session.confirm(1, MonoMs(2_100)).is_some());
        assert_eq!(session.view().focused, 1);
    }

    #[test]
    fn the_view_mirrors_the_current_group() {
        let mut settings = TrainingSettings::default();
        settings.playback.lock_input_during_group_playback = true;
        let mut session = GroupSession::new(SessionId::new(3), 2, settings);
        session.set_group(0, "KM".into(), 3);
        session.set_group(1, "UR".into(), 0);
        session.begin_group(0, MonoMs(1_000));
        session.note_play_finished(0);
        let view = session.view();
        assert!(view.playing && view.locked);
        assert_eq!(
            (view.current, view.repeat_total, view.repeat_done),
            (0, 3, 1)
        );
        assert_eq!(view.sent, vec!["KM", "UR"]);
        assert_eq!(view.confirmed, vec![false, false]);
        // Repeats are never below one.
        assert_eq!(session.group_repeats(1), 1);
        assert_eq!(session.group_repeats(9), 1);

        session.set_phase(SessionPhase::AwaitingAnswer { index: 0 });
        assert!(!session.view().playing);
        assert!(!session.input_locked(0));
        // A session always has at least one group, even if asked for none.
        let empty = GroupSession::new(SessionId::new(1), 0, TrainingSettings::default());
        assert_eq!(empty.group_count(), 1);
    }

    #[test]
    fn the_focus_moves_with_the_group_being_sent() {
        let mut session = GroupSession::new(SessionId::new(1), 2, TrainingSettings::default());
        assert_eq!(session.view().focused, 0);
        session.begin_group(1, MonoMs(10));
        assert_eq!(session.view().focused, 1);
        // Beginning a group that is not there changes nothing.
        session.begin_group(9, MonoMs(20));
        assert_eq!(session.current_group(), 1);
    }

    #[test]
    fn an_answer_matches_only_at_the_same_length() {
        assert!(answer_length_matches("KM", "km"));
        assert!(answer_length_matches("KM", " k m "));
        assert!(!answer_length_matches("KM", "k"));
        assert!(!answer_length_matches("KM", "kmu"));
        assert!(!answer_length_matches("", ""));
    }

    #[test]
    fn the_result_records_the_speed_it_was_sent_at() {
        let mut settings = TrainingSettings::default();
        settings.playback.effective_wpm_min = 18.0;
        let mut session = GroupSession::new(SessionId::new(1), 1, settings.clone());
        session.set_group(0, "KM".into(), 1);
        session.start_playback(0, &speeds(25.0, 12.0));
        session.end_playback(0, MonoMs(500));
        session.confirm(0, MonoMs(1_000));
        let played = result(&session);
        assert!((played.char_wpm - 25.0).abs() < 1e-9);
        assert!((played.effective_wpm - 12.0).abs() < 1e-9);
        assert_eq!(played.alphabet_fingerprint, settings.alphabet_fingerprint());

        // A session whose sends never reported a speed records the settings'.
        settings.playback.link_char_to_effective = false;
        settings.playback.char_wpm_min = 22.0;
        settings.playback.effective_wpm_min = 14.0;
        let mut silent = GroupSession::new(SessionId::new(1), 1, settings);
        silent.set_group(0, "KM".into(), 1);
        silent.confirm(0, MonoMs(10));
        let unplayed = result(&silent);
        assert_eq!((unplayed.char_wpm, unplayed.effective_wpm), (22.0, 14.0));
    }

    #[test]
    fn a_digits_session_records_the_digits_level() {
        let mut settings = TrainingSettings::default();
        settings.curriculum.char_set_mode = CharSetMode::Digits;
        settings.curriculum.digits_level = 4;
        let result = result(&answered(settings, &[("01", "01", 10)]));
        assert_eq!(result.level, 4);
        assert_eq!(result.digits_level, 4);
        assert_eq!(result.alphabet_fingerprint, "0123456789");
    }

    /// The tally is saved as the flat keys a session always had, plus the
    /// characters typed but never sent when there were any.
    #[test]
    fn a_session_tally_round_trips_through_its_saved_keys() {
        let result = result(&answered(TrainingSettings::default(), &[("KM", "KMN", 10)]));
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(json["letterAccuracy"]["K"]["correct"], 1);
        assert_eq!(json["inserted"]["N"], 1);
        assert!(json.get("tally").is_none());
        let back: SessionResult = serde_json::from_value(json).unwrap();
        assert_eq!(back, result);

        let mut clean = result;
        clean.tally.inserted.clear();
        let json = serde_json::to_value(&clean).unwrap();
        assert!(json.get("inserted").is_none());
    }

    /// A key a later build added, to a session, a group or its timing, is
    /// read beside the rest and written back where it was, so a copy of an
    /// older build left open does not strip it from every stored session.
    /// It used to be dropped as the session was read.
    #[test]
    fn keys_a_later_build_added_are_written_back_where_they_were() {
        let mut written = SessionResult::empty_for_test();
        written.groups = vec![GroupResult::default(); 2];
        written.group_timings = vec![SessionTiming::default(); 2];
        let mut later = serde_json::to_value(&written).unwrap();
        later["laterKey"] = serde_json::json!({ "v": 2 });
        later["groups"][1]["laterGroupKey"] = serde_json::json!([1, 2]);
        later["groupTimings"][0]["laterTimingKey"] = serde_json::json!(0.5);
        let read: SessionResult = serde_json::from_value(later.clone()).unwrap();
        assert_eq!(read.groups, written.groups);
        assert_eq!(read.group_timings, written.group_timings);
        assert_eq!(read.unread.session.len(), 1);
        assert_eq!(serde_json::to_value(&read).unwrap(), later);
        let again: SessionResult =
            serde_json::from_value(serde_json::to_value(&read).unwrap()).unwrap();
        assert_eq!(again, read, "the same, read again");

        // A session without any writes none, as before.
        let plain = serde_json::to_value(&written).unwrap();
        let read: SessionResult = serde_json::from_value(plain.clone()).unwrap();
        assert_eq!(read.unread, UnreadKeys::default());
        assert_eq!(serde_json::to_value(&read).unwrap(), plain);

        // What earlier builds wrote and no build reads is let go of.
        let mut older = plain;
        older["startedAt"] = serde_json::json!(0);
        older["groupTimings"][1]["typedAlong"] = serde_json::json!(true);
        let read: SessionResult = serde_json::from_value(older).unwrap();
        assert_eq!(read.unread, UnreadKeys::default());
    }

    /// A key a later build added inside a value this build reads whole, a
    /// group's times (`"charTimes"`) or an entry of the letters' tally
    /// (`"letterAccuracy"`), is read beside the rest and written back where
    /// it was, as one beside them is. Both used to be dropped the first time
    /// this build wrote the session back: as a restore added it or filled it
    /// in, or an Undo put it back.
    #[test]
    fn keys_a_later_build_added_inside_char_times_and_letter_accuracy_are_written_back() {
        let mut written = SessionResult::empty_for_test();
        let group = GroupResult {
            sent: "KM".into(),
            received: "KM".into(),
            correct: true,
        };
        written.groups = vec![group; 2];
        let timing = SessionTiming {
            char_times: Some(CharTimes {
                ends: vec![300, 620],
                keys: vec![Some(550), Some(900)],
                corrected: Vec::new(),
                latency_ms: 40,
                box_open: true,
            }),
            ..SessionTiming::default()
        };
        written.group_timings = vec![timing; 2];
        written.tally = CopyTally::of("KMKM", "KMKM");
        let mut later = serde_json::to_value(&written).unwrap();
        later["groupTimings"][1]["charTimes"]["laterInside"] = serde_json::json!({ "v": 1 });
        later["letterAccuracy"]["K"]["laterInside"] = serde_json::json!(2);
        let read: SessionResult = serde_json::from_value(later.clone()).unwrap();
        assert_eq!(read.group_timings, written.group_timings, "read as before");
        assert_eq!(read.tally, written.tally, "read as before");
        // Written as text, as a store writes it.
        let text = serde_json::to_string(&read).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            later,
            "written back where they were"
        );
        let again: SessionResult = serde_json::from_str(&text).unwrap();
        assert_eq!(again, read, "the same, read again");
    }

    /// The tally's own maps, `"letterAccuracy"` and `"inserted"`, are keyed
    /// by one character each, and this build reads nothing else there: a
    /// key a later build puts there that is no one character, a prosign's
    /// `"<AR>"` say, makes the session one this build cannot read, where a
    /// key inside a letter's entry is kept ([`UnreadKeys`]). So a change
    /// that puts one there raises [`SESSION_FORMAT`]. A key of one
    /// character is a letter of the tally, read as one.
    #[test]
    fn a_key_of_the_tallys_maps_that_is_no_one_character_makes_no_session() {
        let mut written = SessionResult::empty_for_test();
        written.groups = vec![GroupResult {
            sent: "K".into(),
            received: "K".into(),
            correct: true,
        }];
        written.group_timings = vec![SessionTiming::default()];
        written.tally = CopyTally::of("K", "K");
        let entry = serde_json::json!({ "correct": 1, "total": 1 });
        for (map, value) in [
            ("letterAccuracy", entry),
            ("inserted", serde_json::json!(1)),
        ] {
            for key in ["<AR>", "KM", ""] {
                let mut later = serde_json::to_value(&written).unwrap();
                later[map][key] = value.clone();
                let read = serde_json::from_str::<SessionResult>(&later.to_string());
                assert!(read.is_err(), "{map} with {key:?} read as a session");
            }
            let mut later = serde_json::to_value(&written).unwrap();
            later[map]["\u{c9}"] = value;
            let read: SessionResult = serde_json::from_str(&later.to_string()).unwrap();
            let letter = match map {
                "letterAccuracy" => read.tally.sent.contains_key(&'\u{c9}'),
                _ => read.tally.inserted.get(&'\u{c9}') == Some(&1),
            };
            assert!(letter, "{map}: a letter of the tally");
            assert_eq!(read.unread, UnreadKeys::default(), "{map}: nothing kept");
        }
    }

    /// A letters' tally, `"letterAccuracy"`, that is no map, a list or a
    /// number say, makes no session, and the reason says a map was wanted
    /// there: as before the tally was read entry by entry to keep what a
    /// later build puts inside each, when such a session was no session
    /// either. The app then tells of its record as damaged, rather than
    /// showing it with no letter tallied.
    #[test]
    fn a_letters_tally_that_is_no_map_makes_no_session() {
        let mut written = SessionResult::empty_for_test();
        written.groups = vec![GroupResult {
            sent: "K".into(),
            received: "K".into(),
            correct: true,
        }];
        written.group_timings = vec![SessionTiming::default()];
        written.tally = CopyTally::of("K", "K");
        for tally in [
            serde_json::json!([]),
            serde_json::json!(5),
            serde_json::json!("K"),
            Value::Null,
        ] {
            let mut damaged = serde_json::to_value(&written).unwrap();
            damaged["letterAccuracy"] = tally.clone();
            let read = serde_json::from_str::<SessionResult>(&damaged.to_string());
            let Err(why) = read else {
                panic!("a tally of {tally} read as a session");
            };
            assert!(why.to_string().contains("expected a map"), "{tally}: {why}");
        }
    }

    /// The keys of `raw` that `T` does not read: none where it is no object.
    fn beside<T: serde::de::DeserializeOwned>(raw: &Value) -> Map<String, Value> {
        let mut beside = raw.as_object().cloned().unwrap_or_default();
        beside.retain(|key, _| !keys_read::<T>().contains(&key.as_str()));
        beside
    }

    /// A session reads a group's times, and a letter's entry of its tally,
    /// as their own readers read them, whatever a later build or a damaged
    /// store wrote there ([`crate::unknown`]'s tests write it): times they
    /// do not read read as none, and are kept as they were; an entry they
    /// do not read makes no session, as it always has; and what they read
    /// is read beside every key they do not, which is kept as it was and
    /// written back where it was. A value JSON's numbers or text cannot hold,
    /// anywhere in either, makes no session, as it always has.
    #[test]
    fn a_session_reads_inside_its_times_and_tally_as_their_own_readers_do() {
        use crate::rng::SplitMix64;
        use crate::unknown::tests::written_for;
        let mut session = SessionResult::empty_for_test();
        session.groups = vec![GroupResult {
            sent: "K".into(),
            received: "K".into(),
            correct: true,
        }];
        session.group_timings = vec![SessionTiming::default()];
        session.tally = CopyTally::of("K", "K");
        let written = serde_json::to_string(&session).unwrap();
        let (times, entry) = ("\"sends\":1}", r#"{"K":{"correct":1,"total":1}}"#);
        assert_eq!(written.matches(times).count(), 1, "{written}");
        assert_eq!(written.matches(entry).count(), 1, "{written}");
        let mut rng = SplitMix64::new(0x5e55_1015);
        let (mut times_read, mut entries_read, mut unholdable) = (0, 0, 0);
        for _ in 0..2_000 {
            let text = written_for(keys_read::<CharTimes>(), &mut rng);
            let stored = written.replacen(times, &format!("\"sends\":1,\"charTimes\":{text}}}"), 1);
            'times: {
                // A value JSON's numbers or text cannot hold, anywhere in the
                // times, makes no session, as ever: a timing is held first as
                // serde's own buffer, which refuses it.
                let Ok(raw) = serde_json::from_str::<Value>(&text) else {
                    let read = serde_json::from_str::<SessionResult>(&stored);
                    assert!(read.is_err(), "{stored}: read as a session");
                    unholdable += 1;
                    break 'times;
                };
                let read: SessionResult = serde_json::from_str(&stored)
                    .unwrap_or_else(|err| panic!("{stored} read as no session: {err}"));
                let timing = &read.group_timings[0];
                match serde_json::from_str::<CharTimes>(&text) {
                    Ok(own) => {
                        times_read += 1;
                        let beside = beside::<CharTimes>(&raw);
                        let kept = if beside.is_empty() {
                            Vec::new()
                        } else {
                            vec![beside]
                        };
                        assert_eq!(timing.char_times.as_ref(), Some(&own), "{text}");
                        assert_eq!(read.unread.char_times, kept, "{text}");
                        assert!(read.unread.timings.is_empty(), "{text}");
                    }
                    // No times at all, as ever.
                    Err(_) if raw.is_null() => assert_eq!(read.unread, UnreadKeys::default()),
                    Err(_) => {
                        assert_eq!(timing.char_times, None, "{text}");
                        assert_eq!(read.unread.timings[0]["charTimes"], raw, "{text}");
                        assert!(read.unread.char_times.is_empty(), "{text}");
                    }
                }
                // Written back: times read with what they held beside, the
                // same when read again; times kept as they were, as they
                // were, as JSON keeps them. That keeps a key given twice
                // once, so that times their reader refused for it may read
                // when read again.
                let back = serde_json::to_string(&read).unwrap();
                if timing.char_times.is_some() {
                    let again: SessionResult = serde_json::from_str(&back).unwrap();
                    assert_eq!(again, read, "{text}: the same, read again");
                } else if !raw.is_null() {
                    let back: Value = serde_json::from_str(&back).unwrap();
                    let kept = &back["groupTimings"][0]["charTimes"];
                    assert_eq!(kept, &raw, "{text}: written back as it was");
                }
            }

            let text = written_for(keys_read::<LetterAccuracy>(), &mut rng);
            let stored = written.replacen(entry, &format!("{{\"K\":{text}}}"), 1);
            let read = serde_json::from_str::<SessionResult>(&stored);
            // And in a letter's entry, where its own reader would pass over
            // it under a key it does not read: no session, as when the tally
            // was held first as serde's own buffer.
            let Ok(raw) = serde_json::from_str::<Value>(&text) else {
                assert!(read.is_err(), "{stored}: read as a session");
                unholdable += 1;
                continue;
            };
            match serde_json::from_str::<LetterAccuracy>(&text) {
                Ok(own) => {
                    entries_read += 1;
                    let read = read.unwrap_or_else(|err| panic!("{stored}: {err}"));
                    let beside = beside::<LetterAccuracy>(&raw);
                    let kept = (!beside.is_empty()).then_some(&beside);
                    assert_eq!(read.tally.sent.get(&'K'), Some(&own), "{text}");
                    assert_eq!(read.unread.letters.get(&'K'), kept, "{text}");
                    let again = serde_json::to_string(&read).unwrap();
                    let again: SessionResult = serde_json::from_str(&again).unwrap();
                    assert_eq!(again, read, "{text}: the same, read again");
                }
                Err(_) => assert!(read.is_err(), "{text}: read as a session"),
            }
        }
        assert!(times_read > 500, "{times_read} times of 2,000 read");
        assert!(entries_read > 500, "{entries_read} entries of 2,000 read");
        assert!(unholdable > 10, "{unholdable} of 4,000 no JSON value holds");
    }

    /// A timing and the tally, written with what they and what is inside
    /// them held that this build does not read, are written as they write
    /// themselves, key for key and byte for byte, with that after their own
    /// keys: so a session that holds none is written as it always was,
    /// under the same record names, and one that holds some keeps all of
    /// its own. Every key a timing reads is written where it holds a value
    /// ([`TimingOnDisk`]), so a field added to [`SessionTiming`] and not
    /// written there fails here, as one added to [`CopyTally`] does.
    #[test]
    fn a_timing_and_the_tally_are_written_as_they_write_themselves_whatever_they_hold_beside() {
        use crate::rng::{Rng, SplitMix64};
        let none = Map::new();
        let keys = Map::from_iter([("later".to_string(), serde_json::json!(1))]);
        let inside = Map::from_iter([("laterInside".to_string(), serde_json::json!([2]))]);
        let mut rng = SplitMix64::new(0x000b_17e5);
        let speed =
            |rng: &mut SplitMix64| (rng.f64() < 0.7).then(|| rng.usize_in(50, 450) as f64 / 10.0);
        for _ in 0..2_000 {
            let ends: Vec<u32> = (0..rng.usize_in(0, 5))
                .map(|end| end as u32 * 250)
                .collect();
            let timing = SessionTiming {
                time_to_complete_ms: rng.usize_in(0, 9_000) as f64 / 4.0,
                char_wpm: speed(&mut rng),
                effective_wpm: speed(&mut rng),
                sends: rng.usize_in(1, 4) as u32,
                char_times: (rng.f64() < 0.7).then(|| CharTimes {
                    keys: ends.iter().map(|end| Some(end + 300)).collect(),
                    corrected: (0..rng.usize_in(0, 1)).collect(),
                    ends,
                    latency_ms: rng.usize_in(0, 200) as u32,
                    box_open: rng.f64() < 0.5,
                }),
                untimed: [None, Some(Untimed::HeldUp), Some(Untimed::Paused)][rng.usize_in(0, 2)],
            };
            let own = serde_json::to_string(&timing).unwrap();
            let alone = TimingOnDisk::of(&timing, &none, &none);
            assert_eq!(serde_json::to_string(&alone).unwrap(), own);
            let with = TimingOnDisk::of(&timing, &keys, &inside);
            let with = serde_json::to_string(&with).unwrap();
            let Some(times) = &timing.char_times else {
                assert_eq!(with, format!("{},\"later\":1}}", &own[..own.len() - 1]));
                continue;
            };
            let times = serde_json::to_string(times).unwrap();
            let times_with = format!("{},\"laterInside\":[2]}}", &times[..times.len() - 1]);
            let own = own.replacen(&times, &times_with, 1);
            assert_eq!(with, format!("{},\"later\":1}}", &own[..own.len() - 1]));
        }

        // Every key a timing reads, written where it holds a value.
        let mut session = SessionResult::empty_for_test();
        session.groups = vec![GroupResult::default()];
        session.group_timings = vec![SessionTiming {
            time_to_complete_ms: 1_200.0,
            char_wpm: Some(26.0),
            effective_wpm: Some(20.0),
            sends: 2,
            char_times: Some(CharTimes {
                ends: vec![300],
                keys: vec![Some(550)],
                corrected: vec![0],
                latency_ms: 40,
                box_open: true,
            }),
            untimed: Some(Untimed::Paused),
        }];
        session.unread.timings = vec![keys.clone()];
        session.unread.char_times = vec![inside.clone()];
        let written = serde_json::to_value(&session).unwrap();
        let mut timing: Vec<&str> = written["groupTimings"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .filter(|key| !keys.contains_key(*key))
            .collect();
        let mut read = keys_read::<SessionTiming>().to_vec();
        timing.sort_unstable();
        read.sort_unstable();
        assert_eq!(timing, read, "every key a timing reads, written");

        // The tally, every field of it set, written as it writes itself.
        let tally = CopyTally {
            sent: BTreeMap::from([
                (
                    'K',
                    LetterAccuracy {
                        correct: 2,
                        total: 3,
                    },
                ),
                (
                    'M',
                    LetterAccuracy {
                        correct: 1,
                        total: 1,
                    },
                ),
            ]),
            inserted: BTreeMap::from([('X', 1)]),
        };
        let mut session = SessionResult::empty_for_test();
        let none_inserted = CopyTally {
            inserted: BTreeMap::new(),
            ..tally.clone()
        };
        for tally in [tally, none_inserted] {
            session.tally = tally.clone();
            session.unread.letters = BTreeMap::new();
            let own = serde_json::to_string(&tally).unwrap();
            let own = &own[1..own.len() - 1];
            let written = serde_json::to_string(&session).unwrap();
            assert!(
                written.contains(&format!(",{own},\"avgResponseMs\"")),
                "{written}"
            );
            // A letter's own keys first, and none for a letter not tallied.
            session.unread.letters = BTreeMap::from([('K', inside.clone()), ('Z', keys.clone())]);
            let written = serde_json::to_string(&session).unwrap();
            let own = own.replacen(
                r#""K":{"correct":2,"total":3}"#,
                r#""K":{"correct":2,"total":3,"laterInside":[2]}"#,
                1,
            );
            assert!(
                written.contains(&format!(",{own},\"avgResponseMs\"")),
                "{written}"
            );
        }
    }

    /// A value under a key this build reads that it cannot read, a later
    /// build's reason for a group going untimed or a shape of its times of
    /// its own, reads as none, never as a session lost, and is written back
    /// as it was, as any key this build does not read is. It used to be
    /// dropped as the session was read, and so lost from the history once
    /// the session was written again, by a restore or a sync.
    #[test]
    fn a_value_a_later_build_wrote_under_a_known_key_is_written_back_as_it_was() {
        let mut written = SessionResult::empty_for_test();
        written.groups = vec![GroupResult::default(); 2];
        written.group_timings = vec![SessionTiming::default(); 2];
        let mut later = serde_json::to_value(&written).unwrap();
        later["groupTimings"][0]["untimed"] = serde_json::json!("cutShort");
        later["groupTimings"][1]["charTimes"] = serde_json::json!({ "at": [1, 2] });
        let read: SessionResult = serde_json::from_value(later.clone()).unwrap();
        assert_eq!(read.group_timings, written.group_timings, "read as none");
        assert_eq!(serde_json::to_value(&read).unwrap(), later);
        let again: SessionResult =
            serde_json::from_value(serde_json::to_value(&read).unwrap()).unwrap();
        assert_eq!(again, read, "the same, read again");
    }

    /// A value this build could not read under a key a timing reads
    /// leniently goes back as it was only while the timing holds none of its
    /// own there: once it does, as a restore fills in times an older build
    /// dropped, its own is written in the other's place, and read back. Both
    /// used to be written, the key twice, and the session was read as no
    /// session at all, by this build or any other.
    #[test]
    fn a_timings_own_value_is_written_in_place_of_one_it_could_not_read() {
        let mut written = SessionResult::empty_for_test();
        written.groups = vec![GroupResult::default(); 2];
        written.group_timings = vec![SessionTiming::default(); 2];
        let mut later = serde_json::to_value(&written).unwrap();
        later["groupTimings"][0]["charTimes"] = serde_json::json!({ "at": [1, 2] });
        later["groupTimings"][1]["untimed"] = serde_json::json!("cutShort");
        let mut read: SessionResult = serde_json::from_value(later).unwrap();
        read.group_timings[0].char_times = Some(CharTimes {
            ends: vec![300],
            keys: vec![Some(550)],
            corrected: Vec::new(),
            latency_ms: 40,
            box_open: true,
        });
        read.group_timings[1].untimed = Some(Untimed::Paused);
        // Written as text, as a store writes it: read back as a map, a key
        // written twice would be read once.
        let text = serde_json::to_string(&read).unwrap();
        let back: SessionResult = serde_json::from_str(&text).expect("reads back");
        assert_eq!(back.group_timings, read.group_timings);
        assert_eq!(back.unread, UnreadKeys::default(), "the other let go of");
    }

    /// A session a later build stored in a format this build does not
    /// read, as it says ([`SESSION_FORMAT`]), reads as no session at all,
    /// however much of it this build's reader would take: read as one, it
    /// would be shown, scored and written back as this build makes it, and
    /// what the later format means lost. One that held every key this
    /// build reads was read as a session, its format carried as a key not
    /// read.
    #[test]
    fn a_session_in_a_later_format_is_read_as_no_session() {
        let mut stored = serde_json::to_value(SessionResult::empty_for_test()).unwrap();
        stored["format"] = serde_json::json!(SESSION_FORMAT + 1);
        let later = stored.to_string();
        assert!(
            serde_json::from_str::<SessionResult>(&later).is_err(),
            "read as a session: {later}"
        );
        stored["format"] = serde_json::json!(SESSION_FORMAT);
        let own = stored.to_string();
        assert!(serde_json::from_str::<SessionResult>(&own).is_ok(), "{own}");
    }

    /// Every session says the format it is stored in, once, first, so that
    /// a later build's is told from one that is damaged. It is a key the
    /// session reads, never carried as one it does not ([`UnreadKeys`]), so
    /// it is written once however the session was stored: by this build;
    /// by an older one, which wrote none; or by one that carried this
    /// build's along as a key it did not know, written at the end. Written
    /// twice, a key makes no session of the record, in any build. And a
    /// session reads the same whatever its record says of its format, as
    /// two records of one session are told by what they hold.
    #[test]
    fn every_session_says_its_format_once() {
        let session = SessionResult::empty_for_test();
        let written = serde_json::to_string(&session).unwrap();
        let says = format!("\"format\":{SESSION_FORMAT}");
        assert!(
            written.starts_with(&format!("{{{says},\"date\":")),
            "{written}"
        );
        assert_eq!(written.matches("\"format\"").count(), 1, "{written}");
        let older = written.replacen(&format!("{says},"), "", 1);
        let carried = format!("{},{says}}}", older.strip_suffix('}').unwrap());
        for stored in [&written, &older, &carried] {
            let read: SessionResult = serde_json::from_str(stored).unwrap();
            assert_eq!(read, session, "{stored}");
            assert!(read.unread.session.is_empty(), "carried: {stored}");
            assert_eq!(serde_json::to_string(&read).unwrap(), written, "{stored}");
        }
    }

    /// Every key a session is written with is a key it reads: the format
    /// ([`SESSION_FORMAT`]), and every key written only where the session
    /// holds a value for it, among them. One it did not read would be
    /// carried along with what it does not ([`UnreadKeys`]), and written a
    /// second time beside its own, and the record read as no session at
    /// all, in any build, as a timing's key read leniently once was
    /// ([`Part::holds`]).
    #[test]
    fn every_key_a_session_is_written_with_is_one_it_reads() {
        let mut session = SessionResult::empty_for_test();
        session.groups = vec![GroupResult {
            sent: "KM".into(),
            received: "KX".into(),
            correct: false,
        }];
        session.group_timings = vec![SessionTiming::default()];
        session.tally.sent.insert(
            'K',
            LetterAccuracy {
                correct: 1,
                total: 1,
            },
        );
        session.tally.inserted.insert('X', 1);
        session.char_set_mode = CharSetMode::Contest;
        session.alphabet_fingerprint = format!("{CONTEST_MARK}cqww");
        session.contest = Some(ContestLog(serde_json::json!({ "qsos": [] })));
        session.length_floor = Some(2);
        session.typing_locked = true;
        let written = serde_json::to_value(&session).unwrap();
        for key in [
            "format",
            "letterAccuracy",
            "inserted",
            "contest",
            "lengthFloor",
            "typingLocked",
        ] {
            assert!(written.get(key).is_some(), "written with {key}: {written}");
        }
        let read: SessionResult = serde_json::from_value(written).unwrap();
        assert!(
            read.unread.session.is_empty(),
            "carried along: {:?}",
            read.unread.session
        );
        assert_eq!(read, session);
    }

    /// Under every key a group or its timing reads leniently, a value this
    /// build could not read is kept as it was read, and gives way to the
    /// part's own once it holds one, as a restore fills in times: the key
    /// is written once, and the session reads back. Every key each part
    /// reads is tried, a key read leniently later among them, with a value
    /// of its own set below. The keys read leniently were each named again
    /// where a part is written ([`Part::holds`]), and one left out there
    /// would have been written twice, the session read as no session at
    /// all, in any build.
    ///
    /// Inside a value a part reads whole, a timing's times and a letter's
    /// entry of the tally, every key the value reads is its own: read as
    /// such, never kept beside it, and one kept beside it all the same, as
    /// a later change might keep one, gives way to the value's own
    /// ([`WithKeys`]): written, it would be written twice, the times read as
    /// none or the session as no session.
    #[test]
    fn a_value_kept_under_any_key_read_leniently_gives_way_to_the_parts_own() {
        // A value of its own under every key each part reads.
        let group = GroupResult {
            sent: "KM".into(),
            received: "KN".into(),
            correct: false,
        };
        let timing = SessionTiming {
            time_to_complete_ms: 1_200.0,
            char_wpm: Some(26.0),
            effective_wpm: Some(20.0),
            sends: 2,
            char_times: Some(CharTimes {
                ends: vec![300],
                keys: vec![Some(550)],
                corrected: vec![0],
                latency_ms: 40,
                box_open: true,
            }),
            untimed: Some(Untimed::Paused),
        };
        let mut own = SessionResult::empty_for_test();
        own.tally = CopyTally::of(&group.sent, &group.received);
        own.groups = vec![group];
        own.group_timings = vec![timing];
        let written = serde_json::to_value(&own).unwrap();
        let parts = [
            ("groups", keys_read::<GroupResult>()),
            ("groupTimings", keys_read::<SessionTiming>()),
        ];
        let unreadable = serde_json::json!({ "shape": ["of", "a", "later", "build"] });
        let mut lenient = Vec::new();
        for (part, keys) in parts {
            assert!(!keys.is_empty(), "the keys {part} reads");
            for key in keys {
                let held = written[part][0].get(key);
                assert!(held.is_some(), "a value of its own under {part} {key}");
            }
            for key in keys {
                let mut later = written.clone();
                later[part][0][key] = unreadable.clone();
                // Read strictly, the key makes no session at all of it.
                let Ok(mut read) = serde_json::from_value::<SessionResult>(later) else {
                    continue;
                };
                lenient.push(*key);
                let unread = &read.unread;
                let kept = if part == "groups" {
                    &unread.groups
                } else {
                    &unread.timings
                };
                let kept = kept.first().and_then(|kept| kept.get(*key));
                assert_eq!(kept, Some(&unreadable), "{part} {key}: kept as read");
                read.groups.clone_from(&own.groups);
                read.group_timings.clone_from(&own.group_timings);
                // Written as text, as a store writes it: read back as a map,
                // a key written twice would be read once.
                let text = serde_json::to_string(&read).unwrap();
                let back: SessionResult = serde_json::from_str(&text)
                    .unwrap_or_else(|err| panic!("{part} {key} written twice: {err}"));
                assert_eq!(back, own, "{part} {key}: its own, the other let go of");
            }
        }
        assert_eq!(lenient, ["charTimes", "untimed"]);

        let inside = [
            ("charTimes", keys_read::<CharTimes>()),
            ("letterAccuracy", keys_read::<LetterAccuracy>()),
        ];
        let read: SessionResult = serde_json::from_value(written.clone()).unwrap();
        assert_eq!(read, own, "every key inside read as its own");
        for (place, keys) in inside {
            assert!(!keys.is_empty(), "the keys {place} reads");
            let value = if place == "charTimes" {
                &written["groupTimings"][0][place]
            } else {
                &written[place]["K"]
            };
            for key in keys {
                let held = value.get(key);
                assert!(held.is_some(), "a value of its own under {place} {key}");
                let mut kept = read.clone();
                let beside = Map::from_iter([(key.to_string(), unreadable.clone())]);
                if place == "charTimes" {
                    kept.unread.char_times = vec![beside];
                } else {
                    kept.unread.letters.insert('K', beside);
                }
                // Written as text, as a store writes it.
                let text = serde_json::to_string(&kept).unwrap();
                let back: SessionResult = serde_json::from_str(&text)
                    .unwrap_or_else(|err| panic!("{place} {key} written twice: {err}"));
                assert_eq!(back, own, "{place} {key}: its own, the other let go of");
            }
        }
    }

    /// With adaptive group size drawing the lengths, a group is sent long on
    /// purpose, and the characters lost off its end are the length's: each
    /// character's tally leaves them out, as auto level does, while what was
    /// misheard still counts, and a group with nothing typed is its first
    /// character missed. The session's own accuracy is scored as ever, and
    /// the shortest length is saved with it, so the history reads it the
    /// same way. With 2 to 8 characters, "KMR" for "KMRSU" used to count
    /// S and U as misses, and every character came to look unmastered.
    #[test]
    fn a_lost_end_the_length_answers_for_is_no_miss_of_its_characters() {
        let mut settings = TrainingSettings::default();
        settings.curriculum.char_set_mode = CharSetMode::Koch;
        settings.curriculum.adaptive_group_size = true;
        settings.curriculum.min_group_size = 2;
        settings.curriculum.max_group_size = 8;
        let copies = [
            ("KMRSU", "KMR", 400),
            ("KMRSU", "KXRSU", 400),
            ("KMRSU", "", 400),
        ];
        let adaptive = result(&answered(settings.clone(), &copies));
        assert_eq!(adaptive.length_floor, Some(2));
        assert!(
            (adaptive.accuracy - 7.0 / 15.0).abs() < 1e-9,
            "scored as ever"
        );
        let letters = adaptive.letter_accuracy();
        let tally = |c: char| letters.get(&c).map(|l| (l.correct, l.total));
        assert_eq!(tally('K'), Some((2, 3)), "the blank is its first missed");
        assert_eq!(tally('M'), Some((1, 2)), "a mishearing still counts");
        assert_eq!(tally('S'), Some((1, 1)), "the lost end does not");
        assert_eq!(tally('U'), Some((1, 1)));

        let back: SessionResult =
            serde_json::from_value(serde_json::to_value(&adaptive).unwrap()).unwrap();
        assert_eq!(back.letter_accuracy(), adaptive.letter_accuracy());

        // With the length fixed, the lost end is every one a miss.
        settings.curriculum.adaptive_group_size = false;
        let fixed = result(&answered(settings, &copies));
        assert_eq!(fixed.length_floor, None);
        let json = serde_json::to_value(&fixed).unwrap();
        assert!(json.get("lengthFloor").is_none(), "older builds read it");
        assert_eq!(fixed.letter_accuracy().get(&'S').map(|l| l.total), Some(3));
    }

    /// Older saves carry fields this version no longer writes, and lack ones
    /// it added. Both still load.
    #[test]
    fn legacy_session_json_fills_new_fields() {
        let timing: SessionTiming =
            serde_json::from_str(r#"{"timeToCompleteMs":1,"perCharMs":1}"#).unwrap();
        assert_eq!(timing.char_wpm, None);
        let raw = r#"{
            "date":"2026-01-01","timestamp":1,"startedAt":0,"finishedAt":1,
            "groups":[],"groupTimings":[],"accuracy":1,
            "letterAccuracy":{"K":{"correct":1,"total":2}},
            "alphabetSize":0,"avgResponseMs":0,"totalChars":0,
            "effectiveAlphabetSize":0,"score":0,"kochLevel":3
        }"#;
        let result: SessionResult = serde_json::from_str(raw).unwrap();
        assert_eq!(
            result.tally.sent.get(&'K'),
            Some(&crate::alignment::LetterAccuracy {
                correct: 1,
                total: 2
            })
        );
        assert!(result.tally.inserted.is_empty());
        assert_eq!(result.level, 3);
        assert_eq!(result.digits_level, 1);
        assert_eq!(result.char_set_mode, CharSetMode::Koch);
        assert_eq!(result.char_wpm, 18.0);
        assert_eq!(result.effective_wpm, 18.0);
        assert!(result.alphabet_fingerprint.is_empty());

        let json = serde_json::to_value(&result).unwrap();
        for gone in [
            "startedAt",
            "finishedAt",
            "alphabetSize",
            "effectiveAlphabetSize",
            "perCharMs",
        ] {
            assert!(json.get(gone).is_none(), "{gone} is still written");
        }
    }

    /// `SessionResult` as builds before contest mode have it, key for key,
    /// with the character sets they know: what an older build makes of a
    /// session this one writes.
    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BeforeContests {
        date: String,
        timestamp: u64,
        groups: Vec<GroupResult>,
        group_timings: Vec<SessionTiming>,
        accuracy: f64,
        #[serde(flatten)]
        tally: CopyTally,
        avg_response_ms: f64,
        total_chars: u32,
        score: f64,
        #[serde(alias = "kochLevel", default = "session_level_default")]
        level: u32,
        #[serde(default = "session_level_default")]
        digits_level: u32,
        #[serde(default)]
        char_set_mode: ModeBeforeContests,
        #[serde(default = "session_wpm_default")]
        char_wpm: f64,
        #[serde(default = "session_wpm_default")]
        effective_wpm: f64,
        #[serde(default)]
        alphabet_fingerprint: String,
    }

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum ModeBeforeContests {
        #[default]
        #[serde(alias = "custom")]
        Koch,
        Digits,
        Mixed,
        Callsign,
        Words,
    }

    /// A contest run as a later build records one: a call and its number as
    /// groups, the mark, and a log.
    fn contest_run() -> SessionResult {
        let timing = SessionTiming {
            time_to_complete_ms: 900.0,
            char_wpm: Some(26.0),
            effective_wpm: Some(26.0),
            sends: 1,
            ..SessionTiming::default()
        };
        SessionResult {
            groups: vec![
                GroupResult {
                    sent: "K5XYZ".into(),
                    received: "K5XYZ".into(),
                    correct: true,
                },
                GroupResult {
                    sent: "TT7".into(),
                    received: "TT1".into(),
                    correct: false,
                },
            ],
            group_timings: vec![timing.clone(), timing],
            char_set_mode: CharSetMode::Contest,
            level: 2,
            alphabet_fingerprint: "contest:wpx".into(),
            contest: Some(ContestLog(serde_json::json!({
                "v": 1,
                "kind": "wpx",
                "qsos": [{ "t": 61_000, "h": 58_400, "g": 2, "nr": 1 }],
            }))),
            ..SessionResult::empty_for_test()
        }
    }

    /// A run goes to disk as a callsign session, with its mark and its log,
    /// and comes back as the run it was.
    #[test]
    fn a_contest_run_is_written_as_a_callsign_session_with_its_mark_and_log() {
        let run = contest_run();
        let json = serde_json::to_value(&run).unwrap();
        assert_eq!(json["charSetMode"], "callsign");
        assert_eq!(json["alphabetFingerprint"], "contest:wpx");
        assert_eq!(
            Some(&json["contest"]),
            run.contest.as_ref().map(|log| &log.0)
        );
        let back: SessionResult = serde_json::from_value(json).unwrap();
        assert_eq!(back, run);

        // Callsign practice is still callsign practice, and writes no log.
        let mut calls = SessionResult::empty_for_test();
        calls.char_set_mode = CharSetMode::Callsign;
        calls.alphabet_fingerprint = "callsign".into();
        let json = serde_json::to_value(&calls).unwrap();
        assert!(json.get("contest").is_none());
        let back: SessionResult = serde_json::from_value(json).unwrap();
        assert_eq!(back.char_set_mode, CharSetMode::Callsign);
    }

    /// A build that knows no contests keeps a run as callsign practice, and
    /// drops its log the next time it saves. The mark it keeps is what makes
    /// the session a run again after an upgrade.
    #[test]
    fn a_build_before_contests_keeps_a_run_and_its_mark_brings_it_back() {
        let written = serde_json::to_value(contest_run()).unwrap();
        let older: BeforeContests =
            serde_json::from_value(written.clone()).expect("an older build reads a run");
        assert_eq!(older.char_set_mode, ModeBeforeContests::Callsign);
        assert_eq!(older.groups, contest_run().groups);

        let stripped = serde_json::to_value(&older).unwrap();
        assert!(
            stripped.get("contest").is_none(),
            "the older build drops the log"
        );
        assert_eq!(stripped["alphabetFingerprint"], "contest:wpx");
        let back: SessionResult = serde_json::from_value(stripped).unwrap();
        assert_eq!(back.char_set_mode, CharSetMode::Contest);
        assert_eq!(back.contest, None);
        assert_eq!(back.groups, contest_run().groups);

        // Written under a name of its own, the run would have cost the
        // older build the whole session.
        let mut named = written;
        named["charSetMode"] = serde_json::json!("contest");
        assert!(serde_json::from_value::<BeforeContests>(named).is_err());
    }

    /// A log this version cannot read, an empty one or a later layout, still
    /// marks a run, and goes back to disk exactly as it was read.
    #[test]
    fn a_log_this_version_cannot_read_goes_back_as_it_was_read() {
        for log in [
            serde_json::json!({}),
            serde_json::json!({
                "v": 2,
                "contestKind": "wpx",
                "operators": 2,
                "log": [
                    { "at": 61.5, "copied": ["K5XYZ", "TT7"], "drift": -0.1, "note": null },
                    { "at": 1e300, "copied": [], "serial": 18_446_744_073_709_551_615u64 },
                ],
            }),
        ] {
            let mut written = serde_json::to_value(SessionResult::empty_for_test()).unwrap();
            written["charSetMode"] = serde_json::json!("callsign");
            written["contest"] = log.clone();
            let read: SessionResult = serde_json::from_value(written.clone()).unwrap();
            assert_eq!(read.char_set_mode, CharSetMode::Contest, "{log}");
            assert_eq!(serde_json::to_value(&read).unwrap(), written);
        }
    }

    /// Every mode a group session runs in is the mode it is recorded as.
    #[test]
    fn a_group_session_records_the_mode_it_ran_in() {
        for mode in CharSetMode::ALL
            .into_iter()
            .filter(|mode| *mode != CharSetMode::Contest)
        {
            let mut settings = TrainingSettings::default();
            settings.curriculum.char_set_mode = mode;
            let recorded = result(&answered(settings, &[("KM", "KM", 400)]));
            assert_eq!(recorded.char_set_mode, mode);
            assert_eq!(recorded.contest, None);
            let json = serde_json::to_value(&recorded).unwrap();
            let back: SessionResult = serde_json::from_value(json).unwrap();
            assert_eq!(back, recorded);
        }
    }

    /// Should a group session ever run in Contest mode, it is filed as the
    /// callsign practice it was; every other mode is filed as itself.
    #[test]
    fn a_group_session_is_never_recorded_as_a_contest_run() {
        for mode in CharSetMode::ALL {
            let recorded = recorded_mode(mode);
            assert_ne!(recorded, CharSetMode::Contest);
            if mode != CharSetMode::Contest {
                assert_eq!(recorded, mode);
            }
        }
        assert_eq!(recorded_mode(CharSetMode::Contest), CharSetMode::Callsign);
    }

    /// A contest run is only ever recorded by its own machine, with its log,
    /// so a group session run in Contest mode is a bug a debug build says
    /// out loud.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a contest run recorded as a group session")]
    fn a_debug_build_says_when_a_group_session_ran_as_a_contest() {
        let mut settings = TrainingSettings::default();
        settings.curriculum.char_set_mode = CharSetMode::Contest;
        result(&answered(settings, &[("K5XYZ", "K5XYZ", 400)]));
    }

    #[test]
    fn a_monotonic_moment_never_runs_backwards() {
        assert_eq!(MonoMs(1_500).since(MonoMs(1_000)), 500);
        assert_eq!(MonoMs(1_000).since(MonoMs(1_500)), 0);
        assert_eq!(MonoMs(u64::MAX).plus(5), MonoMs(u64::MAX));
    }

    /// A session stamped ahead of the clock is taken as finished just
    /// after the latest one that was not, on its day, keeping its place
    /// among any others stamped ahead; with nothing to put it after, or as
    /// many stamped ahead as not, it is left as stamped, and a settled
    /// history settles to itself.
    #[test]
    fn a_session_stamped_ahead_of_the_clock_settles_after_the_latest() {
        let at = |timestamp: u64, date: &str| SessionResult {
            timestamp,
            date: date.into(),
            ..SessionResult::empty_for_test()
        };
        let read = |history: &[SessionResult]| -> Vec<(u64, String)> {
            history
                .iter()
                .map(|session| (session.timestamp, session.date.clone()))
                .collect()
        };
        let now = 1_000;
        let mut history = vec![
            at(100, "2026-10-28"),
            at(50_000, "2027-10-30"),
            at(400, "2026-10-29"),
            at(40_000, "2027-10-29"),
            at(250, "2026-10-28"),
        ];
        settle_clock_ahead(&mut history, now);
        let day = |timestamp: u64, date: &str| (timestamp, date.to_string());
        assert_eq!(
            read(&history),
            [
                day(100, "2026-10-28"),
                day(250, "2026-10-28"),
                day(400, "2026-10-29"),
                day(401, "2026-10-29"),
                day(402, "2026-10-29"),
            ]
        );
        let settled = history.clone();
        settle_clock_ahead(&mut history, now + 5);
        assert_eq!(history, settled);

        let mut all_ahead = vec![at(5_000, "2027-01-01")];
        settle_clock_ahead(&mut all_ahead, now);
        assert_eq!(all_ahead[0].timestamp, 5_000);
    }

    /// A clock set behind leaves the history as stamped: with one session
    /// finished while it was, and every real one after it, the clock is
    /// the odd one out, not the history, and no session is moved onto
    /// that one session's day; nor with as many on each side.
    #[test]
    fn a_clock_set_behind_settles_nothing() {
        let at = |timestamp: u64, date: &str| SessionResult {
            timestamp,
            date: date.into(),
            ..SessionResult::empty_for_test()
        };
        let now = 1_000;
        let stamped = vec![
            at(900, "2000-01-01"),
            at(40_000, "2026-10-28"),
            at(50_000, "2026-10-29"),
            at(60_000, "2026-10-30"),
        ];
        let mut history = stamped.clone();
        settle_clock_ahead(&mut history, now);
        assert_eq!(history, stamped);
        let even = vec![at(900, "2000-01-01"), at(40_000, "2026-10-28")];
        let mut history = even.clone();
        settle_clock_ahead(&mut history, now);
        assert_eq!(history, even);
    }

    /// A history of ten thousand sessions, each as the store keeps it:
    /// twenty groups of five characters, each group timed character by
    /// character, and a tally of twenty-six letters.
    fn a_long_history() -> Vec<SessionResult> {
        let letters: Vec<char> = ('A'..='Z').collect();
        (0..10_000_u32)
            .map(|at| {
                let mut session = SessionResult::empty_for_test();
                session.timestamp = 1_700_000_000_000 + u64::from(at) * 600_000;
                session.date = format!("2026-{:02}-{:02}", 1 + at % 12, 1 + at % 28);
                session.alphabet_fingerprint = letters.iter().collect();
                session.char_set_mode = CharSetMode::Mixed;
                session.char_wpm = 25.0;
                session.effective_wpm = 18.0;
                for group in 0..20_u32 {
                    let sent: String = (0..5)
                        .map(|place| letters[((at * 7 + group * 5 + place) % 26) as usize])
                        .collect();
                    let mut received = sent.clone();
                    if (at + group) % 4 == 0 {
                        received.replace_range(2..3, "E");
                    }
                    session.tally.add(&sent, &received);
                    session.groups.push(GroupResult {
                        correct: sent == received,
                        sent,
                        received,
                    });
                    let ends: Vec<u32> = (1..=5).map(|end| end * 260 + group).collect();
                    session.group_timings.push(SessionTiming {
                        time_to_complete_ms: 1_234.5 + f64::from(group),
                        char_wpm: Some(25.0),
                        effective_wpm: Some(18.0),
                        sends: 1,
                        char_times: Some(CharTimes {
                            keys: ends.iter().map(|end| Some(end + 410)).collect(),
                            ends,
                            corrected: Vec::new(),
                            latency_ms: 40,
                            box_open: true,
                        }),
                        untimed: None,
                    });
                }
                session.score = session.points();
                session
            })
            .collect()
    }

    /// How long a history of ten thousand sessions takes to read and to
    /// write, each session as the store keeps it ([`a_long_history`]): the
    /// median and the least of fifteen rounds, each over all of them. Run by
    /// hand, in release, to compare a change to the reader or the writer with
    /// the build before it:
    /// `cargo test -p cw-core --release --lib -- --ignored --nocapture reading_a_long_history`.
    #[test]
    #[ignore = "a measurement, run by hand"]
    fn reading_a_long_history_takes_as_long_as_before() {
        use std::hint::black_box;
        use std::time::{Duration, Instant};
        let history = a_long_history();
        let stored: Vec<String> = history
            .iter()
            .map(|session| serde_json::to_string(session).unwrap())
            .collect();
        let bytes: usize = stored.iter().map(String::len).sum();
        let rounds = |each: &dyn Fn()| {
            let mut took: Vec<Duration> = (0..15)
                .map(|_| {
                    let began = Instant::now();
                    each();
                    began.elapsed()
                })
                .collect();
            took.sort();
            (took[took.len() / 2], took[0])
        };
        let (read, read_least) = rounds(&|| {
            for text in &stored {
                black_box(serde_json::from_str::<SessionResult>(black_box(text)).unwrap());
            }
        });
        let (write, write_least) = rounds(&|| {
            for session in &history {
                black_box(serde_json::to_string(black_box(session)).unwrap());
            }
        });
        println!(
            "{} sessions, {bytes} bytes: read {read:?} (least {read_least:?}), \
             write {write:?} (least {write_least:?})",
            history.len()
        );
        let back: SessionResult = serde_json::from_str(&stored[0]).unwrap();
        assert_eq!(back, history[0], "read back as written");
    }
}
