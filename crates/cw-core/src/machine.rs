//! Pure session state machine. The UI runtime applies [`SessionEffect`]s; this
//! module never sleeps, plays audio, or touches Dioxus.
//!
//! The machine owns everything a session decides: which group comes next
//! (through its [`GroupSource`]), what a timer running out means, and what
//! the sampler learns from each answer. The runtime only plays, waits, and
//! reports back.

use crate::recognition::Keys;
use crate::session::{
    Answered, GroupSession, MonoMs, PauseWhy, SendStart, SessionId, SessionPhase,
    answer_length_matches,
};
use crate::settings::TrainingSettings;
use crate::timing::{compute_after_group_gap_ms, compute_group_gap_for_wpm};

pub const AUTO_CONFIRM_DELAY_MS: u32 = 300;

/// One step of the count down before the first group, or after Resume.
pub const COUNTDOWN_STEP_MS: u32 = 1_000;

/// How long the answer to a missed group is shown before the group is sent
/// once more ([`SessionPhase::Review`]): time to find what went wrong, so
/// the ear knows what to listen for.
pub const REVIEW_READ_MS: u32 = 1_000;

/// How many times a group is sent again for a send some of whose
/// characters went unheard. Past that, such a send counts as heard: a
/// stream that kept skipping would send the group for ever, and with
/// typing locked while sending, never let it be answered.
pub const MAX_SENT_AGAIN: u32 = 2;

/// Where a session's groups come from, and where what was copied of them
/// goes back to.
pub trait GroupSource {
    /// The next group to send, never empty, and how many times to send it
    /// before the answer window opens.
    fn next_group(&mut self, settings: &TrainingSettings) -> (String, u32);
    /// A group the user has just answered.
    fn learn(&mut self, answered: Answered<'_>);
    /// The character and effective speed to send the group just drawn at,
    /// if the source chooses it. Otherwise the station sending it does.
    fn next_speed(&mut self, _settings: &TrainingSettings) -> Option<(f64, f64)> {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    /// A send of the group has started, on each attempt, retries too: its
    /// speeds, and when its characters go to the output.
    PlaybackStarted {
        index: usize,
        start: SendStart,
    },
    /// A send played to its end.
    PlaybackEnded {
        index: usize,
        duration_sec: f64,
    },
    /// A send of the group was held up on its way, its audio parked or its
    /// clock fallen behind, however it ended: it went out later than
    /// planned, and a first send so cannot be timed from.
    PlaybackHeldUp {
        index: usize,
    },
    /// Some of the send of the group playing went unheard, `from_sec` to
    /// `until_sec` after its first sample: the browser fell so far behind
    /// its audio clock that it skipped it. Said as soon as it is found,
    /// before the send ends, and again should more of it go. A skip that
    /// lost a character makes the send no hearing of the group, however it
    /// ends, and a first send so cannot be timed from, as one held up
    /// cannot; once it ends the group is sent again ([`MAX_SENT_AGAIN`]
    /// times at most), with no count down and the box as it is while the
    /// group is sent: just the lost send, once the group has been heard
    /// whole, or else from the start. One that lost none, in the quiet
    /// around the characters or a sliver of an onset, changes nothing: what
    /// follows a skip plays on its planned time, so every character it
    /// sent is timed as ever.
    PlaybackMissed {
        index: usize,
        from_sec: f64,
        until_sec: f64,
    },
    /// The send stopped before it finished — the audio failed after every
    /// retry, or something stopped it from outside. Either way the session
    /// pauses, as a run does: its sound comes back from the tap on Resume,
    /// which sends the group again from the start.
    PlaybackStopped {
        index: usize,
    },
    /// What the box for `index` holds, and when each of its characters
    /// went in ([`crate::KeyLog`]): none where it cannot be timed.
    Input {
        index: usize,
        text: String,
        keys: Keys<MonoMs>,
    },
    Confirm,
    /// Nobody can hear the session for now — the page went out of sight —
    /// so it holds where it is rather than send groups to no one and close
    /// their answers empty.
    Pause,
    /// You asked the session to hold, with the system's Back: it holds as
    /// for [`Self::Pause`], and says it was you.
    Hold,
    /// Carry on from a pause: a group partly sent goes out again from the
    /// start, after the count down the settings ask for; one sent in full is
    /// waited on again, with a fresh answer window.
    Resume,
    /// A timer the machine started has run out. What it was for is the
    /// machine's to remember; a timer it has since forgotten is ignored.
    TimerFired {
        id: u64,
    },
    FinishNow,
    Abort,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionEffect {
    Play {
        index: usize,
        text: String,
    },
    StopAudio,
    /// Stop everything the session plays, the band too, and give the audio
    /// back: a paused session plays nothing, and lets the output sleep.
    /// [`SessionEvent::Resume`] comes with the audio claimed afresh.
    ReleaseAudio,
    /// Send [`SessionEvent::TimerFired`] with this id once `ms` have passed.
    StartTimer {
        id: u64,
        ms: u32,
    },
    PersistAndShowResults,
    AbortToHome,
}

/// How an event closes the answer to the group being copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerClose {
    /// Whatever is entered by now is the answer: Confirm, End session, the
    /// answer window running out.
    Deadline,
    /// Auto-confirm: the answer reached full length a moment ago and has sat
    /// still since. Anything still being entered means it has not.
    Settled,
    /// The answer window running out on an answer nobody has begun. It
    /// moves on from a group that was not copied at all, and never from one
    /// being answered: a pause to think is not a character skipped. Anything
    /// still being entered means it has begun.
    Unbegun,
}

/// What the phase's timer is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhaseTimer {
    /// The word space between two sends, or the pause before the next group.
    Gap,
    /// The answer window closing.
    AnswerWindow,
    /// One second of the count down before the first group, or after
    /// Resume.
    Countdown,
    /// The pause before a group whose first send went in part unheard goes
    /// out again from the start.
    Again,
    /// The time to read the answer to a missed group before it is sent once
    /// more.
    Review,
}

/// What a paused session goes on with once it is resumed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resume {
    /// Send group `index`, from the start, after the count down.
    Send(usize),
    /// Wait again for the answer to group `index`, sent in full already.
    Answer(usize),
}

/// How long after a group starts an empty Enter is taken for one meant for
/// the group before it — a key held down and repeating, or a second press
/// that lands after the short gap between groups — rather than a skip. So is
/// one this soon after a missed group is shown: the answer closed by itself
/// as it was pressed.
pub const EMPTY_CONFIRM_GUARD_MS: u64 = 600;

/// An answer that reached its group's length, waiting a moment in case the
/// user is still typing.
#[derive(Clone, Debug, PartialEq)]
struct PendingConfirm {
    id: u64,
    index: usize,
    value: String,
}

#[derive(Clone, Debug)]
pub struct SessionMachine<S> {
    session: GroupSession,
    source: S,
    next_timer_id: u64,
    phase_timer: Option<(u64, PhaseTimer)>,
    auto_confirm: Option<PendingConfirm>,
    /// Sends still owed for the group being played, including the one in flight.
    repeats_left: u32,
    /// Audio time already spent on this group: every send plus the gaps between them.
    group_elapsed_ms: u64,
    /// Something has been typed into the group being answered, so the answer
    /// window no longer closes it: it waits for the answer to be finished,
    /// or for Enter.
    answer_begun: bool,
    /// The group the count down leads to: the first, or the one a paused
    /// session goes on with.
    countdown_to: usize,
    /// What a paused session goes on with, and since when it has been
    /// paused; none unless it is paused.
    resume: Option<(Resume, MonoMs)>,
    /// Some of the characters of the send in flight went unheard
    /// ([`SessionEvent::PlaybackMissed`]): once it ends, the group is sent
    /// again.
    missed: bool,
    /// The send in flight as it started: where its characters fall, what a
    /// skip in it is weighed against. None before it says so.
    sending: Option<SendStart>,
    /// Since when the missed group just answered is shown.
    review_from: MonoMs,
    /// The last group sent once more to be reviewed. What its sends say from
    /// then on is said of that send, and changes nothing of how the group
    /// was timed.
    reviewed: Option<usize>,
}

impl<S: GroupSource> SessionMachine<S> {
    /// Start a session: draw its first group, and send it once the count
    /// down the settings ask for has run — at once, if they ask for none.
    pub fn start(
        session_id: SessionId,
        now: MonoMs,
        settings: TrainingSettings,
        mut source: S,
    ) -> (Self, Vec<SessionEffect>) {
        let groups = settings.curriculum.num_groups.max(1) as usize;
        let countdown = settings.playback.countdown_sec;
        let (text, repeats) = source.next_group(&settings);
        let speed = source.next_speed(&settings);
        let mut session = GroupSession::new(session_id, groups, settings);
        session.set_group(0, text, repeats);
        session.set_group_speed(0, speed);
        let mut machine = Self {
            repeats_left: session.group_repeats(0),
            session,
            source,
            next_timer_id: 1,
            phase_timer: None,
            auto_confirm: None,
            group_elapsed_ms: 0,
            answer_begun: false,
            countdown_to: 0,
            resume: None,
            missed: false,
            sending: None,
            review_from: now,
            reviewed: None,
        };
        let effects = if countdown == 0 {
            machine.begin_group(0, now)
        } else {
            machine.set_phase(SessionPhase::Countdown {
                remaining: countdown,
            });
            vec![machine.start_phase_timer(PhaseTimer::Countdown, COUNTDOWN_STEP_MS)]
        };
        (machine, effects)
    }

    pub fn session(&self) -> &GroupSession {
        &self.session
    }

    pub fn phase(&self) -> SessionPhase {
        self.session.phase()
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self.phase(), SessionPhase::Finished | SessionPhase::Aborted)
    }

    fn set_phase(&mut self, phase: SessionPhase) {
        self.session.set_phase(phase);
    }

    fn start_timer(&mut self, ms: u32) -> (u64, SessionEffect) {
        let id = self.next_timer_id;
        self.next_timer_id += 1;
        (id, SessionEffect::StartTimer { id, ms })
    }

    fn start_phase_timer(&mut self, timer: PhaseTimer, ms: u32) -> SessionEffect {
        let (id, effect) = self.start_timer(ms);
        self.phase_timer = Some((id, timer));
        effect
    }

    fn cancel_timers(&mut self) {
        self.phase_timer = None;
        self.auto_confirm = None;
    }

    /// Whether, and how, `event` would close the answer to the group being
    /// copied.
    ///
    /// The runtime asks before it applies the event. At a deadline, what the
    /// user has finished entering by then is part of the answer. Auto-confirm
    /// is no deadline: it waits for the answer to sit still, so an entry
    /// still under way puts it off. The answer window closes only an answer
    /// nobody has begun, and an entry under way is one begun. Anything else
    /// — a send ending, a gap — leaves the answer open for more.
    ///
    /// Typing never closes the answer, and must not be made to. Closing it
    /// has the runtime ask the answer box to finish what is entered, and the
    /// box can hand the session what it finishes as an
    /// [`SessionEvent::Input`] from inside that very dispatch. An input that
    /// closed the answer would ask the box to finish again while it is still
    /// finishing, and a UI callback called from inside itself panics: the
    /// app would go down mid-session.
    pub fn closes_answer(&self, event: &SessionEvent) -> Option<AnswerClose> {
        if self.is_terminal() {
            return None;
        }
        match event {
            SessionEvent::Confirm | SessionEvent::FinishNow => Some(AnswerClose::Deadline),
            SessionEvent::TimerFired { id } => {
                if self
                    .auto_confirm
                    .as_ref()
                    .is_some_and(|pending| pending.id == *id)
                {
                    return Some(AnswerClose::Settled);
                }
                let window = matches!(
                    (self.phase_timer, self.phase()),
                    (Some((timer, PhaseTimer::AnswerWindow)), SessionPhase::AwaitingAnswer { .. })
                        if timer == *id
                );
                (window && !self.answer_begun).then_some(AnswerClose::Unbegun)
            }
            SessionEvent::PlaybackStarted { .. }
            | SessionEvent::PlaybackEnded { .. }
            | SessionEvent::PlaybackHeldUp { .. }
            | SessionEvent::PlaybackMissed { .. }
            | SessionEvent::PlaybackStopped { .. }
            | SessionEvent::Input { .. }
            | SessionEvent::Pause
            | SessionEvent::Hold
            | SessionEvent::Resume
            | SessionEvent::Abort => None,
        }
    }

    #[must_use = "the effects are the session's instructions to the runtime"]
    pub fn apply(&mut self, event: SessionEvent, now: MonoMs) -> Vec<SessionEffect> {
        if self.is_terminal() {
            return Vec::new();
        }
        match event {
            SessionEvent::Abort => self.end(false),
            SessionEvent::PlaybackStopped { index } => {
                let review = SessionPhase::Review {
                    index,
                    sounding: true,
                };
                if self.playing_index() != Some(index) && self.phase() != review {
                    return Vec::new();
                }
                self.pause(PauseWhy::Sound, now)
            }
            SessionEvent::PlaybackStarted { index, start } => {
                if self.playing_index() == Some(index) {
                    self.session.start_playback(index, &start);
                    // An attempt tried again after one that failed is heard
                    // afresh.
                    self.missed = false;
                    self.sending = Some(start);
                }
                Vec::new()
            }
            // Of the send that reviews a group, not one it was copied from.
            SessionEvent::PlaybackMissed { index, .. } | SessionEvent::PlaybackHeldUp { index }
                if self.reviewed == Some(index) =>
            {
                Vec::new()
            }
            SessionEvent::PlaybackMissed {
                index,
                from_sec,
                until_sec,
            } => {
                // A skip in the quiet around the characters, or a sliver of
                // an onset, lost nothing: the send is heard as ever.
                let lost = self
                    .sending
                    .as_ref()
                    .is_none_or(|send| send.loses_characters(from_sec, until_sec));
                // Characters of it unheard, a first send is no origin to
                // time the group from, however late the news: answered, or
                // paused, before a poll found the skip.
                if lost {
                    self.session.note_held_up(index);
                }
                if self.playing_index() == Some(index) && lost {
                    // No hearing, however it ends: cut by a pause, typed
                    // along, or sent again.
                    self.session.drop_send(index);
                    self.missed = true;
                }
                Vec::new()
            }
            SessionEvent::PlaybackEnded {
                index,
                duration_sec,
            } => self.playback_ended(index, now, duration_sec),
            // Whenever it comes, the group answered or not: its timing is
            // read once the session is kept.
            SessionEvent::PlaybackHeldUp { index } => {
                self.session.note_held_up(index);
                Vec::new()
            }
            SessionEvent::Input { index, text, keys } => self.input(index, &text, &keys, now),
            SessionEvent::Confirm if self.confirm_too_soon(now) => Vec::new(),
            SessionEvent::Confirm if self.reviewing().is_some() => self.go_on(),
            SessionEvent::Confirm => self.confirm_current(now),
            SessionEvent::Pause => self.pause(PauseWhy::Hidden, now),
            SessionEvent::Hold => self.pause(PauseWhy::You, now),
            SessionEvent::Resume => self.resume(now),
            SessionEvent::TimerFired { id } => self.timer_fired(id, now),
            SessionEvent::FinishNow => self.finish_now(now),
        }
    }

    /// Stop, and either keep the session (`keep`) or throw it away.
    fn end(&mut self, keep: bool) -> Vec<SessionEffect> {
        self.cancel_timers();
        if keep {
            self.set_phase(SessionPhase::Finished);
            vec![
                SessionEffect::StopAudio,
                SessionEffect::PersistAndShowResults,
            ]
        } else {
            self.set_phase(SessionPhase::Aborted);
            vec![SessionEffect::StopAudio, SessionEffect::AbortToHome]
        }
    }

    fn playing_index(&self) -> Option<usize> {
        match self.phase() {
            SessionPhase::Playing { index } => Some(index),
            _ => None,
        }
    }

    /// The missed group being shown and sent once more, if one is.
    fn reviewing(&self) -> Option<usize> {
        match self.phase() {
            SessionPhase::Review { index, .. } => Some(index),
            _ => None,
        }
    }

    /// Send `index` ended at `now`, having lasted `duration_sec`.
    fn playback_ended(
        &mut self,
        index: usize,
        now: MonoMs,
        duration_sec: f64,
    ) -> Vec<SessionEffect> {
        let review = SessionPhase::Review {
            index,
            sounding: true,
        };
        if self.phase() == review {
            return self.go_on();
        }
        if self.playing_index() != Some(index) {
            return Vec::new();
        }
        self.sending = None;
        // Some of its characters unheard, the send is no send heard, and the
        // group is sent again; unless it was answered in full as it played,
        // as a pause leaves a group so, or it has been sent again as often as
        // a group is ([`MAX_SENT_AGAIN`]), when the send counts as heard.
        let answered = self
            .auto_confirm
            .as_ref()
            .is_some_and(|pending| pending.index == index);
        let again = self.session.sent_again(index) < MAX_SENT_AGAIN;
        if std::mem::take(&mut self.missed) && !answered && again {
            return self.send_again(index, duration_sec);
        }
        self.session.note_play_finished(index);
        self.group_elapsed_ms = self
            .group_elapsed_ms
            .saturating_add(played_ms(duration_sec));
        // The send cannot have ended before its audio did, whatever the
        // runtime's clock made of a send that stalled and caught up. An
        // answer after it, in the gap or along the next send, is timed from
        // it.
        let earliest = self
            .session
            .group_start(index)
            .map_or(now, |start| start.plus(self.group_elapsed_ms));
        self.session.end_playback(index, now.max(earliest));
        if self.repeats_left > 1 {
            self.repeats_left -= 1;
            return self.repeat(index);
        }
        self.set_phase(SessionPhase::AwaitingAnswer { index });
        let timeout_ms = (self.session.settings().playback.group_timeout * 1000.0).round() as u32;
        if timeout_ms == 0 {
            return Vec::new();
        }
        vec![self.start_phase_timer(PhaseTimer::AnswerWindow, timeout_ms)]
    }

    fn input(
        &mut self,
        index: usize,
        text: &str,
        keys: &Keys<MonoMs>,
        now: MonoMs,
    ) -> Vec<SessionEffect> {
        let current = match self.phase() {
            SessionPhase::Playing { index }
            | SessionPhase::RepeatGap { index }
            | SessionPhase::AwaitingAnswer { index } => index,
            _ => return Vec::new(),
        };
        if index != current || self.session.input_locked(index) {
            return Vec::new();
        }
        let Some(group) = self.session.group(index) else {
            return Vec::new();
        };
        let previous = group.input().to_string();
        self.session.set_input(index, text, keys);
        let Some(group) = self.session.group(index) else {
            return Vec::new();
        };
        let (sent, value) = (group.sent(), group.input().to_string());
        self.answer_begun |= !value.is_empty();
        let complete = answer_length_matches(sent, &value);
        self.session.mark_answer_complete(index, complete, now);
        if !complete {
            self.auto_confirm = None;
            return Vec::new();
        }
        // The renderer can re-fire Input with the same text on every paint.
        // Restarting the timer then would mean the group never confirms and
        // the next send never starts.
        if self.auto_confirm.is_some() && previous == value {
            return Vec::new();
        }
        let (id, effect) = self.start_timer(AUTO_CONFIRM_DELAY_MS);
        self.auto_confirm = Some(PendingConfirm { id, index, value });
        vec![effect]
    }

    fn timer_fired(&mut self, id: u64, now: MonoMs) -> Vec<SessionEffect> {
        if let Some(pending) = self.auto_confirm.take_if(|pending| pending.id == id) {
            // Only if the answer is still the one that started it, in the
            // group that is still current.
            let unchanged = self.session.current_group() == pending.index
                && self.session.group(pending.index).map(|g| g.input()) == Some(&pending.value);
            return if unchanged {
                self.confirm_current(now)
            } else {
                Vec::new()
            };
        }
        let Some((_, timer)) = self.phase_timer.take_if(|(pending, _)| *pending == id) else {
            return Vec::new();
        };
        match (timer, self.phase()) {
            (PhaseTimer::Gap, SessionPhase::InterGroupGap { next }) => self.begin_group(next, now),
            (PhaseTimer::Gap, SessionPhase::RepeatGap { index }) => {
                self.set_phase(SessionPhase::Playing { index });
                vec![self.play(index)]
            }
            (PhaseTimer::Countdown, SessionPhase::Countdown { remaining }) if remaining > 1 => {
                self.set_phase(SessionPhase::Countdown {
                    remaining: remaining - 1,
                });
                vec![self.start_phase_timer(PhaseTimer::Countdown, COUNTDOWN_STEP_MS)]
            }
            (PhaseTimer::Countdown, SessionPhase::Countdown { .. }) => {
                self.begin_group(self.countdown_to, now)
            }
            (PhaseTimer::Again, SessionPhase::RepeatGap { index }) => self.begin_group(index, now),
            (PhaseTimer::Review, SessionPhase::Review { index, .. }) => {
                self.reviewed = Some(index);
                self.set_phase(SessionPhase::Review {
                    index,
                    sounding: true,
                });
                vec![self.play(index)]
            }
            // An answer under way is waited for, however long the pause in
            // it: only Enter, or the answer reaching its length, closes it.
            (PhaseTimer::AnswerWindow, SessionPhase::AwaitingAnswer { .. })
                if self.answer_begun =>
            {
                Vec::new()
            }
            (PhaseTimer::AnswerWindow, SessionPhase::AwaitingAnswer { .. }) => {
                self.confirm_current(now)
            }
            _ => Vec::new(),
        }
    }

    fn play(&self, index: usize) -> SessionEffect {
        let text = self
            .session
            .group(index)
            .map(|g| g.sent().to_string())
            .unwrap_or_default();
        SessionEffect::Play { index, text }
    }

    /// Answer the current group and teach the source what was copied.
    /// Whether it was answered just now.
    ///
    /// The box being locked — while a group is sent, counting down, or
    /// paused — refuses an answer, unless `finishing`: End session keeps what
    /// was typed before the lock, whenever it is pressed.
    fn record_answer(&mut self, now: MonoMs, finishing: bool) -> bool {
        let index = self.session.current_group();
        if self.session.input_locked(index) && !finishing {
            return false;
        }
        match self.session.confirm(index, now) {
            Some(answered) => {
                self.source.learn(answered);
                true
            }
            None => false,
        }
    }

    fn confirm_current(&mut self, now: MonoMs) -> Vec<SessionEffect> {
        if !self.record_answer(now, false) {
            return Vec::new();
        }
        self.cancel_timers();
        let index = self.session.current_group();
        let next = index + 1;
        if next < self.session.group_count() {
            let (text, repeats) = self.source.next_group(self.session.settings());
            let speed = self.source.next_speed(self.session.settings());
            self.session.set_group(next, text, repeats);
            self.session.set_group_speed(next, speed);
        }
        if self.session.settings().playback.replay_missed && self.session.answered_wrong(index) {
            self.review_from = now;
            self.set_phase(SessionPhase::Review {
                index,
                sounding: false,
            });
            return vec![
                SessionEffect::StopAudio,
                self.start_phase_timer(PhaseTimer::Review, REVIEW_READ_MS),
            ];
        }
        self.go_on()
    }

    /// On from the group just answered: to the next, or, after the last, to
    /// the results.
    fn go_on(&mut self) -> Vec<SessionEffect> {
        self.cancel_timers();
        let next = self.session.current_group() + 1;
        if next >= self.session.group_count() {
            return self.end(true);
        }
        self.set_phase(SessionPhase::InterGroupGap { next });
        let gap_ms = self.group_gap_ms(next);
        vec![
            SessionEffect::StopAudio,
            self.start_phase_timer(PhaseTimer::Gap, gap_ms),
        ]
    }

    fn finish_now(&mut self, now: MonoMs) -> Vec<SessionEffect> {
        // Ended while paused waiting on an answer: the pause is no time
        // spent answering, as on Resume. Ended while paused part way through
        // a group, what was typed is answered as it stood at the pause, and
        // its keys, typed along a send the pause cut, are not timed against
        // it, as on Resume; there is no pause in its time to leave out.
        let answered_at = match self.resume {
            Some((Resume::Answer(index), since)) => {
                self.session.note_paused(index, now.since(since));
                now
            }
            Some((Resume::Send(index), since)) => {
                self.session.note_paused(index, 0);
                since
            }
            None => now,
        };
        // Something typed but not yet confirmed is kept.
        let typed = self
            .session
            .group(self.session.current_group())
            .is_some_and(|g| !g.input().is_empty() && !g.confirmed());
        if typed {
            self.record_answer(answered_at, true);
        }
        self.end(self.session.any_confirmed())
    }

    /// Whether an Enter now, with nothing typed, comes too soon after the
    /// group being sent started, or a missed one was shown, to be meant for
    /// it ([`EMPTY_CONFIRM_GUARD_MS`]).
    fn confirm_too_soon(&self, now: MonoMs) -> bool {
        if self.reviewing().is_some() {
            return now.since(self.review_from) < EMPTY_CONFIRM_GUARD_MS;
        }
        let SessionPhase::Playing { index } = self.phase() else {
            return false;
        };
        let typed = self
            .session
            .group(index)
            .is_some_and(|g| !g.input().is_empty());
        let started = self.session.group_start(index);
        !typed && started.is_some_and(|start| now.since(start) < EMPTY_CONFIRM_GUARD_MS)
    }

    /// Hold the session where it is, for `why`: the sound and the band
    /// stopped, every timer let go. A group answered in full, its
    /// auto-confirm still waiting, needs no sending again: it is confirmed
    /// once resumed. A send cut short counts as heard once its first
    /// character had sounded, unless some of it had gone unheard. The group
    /// held, its answer open, says from now on that a pause cut it, the
    /// first reason found, so news of its send heard after the pause, as
    /// that it was held up when the page hid, finds it so, as a run's turn
    /// the pause cut does; one answered in full stands as timed. A missed
    /// group being shown has been answered, so the session goes on with the
    /// next; after the last there is none, and it is over.
    fn pause(&mut self, why: PauseWhy, now: MonoMs) -> Vec<SessionEffect> {
        let complete = self.auto_confirm.as_ref().map(|pending| pending.index);
        let resume = match self.phase() {
            SessionPhase::Countdown { .. } => Resume::Send(self.countdown_to),
            SessionPhase::Playing { index } | SessionPhase::RepeatGap { index }
                if complete == Some(index) =>
            {
                Resume::Answer(index)
            }
            SessionPhase::Playing { index } | SessionPhase::RepeatGap { index } => {
                Resume::Send(index)
            }
            SessionPhase::AwaitingAnswer { index } => Resume::Answer(index),
            SessionPhase::InterGroupGap { next } => Resume::Send(next),
            SessionPhase::Review { index, .. } if index + 1 < self.session.group_count() => {
                Resume::Send(index + 1)
            }
            SessionPhase::Review { .. } => return self.end(true),
            SessionPhase::Paused { .. } | SessionPhase::Finished | SessionPhase::Aborted => {
                return Vec::new();
            }
        };
        let (Resume::Send(index) | Resume::Answer(index)) = resume;
        self.session.cut_send(index, now);
        self.session.note_paused(index, 0);
        self.cancel_timers();
        self.resume = Some((resume, now));
        self.set_phase(SessionPhase::Paused { index, why });
        vec![SessionEffect::ReleaseAudio]
    }

    /// Carry on from a pause, as [`SessionEvent::Resume`] says.
    fn resume(&mut self, now: MonoMs) -> Vec<SessionEffect> {
        let Some((resume, since)) = self.resume.take() else {
            return Vec::new();
        };
        match resume {
            Resume::Answer(index) => {
                // The pause is no time spent answering, and keys typed
                // either side of it cannot be timed.
                self.session.note_paused(index, now.since(since));
                self.set_phase(SessionPhase::AwaitingAnswer { index });
                let Some(group) = self.session.group(index) else {
                    return Vec::new();
                };
                let (sent, value) = (group.sent().to_string(), group.input().to_string());
                if answer_length_matches(&sent, &value) {
                    let (id, effect) = self.start_timer(AUTO_CONFIRM_DELAY_MS);
                    self.auto_confirm = Some(PendingConfirm { id, index, value });
                    return vec![effect];
                }
                let timeout_ms =
                    (self.session.settings().playback.group_timeout * 1000.0).round() as u32;
                if timeout_ms == 0 {
                    return Vec::new();
                }
                vec![self.start_phase_timer(PhaseTimer::AnswerWindow, timeout_ms)]
            }
            Resume::Send(index) => {
                // Nor is the pause time spent answering what was typed
                // before it, should the session end in the count down,
                // before the group goes out again.
                self.session.note_paused(index, now.since(since));
                let countdown = self.session.settings().playback.countdown_sec;
                if countdown == 0 {
                    return self.begin_group(index, now);
                }
                self.count_down(index, countdown)
            }
        }
    }

    /// Count down `from` seconds to group `index`.
    fn count_down(&mut self, index: usize, from: u32) -> Vec<SessionEffect> {
        self.count_down_to(index);
        self.set_phase(SessionPhase::Countdown { remaining: from });
        vec![self.start_phase_timer(PhaseTimer::Countdown, COUNTDOWN_STEP_MS)]
    }

    /// The count down is to group `index`.
    fn count_down_to(&mut self, index: usize) {
        self.countdown_to = index;
        self.session.set_countdown_to(index);
    }

    /// Send group `index` once more after the send of it that just ended,
    /// `duration_sec` long, some of whose characters went unheard. Never
    /// after a count down: the box stays as it is while the group is sent,
    /// open unless the lock is on, and keeps what was typed. A group heard
    /// whole once already has only the lost send replaced, a word space
    /// after it, as a repeat: what was heard of it, and when, stands. One
    /// whose first send was lost goes out again from the start, after the
    /// pause between groups.
    fn send_again(&mut self, index: usize, duration_sec: f64) -> Vec<SessionEffect> {
        self.session.note_sent_again(index);
        if self.session.plays_done(index) > 0 {
            // The lost send is still owed, and the one in its place ends the
            // lost one's length later.
            self.group_elapsed_ms = self
                .group_elapsed_ms
                .saturating_add(played_ms(duration_sec));
            return self.repeat(index);
        }
        self.set_phase(SessionPhase::RepeatGap { index });
        let gap_ms = self.group_gap_ms(index + 1);
        vec![self.start_phase_timer(PhaseTimer::Again, gap_ms)]
    }

    /// Send group `index` once more, a word space after the send of it that
    /// just ended, carrying on from it rather than from the start.
    fn repeat(&mut self, index: usize) -> Vec<SessionEffect> {
        let (char_wpm, effective_wpm) = self.session.sent_wpm(index);
        let gap = compute_group_gap_for_wpm(
            char_wpm,
            effective_wpm,
            self.session.settings().playback.extra_word_space_multiplier,
        );
        self.group_elapsed_ms = self.group_elapsed_ms.saturating_add(u64::from(gap));
        self.set_phase(SessionPhase::RepeatGap { index });
        vec![self.start_phase_timer(PhaseTimer::Gap, gap)]
    }

    fn group_gap_ms(&self, next: usize) -> u32 {
        let playback = &self.session.settings().playback;
        let (char_wpm, effective_wpm) = self.session.sent_wpm(next.saturating_sub(1));
        compute_after_group_gap_ms(
            char_wpm,
            effective_wpm,
            playback.extra_word_space_multiplier,
            playback.group_pause_sec,
        )
    }

    fn begin_group(&mut self, index: usize, now: MonoMs) -> Vec<SessionEffect> {
        self.session.begin_group(index, now);
        self.set_phase(SessionPhase::Playing { index });
        self.repeats_left = self.session.group_repeats(index);
        self.group_elapsed_ms = 0;
        self.missed = false;
        self.sending = None;
        // Sent again after a pause, or after its first send went in part
        // unheard, what was typed before it is kept.
        self.answer_begun = self
            .session
            .group(index)
            .is_some_and(|group| !group.input().is_empty());
        vec![self.play(index)]
    }
}

/// A send's length as it reported it, in whole milliseconds: none for one
/// that reported none it could be.
fn played_ms(duration_sec: f64) -> u64 {
    if duration_sec.is_finite() {
        (duration_sec.max(0.0) * 1000.0).round() as u64
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::alignment::CopyTally;
    use crate::session::{CountdownTo, SessionResult, Untimed};

    /// Hands out the groups it is given, then "KM" for ever, and remembers
    /// what it was taught.
    #[derive(Clone, Debug, Default)]
    struct Script {
        texts: VecDeque<String>,
        repeats: u32,
        learned: Vec<CopyTally>,
        /// The speed it chooses for every group, if it chooses one.
        speed: Option<(f64, f64)>,
        /// What it was taught about speed: sent, typed, and played at.
        heard: Vec<(String, String, (f64, f64))>,
    }

    impl GroupSource for Script {
        fn next_group(&mut self, _: &TrainingSettings) -> (String, u32) {
            let text = self.texts.pop_front().unwrap_or_else(|| "KM".into());
            (text, self.repeats.max(1))
        }

        fn learn(&mut self, answered: Answered<'_>) {
            self.learned.push(answered.copied.clone());
            if let Some(played) = answered.played {
                self.heard.push((
                    answered.sent.to_string(),
                    answered.received.to_string(),
                    played,
                ));
            }
        }

        fn next_speed(&mut self, _: &TrainingSettings) -> Option<(f64, f64)> {
            self.speed
        }
    }

    fn script(texts: &[&str], repeats: u32) -> Script {
        Script {
            texts: texts.iter().map(|t| (*t).to_string()).collect(),
            repeats,
            ..Script::default()
        }
    }

    fn settings(groups: u32, lock: bool, timeout: f64) -> TrainingSettings {
        let mut s = TrainingSettings::default();
        s.curriculum.num_groups = groups;
        s.playback.group_timeout = timeout;
        s.playback.lock_input_during_group_playback = lock;
        // The count down has tests of its own; everywhere else the first
        // group goes out at once. So has the replay of a missed group.
        s.playback.countdown_sec = 0;
        s.playback.replay_missed = false;
        s
    }

    fn start_with(settings: TrainingSettings, source: Script) -> SessionMachine<Script> {
        SessionMachine::start(SessionId::new(7), MonoMs(0), settings, source).0
    }

    /// Two groups, KM then UK, the box locked while sending, a ten-second
    /// answer window.
    fn machine() -> SessionMachine<Script> {
        start_with(settings(2, true, 10.0), script(&["KM", "UK"], 1))
    }

    fn ended(index: usize) -> SessionEvent {
        SessionEvent::PlaybackEnded {
            index,
            duration_sec: 0.5,
        }
    }

    /// The stream skipped the send of `index` from `from_sec` to `until_sec`
    /// after its first sample.
    fn missed(index: usize, from_sec: f64, until_sec: f64) -> SessionEvent {
        SessionEvent::PlaybackMissed {
            index,
            from_sec,
            until_sec,
        }
    }

    /// Send `index` played out at 20 WPM, spaced to 18, ending at `now`: its
    /// start, then its end, and what the end brought.
    fn play_out(m: &mut SessionMachine<Script>, index: usize, now: MonoMs) -> Vec<SessionEffect> {
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(now.0.saturating_sub(500)),
            char_ends_ms: Vec::new(),
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(SessionEvent::PlaybackStarted { index, start }, now);
        m.apply(ended(index), now)
    }

    fn typed(index: usize, text: &str) -> SessionEvent {
        SessionEvent::Input {
            index,
            text: text.into(),
            keys: Keys::default(),
        }
    }

    /// The one timer among `effects`, and how long it runs.
    fn timer(effects: &[SessionEffect]) -> (u64, u32) {
        let timers: Vec<(u64, u32)> = effects
            .iter()
            .filter_map(|effect| match effect {
                SessionEffect::StartTimer { id, ms } => Some((*id, *ms)),
                _ => None,
            })
            .collect();
        assert_eq!(timers.len(), 1, "expected one timer in {effects:?}");
        timers[0]
    }

    fn fire(
        m: &mut SessionMachine<Script>,
        effects: &[SessionEffect],
        at: u64,
    ) -> Vec<SessionEffect> {
        let (id, _) = timer(effects);
        m.apply(SessionEvent::TimerFired { id }, MonoMs(at))
    }

    #[test]
    fn a_session_starts_by_sending_its_first_group() {
        let (m, effects) = SessionMachine::start(
            SessionId::new(7),
            MonoMs(0),
            settings(2, true, 10.0),
            script(&["KM"], 1),
        );
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 0 });
        assert_eq!(m.session().session_id().raw(), 7);
        assert!(m.session().input_locked(0));
    }

    /// A count down holds the first group back a second a step, with the
    /// box closed, and then sends it as if the session had started then.
    #[test]
    fn a_count_down_comes_before_the_first_group() {
        let mut ask = settings(2, false, 10.0);
        ask.playback.countdown_sec = 3;
        let (mut m, effects) =
            SessionMachine::start(SessionId::new(7), MonoMs(0), ask, script(&["KM"], 1));
        assert_eq!(m.phase(), SessionPhase::Countdown { remaining: 3 });
        assert_eq!(timer(&effects).1, COUNTDOWN_STEP_MS);
        let view = m.session().view();
        assert_eq!(view.countdown, Some(3));
        assert!(!view.playing);
        // The group is drawn already, but nothing is sent, and nothing can be
        // typed into it, however the lock is set.
        assert_eq!(m.session().group(0).map(|g| g.sent()), Some("KM"));
        assert!(m.session().input_locked(0));
        assert!(m.apply(typed(0, "K"), MonoMs(10)).is_empty());
        assert_eq!(m.session().group(0).map(|g| g.input()), Some(""));
        assert!(m.apply(SessionEvent::Confirm, MonoMs(20)).is_empty());
        assert!(play_out(&mut m, 0, MonoMs(30)).is_empty());
        assert_eq!(
            m.closes_answer(&SessionEvent::Confirm),
            Some(AnswerClose::Deadline)
        );

        let effects = fire(&mut m, &effects, 1_000);
        assert_eq!(m.phase(), SessionPhase::Countdown { remaining: 2 });
        let effects = fire(&mut m, &effects, 2_000);
        assert_eq!(m.session().view().countdown, Some(1));
        let effects = fire(&mut m, &effects, 3_000);
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 0 });
        assert_eq!(m.session().view().countdown, None);
        assert!(!m.session().input_locked(0), "the lock is off");
        // The send is timed from the end of the count down, not the start.
        assert_eq!(m.session().group_start(0), Some(MonoMs(3_000)));
    }

    /// A group partly sent when the session is paused is stopped, nothing
    /// runs while it is held, and it goes out again from the start once it
    /// is resumed, after the count down; what was typed into it is kept,
    /// and once answered, the group says the pause is why it is not timed.
    #[test]
    fn a_paused_group_is_sent_again_after_the_count_down() {
        let mut ask = settings(2, false, 10.0);
        ask.playback.countdown_sec = 2;
        let (mut m, effects) =
            SessionMachine::start(SessionId::new(7), MonoMs(0), ask, script(&["KM"], 1));
        let effects = fire(&mut m, &effects, 1_000);
        let _ = fire(&mut m, &effects, 2_000);
        assert_eq!(m.phase(), SessionPhase::Playing { index: 0 });
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(2_010),
            char_ends_ms: vec![300, 700],
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(
            SessionEvent::PlaybackStarted { index: 0, start },
            MonoMs(2_000),
        );
        let _ = m.apply(typed(0, "K"), MonoMs(2_500));

        let effects = m.apply(SessionEvent::Pause, MonoMs(2_600));
        assert_eq!(effects, vec![SessionEffect::ReleaseAudio]);
        assert_eq!(
            m.phase(),
            SessionPhase::Paused {
                index: 0,
                why: PauseWhy::Hidden
            }
        );
        let view = m.session().view();
        assert!(view.paused && view.locked && !view.playing);
        // Held: nothing it was waiting on moves it, nothing can be typed,
        // and Enter answers nothing.
        assert!(play_out(&mut m, 0, MonoMs(3_000)).is_empty());
        assert!(m.apply(typed(0, "KM"), MonoMs(3_100)).is_empty());
        assert!(m.apply(SessionEvent::Confirm, MonoMs(3_200)).is_empty());
        assert!(m.apply(SessionEvent::Pause, MonoMs(3_300)).is_empty());
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));

        let effects = m.apply(SessionEvent::Resume, MonoMs(60_000));
        assert_eq!(m.phase(), SessionPhase::Countdown { remaining: 2 });
        let effects = fire(&mut m, &effects, 61_000);
        let effects = fire(&mut m, &effects, 62_000);
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 0 });
        assert_eq!(m.session().group_start(0), Some(MonoMs(62_000)));
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));
        assert!(m.apply(SessionEvent::Resume, MonoMs(62_100)).is_empty());

        let _ = play_out(&mut m, 0, MonoMs(62_500));
        let _ = m.apply(typed(0, "KM"), MonoMs(62_700));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(62_800));
        let timing = &m
            .session()
            .result(63_000, "2026-10-30".into())
            .group_timings[0];
        assert_eq!(
            (timing.char_times.clone(), timing.untimed),
            (None, Some(Untimed::Paused))
        );
    }

    /// A group heard in full when the session is paused is not sent again:
    /// its answer is waited on afresh, with a whole answer window, and the
    /// window that was running when it paused closes nothing.
    #[test]
    fn a_group_heard_in_full_waits_for_its_answer_after_a_pause() {
        let mut m = machine();
        let window = play_out(&mut m, 0, MonoMs(500));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        let _ = m.apply(SessionEvent::Pause, MonoMs(600));
        assert_eq!(
            m.phase(),
            SessionPhase::Paused {
                index: 0,
                why: PauseWhy::Hidden
            }
        );
        assert!(fire(&mut m, &window, 20_000).is_empty());
        let fresh = m.apply(SessionEvent::Resume, MonoMs(30_000));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert_eq!(timer(&fresh).1, 10_000);
        let next = fire(&mut m, &fresh, 40_000);
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        assert!(next.contains(&SessionEffect::StopAudio));
    }

    /// Paused between two groups, the session goes on with the next one,
    /// straight away with no count down asked for.
    #[test]
    fn a_session_paused_between_groups_goes_on_with_the_next() {
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "UK"], 1));
        let _ = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "KM"), MonoMs(600));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(700));
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        let _ = m.apply(SessionEvent::Pause, MonoMs(800));
        assert_eq!(
            m.phase(),
            SessionPhase::Paused {
                index: 1,
                why: PauseWhy::Hidden
            }
        );
        let effects = m.apply(SessionEvent::Resume, MonoMs(9_000));
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 1,
                text: "UK".into()
            }]
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
    }

    /// End session while paused keeps what was typed into the group the
    /// pause held, as it does with no pause: here on the first group, which
    /// without it would leave nothing to keep, and the session would go.
    #[test]
    fn ending_a_paused_session_keeps_what_was_typed() {
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "UK"], 1));
        let _ = m.apply(typed(0, "K"), MonoMs(300));
        let _ = m.apply(SessionEvent::Pause, MonoMs(400));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(5_000));
        assert!(
            effects.contains(&SessionEffect::PersistAndShowResults),
            "{effects:?}"
        );
        assert_eq!(m.phase(), SessionPhase::Finished);
        assert!(m.session().group(0).is_some_and(|g| g.confirmed()));
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));
    }

    /// A pause in the answer window is no time spent answering: the group is
    /// timed from its end as if the pause had not been, and its characters,
    /// keyed either side of the pause, are not timed against when they
    /// ended. The group says the pause is why.
    #[test]
    fn a_pause_in_the_answer_window_is_not_answering_time() {
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(0),
            char_ends_ms: vec![200, 500, 800],
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(SessionEvent::PlaybackStarted { index: 0, start }, MonoMs(0));
        let _ = m.apply(ended(0), MonoMs(800));
        let _ = m.apply(typed(0, "K"), MonoMs(850));
        let _ = m.apply(SessionEvent::Pause, MonoMs(900));
        let _ = m.apply(SessionEvent::Resume, MonoMs(60_900));
        let _ = m.apply(typed(0, "KMR"), MonoMs(61_400));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(61_500));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        let result = m.session().result(0, "2026-01-01".into());
        let timing = &result.group_timings[0];
        assert!(
            (timing.time_to_complete_ms - 600.0).abs() < 1.0,
            "{} ms to answer",
            timing.time_to_complete_ms
        );
        assert_eq!(timing.char_times, None, "timed across the pause");
        assert_eq!(timing.untimed, Some(Untimed::Paused), "and says so");
    }

    /// `KMR` sent from 0 and heard in full by 800, as the pause tests hear it.
    fn heard_kmr() -> SessionMachine<Script> {
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(0),
            char_ends_ms: vec![200, 500, 800],
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(SessionEvent::PlaybackStarted { index: 0, start }, MonoMs(0));
        let _ = m.apply(ended(0), MonoMs(800));
        m
    }

    /// End session while paused in the answer window takes the pause off the
    /// answer's time, as Resume does: the group was timed at the whole
    /// pause, ten minutes here, and scored as answered that slowly. Its
    /// characters are not timed, and it says the pause is why.
    #[test]
    fn ending_a_session_paused_in_the_answer_window_is_not_answering_time() {
        let mut m = heard_kmr();
        let _ = m.apply(typed(0, "KM"), MonoMs(1_000));
        let _ = m.apply(SessionEvent::Pause, MonoMs(1_100));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(601_100));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        let result = m.session().result(0, "2026-01-01".into());
        let timing = &result.group_timings[0];
        assert!(
            (timing.time_to_complete_ms - 300.0).abs() < 1.0,
            "{} ms to answer",
            timing.time_to_complete_ms
        );
        assert_eq!(timing.char_times, None, "timed across the pause");
        assert_eq!(timing.untimed, Some(Untimed::Paused), "and says so");
    }

    /// An answer complete when paused and corrected after it is timed from
    /// the end of the send less the pause, and its characters, keyed either
    /// side of the pause, are not timed against when they ended. It kept
    /// its stamp from before the pause until corrected, then took a new one
    /// with the pause in it.
    #[test]
    fn an_answer_complete_at_a_pause_and_corrected_after_is_not_timed_across_it() {
        let mut m = heard_kmr();
        let _ = m.apply(typed(0, "KMX"), MonoMs(1_000));
        let _ = m.apply(SessionEvent::Pause, MonoMs(1_100));
        let _ = m.apply(SessionEvent::Resume, MonoMs(601_100));
        let _ = m.apply(typed(0, "KM"), MonoMs(601_200));
        let _ = m.apply(typed(0, "KMR"), MonoMs(601_300));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(601_400));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        let result = m.session().result(0, "2026-01-01".into());
        let timing = &result.group_timings[0];
        assert!(
            (timing.time_to_complete_ms - 500.0).abs() < 1.0,
            "{} ms to answer",
            timing.time_to_complete_ms
        );
        assert_eq!(timing.char_times, None, "timed across the pause");

        // Left as it was, it stands as it was timed, before the pause.
        let mut m = heard_kmr();
        let _ = m.apply(typed(0, "KMR"), MonoMs(1_400));
        let _ = m.apply(SessionEvent::Pause, MonoMs(1_500));
        let auto = m.apply(SessionEvent::Resume, MonoMs(601_500));
        let _ = fire(&mut m, &auto, 601_500 + u64::from(AUTO_CONFIRM_DELAY_MS));
        let result = m.session().result(0, "2026-01-01".into());
        let timing = &result.group_timings[0];
        assert!(
            (timing.time_to_complete_ms - 600.0).abs() < 1.0,
            "{} ms to answer",
            timing.time_to_complete_ms
        );
    }

    /// A pause while an answer typed in full waits to confirm itself sends
    /// nothing again: resumed, the answer confirms itself as it was about
    /// to, without Enter.
    #[test]
    fn a_complete_answer_paused_confirms_itself_once_resumed() {
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "UK"], 1));
        let _ = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "KM"), MonoMs(600));
        let _ = m.apply(SessionEvent::Pause, MonoMs(700));
        let auto = m.apply(SessionEvent::Resume, MonoMs(9_000));
        assert_eq!(timer(&auto).1, AUTO_CONFIRM_DELAY_MS);
        let next = fire(&mut m, &auto, 9_000 + u64::from(AUTO_CONFIRM_DELAY_MS));
        assert!(next.contains(&SessionEffect::StopAudio), "{next:?}");
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        // And typed along while the group was still being sent, the same.
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "UK"], 1));
        let _ = m.apply(typed(0, "KM"), MonoMs(300));
        let _ = m.apply(SessionEvent::Pause, MonoMs(400));
        assert_eq!(
            m.phase(),
            SessionPhase::Paused {
                index: 0,
                why: PauseWhy::Hidden
            }
        );
        let auto = m.apply(SessionEvent::Resume, MonoMs(9_000));
        assert_eq!(timer(&auto).1, AUTO_CONFIRM_DELAY_MS);
        assert!(!auto.iter().any(|e| matches!(e, SessionEffect::Play { .. })));
    }

    /// A send a pause cuts short counts as a hearing once its first
    /// character has sounded: the group goes out again from the start, and
    /// is scored as heard that once more. One cut before anything of it
    /// sounded gave nothing away, and costs nothing. Either way the answer
    /// is timed from the send heard whole after the pause.
    #[test]
    fn a_send_a_pause_cuts_counts_once_its_first_character_sounded() {
        let sends = |cut: u64| {
            let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
            let _ = m.apply(kmr_started(0), MonoMs(0));
            let _ = m.apply(SessionEvent::Pause, MonoMs(cut));
            let again = m.apply(SessionEvent::Resume, MonoMs(10_000));
            assert!(
                again
                    .iter()
                    .any(|e| matches!(e, SessionEffect::Play { .. })),
                "{again:?}"
            );
            let _ = m.apply(kmr_started(10_000), MonoMs(10_000));
            let _ = m.apply(kmr_ended(), MonoMs(10_800));
            let _ = m.apply(typed(0, "KMR"), MonoMs(11_000));
            let _ = m.apply(SessionEvent::Confirm, MonoMs(11_000));
            let timing = &m.session().result(0, "2026-10-30".into()).group_timings[0];
            assert_eq!(timing.time_to_complete_ms, 300.0, "cut at {cut}");
            timing.sends
        };
        assert_eq!(sends(100), 1, "cut before its first character ended");
        assert_eq!(sends(300), 2, "cut after it");
    }

    /// End session while paused part way through a group answers what was
    /// typed as it stood at the pause: timed from the end of the send heard
    /// whole before it, not across the pause, and heard as often as it had
    /// been by then, the send the pause cut included.
    #[test]
    fn ending_a_session_paused_part_way_through_a_group_answers_it_as_at_the_pause() {
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 2));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let gap = m.apply(kmr_ended(), MonoMs(800));
        let _ = fire(&mut m, &gap, 1_300);
        let _ = m.apply(kmr_started(1_400), MonoMs(1_300));
        let _ = m.apply(typed(0, "KM"), MonoMs(1_500));
        let _ = m.apply(SessionEvent::Pause, MonoMs(1_700));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(601_700));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        let timing = &m.session().result(0, "2026-10-30".into()).group_timings[0];
        assert_eq!((timing.sends, timing.time_to_complete_ms), (2, 900.0));
    }

    /// End session while paused part way through a send keeps what was
    /// typed along it as it stood at the pause, with no times, and says the
    /// pause is why, as Resume would: keys typed along a send a pause cut
    /// cannot be timed against it. An answer complete before the pause
    /// stands timed, as it does on Resume.
    #[test]
    fn ending_a_session_paused_part_way_through_a_send_keeps_the_group_untimed() {
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let keys = Keys {
            at: vec![Some(MonoMs(300))],
            corrected: Vec::new(),
        };
        let typed = SessionEvent::Input {
            index: 0,
            text: "K".into(),
            keys,
        };
        let _ = m.apply(typed, MonoMs(300));
        let _ = m.apply(SessionEvent::Pause, MonoMs(400));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(60_400));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        let result = m.session().result(0, "2026-11-11".into());
        assert_eq!(result.groups[0].received, "K");
        let timing = &result.group_timings[0];
        assert_eq!(
            (timing.char_times.clone(), timing.untimed),
            (None, Some(Untimed::Paused))
        );

        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let keys = Keys {
            at: vec![Some(MonoMs(300)), Some(MonoMs(600)), Some(MonoMs(900))],
            corrected: Vec::new(),
        };
        let typed = SessionEvent::Input {
            index: 0,
            text: "KMR".into(),
            keys,
        };
        let _ = m.apply(typed, MonoMs(900));
        let _ = m.apply(SessionEvent::Pause, MonoMs(950));
        let _ = m.apply(SessionEvent::FinishNow, MonoMs(60_950));
        let timing = &m.session().result(0, "2026-11-11".into()).group_timings[0];
        assert!(
            timing.char_times.is_some() && timing.untimed.is_none(),
            "{timing:?}"
        );
    }

    /// A pause notes at once that it cut the group it holds, its answer
    /// open: news of the cut send heard after it, that it was held up on
    /// its way, finds the pause the first reason, as a run's turn the pause
    /// cut says it ([`crate::Untimed`]), whether the session is then ended
    /// or resumed. An answer complete by the pause has nothing to note, and
    /// the news untimes it as ever.
    #[test]
    fn a_group_a_pause_cut_says_so_whatever_is_heard_of_its_send_after() {
        let typed = |text: &str, at: &[u64]| SessionEvent::Input {
            index: 0,
            text: text.into(),
            keys: Keys {
                at: at.iter().map(|at| Some(MonoMs(*at))).collect(),
                corrected: Vec::new(),
            },
        };
        for resumed in [false, true] {
            let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
            let _ = m.apply(kmr_started(0), MonoMs(0));
            let _ = m.apply(typed("K", &[300]), MonoMs(300));
            let _ = m.apply(SessionEvent::Pause, MonoMs(400));
            let _ = m.apply(SessionEvent::PlaybackHeldUp { index: 0 }, MonoMs(410));
            if resumed {
                let _ = m.apply(SessionEvent::Resume, MonoMs(60_400));
            }
            let _ = m.apply(SessionEvent::FinishNow, MonoMs(60_500));
            let result = m.session().result(0, "2026-11-11".into());
            let timing = &result.group_timings[0];
            assert_eq!(
                (timing.char_times.clone(), timing.untimed),
                (None, Some(Untimed::Paused)),
                "resumed {resumed}"
            );
        }

        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let _ = m.apply(typed("KMR", &[300, 600, 900]), MonoMs(900));
        let _ = m.apply(SessionEvent::Pause, MonoMs(950));
        let _ = m.apply(SessionEvent::PlaybackHeldUp { index: 0 }, MonoMs(960));
        let _ = m.apply(SessionEvent::FinishNow, MonoMs(60_950));
        let timing = &m.session().result(0, "2026-11-11".into()).group_timings[0];
        assert_eq!(
            (timing.char_times.clone(), timing.untimed),
            (None, Some(Untimed::HeldUp))
        );
    }

    /// End session in the count down a resume brings, before the group
    /// heard in part goes out again, answers what was typed before the
    /// pause timed from the end of the send heard whole before it, less the
    /// pause; as does End session in a second pause taken in that count
    /// down, as at that pause.
    #[test]
    fn ending_a_session_in_the_count_down_after_a_pause_leaves_the_pause_out() {
        let paused = || {
            let mut ask = settings(1, false, 10.0);
            ask.playback.countdown_sec = 2;
            let (mut m, effects) =
                SessionMachine::start(SessionId::new(7), MonoMs(0), ask, script(&["KMR"], 2));
            let effects = fire(&mut m, &effects, 1_000);
            let _ = fire(&mut m, &effects, 2_000);
            let _ = m.apply(kmr_started(2_000), MonoMs(2_000));
            let _ = m.apply(kmr_ended(), MonoMs(2_800));
            let _ = m.apply(typed(0, "KM"), MonoMs(3_000));
            let _ = m.apply(SessionEvent::Pause, MonoMs(3_100));
            let _ = m.apply(SessionEvent::Resume, MonoMs(603_100));
            assert_eq!(m.phase(), SessionPhase::Countdown { remaining: 2 });
            m
        };
        let timing = |m: &SessionMachine<Script>| {
            let timing = &m.session().result(0, "2026-10-30".into()).group_timings[0];
            (timing.sends, timing.time_to_complete_ms)
        };

        let mut m = paused();
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(604_000));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        assert_eq!(timing(&m), (1, 1_200.0), "300 before the pause, 900 after");

        let mut m = paused();
        let _ = m.apply(SessionEvent::Pause, MonoMs(603_600));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(1_203_600));
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        assert_eq!(timing(&m), (1, 800.0), "300 before the pause, 500 after");
    }

    /// The count down a resume brings says which group it leads to: the
    /// first, one not heard yet, or one heard in part and sent again.
    #[test]
    fn a_count_down_says_which_group_it_leads_to() {
        let mut ask = settings(2, false, 10.0);
        ask.playback.countdown_sec = 1;
        let (mut m, effects) = SessionMachine::start(
            SessionId::new(7),
            MonoMs(0),
            ask.clone(),
            script(&["KM", "UK"], 1),
        );
        assert_eq!(m.session().view().countdown_to, CountdownTo::First);
        let _ = fire(&mut m, &effects, 1_000);
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(1_000),
            char_ends_ms: Vec::new(),
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(
            SessionEvent::PlaybackStarted { index: 0, start },
            MonoMs(1_000),
        );
        let _ = m.apply(SessionEvent::Pause, MonoMs(1_100));
        let _ = m.apply(SessionEvent::Resume, MonoMs(2_000));
        assert_eq!(m.session().view().countdown_to, CountdownTo::Again);
        let (mut m, effects) =
            SessionMachine::start(SessionId::new(7), MonoMs(0), ask, script(&["KM", "UK"], 1));
        let _ = fire(&mut m, &effects, 1_000);
        let _ = play_out(&mut m, 0, MonoMs(1_500));
        let _ = m.apply(typed(0, "KM"), MonoMs(1_600));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(1_700));
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        let _ = m.apply(SessionEvent::Pause, MonoMs(1_800));
        let _ = m.apply(SessionEvent::Resume, MonoMs(3_000));
        assert_eq!(m.phase(), SessionPhase::Countdown { remaining: 1 });
        assert_eq!(m.session().view().countdown_to, CountdownTo::Next);
    }

    /// An Enter with nothing typed, straight after a group starts, is taken
    /// for one meant for the group before — a key held down and repeating —
    /// not a skip; once the group has been going a moment it skips it.
    #[test]
    fn an_empty_enter_straight_after_a_group_starts_skips_nothing() {
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "UK"], 1));
        let _ = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "KM"), MonoMs(600));
        let gap = m.apply(SessionEvent::Confirm, MonoMs(700));
        let _ = fire(&mut m, &gap, 1_000);
        assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
        assert!(m.apply(SessionEvent::Confirm, MonoMs(1_100)).is_empty());
        assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
        let skipped = m.apply(
            SessionEvent::Confirm,
            MonoMs(1_000 + EMPTY_CONFIRM_GUARD_MS),
        );
        assert!(skipped.contains(&SessionEffect::PersistAndShowResults));
    }

    /// Ending the session during the count down keeps nothing: nothing has
    /// been sent.
    #[test]
    fn a_session_ended_during_its_count_down_is_not_kept() {
        let mut ask = settings(2, true, 10.0);
        ask.playback.countdown_sec = 2;
        let mut m = start_with(ask, script(&["KM"], 1));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(500));
        assert_eq!(
            effects,
            vec![SessionEffect::StopAudio, SessionEffect::AbortToHome]
        );
        assert_eq!(m.phase(), SessionPhase::Aborted);
    }

    /// Confirming, finishing, and auto-confirm running out close the answer.
    /// The answer window closes it only while nothing is typed. A send
    /// ending, or the gap between sends running out, leaves it open for more.
    /// Typing closes nothing, and must not: not even an answer as long as the
    /// group, the one auto-confirm waits on to settle.
    #[test]
    fn only_what_closes_the_answer_says_so() {
        use AnswerClose::{Deadline, Settled, Unbegun};
        let mut m = start_with(settings(2, false, 10.0), script(&["KM"], 2));
        assert_eq!(m.closes_answer(&ended(0)), None);
        let gap = play_out(&mut m, 0, MonoMs(500));
        let (gap_id, _) = timer(&gap);
        assert_eq!(
            m.closes_answer(&SessionEvent::TimerFired { id: gap_id }),
            None
        );
        let _ = m.apply(SessionEvent::TimerFired { id: gap_id }, MonoMs(900));
        let window = play_out(&mut m, 0, MonoMs(1_400));
        let (window_id, _) = timer(&window);
        let window = SessionEvent::TimerFired { id: window_id };
        assert_eq!(m.closes_answer(&window), Some(Unbegun));
        assert_eq!(m.closes_answer(&SessionEvent::Confirm), Some(Deadline));
        assert_eq!(m.closes_answer(&SessionEvent::FinishNow), Some(Deadline));
        assert_eq!(m.closes_answer(&typed(0, "K")), None);
        assert_eq!(m.closes_answer(&typed(0, "KM")), None);
        assert_eq!(m.closes_answer(&SessionEvent::Abort), None);
        // A full answer starts auto-confirm, which waits for it to settle.
        let auto = m.apply(typed(0, "KM"), MonoMs(1_500));
        let (auto_id, _) = timer(&auto);
        assert_eq!(
            m.closes_answer(&SessionEvent::TimerFired { id: auto_id }),
            Some(Settled)
        );
        // An answer begun is not the answer window's to close.
        assert_eq!(m.closes_answer(&window), None);
        // The same full answer again, with auto-confirm waiting on it, or a
        // different one, closes nothing either.
        assert_eq!(m.closes_answer(&typed(0, "KM")), None);
        assert_eq!(m.closes_answer(&typed(0, "MK")), None);
        // A timer the machine has forgotten closes nothing, and nothing does
        // once the session is over.
        assert_eq!(m.closes_answer(&SessionEvent::TimerFired { id: 999 }), None);
        let _ = m.apply(SessionEvent::Abort, MonoMs(1_600));
        assert_eq!(m.closes_answer(&SessionEvent::Confirm), None);
    }

    #[test]
    fn a_repeated_group_is_sent_again_after_a_word_space() {
        let mut m = start_with(settings(2, true, 10.0), script(&["KM"], 3));
        let effects = play_out(&mut m, 0, MonoMs(500));
        assert!(matches!(m.phase(), SessionPhase::RepeatGap { index: 0 }));
        assert_eq!(m.session().view().repeat_total, 3);
        assert_eq!(m.session().view().repeat_done, 1);
        // Still "playing" for the UI, so typing stays locked between sends.
        assert!(m.session().input_locked(0));
        assert_eq!(
            timer(&effects).1,
            compute_group_gap_for_wpm(20.0, 18.0, 1.0),
            "a repeat is a word space, not the reading pause"
        );

        let effects = fire(&mut m, &effects, 900);
        assert!(matches!(m.phase(), SessionPhase::Playing { index: 0 }));
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );

        let effects = play_out(&mut m, 0, MonoMs(1_400));
        let _ = fire(&mut m, &effects, 1_800);
        let effects = play_out(&mut m, 0, MonoMs(2_300));
        assert!(matches!(
            m.phase(),
            SessionPhase::AwaitingAnswer { index: 0 }
        ));
        assert_eq!(m.session().view().repeat_done, 3);
        assert!(!m.session().input_locked(0));
        assert_eq!(timer(&effects).1, 10_000, "the answer window opens");
    }

    #[test]
    fn the_repeat_count_starts_again_for_each_group() {
        let mut m = start_with(settings(2, true, 10.0), script(&["KM", "UK"], 2));
        let effects = play_out(&mut m, 0, MonoMs(500));
        let _ = fire(&mut m, &effects, 900);
        let _ = play_out(&mut m, 0, MonoMs(1_400));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(1_500));
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
        let _ = fire(&mut m, &effects, 2_000);
        assert!(matches!(m.phase(), SessionPhase::Playing { index: 1 }));
        assert_eq!(m.session().view().repeat_done, 0);
        let effects = play_out(&mut m, 1, MonoMs(2_500));
        assert!(matches!(m.phase(), SessionPhase::RepeatGap { index: 1 }));
        assert_eq!(effects.len(), 1);
    }

    /// A send of `KMR` starting to go out at `at`, its characters ending
    /// 200, 500 and 800 ms into it.
    fn kmr_started(at: u64) -> SessionEvent {
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(at),
            char_ends_ms: vec![200, 500, 800],
            first_char_ms: 0,
            latency_ms: 0,
        };
        SessionEvent::PlaybackStarted { index: 0, start }
    }

    /// A send of `KMR` played to its end.
    fn kmr_ended() -> SessionEvent {
        SessionEvent::PlaybackEnded {
            index: 0,
            duration_sec: 0.8,
        }
    }

    /// `KMR` sent twice with the box open, the first send from 0 to 800 and
    /// the second from 2000 to 2800, typed whole at `at` and left to confirm
    /// itself: the session it makes.
    fn kmr_twice_typed_at(at: u64) -> SessionResult {
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 2));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let gap = m.apply(kmr_ended(), MonoMs(800));
        if at >= 1_900 {
            let _ = fire(&mut m, &gap, 1_900);
            let _ = m.apply(kmr_started(2_000), MonoMs(1_900));
        }
        if at >= 2_800 {
            let _ = m.apply(kmr_ended(), MonoMs(2_800));
        }
        let auto = m.apply(typed(0, "KMR"), MonoMs(at));
        let _ = fire(&mut m, &auto, at + u64::from(AUTO_CONFIRM_DELAY_MS));
        assert!(m.session().any_confirmed(), "typed at {at}");
        m.session().result(0, "2026-10-30".into())
    }

    /// Every hearing of a group before its answer costs it, as hearing a
    /// call again does in RufzXP. Typed along its second send once a
    /// character of it has sounded, it was heard twice, and is timed from
    /// the end of the first, not taken as instant; in the gap, or before
    /// the second send gave anything away, it was heard once, timed the
    /// same. Typing along a repeat earns no more than waiting for its end.
    #[test]
    fn every_send_heard_before_the_answer_costs_it() {
        let sends_and_time = |at| {
            let timing = &kmr_twice_typed_at(at).group_timings[0];
            (timing.sends, timing.time_to_complete_ms)
        };
        assert_eq!(sends_and_time(1_400), (1, 600.0), "in the gap");
        assert_eq!(sends_and_time(2_100), (1, 1_300.0), "nothing of it heard");
        assert_eq!(sends_and_time(2_300), (2, 1_500.0), "along the second");
        assert_eq!(sends_and_time(3_000), (2, 300.0), "after the second");
        let (along, after) = (kmr_twice_typed_at(2_300), kmr_twice_typed_at(3_000));
        assert!(
            along.score <= after.score,
            "{} typed along against {} after",
            along.score,
            after.score
        );
    }

    #[test]
    fn a_confirm_learns_from_the_answer_then_draws_and_waits_for_the_next_group() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "kx"), MonoMs(600));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(700));
        assert_eq!(effects[0], SessionEffect::StopAudio);
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, SessionEffect::Play { .. }))
        );
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
        // The next group is drawn now, so it is known before it is sent.
        assert_eq!(m.session().group(1).map(|g| g.sent()), Some("UK"));
        assert_eq!(m.source.learned, vec![CopyTally::of("KM", "KX")]);

        let effects = fire(&mut m, &effects, 3_000);
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 1,
                text: "UK".into()
            }]
        );
        assert_eq!(m.session().current_group(), 1);
    }

    /// A source that chooses each group's speed has it kept with the group,
    /// for the sender to use, and learns from each answer at the speed it
    /// was actually played.
    #[test]
    fn a_chosen_speed_is_kept_with_its_group_and_learned_from() {
        let mut source = script(&["KM", "UK"], 1);
        source.speed = Some((27.0, 21.0));
        let mut m = start_with(settings(2, true, 10.0), source);
        assert_eq!(m.session().planned_wpm(0), Some((27.0, 21.0)));
        let _ = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "kx"), MonoMs(600));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(700));
        assert_eq!(m.session().planned_wpm(1), Some((27.0, 21.0)));
        assert_eq!(
            m.source.heard,
            vec![("KM".to_string(), "KX".to_string(), (20.0, 18.0))],
            "learned at the speed it was played"
        );
        // A source that chooses none leaves the speed to the station.
        assert_eq!(machine().session().planned_wpm(0), None);
    }

    #[test]
    fn the_answer_window_closing_on_an_empty_box_moves_on() {
        let mut m = machine();
        let effects = play_out(&mut m, 0, MonoMs(500));
        let after = fire(&mut m, &effects, 10_500);
        assert!(m.session().group(0).is_some_and(|g| g.confirmed()));
        assert_eq!(m.source.learned, vec![CopyTally::of("KM", "")]);
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
        assert_eq!(timer(&after).1, m.group_gap_ms(1));
    }

    /// A pause in the middle of an answer is time to think, not a character
    /// skipped: the answer window leaves an answer under way open, however
    /// long the pause, and only Enter or the answer reaching its length
    /// closes it.
    #[test]
    fn the_answer_window_waits_for_an_answer_under_way() {
        let mut m = start_with(settings(2, true, 10.0), script(&["KMR", "UK"], 1));
        let window = play_out(&mut m, 0, MonoMs(500));
        assert!(m.apply(typed(0, "K"), MonoMs(1_000)).is_empty());
        assert!(fire(&mut m, &window, 10_500).is_empty());
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert!(m.session().group(0).is_some_and(|g| !g.confirmed()));
        // A minute later it is still the same answer, and the rest of it is
        // taken.
        let auto = m.apply(typed(0, "KMR"), MonoMs(70_000));
        assert_eq!(timer(&auto).1, AUTO_CONFIRM_DELAY_MS);
        let _ = fire(&mut m, &auto, 70_300);
        assert_eq!(m.source.learned, vec![CopyTally::of("KMR", "KMR")]);
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
    }

    /// Typed and then rubbed out is still an answer begun: the window does
    /// not close on a box being retyped.
    #[test]
    fn an_answer_rubbed_out_is_still_waited_for() {
        let mut m = machine();
        let window = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "K"), MonoMs(1_000));
        let _ = m.apply(typed(0, ""), MonoMs(1_200));
        assert!(fire(&mut m, &window, 10_500).is_empty());
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        // Enter takes what there is.
        let _ = m.apply(SessionEvent::Confirm, MonoMs(11_000));
        assert_eq!(m.source.learned, vec![CopyTally::of("KM", "")]);
    }

    /// Each group gets its own window: an answer begun for one says nothing
    /// about the next.
    #[test]
    fn the_next_group_has_a_window_of_its_own() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(500));
        let _ = m.apply(typed(0, "K"), MonoMs(600));
        let gap = m.apply(SessionEvent::Confirm, MonoMs(700));
        let _ = fire(&mut m, &gap, 3_000);
        let window = play_out(&mut m, 1, MonoMs(3_500));
        let _ = fire(&mut m, &window, 13_500);
        assert_eq!(m.phase(), SessionPhase::Finished);
    }

    #[test]
    fn a_zero_timeout_leaves_the_answer_window_open() {
        let mut m = start_with(settings(2, true, 0.0), script(&["KM"], 1));
        assert!(play_out(&mut m, 0, MonoMs(500)).is_empty());
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
    }

    #[test]
    fn auto_confirm_advances_after_length_match() {
        let mut m = start_with(settings(1, false, 0.0), script(&["KM"], 1));
        let _ = play_out(&mut m, 0, MonoMs(200));
        let effects = m.apply(typed(0, "KM"), MonoMs(300));
        assert_eq!(timer(&effects).1, AUTO_CONFIRM_DELAY_MS);
        let done = fire(&mut m, &effects, 600);
        assert_eq!(m.phase(), SessionPhase::Finished);
        assert!(done.contains(&SessionEffect::PersistAndShowResults));
    }

    #[test]
    fn typing_and_then_correcting_cancels_the_pending_auto_confirm() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let effects = m.apply(typed(0, "KM"), MonoMs(1_100));
        // A backspace makes the length wrong again and withdraws the confirm.
        assert!(m.apply(typed(0, "K"), MonoMs(1_200)).is_empty());
        assert!(fire(&mut m, &effects, 1_300).is_empty());
        assert!(!m.session().any_confirmed());
    }

    #[test]
    fn repeating_the_same_full_answer_does_not_restart_auto_confirm() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let first = m.apply(typed(0, "KM"), MonoMs(1_100));
        assert!(m.apply(typed(0, "KM"), MonoMs(1_150)).is_empty());
        let done = fire(&mut m, &first, 1_400);
        assert!(m.session().any_confirmed());
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
        assert_eq!(timer(&done).1, m.group_gap_ms(1));
    }

    #[test]
    fn an_auto_confirm_whose_text_changed_does_not_fire() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let effects = m.apply(typed(0, "KM"), MonoMs(1_100));
        // Same length, different text: the pending confirm is stale.
        let newer = m.apply(typed(0, "MK"), MonoMs(1_150));
        assert!(fire(&mut m, &effects, 1_200).is_empty());
        assert!(!m.session().any_confirmed());
        // The newer one still does.
        let _ = fire(&mut m, &newer, 1_500);
        assert!(m.session().any_confirmed());
    }

    #[test]
    fn an_auto_confirm_for_a_group_that_has_moved_on_does_not_fire() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let pending = m.apply(typed(0, "KM"), MonoMs(1_100));
        // The answer is confirmed by hand first, so group 0 is no longer current.
        let gap = m.apply(SessionEvent::Confirm, MonoMs(1_150));
        let _ = fire(&mut m, &gap, 1_200);
        assert_eq!(m.session().current_group(), 1);
        assert!(fire(&mut m, &pending, 1_300).is_empty());
        assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
    }

    /// A timer is the machine's to interpret. One it has forgotten — a gap
    /// cut short by a confirm, a window closed by an answer — does nothing,
    /// whatever phase the session is in by the time it fires.
    #[test]
    fn a_timer_the_machine_has_forgotten_does_nothing() {
        let mut m = machine();
        let window = play_out(&mut m, 0, MonoMs(500));
        let gap = m.apply(SessionEvent::Confirm, MonoMs(600));
        assert!(
            fire(&mut m, &window, 700).is_empty(),
            "the window was closed"
        );
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
        let _ = fire(&mut m, &gap, 800);
        assert!(fire(&mut m, &gap, 900).is_empty(), "a timer fires once");
        assert!(
            m.apply(SessionEvent::TimerFired { id: 999 }, MonoMs(1_000))
                .is_empty()
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
    }

    #[test]
    fn typing_is_ignored_while_locked_out_of_turn_or_between_groups() {
        let mut m = machine();
        assert!(m.apply(typed(0, "KM"), MonoMs(5)).is_empty(), "locked");
        assert_eq!(m.session().group(0).map(|g| g.input()), Some(""));

        let mut m = start_with(settings(2, false, 10.0), script(&["KM"], 1));
        assert!(
            m.apply(typed(1, "XX"), MonoMs(5)).is_empty(),
            "not its turn"
        );
        assert_eq!(m.session().group(1).map(|g| g.input()), Some(""));

        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(1_100));
        assert!(
            m.apply(typed(1, "X"), MonoMs(1_200)).is_empty(),
            "in the gap"
        );
    }

    #[test]
    fn confirming_while_the_group_is_still_sending_is_ignored_when_locked() {
        let mut m = machine();
        assert!(m.apply(SessionEvent::Confirm, MonoMs(100)).is_empty());
        assert!(!m.session().any_confirmed());
    }

    #[test]
    fn confirming_during_the_send_when_unlocked_stops_the_audio() {
        let mut m = start_with(settings(2, false, 10.0), script(&["KM"], 1));
        let _ = m.apply(typed(0, "KM"), MonoMs(40));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(50));
        assert!(effects.contains(&SessionEffect::StopAudio));
        assert!(matches!(m.phase(), SessionPhase::InterGroupGap { next: 1 }));
        assert!(!m.session().view().playing);
        // The send stopping late is the confirm's doing, not a failure.
        assert!(
            m.apply(SessionEvent::PlaybackStopped { index: 0 }, MonoMs(80))
                .is_empty()
        );
        let result = m.session().result(100, "2026-09-01".into());
        assert_eq!(
            result.group_timings[0].time_to_complete_ms,
            2.0 * crate::score::MIN_RESPONSE_MS_PER_CHAR
        );
    }

    #[test]
    fn a_second_confirm_for_the_same_group_does_nothing() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        assert!(!m.apply(SessionEvent::Confirm, MonoMs(1_100)).is_empty());
        assert!(m.apply(SessionEvent::Confirm, MonoMs(1_200)).is_empty());
        assert_eq!(m.source.learned.len(), 1);
    }

    #[test]
    fn a_stale_playback_report_is_ignored() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(200));
        assert!(play_out(&mut m, 0, MonoMs(400)).is_empty());
        assert!(matches!(
            m.phase(),
            SessionPhase::AwaitingAnswer { index: 0 }
        ));
        assert!(
            m.apply(SessionEvent::PlaybackStopped { index: 1 }, MonoMs(500))
                .is_empty()
        );
    }

    /// A send that stops before its end — its sound failed — pauses the
    /// session, as a run is paused, rather than end it: nothing answered is
    /// thrown away, and Resume sends the group again from the start. It
    /// says why it is paused, so the screen does not blame a hidden page.
    #[test]
    fn a_send_stopping_pauses_the_session_and_resume_sends_it_again() {
        // Nothing answered yet: nothing is thrown away either.
        let mut m = machine();
        let effects = m.apply(SessionEvent::PlaybackStopped { index: 0 }, MonoMs(10));
        assert_eq!(effects, vec![SessionEffect::ReleaseAudio]);
        assert_eq!(
            m.phase(),
            SessionPhase::Paused {
                index: 0,
                why: PauseWhy::Sound
            }
        );
        let view = m.session().view();
        assert!(view.paused && view.sound_stopped && view.locked);
        let effects = m.apply(SessionEvent::Resume, MonoMs(5_000));
        assert_eq!(
            effects,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert!(!m.session().view().sound_stopped);

        // One group answered: the next one stopping holds the session on it.
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(200));
        let gap = m.apply(SessionEvent::Confirm, MonoMs(300));
        let _ = fire(&mut m, &gap, 800);
        assert!(matches!(m.phase(), SessionPhase::Playing { index: 1 }));
        let effects = m.apply(SessionEvent::PlaybackStopped { index: 1 }, MonoMs(900));
        assert_eq!(effects, vec![SessionEffect::ReleaseAudio]);
        assert_eq!(
            m.phase(),
            SessionPhase::Paused {
                index: 1,
                why: PauseWhy::Sound
            }
        );
        assert!(m.session().any_confirmed());
        // Hidden as well, it is still the sound that holds it.
        assert!(m.apply(SessionEvent::Pause, MonoMs(950)).is_empty());
        assert!(m.session().view().sound_stopped);
    }

    #[test]
    fn ending_a_session_keeps_an_answer_typed_but_not_confirmed() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let _ = m.apply(typed(0, " km "), MonoMs(1_100));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(1_200));
        assert_eq!(m.phase(), SessionPhase::Finished);
        assert!(effects.contains(&SessionEffect::PersistAndShowResults));
        assert!(m.session().any_confirmed());
        // Tidied on the way in.
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("KM"));
        // And it is the last group drawn: ending does not reach for another.
        assert_eq!(m.session().group(1).map(|g| g.sent()), Some(""));
    }

    #[test]
    fn ending_a_session_with_nothing_typed_goes_home() {
        let mut m = machine();
        let _ = play_out(&mut m, 0, MonoMs(1_000));
        let _ = m.apply(typed(0, "   "), MonoMs(1_100));
        let effects = m.apply(SessionEvent::FinishNow, MonoMs(1_200));
        assert_eq!(m.phase(), SessionPhase::Aborted);
        assert!(effects.contains(&SessionEffect::AbortToHome));
    }

    #[test]
    fn abort_during_play_goes_home() {
        let mut m = machine();
        let effects = m.apply(SessionEvent::Abort, MonoMs(10));
        assert_eq!(m.phase(), SessionPhase::Aborted);
        assert!(effects.contains(&SessionEffect::AbortToHome));
        assert!(effects.contains(&SessionEffect::StopAudio));
    }

    #[test]
    fn nothing_at_all_happens_once_the_session_is_over() {
        let mut m = machine();
        let _ = m.apply(SessionEvent::Abort, MonoMs(10));
        assert!(m.is_terminal());
        for event in [
            SessionEvent::Confirm,
            SessionEvent::TimerFired { id: 1 },
            SessionEvent::FinishNow,
            SessionEvent::Abort,
            SessionEvent::PlaybackStopped { index: 0 },
            ended(0),
        ] {
            assert!(m.apply(event.clone(), MonoMs(20)).is_empty(), "{event:?}");
        }
    }

    /// Two groups, KM then UK, a missed one replayed.
    fn replaying() -> SessionMachine<Script> {
        let mut settings = settings(2, true, 10.0);
        settings.playback.replay_missed = true;
        start_with(settings, script(&["KM", "UK"], 1))
    }

    /// Group `index` heard, and answered `text` with Enter at `at`.
    fn answer(
        m: &mut SessionMachine<Script>,
        index: usize,
        text: &str,
        at: u64,
    ) -> Vec<SessionEffect> {
        let _ = play_out(m, index, MonoMs(at - 100));
        let _ = m.apply(typed(index, text), MonoMs(at - 50));
        m.apply(SessionEvent::Confirm, MonoMs(at))
    }

    /// A group with a mistake is shown and sent once more before the next: a
    /// mistake heard of only as the next group comes is one the ear never
    /// gets to put right. The replay is learned from by nobody and times
    /// nothing.
    #[test]
    fn a_missed_group_is_shown_and_sent_once_more_before_the_next() {
        let mut m = replaying();
        let effects = answer(&mut m, 0, "KN", 1_000);
        let shown = |sounding| SessionPhase::Review { index: 0, sounding };
        assert_eq!(m.phase(), shown(false));
        assert!(m.session().view().reviewing);
        assert_eq!(effects[0], SessionEffect::StopAudio);
        assert_eq!(timer(&effects).1, REVIEW_READ_MS);
        // The send it was copied from says it was stopped: not the replay.
        let stopped = SessionEvent::PlaybackStopped { index: 0 };
        assert!(m.apply(stopped, MonoMs(1_010)).is_empty());
        assert_eq!(m.phase(), shown(false));

        let before = m.session().result(0, String::new());
        let effects = fire(&mut m, &effects, 2_000);
        let play = SessionEffect::Play {
            index: 0,
            text: "KM".into(),
        };
        assert_eq!(effects, [play]);
        assert_eq!(m.phase(), shown(true));
        assert!(m.apply(typed(0, "KM"), MonoMs(2_100)).is_empty());
        let _ = m.apply(SessionEvent::PlaybackHeldUp { index: 0 }, MonoMs(2_200));
        let _ = m.apply(missed(0, 0.0, 0.4), MonoMs(2_300));
        let effects = play_out(&mut m, 0, MonoMs(2_500));
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        assert_eq!(m.source.learned.len(), 1);
        assert_eq!(m.session().result(0, String::new()), before);
        let _ = fire(&mut m, &effects, 3_000);
        assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
    }

    /// A group copied right goes straight on, and so does a missed one with
    /// the setting off.
    #[test]
    fn a_group_copied_right_is_not_replayed() {
        let mut m = replaying();
        let _ = answer(&mut m, 0, "KM", 1_000);
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        let mut m = machine();
        let _ = answer(&mut m, 0, "KN", 1_000);
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
    }

    /// Enter goes on from it, but not the Enter pressed as the answer
    /// closed by itself.
    #[test]
    fn enter_goes_on_from_a_missed_group() {
        for sounding in [false, true] {
            let mut m = replaying();
            let effects = answer(&mut m, 0, "KN", 1_000);
            let soon = m.apply(SessionEvent::Confirm, MonoMs(1_200));
            assert!(soon.is_empty(), "{soon:?}");
            if sounding {
                let _ = fire(&mut m, &effects, 2_000);
            }
            let effects = m.apply(SessionEvent::Confirm, MonoMs(2_100));
            assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
            assert!(effects.contains(&SessionEffect::StopAudio), "{effects:?}");
            // The replay stopped says so late, and pauses nothing.
            let stopped = SessionEvent::PlaybackStopped { index: 0 };
            assert!(m.apply(stopped, MonoMs(2_110)).is_empty());
        }
    }

    /// Paused while a missed group is shown, the session goes on with the
    /// next group; its sound failing in the replay pauses it so too.
    #[test]
    fn a_pause_while_a_missed_group_is_shown_goes_on_with_the_next() {
        for event in [
            SessionEvent::Pause,
            SessionEvent::PlaybackStopped { index: 0 },
        ] {
            let mut m = replaying();
            let effects = answer(&mut m, 0, "KN", 1_000);
            let _ = fire(&mut m, &effects, 2_000);
            assert_eq!(m.apply(event, MonoMs(2_100)), [SessionEffect::ReleaseAudio]);
            let _ = m.apply(SessionEvent::Resume, MonoMs(9_000));
            assert_eq!(m.phase(), SessionPhase::Playing { index: 1 });
        }
    }

    /// The last group is replayed as any other, and the results come after
    /// it: or at once, with nobody there to hear it.
    #[test]
    fn a_missed_last_group_is_replayed_before_the_results() {
        for paused in [false, true] {
            let mut m = replaying();
            let effects = answer(&mut m, 0, "KM", 1_000);
            let _ = fire(&mut m, &effects, 2_000);
            let effects = answer(&mut m, 1, "UM", 3_000);
            let _ = fire(&mut m, &effects, 4_000);
            assert_eq!(
                m.phase(),
                SessionPhase::Review {
                    index: 1,
                    sounding: true
                }
            );
            let effects = if paused {
                m.apply(SessionEvent::Pause, MonoMs(4_500))
            } else {
                m.apply(ended(1), MonoMs(4_500))
            };
            assert!(effects.contains(&SessionEffect::PersistAndShowResults));
            assert_eq!(m.phase(), SessionPhase::Finished);
        }
    }

    #[test]
    fn the_last_answer_finishes_the_session() {
        let mut m = start_with(settings(1, true, 10.0), script(&["KM"], 1));
        let _ = play_out(&mut m, 0, MonoMs(500));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(600));
        assert_eq!(
            effects,
            vec![
                SessionEffect::StopAudio,
                SessionEffect::PersistAndShowResults
            ]
        );
        assert_eq!(m.phase(), SessionPhase::Finished);
    }

    #[test]
    fn the_gap_after_a_silent_group_falls_back_to_the_settings_speed() {
        // A group whose playback never reported a speed leaves no measured WPM,
        // so the gap is computed from the settings instead.
        let mut m = machine();
        let _ = m.apply(
            SessionEvent::PlaybackEnded {
                index: 0,
                duration_sec: 0.0,
            },
            MonoMs(10),
        );
        let effects = m.apply(SessionEvent::Confirm, MonoMs(20));
        let playback = &m.session().settings().playback;
        assert_eq!(
            timer(&effects).1,
            compute_after_group_gap_ms(
                playback.char_wpm_min,
                playback.effective_wpm_min,
                playback.extra_word_space_multiplier,
                playback.group_pause_sec,
            )
        );
    }

    /// A send that stalls and catches up can report its end before its audio
    /// could have finished. The answer is timed from where the audio ends.
    #[test]
    fn a_send_never_ends_before_its_audio_does() {
        let mut m = start_with(settings(2, true, 10.0), script(&["KMURE"], 1));
        let _ = m.apply(
            SessionEvent::PlaybackEnded {
                index: 0,
                duration_sec: 2.0,
            },
            MonoMs(500),
        );
        let _ = m.apply(typed(0, "KMURE"), MonoMs(4_000));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(4_000));
        let result = m.session().result(5_000, "2026-09-01".into());
        assert_eq!(result.group_timings[0].time_to_complete_ms, 2_000.0);
    }

    /// A group typed along and confirmed before its send is seen to end
    /// keeps what its characters are timed from, and the speed it was sent
    /// at: both came with the send's start.
    #[test]
    fn a_group_confirmed_before_its_send_ends_keeps_its_timing() {
        let mut m = start_with(settings(1, false, 10.0), script(&["KM"], 1));
        let start = SendStart {
            char_wpm: 27.0,
            effective_wpm: 27.0,
            output_at: MonoMs(20),
            char_ends_ms: vec![180, 540],
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(
            SessionEvent::PlaybackStarted { index: 0, start },
            MonoMs(10),
        );
        let typed = SessionEvent::Input {
            index: 0,
            text: "KM".into(),
            keys: Keys {
                at: vec![Some(MonoMs(450)), Some(MonoMs(800))],
                corrected: Vec::new(),
            },
        };
        let _ = m.apply(typed, MonoMs(800));
        let effects = m.apply(SessionEvent::Confirm, MonoMs(820));
        assert!(effects.contains(&SessionEffect::StopAudio));
        let result = m.session().result(900, "2026-09-01".into());
        let timing = &result.group_timings[0];
        assert_eq!(timing.char_wpm, Some(27.0));
        let times = timing.char_times.as_ref().expect("timed");
        assert_eq!(crate::recognise("KM", "KM", times), [Some(250), Some(240)]);
    }

    /// A first send held up on its way cannot be timed, whether it was
    /// heard out or the group was answered and the send stopped before the
    /// news came, and the group says so; its speed is kept all the same.
    #[test]
    fn a_send_held_up_on_its_way_is_not_timed() {
        for answered_first in [false, true] {
            // Two groups, so the session is still under way when the news
            // comes.
            let mut m = start_with(settings(2, false, 10.0), script(&["K", "M"], 1));
            let start = SendStart {
                char_wpm: 22.0,
                effective_wpm: 22.0,
                output_at: MonoMs(20),
                char_ends_ms: vec![150],
                first_char_ms: 0,
                latency_ms: 0,
            };
            let _ = m.apply(
                SessionEvent::PlaybackStarted { index: 0, start },
                MonoMs(10),
            );
            if answered_first {
                let _ = m.apply(typed(0, "K"), MonoMs(400));
                let effects = m.apply(SessionEvent::Confirm, MonoMs(420));
                assert!(effects.contains(&SessionEffect::StopAudio));
                let _ = m.apply(SessionEvent::PlaybackHeldUp { index: 0 }, MonoMs(450));
                let _ = m.apply(SessionEvent::PlaybackStopped { index: 0 }, MonoMs(450));
            } else {
                let _ = m.apply(SessionEvent::PlaybackHeldUp { index: 0 }, MonoMs(900));
                let ended = SessionEvent::PlaybackEnded {
                    index: 0,
                    duration_sec: 0.15,
                };
                let _ = m.apply(ended, MonoMs(900));
                let _ = m.apply(typed(0, "K"), MonoMs(1_200));
                let _ = m.apply(SessionEvent::Confirm, MonoMs(1_200));
            }
            let timing = &m.session().result(1_300, "2026-09-01".into()).group_timings[0];
            assert_eq!(
                (timing.char_wpm, timing.char_times.clone(), timing.untimed),
                (Some(22.0), None, Some(Untimed::HeldUp)),
                "answered first: {answered_first}"
            );
        }
    }

    /// A send some of whose characters went unheard, its sound skipped by a
    /// browser fallen behind its clock, is no group heard: the answer
    /// window does not open on it, nothing can be answered, and once the
    /// send ends the group goes out again from the start, after the pause
    /// between groups and never a count down, the box locked meanwhile as
    /// it is while the group is sent, and saying why. Heard whole the
    /// second time, it is answered and scored once, from that send: a sound
    /// that failed costs only time. A send only held up, heard late but
    /// whole, is answered as ever.
    #[test]
    fn a_group_heard_in_part_is_sent_again_not_answered() {
        let mut m = start_with(settings(2, true, 10.0), script(&["KM", "UK"], 1));
        let start = |at: u64| SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(at),
            char_ends_ms: vec![300, 500],
            first_char_ms: 0,
            latency_ms: 0,
        };
        let _ = m.apply(
            SessionEvent::PlaybackStarted {
                index: 0,
                start: start(20),
            },
            MonoMs(10),
        );
        let lost = m.apply(missed(0, 0.1, 0.28), MonoMs(300));
        assert!(lost.is_empty(), "the send plays on: {lost:?}");
        assert!(!m.session().view().again, "not yet sent again");
        let again = m.apply(ended(0), MonoMs(520));
        assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
        let (_, gap_ms) = timer(&again);
        assert_eq!(gap_ms, m.group_gap_ms(1), "the pause between groups");
        let view = m.session().view();
        assert!(view.locked && view.playing && view.again, "{view:?}");
        assert_eq!(view.countdown, None);
        assert!(m.apply(typed(0, "KM"), MonoMs(600)).is_empty());
        assert!(m.apply(SessionEvent::Confirm, MonoMs(700)).is_empty());
        assert!(m.source.learned.is_empty(), "nothing answered");

        let resent = fire(&mut m, &again, 520 + u64::from(gap_ms));
        assert_eq!(
            resent,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 0 });
        assert!(m.session().view().again, "said until it is heard");
        let _ = m.apply(
            SessionEvent::PlaybackStarted {
                index: 0,
                start: start(2_000),
            },
            MonoMs(1_990),
        );
        let window = m.apply(ended(0), MonoMs(2_500));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert_eq!(timer(&window).1, 10_000, "the answer window, at last");
        assert!(!m.session().view().again);
        let _ = m.apply(typed(0, "KM"), MonoMs(2_800));
        let next = m.apply(SessionEvent::Confirm, MonoMs(2_900));
        assert_eq!(m.source.learned.len(), 1, "answered once");
        let timing = &m.session().result(3_000, "2026-10-29".into()).group_timings[0];
        assert_eq!(timing.sends, 1, "heard whole once");
        assert_eq!(
            timing.time_to_complete_ms, 300.0,
            "from the send heard whole"
        );
        assert_eq!(timing.char_times, None, "sent twice: not timed");
        assert_eq!(
            timing.untimed,
            Some(Untimed::HeldUp),
            "held up before it was sent again: the first reason found"
        );

        // Held up alone, heard whole: answered as ever.
        let _ = fire(&mut m, &next, 4_000);
        let _ = m.apply(
            SessionEvent::PlaybackStarted {
                index: 1,
                start: start(4_010),
            },
            MonoMs(4_000),
        );
        let _ = m.apply(SessionEvent::PlaybackHeldUp { index: 1 }, MonoMs(4_900));
        let _ = m.apply(ended(1), MonoMs(4_900));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 1 });
    }

    /// `KM` sent from `at` at 20 WPM, spaced to 18, its characters ending
    /// 300 and 500 ms into it.
    fn km_started(at: u64) -> SessionEvent {
        let start = SendStart {
            char_wpm: 20.0,
            effective_wpm: 18.0,
            output_at: MonoMs(at),
            char_ends_ms: vec![300, 500],
            first_char_ms: 0,
            latency_ms: 0,
        };
        SessionEvent::PlaybackStarted { index: 0, start }
    }

    /// A group heard whole once, then in part, has only the lost send made
    /// again, a word space after it, as a repeat: never after a count down,
    /// whatever the settings ask for, its box as it is while the group is
    /// sent — open, the lock off — and what was typed kept. Its first send
    /// stands as heard, and on time: the group is heard as often as it was
    /// planned to be, not once more, and its characters are timed from the
    /// first send.
    #[test]
    fn a_group_heard_in_part_never_counts_down() {
        let mut ask = settings(1, false, 10.0);
        ask.playback.countdown_sec = 2;
        let (mut m, effects) =
            SessionMachine::start(SessionId::new(7), MonoMs(0), ask, script(&["KM"], 2));
        let effects = fire(&mut m, &effects, 1_000);
        let _ = fire(&mut m, &effects, 2_000);
        let space = compute_group_gap_for_wpm(20.0, 18.0, 1.0);
        let after = |at: u64| at + u64::from(space);
        // The first send heard whole, from 2000 to 2500; the second in part.
        let _ = m.apply(km_started(2_000), MonoMs(2_000));
        let gap = m.apply(ended(0), MonoMs(2_500));
        let second = after(2_500);
        let _ = fire(&mut m, &gap, second);
        let _ = m.apply(km_started(second), MonoMs(second));
        let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(second + 400));
        let again = m.apply(ended(0), MonoMs(second + 500));
        assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
        let view = m.session().view();
        assert_eq!(view.countdown, None, "no count down, whatever is asked for");
        assert!(!view.locked && view.playing && view.again, "{view:?}");
        assert_eq!(timer(&again).1, space, "a word space after the lost send");
        assert!(m.apply(typed(0, "K"), MonoMs(second + 600)).is_empty());
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));

        let third = after(second + 500);
        let resent = fire(&mut m, &again, third);
        assert_eq!(
            resent,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert_eq!(m.phase(), SessionPhase::Playing { index: 0 });
        assert_eq!(
            m.session().view().repeat_done,
            1,
            "the first send still done"
        );
        let _ = m.apply(km_started(third), MonoMs(third));
        let window = m.apply(ended(0), MonoMs(third + 500));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert_eq!(
            timer(&window).1,
            10_000,
            "the answer window, not a third send"
        );
        assert!(!m.session().view().again);
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));
        let _ = m.apply(typed(0, "KM"), MonoMs(third + 800));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(third + 900));
        let timing = &m
            .session()
            .result(10_000, "2026-10-30".into())
            .group_timings[0];
        assert_eq!(
            (timing.sends, timing.untimed),
            (2, None),
            "heard twice, as planned, and timed from the first send"
        );
        assert_eq!(
            timing.time_to_complete_ms, 300.0,
            "from the end of the send that took the lost one's place"
        );
    }

    /// A group whose first send went in part unheard goes out again from
    /// the start, after the pause between groups, never after a count down:
    /// its box stays open with the lock off, and what was typed along the
    /// lost send is kept, to be finished before the group goes out again or
    /// after. Either way the group is untimed, its first send held up, and
    /// scored as heard once; and once it goes out again, what was typed
    /// keeps the answer window from closing it.
    #[test]
    fn a_lost_first_send_keeps_the_box_and_what_was_typed() {
        let lost = || {
            let mut ask = settings(1, false, 10.0);
            ask.playback.countdown_sec = 3;
            let (mut m, effects) =
                SessionMachine::start(SessionId::new(7), MonoMs(0), ask, script(&["KM"], 1));
            let effects = fire(&mut m, &effects, 1_000);
            let effects = fire(&mut m, &effects, 2_000);
            let _ = fire(&mut m, &effects, 3_000);
            let _ = m.apply(km_started(3_000), MonoMs(3_000));
            let _ = m.apply(typed(0, "K"), MonoMs(3_350));
            let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(3_400));
            let again = m.apply(ended(0), MonoMs(3_500));
            assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
            let view = m.session().view();
            assert!(!view.locked && view.again, "{view:?}");
            assert_eq!(view.countdown, None);
            assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));
            assert_eq!(
                timer(&again).1,
                m.group_gap_ms(1),
                "the pause between groups"
            );
            (m, again)
        };
        let timing = |m: &SessionMachine<Script>| {
            let timing = &m
                .session()
                .result(30_000, "2026-10-30".into())
                .group_timings[0];
            (timing.sends, timing.untimed)
        };

        // Finished before it goes out again.
        let (mut m, _) = lost();
        let auto = m.apply(typed(0, "KM"), MonoMs(3_700));
        assert_eq!(timer(&auto).1, AUTO_CONFIRM_DELAY_MS);
        let done = m.apply(SessionEvent::Confirm, MonoMs(3_800));
        assert!(
            done.contains(&SessionEffect::PersistAndShowResults),
            "{done:?}"
        );
        assert_eq!(timing(&m), (1, Some(Untimed::HeldUp)));

        // Or sent again, and answered after.
        let (mut m, again) = lost();
        let at = 3_500 + u64::from(timer(&again).1);
        let resent = fire(&mut m, &again, at);
        assert_eq!(
            resent,
            vec![SessionEffect::Play {
                index: 0,
                text: "KM".into()
            }]
        );
        assert_eq!(m.session().group(0).map(|g| g.input()), Some("K"));
        let window = play_out(&mut m, 0, MonoMs(at + 500));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert!(!m.session().view().again);
        assert!(
            fire(&mut m, &window, at + 10_500).is_empty(),
            "an answer begun is waited for"
        );
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        let _ = m.apply(typed(0, "KM"), MonoMs(at + 11_000));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(at + 11_000));
        assert_eq!(timing(&m), (1, Some(Untimed::HeldUp)));
    }

    /// A skip that lost no character — in the quiet before the first, or
    /// after the last, or a sliver of an onset — sends nothing again: the
    /// group is answered as ever, the send heard, and timed as ever, as
    /// what follows a skip plays on its planned time. One across a
    /// character still sends it again, and its first send is no origin to
    /// time it from.
    #[test]
    fn a_skip_that_lost_no_character_is_no_resend() {
        let skipped = |from_sec: f64, until_sec: f64| {
            let mut m = start_with(settings(1, true, 10.0), script(&["KM"], 1));
            let start = SendStart {
                char_wpm: 20.0,
                effective_wpm: 18.0,
                output_at: MonoMs(0),
                char_ends_ms: vec![500, 900],
                first_char_ms: 200,
                latency_ms: 0,
            };
            let _ = m.apply(SessionEvent::PlaybackStarted { index: 0, start }, MonoMs(0));
            let _ = m.apply(missed(0, from_sec, until_sec), MonoMs(950));
            let _ = m.apply(ended(0), MonoMs(1_000));
            m
        };
        for (from_sec, until_sec, skip) in [
            (0.0, 0.15, "before the first character"),
            (0.95, 1.0, "after the last"),
            (0.30, 0.3005, "a sliver"),
        ] {
            let mut m = skipped(from_sec, until_sec);
            assert_eq!(
                m.phase(),
                SessionPhase::AwaitingAnswer { index: 0 },
                "{skip}"
            );
            assert!(!m.session().view().again, "{skip}");
            let _ = m.apply(typed(0, "KM"), MonoMs(1_300));
            let _ = m.apply(SessionEvent::Confirm, MonoMs(1_300));
            let timing = &m.session().result(2_000, "2026-10-30".into()).group_timings[0];
            assert_eq!(
                (timing.sends, timing.time_to_complete_ms, timing.untimed),
                (1, 300.0, None),
                "{skip}: heard, and its send trusted"
            );
        }
        let m = skipped(0.30, 0.45);
        assert_eq!(
            m.phase(),
            SessionPhase::RepeatGap { index: 0 },
            "across a character"
        );
    }

    /// A skip across a character of a group's first send leaves the group
    /// untimed, the audio having said only what it skipped, never that the
    /// send was held up: some of its characters went unheard, so it is no
    /// origin to time them from, however the group goes on.
    #[test]
    fn a_skip_across_a_character_leaves_the_first_send_untimed() {
        let mut m = start_with(settings(1, false, 10.0), script(&["KM"], 1));
        let _ = m.apply(km_started(0), MonoMs(0));
        let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(400));
        let again = m.apply(ended(0), MonoMs(500));
        assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
        let _ = fire(&mut m, &again, 2_000);
        let _ = m.apply(km_started(2_000), MonoMs(2_000));
        let _ = m.apply(ended(0), MonoMs(2_500));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        let keys = Keys {
            at: vec![Some(MonoMs(2_600)), Some(MonoMs(2_800))],
            corrected: Vec::new(),
        };
        let _ = m.apply(
            SessionEvent::Input {
                index: 0,
                text: "KM".into(),
                keys,
            },
            MonoMs(2_800),
        );
        let _ = m.apply(SessionEvent::Confirm, MonoMs(2_800));
        let timing = &m.session().result(3_000, "2026-10-31".into()).group_timings[0];
        assert_eq!(
            (timing.untimed, timing.char_times.is_none()),
            (Some(Untimed::HeldUp), true),
            "{timing:?}"
        );
    }

    /// A skip that lost a character, found only once the group was answered
    /// along its first send — the page busy, its keys handled before the
    /// poll that found the skip — still leaves the group untimed: its first
    /// send is no origin to time it from, however late the news.
    #[test]
    fn a_lossy_skip_told_after_the_answer_still_untimes_the_group() {
        // Two groups, so the session is still under way when the news
        // comes.
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "KM"], 1));
        let _ = m.apply(km_started(0), MonoMs(0));
        let keys = Keys {
            at: vec![Some(MonoMs(450)), Some(MonoMs(650))],
            corrected: Vec::new(),
        };
        let _ = m.apply(
            SessionEvent::Input {
                index: 0,
                text: "KM".into(),
                keys,
            },
            MonoMs(650),
        );
        let _ = m.apply(SessionEvent::Confirm, MonoMs(650));
        assert_ne!(m.phase(), SessionPhase::Playing { index: 0 }, "answered");
        let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(660));
        let timing = &m.session().result(1_000, "2026-10-31".into()).group_timings[0];
        assert_eq!(
            (timing.untimed, timing.char_times.is_none()),
            (Some(Untimed::HeldUp), true),
            "{timing:?}"
        );
    }

    /// The same skip found only once the session had paused — the page
    /// stalled long enough to be taken for away — the answer typed in full
    /// along the send: resumed, the answer confirms itself, untimed.
    #[test]
    fn a_lossy_skip_told_after_a_pause_still_untimes_the_group() {
        let mut m = start_with(settings(2, false, 10.0), script(&["KM", "KM"], 1));
        let _ = m.apply(km_started(0), MonoMs(0));
        let keys = Keys {
            at: vec![Some(MonoMs(450)), Some(MonoMs(650))],
            corrected: Vec::new(),
        };
        let _ = m.apply(
            SessionEvent::Input {
                index: 0,
                text: "KM".into(),
                keys,
            },
            MonoMs(650),
        );
        let _ = m.apply(SessionEvent::Pause, MonoMs(700));
        let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(2_800));
        let auto = m.apply(SessionEvent::Resume, MonoMs(9_000));
        let _ = fire(&mut m, &auto, 9_000 + u64::from(AUTO_CONFIRM_DELAY_MS));
        assert_eq!(m.phase(), SessionPhase::InterGroupGap { next: 1 });
        let timing = &m
            .session()
            .result(10_000, "2026-10-31".into())
            .group_timings[0];
        assert_eq!(
            (timing.untimed, timing.char_times.is_none()),
            (Some(Untimed::HeldUp), true),
            "{timing:?}"
        );
    }

    /// A group every send of which goes in part unheard is sent again
    /// twice, then answered, the last send counted as heard: a stream that
    /// keeps skipping never keeps a group from its answer, nor the box
    /// locked for ever. Its first send held up, it is untimed.
    #[test]
    fn a_group_whose_every_send_is_missed_is_answered_after_two_resends() {
        let mut m = start_with(settings(1, true, 10.0), script(&["KM"], 1));
        let lost = |m: &mut SessionMachine<Script>, at: u64| {
            let _ = m.apply(km_started(at), MonoMs(at));
            let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(at + 400));
            m.apply(ended(0), MonoMs(at + 500))
        };
        let plays = |effects: &[SessionEffect]| {
            effects
                .iter()
                .filter(|e| matches!(e, SessionEffect::Play { .. }))
                .count()
        };
        let again = lost(&mut m, 0);
        assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
        assert_eq!(plays(&fire(&mut m, &again, 2_000)), 1, "sent again");
        let again = lost(&mut m, 2_000);
        assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
        assert_eq!(plays(&fire(&mut m, &again, 4_000)), 1, "and again");
        let window = lost(&mut m, 4_000);
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert_eq!(timer(&window).1, 10_000, "the answer window, after all");
        let view = m.session().view();
        assert!(!view.locked && !view.again, "{view:?}");
        let _ = m.apply(typed(0, "KM"), MonoMs(4_800));
        let _ = m.apply(SessionEvent::Confirm, MonoMs(4_800));
        let timing = &m.session().result(5_000, "2026-10-30".into()).group_timings[0];
        assert_eq!((timing.sends, timing.untimed), (1, Some(Untimed::HeldUp)));
    }

    /// Only what the send that ends missed sends the group again: an
    /// attempt that failed after missing some, tried again and heard whole,
    /// is answered; and a group answered in full as it was sent, its
    /// confirm waiting, is not sent again, as a pause leaves it.
    #[test]
    fn a_group_heard_whole_after_all_is_not_sent_again() {
        let mut m = machine();
        let _ = m.apply(missed(0, 0.1, 0.4), MonoMs(200));
        let _ = play_out(&mut m, 0, MonoMs(600));
        assert_eq!(m.phase(), SessionPhase::AwaitingAnswer { index: 0 });

        let mut open = start_with(settings(1, false, 10.0), script(&["KM"], 1));
        let _ = open.apply(typed(0, "KM"), MonoMs(300));
        let _ = open.apply(missed(0, 0.1, 0.4), MonoMs(350));
        let _ = open.apply(ended(0), MonoMs(400));
        assert_eq!(open.phase(), SessionPhase::AwaitingAnswer { index: 0 });
        assert!(!open.session().view().again);
    }

    /// A send some of whose characters went unheard is no hearing, however
    /// it ends, even once its first character was due to have sounded:
    /// what of it was heard before the skip is not weighed, and a sound
    /// that failed costs only time. Sent again, and paused in the pause
    /// before it goes out again; cut by a pause; or typed along: each is
    /// scored as heard once.
    #[test]
    fn a_send_some_of_which_went_unheard_is_no_hearing() {
        let heard_again = |m: &mut SessionMachine<Script>, at: u64| {
            let again = m.apply(SessionEvent::Resume, MonoMs(at));
            assert!(
                again
                    .iter()
                    .any(|e| matches!(e, SessionEffect::Play { .. })),
                "{again:?}"
            );
            let _ = m.apply(kmr_started(at), MonoMs(at));
            let _ = m.apply(kmr_ended(), MonoMs(at + 800));
            let _ = m.apply(typed(0, "KMR"), MonoMs(at + 1_000));
            let _ = m.apply(SessionEvent::Confirm, MonoMs(at + 1_000));
        };
        let sends = |m: &SessionMachine<Script>| {
            let timing = &m.session().result(0, "2026-10-30".into()).group_timings[0];
            (timing.sends, timing.time_to_complete_ms)
        };

        // Skipped once its first character had sounded, then sent again.
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let _ = m.apply(missed(0, 0.45, 0.6), MonoMs(600));
        let _ = m.apply(kmr_ended(), MonoMs(800));
        assert_eq!(m.phase(), SessionPhase::RepeatGap { index: 0 });
        assert!(m.session().view().again);
        let _ = m.apply(SessionEvent::Pause, MonoMs(900));
        assert!(
            !m.session().view().again,
            "sent again for the pause, as any group is"
        );
        heard_again(&mut m, 10_000);
        assert_eq!(sends(&m), (1, 300.0), "sent again");

        // Skipped from the start, then cut by a pause once its first
        // character was due.
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 1));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let _ = m.apply(missed(0, 0.0, 0.1), MonoMs(100));
        let _ = m.apply(SessionEvent::Pause, MonoMs(600));
        heard_again(&mut m, 10_000);
        assert_eq!(sends(&m), (1, 300.0), "cut by a pause");

        // Its second send skipped, and typed along once its first character
        // was due: timed from the first.
        let mut m = start_with(settings(1, false, 10.0), script(&["KMR"], 2));
        let _ = m.apply(kmr_started(0), MonoMs(0));
        let gap = m.apply(kmr_ended(), MonoMs(800));
        let _ = fire(&mut m, &gap, 1_900);
        let _ = m.apply(kmr_started(2_000), MonoMs(1_900));
        let _ = m.apply(missed(0, 0.05, 0.1), MonoMs(2_100));
        let auto = m.apply(typed(0, "KMR"), MonoMs(2_300));
        let _ = fire(&mut m, &auto, 2_300 + u64::from(AUTO_CONFIRM_DELAY_MS));
        assert!(m.session().any_confirmed());
        assert_eq!(sends(&m), (1, 1_500.0), "typed along");
    }
}
