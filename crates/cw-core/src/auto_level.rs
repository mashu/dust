//! Automatic level adjustment after a session.
//!
//! A level that brings in characters asks two things of a session, on each
//! axis by itself:
//!
//! - Do you copy the characters in play? The threshold is held to the
//!   groups that say so apart from the speed ([`known_groups`]): every group
//!   where one speed is set, the slower half where each is drawn from a
//!   range, and while adaptive speed steers those sent at the bottom of the
//!   range, where the speed can go no lower. Anywhere above it adaptive speed
//!   holds the share at its aim by design, and there is nothing to ask.
//! - Does the newest keep up with the rest? It is held against the others
//!   of the same sessions, at the same speeds ([`Newcomer`]).
//!
//! Both, and the session counts towards a new character. It counts towards
//! setting the newest aside only when that is still far behind after a fair
//! try, or when the characters before it are themselves far short of the
//! threshold ([`FAR_SHORT_PCT`]), as at a level set too high by hand. In
//! between it counts neither way: a new character is missed at first, and
//! an off day is no reason to take one away.
//!
//! Every session used to be held to the threshold whole. A session one
//! miss short of it then took the newest character away, and with speeds
//! drawn past what a learner copies they fell from level 10 to level 1
//! knowing every letter (`learner_sim`).
//!
//! A callsign tier brings in no character, so a session there is held to
//! the threshold whole, as follows. The adaptive features hold that share
//! steady by design, so with either on a session is judged on what it
//! leaves free:
//!
//! - Adaptive group size holds the share of groups copied whole at its aim
//!   by sending them shorter, and the characters it loses off their ends
//!   are its to answer for. They are left out ([`judged_tally`]): what is
//!   judged is the characters the speed could have changed, the ones you
//!   reached. How well you recognise them is what the length leaves free.
//!   So they are for the characters of a level.
//! - Adaptive speed holds the share of characters right at its aim by
//!   sending faster or slower, so in the middle of the speed range a session
//!   says only how fast you copy, not whether you are ready for a harder
//!   tier, and counts neither way. Only once the speed is pressed against an
//!   end of the range, and can go no further, does the share move again. The
//!   session is then judged on the groups sent at that end ([`AT_AN_END`]),
//!   as one sent at that speed alone is: the draw still sends some groups
//!   well inside the range, and they say nothing of the end. Too few groups
//!   sent at an end to be a session's worth, and it counts neither way.

use std::borrow::Cow;

use crate::alignment::{CopyTally, judged_copy};
use crate::newcomer::{ENOUGH_TRIES, Newcomer, Standing};
use crate::session::{GroupResult, GroupSession, SessionResult};
use crate::settings::{
    ADJUST_THRESHOLD_MAX_PCT, ADJUST_THRESHOLD_MIN_PCT, CharSetMode, LevelAxis, MixedAutoLevelAxis,
    SpeedPath, TrainingSettings, adaptive_bounds, adaptive_speed_path, length_floor, unlocked,
};

/// How near an end of the speed range, in log speed, a group is sent for it
/// to count as sent at that end: within about 5%. Pressed against an end,
/// adaptive speed sends most groups within a few percent of it; anywhere it
/// can still move, the middle of what it sends sits where you copy its aim.
const AT_AN_END: f64 = 0.05;

/// How far short of the threshold, in points of percent, the characters
/// before the newest are for the level to be past what you know.
const FAR_SHORT_PCT: f64 = 20.0;

/// Where one run of auto-level counters is kept.
///
/// Every level of every alphabet counts its own sessions, so a run earned at
/// one never moves another. The text is the storage key, and older saves
/// hold their counters under it, so its shape does not change.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CountersKey(String);

impl CountersKey {
    /// The counters for the settings as they are now.
    pub fn of(settings: &TrainingSettings) -> Self {
        let fingerprint = settings.alphabet_fingerprint();
        let level = settings.active_level();
        Self(match settings.curriculum.char_set_mode {
            CharSetMode::Mixed => format!(
                "mixed_{level}_{}_{fingerprint}",
                settings.level(LevelAxis::Digits)
            ),
            CharSetMode::Digits => format!("digits_{level}_{fingerprint}"),
            // A contest run never reaches auto level; its tier is the
            // callsign one, so its key is too.
            CharSetMode::Callsign | CharSetMode::Contest => format!("callsign_{level}"),
            CharSetMode::Words => format!("words_{level}"),
            CharSetMode::Koch => format!("koch_{level}_{fingerprint}"),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key a store holds counters under, read back as it was stored
    /// ([`Self::as_str`]): as a store lists every run it keeps, and sync
    /// carries them between devices.
    pub fn named(key: impl Into<String>) -> Self {
        Self(key.into())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AutoLevelCounters {
    pub above: u32,
    pub below: u32,
}

/// A level the trainer moved after a session, and the evidence it moved on.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoLevelChange {
    pub axis: LevelAxis,
    pub from: u32,
    pub to: u32,
    /// The character the level brought in, for a rise, or set aside, for a
    /// fall. None for a callsign tier, which moves the shape of the calls.
    pub character: Option<char>,
    pub evidence: Evidence,
    /// The threshold sessions are held to, in percent.
    pub threshold_pct: f64,
    /// Sessions that counted towards the move.
    pub sessions: u32,
    /// In Mixed, the axis that moves next time the evidence does not say.
    pub next_mixed_axis: Option<MixedAutoLevelAxis>,
    /// The runs to forget: the level left and the level arrived at both start
    /// counting afresh.
    pub counters_cleared: [CountersKey; 2],
}

/// What the last session of a run said, that moved the level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Evidence {
    /// The session's accuracy as auto level judges it ([`judged_tally`]),
    /// in percent: a callsign tier's. While adaptive speed steers, `at_wpm`
    /// is the end of the speed range it was sent at: its character and
    /// effective speed, in WPM, as the speed settings put it.
    Session {
        accuracy_pct: f64,
        at_wpm: Option<(f64, f64)>,
    },
    /// The newest character of the level left, keeping up for a rise and
    /// far behind for a fall.
    Newest(Newcomer),
    /// The characters before the newest were themselves far short of the
    /// threshold: the share of them right, in percent.
    TheRest { accuracy_pct: f64 },
}

impl AutoLevelChange {
    pub fn raised(&self) -> bool {
        self.to > self.from
    }
}

/// Whether a session was long enough to count: half the groups it set out to
/// send. One fumbled group, or an audio failure after the first, is not a
/// session's worth of evidence either way.
fn counts_toward_level(result: &SessionResult, settings: &TrainingSettings) -> bool {
    a_sessions_worth(result.groups.len(), settings)
}

/// Whether `groups` groups are a session's worth of evidence: half the
/// groups a session sets out to send.
fn a_sessions_worth(groups: usize, settings: &TrainingSettings) -> bool {
    let planned = settings.curriculum.num_groups.max(1) as usize;
    groups * 2 >= planned
}

/// The axes `settings` practise, in the order they take turns: the mode's
/// own, or Mixed's two from the stored next one.
fn axes_in_turn(settings: &TrainingSettings) -> Vec<LevelAxis> {
    let mode = settings.curriculum.char_set_mode;
    if mode != CharSetMode::Mixed {
        return vec![mode.axis()];
    }
    let next = settings.auto_level.mixed_auto_level_next_axis;
    [next, next.flip()]
        .into_iter()
        .filter(|axis| settings.mixed_axis_practised(*axis))
        .map(LevelAxis::from)
        .collect()
}

/// Whether `axis` brings a character in with each level.
fn brings_characters(axis: LevelAxis) -> bool {
    matches!(axis, LevelAxis::Letters | LevelAxis::Digits)
}

/// What auto level judges `groups` of a session by under `settings`
/// ([`judged_copy`]).
fn judged_groups<'a>(
    groups: impl IntoIterator<Item = &'a GroupResult>,
    settings: &TrainingSettings,
) -> CopyTally {
    let floor = length_floor(settings);
    let mut tally = CopyTally::default();
    for group in groups {
        tally.merge(&judged_copy(&group.sent, &group.received, floor));
    }
    tally
}

/// What auto level judges a whole session by: as it was scored, unless
/// adaptive group size steers ([`judged_copy`]).
fn judged_tally<'a>(result: &'a SessionResult, settings: &TrainingSettings) -> Cow<'a, CopyTally> {
    if adaptive_bounds(settings).is_none() {
        return Cow::Borrowed(&result.tally);
    }
    Cow::Owned(judged_groups(&result.groups, settings))
}

/// What the groups of `result` sent at an end of the speed range say, as
/// auto level judges them: those whose copy speed, in log speed, `at_end`
/// takes as at it. None when they are too few to be a session's worth.
fn judged_at_end(
    result: &SessionResult,
    settings: &TrainingSettings,
    at_end: impl Fn(f64) -> bool,
) -> Option<CopyTally> {
    let groups: Vec<&GroupResult> = result
        .groups
        .iter()
        .enumerate()
        .filter(|(index, _)| at_end(result.group_speed(*index).ln()))
        .map(|(_, group)| group)
        .collect();
    a_sessions_worth(groups.len(), settings).then(|| judged_groups(groups, settings))
}

/// How a session counts towards its level's runs.
#[derive(Clone, Debug, PartialEq)]
struct Verdict {
    /// The share of the characters it was judged by right, from 0 to 1.
    accuracy: f64,
    /// Towards a rise, towards a fall, or, while adaptive speed can still
    /// move either way, neither.
    raise: Option<bool>,
    /// While adaptive speed steers, the end of the range it was pressed
    /// against: its character and effective speed, in WPM.
    at_wpm: Option<(f64, f64)>,
}

/// How `result` counts at a callsign tier under `settings`, held to
/// `threshold_pct`: see the module's notes.
fn verdict(result: &SessionResult, settings: &TrainingSettings, threshold_pct: f64) -> Verdict {
    let good = |accuracy: f64| accuracy * 100.0 >= threshold_pct;
    let tally = judged_tally(result, settings);
    let Some(path) = adaptive_speed_path(settings) else {
        let accuracy = if adaptive_bounds(settings).is_some() {
            tally.accuracy()
        } else {
            result.accuracy
        };
        return Verdict {
            accuracy,
            raise: Some(good(accuracy)),
            at_wpm: None,
        };
    };
    let (slowest, fastest) = path.bounds();
    let (bottom_end, top_end) = path.ends();
    let top = judged_at_end(result, settings, |speed| speed >= fastest.ln() - AT_AN_END);
    let bottom = judged_at_end(result, settings, |speed| speed <= slowest.ln() + AT_AN_END);
    // Pressed against an end, the speed can go no further, and the session
    // is judged on the groups sent there, as one sent at that speed alone
    // is. A range so narrow that a session is at both ends rises at the
    // top, falls at the bottom, and counts neither way when it is short at
    // the top but at the threshold at the bottom.
    let at_end = match (top, bottom) {
        (Some(top), _) if good(top.accuracy()) => Some((top, top_end)),
        (_, Some(bottom)) if !good(bottom.accuracy()) => Some((bottom, bottom_end)),
        (Some(top), None) => Some((top, top_end)),
        (None, Some(bottom)) => Some((bottom, bottom_end)),
        _ => None,
    };
    let Some((judged, end)) = at_end else {
        let accuracy = tally.accuracy();
        return Verdict {
            accuracy,
            raise: None,
            at_wpm: None,
        };
    };
    let accuracy = judged.accuracy();
    Verdict {
        accuracy,
        raise: Some(good(accuracy)),
        at_wpm: Some(end),
    }
}

/// What a session says of one axis: that it is ready to rise, or should
/// fall, and why.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Judged {
    axis: LevelAxis,
    raise: bool,
    evidence: Evidence,
}

/// Which groups of a session the threshold is held to at a level that
/// brings in characters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeldTo {
    /// Every group: one speed is set.
    EveryGroup,
    /// The slower half of them: each is sent at a speed drawn from a range.
    SlowerHalf,
    /// Those at the bottom of the range, its character and effective speed
    /// in WPM, once the speed can go no lower: adaptive speed steers.
    SlowestSpeed((f64, f64)),
}

impl HeldTo {
    fn of(settings: &TrainingSettings) -> Self {
        if let Some(path) = adaptive_speed_path(settings) {
            Self::SlowestSpeed(path.ends().0)
        } else if SpeedPath::of(settings).has_room() {
            Self::SlowerHalf
        } else {
            Self::EveryGroup
        }
    }
}

/// The groups of `result` that say whether its characters are known,
/// whatever the speed ([`HeldTo`]). None while adaptive speed can still
/// slow down: too few groups at the bottom of the range to be a session's
/// worth.
fn known_groups(result: &SessionResult, settings: &TrainingSettings) -> Option<CopyTally> {
    if let Some(path) = adaptive_speed_path(settings) {
        let slowest = path.bounds().0.ln();
        return judged_at_end(result, settings, |speed| speed <= slowest + AT_AN_END);
    }
    // At one speed every group is as slow as the middle one, so all of them
    // are read.
    let speeds: Vec<f64> = (0..result.groups.len())
        .map(|index| result.group_speed(index))
        .collect();
    let mut sorted = speeds.clone();
    sorted.sort_by(f64::total_cmp);
    let middle = *sorted.get(sorted.len().saturating_sub(1) / 2)?;
    let slower = result
        .groups
        .iter()
        .zip(speeds)
        .filter(|(_, speed)| *speed <= middle)
        .map(|(group, _)| group);
    Some(judged_groups(slower, settings))
}

/// What `result`, after the sessions `earlier`, says of `axis`, whose levels
/// bring in characters: see the module's notes. None where it counts
/// neither way.
fn judge_characters(
    axis: LevelAxis,
    result: &SessionResult,
    earlier: &[SessionResult],
    settings: &TrainingSettings,
    threshold_pct: f64,
) -> Option<Judged> {
    // A session kept late, as one the app stopped under is, may find others
    // after it in the history, or itself.
    let before = earlier
        .iter()
        .rev()
        .filter(|each| each.timestamp < result.timestamp);
    let newest = Newcomer::of(axis, std::iter::once(result).chain(before), settings)?;
    let known = unlocked(settings, axis);
    let judged = known_groups(result, settings);
    // In a mode with one axis every character typed is its own, those that
    // were never sent among them, so a padded answer costs as it does the
    // session's accuracy.
    let mixed = settings.curriculum.char_set_mode == CharSetMode::Mixed;
    let passes = judged.as_ref().is_none_or(|tally| {
        tally
            .accuracy_where(|c| !mixed || known.contains(&c))
            .is_some_and(|right| right * 100.0 >= threshold_pct)
    });
    // The ones before the newest, by themselves: however well that is
    // copied, it does not stand in for them.
    let rest = |c: char| c != newest.character && known.contains(&c);
    let far_short = judged.as_ref().and_then(|tally| {
        let tries: u32 = tally
            .sent
            .iter()
            .filter(|(c, _)| rest(**c))
            .map(|(_, copied)| copied.total)
            .fold(0, u32::saturating_add);
        let accuracy_pct = tally.accuracy_where(rest)? * 100.0;
        (tries >= ENOUGH_TRIES && accuracy_pct < threshold_pct - FAR_SHORT_PCT)
            .then_some(accuracy_pct)
    });
    let (raise, evidence) = match (newest.standing(), far_short) {
        (Standing::FarBehind, _) => (false, Evidence::Newest(newest)),
        (_, Some(accuracy_pct)) => (false, Evidence::TheRest { accuracy_pct }),
        (Standing::KeepsUp, None) if passes => (true, Evidence::Newest(newest)),
        _ => return None,
    };
    Some(Judged {
        axis,
        raise,
        evidence,
    })
}

/// What `result`, after the sessions `earlier`, says of each axis it has
/// something to say of, in the order they take turns.
fn judge(
    result: &SessionResult,
    earlier: &[SessionResult],
    settings: &TrainingSettings,
    threshold_pct: f64,
) -> Vec<Judged> {
    axes_in_turn(settings)
        .into_iter()
        .filter_map(|axis| {
            if brings_characters(axis) {
                return judge_characters(axis, result, earlier, settings, threshold_pct);
            }
            let verdict = verdict(result, settings, threshold_pct);
            Some(Judged {
                axis,
                raise: verdict.raise?,
                evidence: Evidence::Session {
                    accuracy_pct: verdict.accuracy * 100.0,
                    at_wpm: verdict.at_wpm,
                },
            })
        })
        .collect()
}

/// Decide whether the session just finished moves a level. Counts it in
/// `counters`, the run for the level it was at, and returns the change when
/// the run is long enough and there is somewhere to move. `earlier` is the
/// history it joins, oldest first: how the newest character has done since
/// its level brought it in is read from it.
///
/// A session only ever moves the level its own way: a good one can complete
/// a run up, a bad one a run down. The other run may already be long enough
/// — its target was lowered since, or it was switched back on — and is left
/// for a session of its own kind to complete: a session at 40% never raises
/// the level, whatever went before it. One that is neither counts neither
/// way ([`judge`]). In Mixed each axis earns its own move, and one ready to
/// rise goes before one that should fall: that one falls next time.
pub fn evaluate_auto_level(
    result: &SessionResult,
    earlier: &[SessionResult],
    settings: &TrainingSettings,
    counters: &mut AutoLevelCounters,
) -> Option<AutoLevelChange> {
    if !settings.auto_level.auto_adjust_level || !counts_toward_level(result, settings) {
        return None;
    }
    let threshold_pct = settings
        .auto_level
        .auto_adjust_threshold
        .clamp(ADJUST_THRESHOLD_MIN_PCT, ADJUST_THRESHOLD_MAX_PCT);
    let judged = judge(result, earlier, settings, threshold_pct);
    let raise = judged.iter().any(|each| each.raise);
    if judged.is_empty() {
        return None;
    }
    // Counters come back from storage, so they are not trusted to be small.
    let (run, target) = if raise {
        counters.above = counters.above.saturating_add(1);
        (
            counters.above,
            settings.auto_level.auto_adjust_above_threshold_count,
        )
    } else {
        counters.below = counters.below.saturating_add(1);
        (
            counters.below,
            settings.auto_level.auto_adjust_below_threshold_count,
        )
    };
    if target == 0 || run < target {
        return None;
    }

    let delta = if raise { 1 } else { -1 };
    let moved = judged
        .into_iter()
        .filter(|each| each.raise == raise)
        .find_map(|each| step_axis(settings, each.axis, delta).map(|step| (each, step)));
    let Some((Judged { axis, evidence, .. }, (from, to))) = moved else {
        // Nowhere to go: the run is spent rather than kept pressing.
        if raise {
            counters.above = 0;
        } else {
            counters.below = 0;
        }
        return None;
    };

    let next_mixed_axis = (settings.curriculum.char_set_mode == CharSetMode::Mixed).then(|| {
        let moved = if axis == LevelAxis::Digits {
            MixedAutoLevelAxis::Digits
        } else {
            MixedAutoLevelAxis::Letters
        };
        // Take turns, but only onto an axis that is being practised.
        if settings.mixed_axis_practised(moved.flip()) {
            moved.flip()
        } else {
            moved
        }
    });
    let mut after = settings.clone();
    after.set_level(axis, to);
    let character = brings_characters(axis)
        .then(|| unlocked(if raise { &after } else { settings }, axis))
        .and_then(|known| known.last().copied());
    Some(AutoLevelChange {
        axis,
        from,
        to,
        character,
        evidence,
        threshold_pct,
        sessions: run,
        next_mixed_axis,
        counters_cleared: [CountersKey::of(settings), CountersKey::of(&after)],
    })
}

/// Put a change into the settings, where the level it moves is still kept
/// where the session left it ([`AutoLevelChange::from`]), whatever alphabet
/// reads it now: the change was earned there, and the runs it clears are
/// that level's. A level moved since, by hand, in another window or by
/// sync, as a session the app stopped under is settled only at the next
/// launch, is left where it is now, as is one a longer alphabet has reached
/// since; so is Mixed's turn. Whether the change was put in.
pub fn apply_auto_level(settings: &mut TrainingSettings, change: &AutoLevelChange) -> bool {
    // A change is only ever made from a level kept inside the alphabet it
    // was earned in ([`evaluate_auto_level`]), so where it was earned is the
    // level as it was kept, the axis's bottom for one kept under it.
    let kept = settings
        .stored_level(change.axis)
        .max(change.axis.min_level());
    if kept != change.from {
        return false;
    }
    settings.set_level(change.axis, change.to);
    if let Some(axis) = change.next_mixed_axis {
        settings.auto_level.mixed_auto_level_next_axis = axis;
    }
    *settings = std::mem::take(settings).clamp();
    true
}

#[derive(Clone, Debug, PartialEq)]
pub struct AutoLevelProgress {
    pub threshold: f64,
    pub above_count: u32,
    pub below_count: u32,
    pub above_target: u32,
    pub below_target: u32,
    /// No session can raise the level: Sessions above is at zero.
    pub above_disabled: bool,
    /// No session can lower it: Sessions below is at zero, or a fall has
    /// nowhere to go, every level it could move being at its bottom or
    /// kept above the top of the alphabet chosen now.
    pub below_disabled: bool,
    pub alternating_mixed: bool,
    pub next_mixed_axis: Option<MixedAutoLevelAxis>,
    /// The newest character of each axis practised, and how it is coming
    /// along: none for a callsign tier.
    pub newest: Vec<Newcomer>,
    /// Which groups the threshold is held to, at a level that brings in
    /// characters: none for a callsign tier.
    pub held_to: Option<HeldTo>,
    /// At a callsign tier, while adaptive speed steers, the slowest and
    /// fastest end of its range, each its character and effective speed in
    /// WPM, as the speed settings put them: a session counts only once it is
    /// sent at one of them.
    pub judged_at: Option<((f64, f64), (f64, f64))>,
    /// Adaptive group size steers, and a session is judged on the
    /// characters you reached, not as it was scored ([`judged_copy`]).
    pub judged_on_reached: bool,
}

/// How the run for `settings` stands, after the sessions of `history`,
/// oldest first.
pub fn auto_level_progress(
    settings: &TrainingSettings,
    counters: AutoLevelCounters,
    history: &[SessionResult],
) -> Option<AutoLevelProgress> {
    // Off, or no level to move: a word list, or a contest.
    if !settings.auto_level.auto_adjust_level || !settings.curriculum.char_set_mode.levels() {
        return None;
    }
    let mixed = settings.curriculum.char_set_mode == CharSetMode::Mixed;
    // The axis that moves next, as far as one is being practised.
    let next_mixed_axis = mixed.then(|| {
        let stored = settings.auto_level.mixed_auto_level_next_axis;
        if !settings.mixed_axis_practised(stored) && settings.mixed_axis_practised(stored.flip()) {
            stored.flip()
        } else {
            stored
        }
    });
    let above_target = settings.auto_level.auto_adjust_above_threshold_count;
    let below_target = settings.auto_level.auto_adjust_below_threshold_count;
    let threshold = settings
        .auto_level
        .auto_adjust_threshold
        .clamp(ADJUST_THRESHOLD_MIN_PCT, ADJUST_THRESHOLD_MAX_PCT);
    // Every axis being practised is in the running; a move none of them can
    // make never comes, a rise past the top of every alphabet no more than a
    // fall below the bottom of every one.
    let axes = axes_in_turn(settings);
    let moves = |delta: i32| {
        axes.iter()
            .any(|axis| step_axis(settings, *axis, delta).is_some())
    };
    let (rises, falls) = (moves(1), moves(-1));
    let characters = axes.iter().copied().any(brings_characters);
    Some(AutoLevelProgress {
        threshold,
        above_count: counters.above,
        below_count: counters.below,
        above_target,
        below_target,
        above_disabled: above_target == 0 || !rises,
        below_disabled: below_target == 0 || !falls,
        alternating_mixed: mixed,
        next_mixed_axis,
        newest: axes
            .iter()
            .filter_map(|axis| Newcomer::of(*axis, history.iter().rev(), settings))
            .collect(),
        held_to: characters.then(|| HeldTo::of(settings)),
        judged_at: adaptive_speed_path(settings)
            .filter(|_| !characters)
            .map(|path| path.ends()),
        judged_on_reached: adaptive_bounds(settings).is_some(),
    })
}

/// The share of characters right a session's accuracy has to reach for
/// it to count towards the next level, in percent, when that is what is held
/// to it: auto level is on and can level up, the character set has a level
/// to move, neither adaptive feature steers, and at a level that brings in
/// characters one speed is set and one axis practised. What the Overview's
/// accuracy chart marks.
pub fn level_up_line(settings: &TrainingSettings) -> Option<f64> {
    let progress = auto_level_progress(settings, AutoLevelCounters::default(), &[])?;
    let as_scored = !progress.judged_on_reached
        && progress.judged_at.is_none()
        && matches!(progress.held_to, None | Some(HeldTo::EveryGroup))
        && progress.newest.len() < 2;
    (!progress.above_disabled && as_scored).then_some(progress.threshold)
}

/// A session as it ends: scored, and what it does to the level.
#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub result: SessionResult,
    /// The level the session moved, if its run earned a move.
    pub change: Option<AutoLevelChange>,
    /// The settings to go on with: the session's own, the change made.
    pub settings: TrainingSettings,
    /// What becomes of the auto-level counters.
    pub counters: CountersUpdate,
}

/// What finishing a session does to the stored auto-level counters.
#[derive(Clone, Debug, PartialEq)]
pub enum CountersUpdate {
    /// The run goes on: these are its counters now.
    Keep(CountersKey, AutoLevelCounters),
    /// The level moved: the runs it left and arrived at start afresh.
    Clear([CountersKey; 2]),
}

/// Finish `session`: score it, count it towards its level's run, and move
/// the level if the run has earned it.
///
/// `earlier` is the history it joins, oldest first, and `counters` are the
/// run so far, for the level the session was at.
/// `finished_at` is the wall time it ended at, and `date` the local day it
/// counts towards.
pub fn complete_session(
    session: &GroupSession,
    earlier: &[SessionResult],
    counters: AutoLevelCounters,
    finished_at: u64,
    date: String,
) -> Completion {
    complete_result(
        session.result(finished_at, date),
        earlier,
        session.settings(),
        counters,
    )
}

/// Finish a session scored already, `result`, run on `settings`, as
/// [`complete_session`] does: one the app stopped under is finished so,
/// from what it had scored by then.
pub fn complete_result(
    result: SessionResult,
    earlier: &[SessionResult],
    settings: &TrainingSettings,
    mut counters: AutoLevelCounters,
) -> Completion {
    let change = evaluate_auto_level(&result, earlier, settings, &mut counters);
    let mut next = settings.clone();
    let counters = match &change {
        Some(change) => {
            apply_auto_level(&mut next, change);
            CountersUpdate::Clear(change.counters_cleared.clone())
        }
        None => CountersUpdate::Keep(CountersKey::of(settings), counters),
    };
    Completion {
        result,
        change,
        settings: next,
        counters,
    }
}

/// Where a step of `delta` moves `axis` from, and to, if it moves it at all:
/// not past either end of its alphabet. A level a longer alphabet reached,
/// read at the top of the one chosen now, has nowhere to go: there is no
/// higher, and a fall would write this alphabet's top less one over it,
/// which the longer alphabet would come back to.
fn step_axis(settings: &TrainingSettings, axis: LevelAxis, delta: i32) -> Option<(u32, u32)> {
    let from = settings.level(axis);
    if settings.stored_level(axis) > from {
        return None;
    }
    let to = step_level(from, delta, axis.min_level(), settings.max_level(axis));
    (to != from).then_some((from, to))
}

/// Move a level by `delta`, staying within `min..=max`. In unsigned
/// arithmetic throughout: a stored level is not trusted to fit an `i32`, and
/// a round trip through one turned a huge level into a negative number.
///
/// A step only ever moves the way it points. A level already outside its
/// range — a save from a longer alphabet — is left where it is rather than
/// "increased" downwards by the clamp.
fn step_level(level: u32, delta: i32, min: u32, max: u32) -> u32 {
    let stepped = level.saturating_add_signed(delta).clamp(min, max.max(min));
    if (delta > 0 && stepped < level) || (delta < 0 && stepped > level) {
        level
    } else {
        stepped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alignment::CopyTally;
    use crate::callsign::{CALLSIGN_TIER_MAX, CALLSIGN_TIER_MIN};
    use crate::session::GroupResult;

    /// A finished session of `groups` groups at `accuracy`, with no
    /// character-by-character tally to say which axis earned it.
    fn session(accuracy: f64, groups: usize) -> SessionResult {
        let mut result = SessionResult::empty_for_test();
        result.accuracy = accuracy;
        result.groups = vec![
            GroupResult {
                sent: "KM".into(),
                received: "KM".into(),
                correct: true,
            };
            groups
        ];
        result
    }

    /// A full session — as many groups as the default settings plan.
    fn after(accuracy: f64) -> SessionResult {
        session(accuracy, 20)
    }

    /// A session of `groups` groups at `settings`, the newest character of
    /// each axis practised copied `newest` of the time and the others of it
    /// `others`. Sixteen of a group's twenty characters are the newest, so
    /// ten groups of an axis are a fair try of it.
    fn went_on(
        settings: &TrainingSettings,
        groups: usize,
        copied: impl Fn(LevelAxis) -> (f64, f64),
    ) -> SessionResult {
        let mut result = SessionResult::empty_for_test();
        result.char_set_mode = settings.curriculum.char_set_mode;
        result.level = settings.active_level();
        result.digits_level = settings.level(LevelAxis::Digits);
        result.alphabet_fingerprint = settings.alphabet_fingerprint();
        let axes = axes_in_turn(settings);
        let mut tried: std::collections::BTreeMap<(usize, bool), usize> = Default::default();
        for index in 0..groups {
            let place = index % axes.len();
            let known = unlocked(settings, axes[place]);
            let (newest, others) = copied(axes[place]);
            let (last, rest) = known.split_last().expect("characters");
            let sent: String = (0..20)
                .map(|at| {
                    if at < 16 {
                        *last
                    } else {
                        rest[(index * 4 + at) % rest.len()]
                    }
                })
                .collect();
            let received: String = sent
                .chars()
                .map(|c| {
                    let own = c == *last;
                    let share = if own { newest } else { others };
                    let before = tried.entry((place, own)).or_default();
                    *before += 1;
                    let right = |tries: usize| (tries as f64 * share + 1e-9).floor();
                    if right(*before) > right(*before - 1) {
                        c
                    } else {
                        '#'
                    }
                })
                .collect();
            result.tally.add(&sent, &received);
            result.groups.push(GroupResult {
                correct: sent == received,
                sent,
                received,
            });
        }
        result.accuracy = result.tally.accuracy();
        result
    }

    /// A full session of it, every axis alike. A callsign tier, which has no
    /// newest character, is at `newest` as a whole.
    fn went(settings: &TrainingSettings, newest: f64, others: f64) -> SessionResult {
        if axes_in_turn(settings)
            .iter()
            .all(|axis| brings_characters(*axis))
        {
            went_on(settings, 20, |_| (newest, others))
        } else {
            after(newest)
        }
    }

    /// What `result` does to a run so far, with no session before it.
    fn alone(
        result: &SessionResult,
        settings: &TrainingSettings,
        counters: &mut AutoLevelCounters,
    ) -> Option<AutoLevelChange> {
        evaluate_auto_level(result, &[], settings, counters)
    }

    fn callsigns(tier: u32) -> TrainingSettings {
        let mut settings = koch(5);
        settings.curriculum.char_set_mode = CharSetMode::Callsign;
        settings.curriculum.callsign_level = tier;
        settings
    }

    /// The accuracy a callsign tier's session moved it at, and where.
    fn as_a_session(change: &AutoLevelChange) -> (f64, Option<(f64, f64)>) {
        match change.evidence {
            Evidence::Session {
                accuracy_pct,
                at_wpm,
            } => (accuracy_pct, at_wpm),
            other => panic!("moved on {other:?}"),
        }
    }

    fn koch(level: u32) -> TrainingSettings {
        let mut settings = TrainingSettings::default();
        settings.curriculum.char_set_mode = CharSetMode::Koch;
        settings.curriculum.level = level;
        settings.auto_level.auto_adjust_above_threshold_count = 1;
        settings.auto_level.auto_adjust_below_threshold_count = 1;
        settings
    }

    fn mixed(letters_pct: u32) -> TrainingSettings {
        let mut s = koch(5);
        s.curriculum.char_set_mode = CharSetMode::Mixed;
        s.curriculum.mixed_letters_percent = letters_pct;
        s.curriculum.digits_level = 5;
        s
    }

    #[test]
    fn a_level_steps_only_the_way_it_points() {
        assert_eq!(step_level(5, 1, 1, 10), 6);
        assert_eq!(step_level(5, -1, 1, 10), 4);
        assert_eq!(step_level(10, 1, 1, 10), 10, "already at the top");
        assert_eq!(step_level(1, -1, 1, 10), 1, "already at the bottom");
        assert_eq!(
            step_level(50, 1, 1, 10),
            50,
            "an increase never lowers a level"
        );
        assert_eq!(step_level(0, -1, 1, 10), 0, "a decrease never raises one");
        assert_eq!(step_level(u32::MAX, 1, 1, 10), u32::MAX);
        assert_eq!(step_level(3, i32::MIN, 1, 10), 1);
    }

    #[test]
    fn a_good_run_raises_the_level_and_a_bad_one_lowers_it() {
        let mut settings = koch(1);
        settings.auto_level.auto_adjust_above_threshold_count = 5;
        let mut counters = AutoLevelCounters { above: 4, below: 0 };
        let change = alone(&went(&settings, 1.0, 1.0), &settings, &mut counters).expect("up");
        assert_eq!(
            (change.axis, change.from, change.to),
            (LevelAxis::Letters, 1, 2)
        );
        assert!(change.raised());
        assert_eq!(change.character, Some('U'), "brought in");
        assert_eq!(change.sessions, 5);

        let settings = koch(3);
        let mut counters = AutoLevelCounters::default();
        let change = alone(&went(&settings, 0.5, 1.0), &settings, &mut counters).expect("down");
        assert_eq!((change.from, change.to), (3, 2));
        assert!(!change.raised());
        assert_eq!(change.character, Some('R'), "set aside");
        assert_eq!(change.threshold_pct, 90.0);
    }

    /// One fumbled group and then Finish, or an audio failure after the
    /// first group, is not a session: it used to demote the learner.
    #[test]
    fn a_session_cut_short_does_not_count() {
        let settings = koch(10);
        let mut counters = AutoLevelCounters::default();
        assert!(
            alone(
                &went_on(&settings, 1, |_| (0.5, 1.0)),
                &settings,
                &mut counters
            )
            .is_none()
        );
        assert!(
            alone(
                &went_on(&settings, 9, |_| (1.0, 1.0)),
                &settings,
                &mut counters
            )
            .is_none()
        );
        assert_eq!(
            counters,
            AutoLevelCounters::default(),
            "and nothing is counted"
        );
        // Half the planned groups is enough.
        let change = alone(
            &went_on(&settings, 10, |_| (0.5, 1.0)),
            &settings,
            &mut counters,
        );
        assert_eq!(change.map(|c| c.to), Some(9));
    }

    #[test]
    fn nothing_moves_while_auto_level_is_off() {
        let mut s = TrainingSettings::default();
        s.auto_level.auto_adjust_level = false;
        let mut counters = AutoLevelCounters::default();
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert_eq!(counters, AutoLevelCounters::default());
        assert!(auto_level_progress(&s, counters, &[]).is_none());
    }

    #[test]
    fn a_session_only_counts_until_the_run_is_long_enough() {
        let mut s = koch(1);
        s.auto_level.auto_adjust_above_threshold_count = 3;
        s.auto_level.auto_adjust_below_threshold_count = 3;
        let mut counters = AutoLevelCounters::default();
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert_eq!(counters.above, 1);
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        let change = alone(&went(&s, 1.0, 1.0), &s, &mut counters).expect("level up");
        assert_eq!(change.to, 2);
        assert_eq!(change.sessions, 3);
        assert_ne!(change.counters_cleared[0], change.counters_cleared[1]);
    }

    #[test]
    fn a_zero_target_switches_that_direction_off() {
        let mut s = koch(5);
        s.auto_level.auto_adjust_above_threshold_count = 0;
        s.auto_level.auto_adjust_below_threshold_count = 0;
        let mut counters = AutoLevelCounters::default();
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert!(alone(&went(&s, 0.0, 0.0), &s, &mut counters).is_none());
        assert_eq!((counters.above, counters.below), (1, 1));
        let progress = auto_level_progress(&s, counters, &[]).expect("progress");
        assert!(progress.above_disabled && progress.below_disabled);
    }

    /// Both runs can be long enough at once: a target lowered after the run
    /// grew, or a direction switched back on. A session still moves the
    /// level only its own way. A failing session used to raise it, its toast
    /// reading "Level increased … accuracy 40%", and a perfect one to lower
    /// it.
    #[test]
    fn a_session_only_moves_the_level_its_own_way() {
        let mut s = koch(5);
        s.auto_level.auto_adjust_above_threshold_count = 2;
        s.auto_level.auto_adjust_below_threshold_count = 3;

        // "Sessions above" lowered from five to two, three good sessions in.
        let mut up = AutoLevelCounters { above: 3, below: 0 };
        assert_eq!(alone(&went(&s, 0.4, 1.0), &s, &mut up), None);
        assert_eq!(up, AutoLevelCounters { above: 3, below: 1 });
        let change = alone(&went(&s, 1.0, 1.0), &s, &mut up).expect("up");
        assert!(change.raised());
        assert_eq!(change.sessions, 4);

        // And a run down long enough already waits for a bad session.
        let mut down = AutoLevelCounters { above: 0, below: 9 };
        assert_eq!(alone(&went(&s, 1.0, 1.0), &s, &mut down), None);
        let change = alone(&went(&s, 0.4, 1.0), &s, &mut down).expect("down");
        assert!(!change.raised());
        assert_eq!(change.sessions, 10);

        // With "Sessions below" at zero a bad session moves nothing at all.
        s.auto_level.auto_adjust_below_threshold_count = 0;
        let mut stale = AutoLevelCounters { above: 7, below: 0 };
        assert_eq!(alone(&went(&s, 0.4, 1.0), &s, &mut stale), None);
    }

    #[test]
    fn a_level_already_at_the_end_of_the_alphabet_clears_its_run() {
        let mut s = koch(1);
        s.curriculum.level = s.max_level(LevelAxis::Letters);
        let mut counters = AutoLevelCounters { above: 5, below: 0 };
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert_eq!(counters.above, 0);

        // Same at the bottom.
        s.curriculum.level = 1;
        let mut counters = AutoLevelCounters { above: 0, below: 5 };
        assert!(alone(&went(&s, 0.0, 0.0), &s, &mut counters).is_none());
        assert_eq!(counters.below, 0);

        // And on an alphabet of two characters, which only has level 1.
        s.curriculum.custom_sequence = vec!['K', 'M'];
        let mut counters = AutoLevelCounters::default();
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert_eq!(counters, AutoLevelCounters::default());
    }

    /// Koch, an order of your own and Mixed's letters share one stored
    /// level, read at the top of a shorter alphabet. A session that fell
    /// short there wrote that top less one over the level a longer alphabet
    /// had reached: 20 in LCWO's order came back as 3 after a session in an
    /// order of five letters, and Koch's 38 as 29 after one in Mixed.
    #[test]
    fn a_fall_in_a_shorter_alphabet_keeps_the_level_a_longer_one_reached() {
        let mut own = koch(20);
        own.curriculum.custom_sequence = vec!['K', 'M', 'R', 'S', 'U'];
        own.curriculum.sequence_is_custom = true;
        assert_eq!(own.level(LevelAxis::Letters), 4);
        let mut counters = AutoLevelCounters::default();
        assert_eq!(alone(&went(&own, 0.5, 1.0), &own, &mut counters), None);
        assert_eq!(counters.below, 0, "the run is spent, as at the bottom");
        let done = complete_result(
            went(&own, 0.5, 1.0),
            &[],
            &own,
            AutoLevelCounters::default(),
        );
        assert_eq!(done.change, None);
        assert_eq!(done.settings.curriculum.level, 20);

        let mut letters = koch(38);
        letters.curriculum.char_set_mode = CharSetMode::Mixed;
        letters.curriculum.mixed_letters_percent = 100;
        assert_eq!(letters.level(LevelAxis::Letters), 30);
        let done = complete_result(
            went(&letters, 0.5, 1.0),
            &[],
            &letters,
            AutoLevelCounters::default(),
        );
        assert_eq!(done.change, None);
        assert_eq!(done.settings.curriculum.level, 38);

        // A level inside the alphabet chosen falls as ever.
        own.curriculum.level = 4;
        let done = complete_result(
            went(&own, 0.5, 1.0),
            &[],
            &own,
            AutoLevelCounters::default(),
        );
        let change = done.change.expect("a fall");
        assert_eq!((change.from, change.to), (4, 3));
        assert_eq!(done.settings.curriculum.level, 3);
    }

    #[test]
    fn each_mode_moves_its_own_level() {
        let mut own = koch(1);
        own.curriculum.custom_sequence = vec!['Q', 'R', 'S', 'T'];
        own.curriculum.sequence_is_custom = true;
        let change = alone(&went(&own, 1.0, 1.0), &own, &mut Default::default());
        apply_auto_level(&mut own, &change.expect("up"));
        assert_eq!(own.curriculum.level, 2);

        let mut digits = koch(1);
        digits.curriculum.char_set_mode = CharSetMode::Digits;
        digits.curriculum.digits_level = 3;
        let change = alone(&went(&digits, 1.0, 1.0), &digits, &mut Default::default()).expect("up");
        assert_eq!(change.axis, LevelAxis::Digits);
        assert!(change.counters_cleared[0].as_str().starts_with("digits_3_"));
        assert!(change.counters_cleared[1].as_str().starts_with("digits_4_"));
        apply_auto_level(&mut digits, &change);
        assert_eq!(digits.curriculum.digits_level, 4);
        assert_eq!(digits.curriculum.level, 1);
    }

    /// A word list has no level to climb: the best run there is moves
    /// nothing, the worst neither, no other level is touched, and there is
    /// no run to show.
    #[test]
    fn a_word_run_moves_no_level() {
        let mut settings = koch(12);
        settings.curriculum.char_set_mode = CharSetMode::Words;
        for accuracy in [1.0, 0.0] {
            let mut counters = Default::default();
            for _ in 0..5 {
                assert!(
                    alone(
                        &went(&settings, accuracy, accuracy),
                        &settings,
                        &mut counters
                    )
                    .is_none()
                );
            }
        }
        assert_eq!(settings.curriculum.level, 12);
        assert!(auto_level_progress(&settings, Default::default(), &[]).is_none());
    }

    /// A contest's runs never move a level, so Home shows no progress
    /// towards one, whatever the switch says.
    #[test]
    fn a_contest_shows_no_level_progress() {
        let mut settings = koch(12);
        settings.curriculum.char_set_mode = CharSetMode::Callsign;
        assert!(auto_level_progress(&settings, Default::default(), &[]).is_some());
        settings.curriculum.char_set_mode = CharSetMode::Contest;
        assert!(settings.auto_level.auto_adjust_level);
        assert!(auto_level_progress(&settings, Default::default(), &[]).is_none());
    }

    #[test]
    fn a_callsign_run_moves_the_tier_and_leaves_the_koch_level_alone() {
        let mut settings = koch(30);
        settings.curriculum.char_set_mode = CharSetMode::Callsign;
        settings.curriculum.callsign_level = 3;
        let change = alone(
            &went(&settings, 0.98, 0.98),
            &settings,
            &mut Default::default(),
        )
        .expect("a tier change");
        assert_eq!((change.axis, change.to), (LevelAxis::Callsign, 4));
        apply_auto_level(&mut settings, &change);
        assert_eq!(settings.curriculum.callsign_level, 4);
        assert_eq!(settings.curriculum.level, 30, "the Koch level is untouched");

        let change = alone(
            &went(&settings, 0.2, 0.2),
            &settings,
            &mut Default::default(),
        );
        assert_eq!(change.map(|c| c.to), Some(3));

        settings.curriculum.callsign_level = CALLSIGN_TIER_MAX;
        assert!(
            alone(
                &went(&settings, 0.99, 0.99),
                &settings,
                &mut Default::default()
            )
            .is_none()
        );
        settings.curriculum.callsign_level = CALLSIGN_TIER_MIN;
        assert!(
            alone(
                &went(&settings, 0.1, 0.1),
                &settings,
                &mut Default::default()
            )
            .is_none()
        );
    }

    #[test]
    fn mixed_takes_turns_when_the_session_does_not_say_which_axis() {
        let mut s = mixed(50);
        let first = alone(&went(&s, 1.0, 1.0), &s, &mut Default::default()).expect("letters first");
        assert_eq!((first.axis, first.to), (LevelAxis::Letters, 6));
        assert_eq!(first.next_mixed_axis, Some(MixedAutoLevelAxis::Digits));
        apply_auto_level(&mut s, &first);
        assert_eq!(s.curriculum.level, 6);
        assert_eq!(
            s.auto_level.mixed_auto_level_next_axis,
            MixedAutoLevelAxis::Digits
        );

        let second = alone(&went(&s, 1.0, 1.0), &s, &mut Default::default()).expect("digits next");
        assert_eq!((second.axis, second.to), (LevelAxis::Digits, 6));
        apply_auto_level(&mut s, &second);
        assert_eq!(s.curriculum.digits_level, 6);
    }

    /// Each axis of Mixed earns its own move. Every letter right and every
    /// digit wrong used to lower the letters, the one axis that was perfect,
    /// when they were next in turn.
    #[test]
    fn mixed_moves_the_axis_that_earned_it() {
        let mut s = mixed(50);
        assert_eq!(
            s.auto_level.mixed_auto_level_next_axis,
            MixedAutoLevelAxis::Letters
        );
        // The digits are far behind, and the letters neither way: their
        // newest is coming along.
        let of = |letters: (f64, f64), digits: (f64, f64)| {
            move |axis| {
                if axis == LevelAxis::Digits {
                    digits
                } else {
                    letters
                }
            }
        };
        let result = went_on(&s, 20, of((0.8, 1.0), (0.4, 1.0)));
        let change = alone(&result, &s, &mut Default::default()).expect("down");
        assert_eq!((change.axis, change.to), (LevelAxis::Digits, 4));
        assert_eq!(change.character, Some('5'));

        // Perfect digits do not carry letters below the threshold with them.
        let result = went_on(&s, 20, of((0.8, 0.8), (1.0, 1.0)));
        let change = alone(&result, &s, &mut Default::default()).expect("up");
        assert_eq!((change.axis, change.to), (LevelAxis::Digits, 6));

        // One ready to rise goes first, and the one to fall falls next
        // time: how it was copied is still there to read.
        let first = went_on(&s, 20, of((1.0, 1.0), (0.4, 1.0)));
        let change = alone(&first, &s, &mut Default::default()).expect("up");
        assert_eq!((change.axis, change.to), (LevelAxis::Letters, 6));
        apply_auto_level(&mut s, &change);
        let mut next = went_on(&s, 20, of((0.5, 1.0), (0.4, 1.0)));
        next.timestamp = first.timestamp + 1;
        s.auto_level.auto_adjust_above_threshold_count = 1;
        let change =
            evaluate_auto_level(&next, &[first], &s, &mut Default::default()).expect("down");
        assert_eq!((change.axis, change.to), (LevelAxis::Digits, 4), "in turn");
    }

    #[test]
    fn mixed_skips_an_axis_that_is_not_being_practised() {
        // Letters only: the digit axis never moves, and the next axis stays letters.
        let mut s = mixed(100);
        s.auto_level.mixed_auto_level_next_axis = MixedAutoLevelAxis::Digits;
        let change = alone(&went(&s, 1.0, 1.0), &s, &mut Default::default()).expect("letters");
        assert_eq!(change.axis, LevelAxis::Letters);
        assert_eq!(change.next_mixed_axis, Some(MixedAutoLevelAxis::Letters));

        // Digits only: the letter axis never moves.
        let mut s = mixed(0);
        let change = alone(&went(&s, 0.0, 0.0), &s, &mut Default::default()).expect("digits");
        assert_eq!((change.axis, change.to), (LevelAxis::Digits, 4));
        assert_eq!(change.next_mixed_axis, Some(MixedAutoLevelAxis::Digits));
        apply_auto_level(&mut s, &change);
        assert_eq!(s.curriculum.digits_level, 4);
        assert_eq!(s.curriculum.level, 5);

        // A letter-only Mixed with a two-letter alphabet has nowhere to go.
        let mut s = mixed(100);
        s.curriculum.custom_sequence = vec!['K', 'M'];
        s.curriculum.level = 1;
        s.curriculum.digits_level = 1;
        let mut counters = AutoLevelCounters::default();
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert_eq!(counters.above, 0);
    }

    #[test]
    fn mixed_at_both_ceilings_clears_its_run_instead_of_moving() {
        let mut s = mixed(50);
        s.curriculum.level = s.max_level(LevelAxis::Letters);
        s.curriculum.digits_level = crate::morse::MAX_DIGITS_LEVEL;
        let mut counters = AutoLevelCounters { above: 3, below: 0 };
        assert!(alone(&went(&s, 1.0, 1.0), &s, &mut counters).is_none());
        assert_eq!(counters.above, 0);

        s.curriculum.level = 1;
        s.curriculum.digits_level = 1;
        let mut counters = AutoLevelCounters { above: 0, below: 3 };
        assert!(alone(&went(&s, 0.0, 0.0), &s, &mut counters).is_none());
        assert_eq!(counters.below, 0);
    }

    #[test]
    fn progress_reports_the_axis_that_is_actually_practised() {
        let mut s = mixed(100);
        s.auto_level.mixed_auto_level_next_axis = MixedAutoLevelAxis::Digits;
        let progress = auto_level_progress(&s, AutoLevelCounters { above: 2, below: 1 }, &[])
            .expect("progress");
        assert!(progress.alternating_mixed);
        assert_eq!(progress.next_mixed_axis, Some(MixedAutoLevelAxis::Letters));
        assert_eq!((progress.above_count, progress.below_count), (2, 1));

        let progress =
            auto_level_progress(&mixed(50), AutoLevelCounters::default(), &[]).expect("p");
        assert_eq!(progress.next_mixed_axis, Some(MixedAutoLevelAxis::Letters));

        // Outside mixed there is no axis at all.
        let progress = auto_level_progress(&koch(1), AutoLevelCounters::default(), &[]).expect("p");
        assert!(!progress.alternating_mixed);
        assert_eq!(progress.next_mixed_axis, None);
    }

    /// A fall with nowhere to go never comes: a letter level kept above the
    /// top of the alphabet chosen now, as Koch's past 30 is in Mixed, or one
    /// at its bottom, with no other axis in the running. Home counted down
    /// to such a fall all the same, and at the end of the count its run was
    /// spent with nothing moved. It says none is coming, as it does with
    /// Sessions below at zero, wherever a session short of the threshold
    /// would move nothing.
    #[test]
    fn progress_says_no_fall_is_coming_where_one_has_nowhere_to_go() {
        let falls = |settings: &TrainingSettings| {
            let progress = auto_level_progress(settings, AutoLevelCounters::default(), &[]);
            !progress.expect("progress").below_disabled
        };
        let mut letters = koch(35);
        letters.curriculum.char_set_mode = CharSetMode::Mixed;
        letters.curriculum.mixed_letters_percent = 100;
        let mut beside_digits = letters.clone();
        beside_digits.curriculum.mixed_letters_percent = 50;
        beside_digits.curriculum.digits_level = 5;
        let mut digits_at_the_bottom = beside_digits.clone();
        digits_at_the_bottom.curriculum.digits_level = 1;
        let mut own = koch(20);
        own.curriculum.custom_sequence = vec!['K', 'M', 'R', 'S', 'U'];
        let cases = [
            ("Koch at 5", koch(5), true),
            ("Koch at 1", koch(1), false),
            ("Mixed's letters alone", letters, false),
            ("Mixed's digits beside them", beside_digits, true),
            ("Mixed's digits at 1", digits_at_the_bottom, false),
            ("an order of five", own, false),
        ];
        for (case, settings, coming) in cases {
            assert_eq!(falls(&settings), coming, "{case}");
            let change = alone(
                &went(&settings, 0.0, 0.0),
                &settings,
                &mut Default::default(),
            );
            assert_eq!(change.is_some(), coming, "{case}: a session short of it");
        }
    }

    /// A rise with nowhere to go never comes either: a letter level at the
    /// top of its alphabet, or kept above the top of the one chosen now,
    /// with no other axis in the running. Home counted up to such a rise all
    /// the same, and the Overview's chart drew the line to reach for it. It
    /// says none is coming, as for a fall with nowhere to go.
    #[test]
    fn progress_says_no_rise_is_coming_where_one_has_nowhere_to_go() {
        let rises = |settings: &TrainingSettings| {
            let progress = auto_level_progress(settings, AutoLevelCounters::default(), &[]);
            !progress.expect("progress").above_disabled
        };
        let top = koch(1).max_level(LevelAxis::Letters);
        let mut letters = koch(35);
        letters.curriculum.char_set_mode = CharSetMode::Mixed;
        letters.curriculum.mixed_letters_percent = 100;
        let mut beside_digits = letters.clone();
        beside_digits.curriculum.mixed_letters_percent = 50;
        beside_digits.curriculum.digits_level = 5;
        let mut digits_at_the_top = beside_digits.clone();
        digits_at_the_top.curriculum.digits_level = crate::morse::MAX_DIGITS_LEVEL;
        let mut own = koch(20);
        own.curriculum.custom_sequence = vec!['K', 'M', 'R', 'S', 'U'];
        let cases = [
            ("Koch at 5", koch(5), true),
            ("Koch at its top", koch(top), false),
            ("Mixed's letters alone", letters, false),
            ("Mixed's digits beside them", beside_digits, true),
            ("Mixed's digits at their top", digits_at_the_top, false),
            ("an order of five", own, false),
        ];
        for (case, settings, coming) in cases {
            assert_eq!(rises(&settings), coming, "{case}");
            let change = alone(
                &went(&settings, 1.0, 1.0),
                &settings,
                &mut Default::default(),
            );
            assert_eq!(change.is_some(), coming, "{case}: a session over it");
        }
        assert_eq!(level_up_line(&koch(top)), None, "no line to reach");
        assert!(level_up_line(&callsigns(3)).is_some());
    }

    /// The keys are where counters already sit in people's saves, so their
    /// shape is fixed.
    #[test]
    fn counter_keys_separate_modes_levels_and_alphabets() {
        let koch = koch(1);
        let mut own = koch.clone();
        own.curriculum.custom_sequence = vec!['K', 'M'];
        let mut mixed_settings = koch.clone();
        mixed_settings.curriculum.char_set_mode = CharSetMode::Mixed;
        let mut digits = koch.clone();
        digits.curriculum.char_set_mode = CharSetMode::Digits;
        let mut callsigns = koch.clone();
        callsigns.curriculum.char_set_mode = CharSetMode::Callsign;
        callsigns.curriculum.callsign_level = 3;

        let keys = [&koch, &own, &mixed_settings, &digits, &callsigns].map(CountersKey::of);
        assert_eq!(
            keys[0].as_str(),
            format!("koch_1_{}", koch.alphabet_fingerprint())
        );
        assert_eq!(keys[1].as_str(), "koch_1_KM");
        assert!(keys[2].as_str().starts_with("mixed_1_1_"));
        assert_eq!(keys[3].as_str(), "digits_1_0123456789");
        assert_eq!(keys[4].as_str(), "callsign_3");
        let mut unique = keys.to_vec();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), keys.len());

        // A different sequence is a different key at the same level.
        let mut other = koch.clone();
        other.curriculum.custom_sequence = vec!['A', 'B', 'C'];
        assert_ne!(CountersKey::of(&koch), CountersKey::of(&other));
    }

    /// A full session of KMRSU groups, each sent at `wpm` and answered as
    /// `answers` has it, in turn.
    fn sent_at(wpm: f64, answers: &[&str]) -> SessionResult {
        let mut result = SessionResult::empty_for_test();
        for index in 0..20 {
            let received = answers[index % answers.len()];
            result.tally.add("KMRSU", received);
            result.groups.push(GroupResult {
                sent: "KMRSU".into(),
                received: received.into(),
                correct: received == "KMRSU",
            });
            result.group_timings.push(crate::session::SessionTiming {
                char_wpm: Some(wpm),
                effective_wpm: Some(wpm),
                ..Default::default()
            });
        }
        result.accuracy = result.tally.accuracy();
        result
    }

    /// Adaptive speed from 15 to 30 WPM at a callsign tier.
    fn adaptive_speed() -> TrainingSettings {
        let mut settings = callsigns(3);
        settings.playback.adaptive_speed = true;
        settings.playback.link_char_to_effective = true;
        settings.playback.char_wpm_min = 15.0;
        settings.playback.char_wpm_max = 30.0;
        settings.clamp()
    }

    /// While adaptive speed can still move, it holds the share right at its
    /// aim, and a session there counts neither way, its counters untouched.
    /// Pressed against an end of the range it is judged as a session at one
    /// speed is: at the top and at the threshold, towards a new character;
    /// at the bottom and short of it, towards an easier tier.
    #[test]
    fn with_adaptive_speed_a_session_counts_only_at_an_end_of_the_range() {
        let settings = adaptive_speed();
        let clean = ["KMRSU"];
        let poor = ["KMRSU", "KXRXU"];
        let mut counters = AutoLevelCounters::default();
        for wpm in [17.0, 22.0, 27.0] {
            for answers in [&clean[..], &poor[..]] {
                let result = sent_at(wpm, answers);
                assert_eq!(alone(&result, &settings, &mut counters), None);
            }
        }
        assert_eq!(counters, AutoLevelCounters::default(), "nothing counted");

        let up =
            alone(&sent_at(29.5, &clean), &settings, &mut counters).expect("at the top and clean");
        assert!(up.raised());
        assert_eq!(as_a_session(&up).1, Some((30.0, 30.0)));
        let down = alone(&sent_at(15.2, &poor), &settings, &mut Default::default())
            .expect("at the bottom and short");
        assert!(!down.raised());
        assert_eq!(as_a_session(&down).1, Some((15.0, 15.0)));
        // At the bottom and at the threshold, the threshold is what is left
        // to go by; at the top and short of it, so it is.
        let bottom_clean = alone(&sent_at(15.0, &clean), &settings, &mut Default::default());
        assert_eq!(
            bottom_clean.map(|change| (change.raised(), as_a_session(&change).1)),
            Some((true, Some((15.0, 15.0))))
        );
        let top_short = alone(&sent_at(30.0, &poor), &settings, &mut Default::default());
        assert_eq!(top_short.map(|change| change.raised()), Some(false));

        // One speed set: nothing adapts, and the session is judged as ever.
        let mut fixed = settings.clone();
        fixed.playback.char_wpm_max = 15.0;
        let fixed = fixed.clamp();
        let change = alone(&sent_at(15.0, &clean), &fixed, &mut Default::default());
        assert_eq!(
            change.map(|change| (change.raised(), as_a_session(&change).1)),
            Some((true, None))
        );
    }

    /// A session of KMRSU groups: for each of `runs`, so many sent at a
    /// speed and answered as given.
    fn sent_across(runs: &[(f64, &str, usize)]) -> SessionResult {
        let mut result = SessionResult::empty_for_test();
        for (wpm, received, count) in runs {
            for _ in 0..*count {
                result.tally.add("KMRSU", received);
                result.groups.push(GroupResult {
                    sent: "KMRSU".into(),
                    received: (*received).into(),
                    correct: *received == "KMRSU",
                });
                result.group_timings.push(crate::session::SessionTiming {
                    char_wpm: Some(*wpm),
                    effective_wpm: Some(*wpm),
                    ..Default::default()
                });
            }
        }
        result.accuracy = result.tally.accuracy();
        result
    }

    /// Adaptive speed pressed against an end still sends some groups well
    /// inside the range, and a session there is judged on the groups sent
    /// at the end alone. Eleven groups copied clean at 15 WPM, and nine at
    /// 22 copied 60%, used to be judged 82% "at 15 WPM" and set the newest
    /// character aside; groups sent slower than the top lifted a session
    /// over the threshold "at 30 WPM". Too few groups at an end to be a
    /// session's worth, and it counts neither way.
    #[test]
    fn with_adaptive_speed_only_the_groups_sent_at_an_end_are_judged() {
        let settings = adaptive_speed();
        let bottom = sent_across(&[(15.0, "KMRSU", 11), (22.0, "KXRXU", 9)]);
        assert!((bottom.accuracy - 0.82).abs() < 1e-9);
        let change = alone(&bottom, &settings, &mut Default::default())
            .expect("at the bottom and at the threshold");
        assert!(change.raised());
        assert_eq!(as_a_session(&change), (100.0, Some((15.0, 15.0))));

        let top = sent_across(&[(22.0, "KMRSU", 10), (29.5, "KXRSU", 10)]);
        assert!((top.accuracy - 0.9).abs() < 1e-9);
        let change = alone(&top, &settings, &mut Default::default()).expect("at the top and short");
        assert!(!change.raised());
        assert_eq!(as_a_session(&change), (80.0, Some((30.0, 30.0))));

        // Twelve groups count as a session, but seven at the bottom do not.
        let few = sent_across(&[(15.0, "KMRSU", 7), (22.0, "KMRSU", 5)]);
        let mut counters = AutoLevelCounters::default();
        assert_eq!(alone(&few, &settings, &mut counters), None);
        assert_eq!(counters, AutoLevelCounters::default(), "nothing counted");
    }

    /// Under Farnsworth, the end a session was sent at is named as the
    /// speed settings put it, the character speed and the effective speed,
    /// not as the copy speed they make together, which no setting shows.
    #[test]
    fn the_end_a_session_was_sent_at_is_named_as_the_settings_put_it() {
        let mut settings = adaptive_speed();
        settings.playback.link_char_to_effective = false;
        settings.playback.char_wpm_min = 20.0;
        settings.playback.char_wpm_max = 20.0;
        settings.playback.effective_wpm_min = 8.0;
        settings.playback.effective_wpm_max = 15.0;
        let settings = settings.clamp();
        let mut result = sent_at(20.0, &["KMRSU"]);
        for timing in &mut result.group_timings {
            timing.effective_wpm = Some(15.0);
        }
        let change = alone(&result, &settings, &mut Default::default()).expect("up");
        assert_eq!(as_a_session(&change).1, Some((20.0, 15.0)));
        let progress = auto_level_progress(&settings, Default::default(), &[]).expect("progress");
        assert_eq!(progress.judged_at, Some(((20.0, 8.0), (20.0, 15.0))));
    }

    /// With adaptive group size, the end of a group it can still send
    /// shorter is the length's, and is left out of what a session is judged
    /// on; the character copy broke off at, at the shortest length, and a
    /// group with nothing typed are not.
    #[test]
    fn with_adaptive_group_size_lost_ends_are_left_out() {
        let mut settings = koch(5);
        settings.curriculum.adaptive_group_size = true;
        settings.curriculum.min_group_size = 2;
        settings.curriculum.max_group_size = 8;
        // Every group of five copied clean as far as it was held: 60% as
        // scored, all of it right as judged, S the newest among it.
        let at = |answers: &[&str], length_floor: Option<u32>| {
            let mut result = went_on(&koch(5), 0, |_| (1.0, 1.0));
            for index in 0..20 {
                let received = answers[index % answers.len()];
                result.tally.add("SKMRU", received);
                result.groups.push(GroupResult {
                    sent: "SKMRU".into(),
                    received: received.into(),
                    correct: received == "SKMRU",
                });
            }
            result.accuracy = result.tally.accuracy();
            result.length_floor = length_floor;
            result
        };
        let cut = at(&["SKM"], Some(2));
        assert!((cut.accuracy - 0.6).abs() < 1e-9);
        let change = alone(&cut, &settings, &mut Default::default()).expect("up");
        assert!(change.raised());
        // Without it, the same session is judged as scored: the characters
        // before the newest at half.
        let change = alone(&at(&["SKM"], None), &koch(5), &mut Default::default()).expect("down");
        assert_eq!(change.evidence, Evidence::TheRest { accuracy_pct: 50.0 });
        // A group with nothing typed reached nothing.
        let judged = |result: &SessionResult, settings: &TrainingSettings| {
            known_groups(result, settings).expect("judged").accuracy()
        };
        let blank = at(&["SKMRU", ""], Some(2));
        assert!((judged(&blank, &settings) - 5.0 / 6.0).abs() < 1e-9);
        // At the shortest length the break is the speed's to answer for.
        settings.curriculum.min_group_size = 5;
        settings.curriculum.max_group_size = 8;
        assert_eq!(judged(&at(&["SKM"], Some(5)), &settings), 0.75);
        // And Home's card says a session is judged so.
        let progress = auto_level_progress(&settings, Default::default(), &[]).expect("progress");
        assert!(progress.judged_on_reached);
        let progress = auto_level_progress(&koch(5), Default::default(), &[]).expect("progress");
        assert!(!progress.judged_on_reached);
    }

    /// The accuracy chart marks the threshold only where a session's own
    /// accuracy is what is held to it.
    #[test]
    fn the_level_up_line_is_drawn_only_where_it_levels_you_up() {
        let mut settings = koch(5);
        settings.playback.char_wpm_max = settings.playback.char_wpm_min;
        settings.playback.link_char_to_effective = true;
        assert_eq!(level_up_line(&settings), Some(90.0));
        assert_eq!(level_up_line(&callsigns(3)), Some(90.0));
        // The slower half of a session is held to it, or each axis is.
        assert_eq!(level_up_line(&koch(5)), None);
        let mut both = settings.clone();
        both.curriculum.char_set_mode = CharSetMode::Mixed;
        assert_eq!(level_up_line(&both), None);
        let mut off = settings.clone();
        off.auto_level.auto_adjust_level = false;
        let mut never = settings.clone();
        never.auto_level.auto_adjust_above_threshold_count = 0;
        let mut words = settings.clone();
        words.curriculum.char_set_mode = CharSetMode::Words;
        let mut length = settings;
        length.curriculum.adaptive_group_size = true;
        let speed = adaptive_speed();
        for settings in [off, never, words, length, speed] {
            assert_eq!(level_up_line(&settings), None);
        }
    }

    /// A session of `settings.curriculum.num_groups` groups, every one sent
    /// as KM and answered `answer`.
    fn played(settings: TrainingSettings, answer: &str) -> GroupSession {
        use crate::machine::{GroupSource, SessionEffect, SessionEvent, SessionMachine};
        use crate::session::{MonoMs, SessionId};

        struct Km;
        impl GroupSource for Km {
            fn next_group(&mut self, _: &TrainingSettings) -> (String, u32) {
                ("KM".into(), 1)
            }
            fn learn(&mut self, _: crate::session::Answered<'_>) {}
        }

        let groups = settings.curriculum.num_groups as usize;
        let (mut machine, _) = SessionMachine::start(SessionId::new(1), MonoMs(0), settings, Km);
        let mut now = MonoMs(0);
        for index in 0..groups {
            now = now.plus(1_000);
            let start = crate::SendStart {
                char_wpm: 20.0,
                effective_wpm: 20.0,
                output_at: now,
                char_ends_ms: Vec::new(),
                first_char_ms: 0,
                latency_ms: 0,
            };
            let _ = machine.apply(SessionEvent::PlaybackStarted { index, start }, now);
            let ended = SessionEvent::PlaybackEnded {
                index,
                duration_sec: 0.5,
            };
            let _ = machine.apply(ended, now);
            let text = answer.to_string();
            let keys = crate::recognition::Keys::default();
            let _ = machine.apply(SessionEvent::Input { index, text, keys }, now);
            for effect in machine.apply(SessionEvent::Confirm, now) {
                if let SessionEffect::StartTimer { id, .. } = effect {
                    let _ = machine.apply(SessionEvent::TimerFired { id }, now);
                }
            }
        }
        machine.session().clone()
    }

    fn levelling(above_target: u32) -> TrainingSettings {
        let mut settings = TrainingSettings::default();
        settings.curriculum.char_set_mode = CharSetMode::Koch;
        settings.curriculum.level = 1;
        // The newest once a group, so a session is enough tries to tell.
        settings.curriculum.num_groups = ENOUGH_TRIES;
        settings.auto_level.auto_adjust_level = true;
        settings.auto_level.auto_adjust_threshold = 50.0;
        settings.auto_level.auto_adjust_above_threshold_count = above_target;
        // Played straight through: no count down to wait out first.
        settings.playback.countdown_sec = 0;
        settings
    }

    #[test]
    fn a_session_that_moves_nothing_adds_to_its_run() {
        let settings = levelling(3);
        let done = complete_session(
            &played(settings.clone(), "KM"),
            &[],
            AutoLevelCounters { above: 1, below: 0 },
            7,
            "2026-09-01".into(),
        );
        assert_eq!(done.result.groups.len(), ENOUGH_TRIES as usize);
        assert_eq!(
            (done.result.timestamp, done.result.date.as_str()),
            (7, "2026-09-01")
        );
        assert_eq!(done.change, None);
        assert_eq!(done.settings, settings);
        assert_eq!(
            done.counters,
            CountersUpdate::Keep(
                CountersKey::of(&settings),
                AutoLevelCounters { above: 2, below: 0 }
            )
        );
    }

    #[test]
    fn a_run_that_earns_a_rise_moves_the_level_and_starts_afresh() {
        let settings = levelling(2);
        let done = complete_session(
            &played(settings.clone(), "KM"),
            &[],
            AutoLevelCounters { above: 1, below: 0 },
            7,
            "2026-09-01".into(),
        );
        let change = done.change.expect("a rise");
        assert_eq!((change.from, change.to), (1, 2));
        assert_eq!(done.settings.curriculum.level, 2);
        let mut after = settings.clone();
        after.curriculum.level = 2;
        assert_eq!(
            done.counters,
            CountersUpdate::Clear([CountersKey::of(&settings), CountersKey::of(&after)])
        );
    }

    /// A change is put onto the settings as they are when it is settled,
    /// which for a session the app stopped under is at the next launch, on
    /// settings that may have moved since: by hand, in another window, or
    /// by sync. Its level was written whatever the level was by then, so a
    /// rise from 5 to 6 earned before the level went to 8 lowered it to 6.
    #[test]
    fn a_change_moves_a_level_only_from_where_the_session_left_it() {
        let change = complete_result(
            went(&koch(5), 1.0, 1.0),
            &[],
            &koch(5),
            AutoLevelCounters::default(),
        )
        .change
        .expect("a rise");
        assert_eq!((change.from, change.to), (5, 6));
        let mut moved = koch(8);
        assert!(!apply_auto_level(&mut moved, &change), "not put in");
        assert_eq!(moved.curriculum.level, 8);
        let mut left = koch(5);
        assert!(apply_auto_level(&mut left, &change), "put in");
        assert_eq!(left.curriculum.level, 6);

        // A fall earned at the top of a short alphabet, put onto the same
        // alphabet whose stored level a longer one has raised since.
        let mut own = koch(4);
        own.curriculum.custom_sequence = vec!['K', 'M', 'R', 'S', 'U'];
        let change = complete_result(
            went(&own, 0.5, 1.0),
            &[],
            &own,
            AutoLevelCounters::default(),
        )
        .change
        .expect("a fall");
        assert_eq!((change.from, change.to), (4, 3));
        own.curriculum.level = 20;
        apply_auto_level(&mut own, &change);
        assert_eq!(own.curriculum.level, 20);

        // In Mixed the turn passes only with a move.
        let change = complete_result(
            went(&mixed(50), 1.0, 1.0),
            &[],
            &mixed(50),
            AutoLevelCounters::default(),
        )
        .change
        .expect("letters rise");
        assert_eq!(change.next_mixed_axis, Some(MixedAutoLevelAxis::Digits));
        let mut moved = mixed(50);
        moved.curriculum.level = 7;
        apply_auto_level(&mut moved, &change);
        assert_eq!(moved.curriculum.level, 7);
        assert_eq!(
            moved.auto_level.mixed_auto_level_next_axis,
            MixedAutoLevelAxis::Letters
        );
    }

    /// Koch, an order of your own and Mixed's letters share one stored
    /// level, and a change is put in where that level is still where the
    /// session left it, whatever alphabet reads it by then. It was put in
    /// only where the level read through the alphabet chosen by then was:
    /// a rise from 35 to 36 earned in LCWO's order, settled once Mixed was
    /// chosen, whose letters top out at 30, read the level at 30 and was
    /// dropped, while the runs it cleared were cleared all the same.
    #[test]
    fn a_change_moves_the_stored_level_whatever_alphabet_reads_it_now() {
        let change = complete_result(
            went(&koch(35), 1.0, 1.0),
            &[],
            &koch(35),
            AutoLevelCounters::default(),
        )
        .change
        .expect("a rise");
        assert_eq!((change.from, change.to), (35, 36));
        let mut now_mixed = koch(35);
        now_mixed.curriculum.char_set_mode = CharSetMode::Mixed;
        assert_eq!(now_mixed.level(LevelAxis::Letters), 30);
        assert!(apply_auto_level(&mut now_mixed, &change), "put in");
        assert_eq!(now_mixed.curriculum.level, 36);
        assert_eq!(now_mixed.level(LevelAxis::Letters), 30, "read as ever");

        // A fall the same way, from a level a shorter alphabet reads at its
        // top.
        let change = complete_result(
            went(&koch(35), 0.5, 1.0),
            &[],
            &koch(35),
            AutoLevelCounters::default(),
        )
        .change
        .expect("a fall");
        assert_eq!((change.from, change.to), (35, 34));
        let mut now_own = koch(35);
        now_own.curriculum.custom_sequence = vec!['K', 'M', 'R', 'S', 'U'];
        assert!(apply_auto_level(&mut now_own, &change), "put in");
        assert_eq!(now_own.curriculum.level, 34);
    }

    /// `settings` played at speeds of its own, `speeds`, each group copied
    /// as the learner of that many WPM copies it: clean up to it, and
    /// nothing past it.
    fn copied_up_to(settings: &TrainingSettings, wpm: f64, speeds: &[f64]) -> SessionResult {
        let mut result = went_on(settings, 20, |_| (1.0, 1.0));
        result.tally = CopyTally::default();
        for (index, group) in result.groups.iter_mut().enumerate() {
            let speed = speeds[index % speeds.len()];
            if speed > wpm {
                group.received = "#".repeat(group.sent.len());
            }
            result.tally.add(&group.sent, &group.received);
            result.group_timings.push(crate::session::SessionTiming {
                char_wpm: Some(speed),
                effective_wpm: Some(speed),
                ..Default::default()
            });
        }
        result.accuracy = result.tally.accuracy();
        result
    }

    /// Speeds drawn past what a learner copies cost every character alike,
    /// and say nothing against the newest: the slower half of the groups
    /// says the characters are known. Held to the threshold whole, the
    /// session at 60% took a character away from a learner who had missed
    /// none they could follow.
    #[test]
    fn a_fast_draw_is_not_held_against_the_newest_character() {
        let settings = koch(10);
        let result = copied_up_to(&settings, 22.0, &[15.0, 18.0, 21.0, 24.0, 27.0]);
        assert!((result.accuracy - 0.6).abs() < 1e-9);
        let change = alone(&result, &settings, &mut Default::default()).expect("up");
        assert_eq!((change.from, change.to), (10, 11));

        // Beyond them at the slower speeds too, no character comes in; and
        // none of it is the newest one's doing, but the level is past them.
        let slow = copied_up_to(&settings, 14.0, &[15.0, 18.0, 21.0, 24.0, 27.0]);
        let change = alone(&slow, &settings, &mut Default::default()).expect("down");
        assert_eq!(change.evidence, Evidence::TheRest { accuracy_pct: 0.0 });
    }

    /// In the middle of its range adaptive speed holds the share of
    /// characters right at its aim, under the threshold, and the newest
    /// keeping up is what brings in the next. It took a session at the top
    /// of the range, and a learner whose speed settled below it never had
    /// another character.
    #[test]
    fn with_adaptive_speed_a_character_comes_in_at_any_speed() {
        let mut settings = koch(5);
        settings.playback.adaptive_speed = true;
        settings.playback.link_char_to_effective = true;
        settings.playback.char_wpm_min = 15.0;
        settings.playback.char_wpm_max = 30.0;
        let settings = settings.clamp();
        let sent = |wpm: f64, newest: f64, others: f64| {
            let mut result = went(&settings, newest, others);
            result.group_timings = vec![
                crate::session::SessionTiming {
                    char_wpm: Some(wpm),
                    effective_wpm: Some(wpm),
                    ..Default::default()
                };
                20
            ];
            result
        };
        let moves = |result: &SessionResult| {
            alone(result, &settings, &mut Default::default()).map(|change| change.raised())
        };
        assert_eq!(moves(&sent(22.0, 0.8, 0.8)), Some(true));
        assert_eq!(moves(&sent(22.0, 0.6, 0.8)), None, "coming along");
        assert_eq!(moves(&sent(22.0, 0.4, 0.8)), Some(false), "far behind");
        // At the bottom the speed can go no lower, and the threshold holds.
        assert_eq!(moves(&sent(15.0, 0.8, 0.8)), None);
        assert_eq!(moves(&sent(15.0, 0.6, 0.6)), Some(false));
        assert_eq!(moves(&sent(15.0, 0.95, 0.95)), Some(true));
        let progress = auto_level_progress(&settings, Default::default(), &[]).expect("progress");
        assert_eq!(progress.held_to, Some(HeldTo::SlowestSpeed((15.0, 15.0))));
        assert_eq!(progress.judged_at, None);
    }

    /// A new character is missed at first, by everyone. It took one session
    /// under the threshold to take it away again, and most beginners lost
    /// theirs the session after it came in. It has its fair try, told over
    /// every session since it came in, and goes only if it is still far
    /// behind by then.
    #[test]
    fn a_new_character_has_a_fair_try_before_it_is_set_aside() {
        let settings = koch(5);
        let mut counters = AutoLevelCounters::default();
        // Sixteen tries at the newest, none right, and the rest clean.
        let one = |timestamp: u64| {
            let mut result = went_on(&settings, 10, |_| (1.0, 1.0));
            result.timestamp = timestamp;
            (result.tally, result.groups) = (CopyTally::default(), Vec::new());
            for index in 0..16 {
                let (sent, received) = [("SKMUR", "#KMUR"), ("SKMRE", "#KMRE")][index % 2];
                result.tally.add(sent, received);
                result.groups.push(GroupResult {
                    sent: sent.into(),
                    received: received.into(),
                    correct: false,
                });
            }
            result.accuracy = result.tally.accuracy();
            result
        };
        let mut history = Vec::new();
        for session in 1..10 {
            let result = one(session);
            assert_eq!(
                evaluate_auto_level(&result, &history, &settings, &mut counters),
                None,
                "session {session}"
            );
            history.push(result);
        }
        assert_eq!(counters, AutoLevelCounters::default(), "neither way");
        let progress = auto_level_progress(&settings, counters, &history).expect("progress");
        assert_eq!(progress.newest.len(), 1);
        assert_eq!(
            (progress.newest[0].character, progress.newest[0].heard),
            ('S', 144)
        );
        let tenth = one(10);
        let change = evaluate_auto_level(&tenth, &history, &settings, &mut counters);
        let change = change.expect("a fair try, and none right");
        assert_eq!((change.to, change.character), (4, Some('S')));
        assert!(matches!(change.evidence, Evidence::Newest(newest) if newest.heard == 160));

        // Kept late, a session finds itself in the history, and any after
        // it: neither is counted with it.
        history.push(tenth);
        let first = one(1);
        assert_eq!(
            evaluate_auto_level(&first, &history, &settings, &mut counters),
            None
        );
    }

    /// The newest character well copied is not enough: the ones before it
    /// have to be known, and one of theirs far behind waits for it.
    #[test]
    fn a_character_comes_in_only_once_the_rest_are_known() {
        let settings = koch(5);
        let judged = |newest: f64, others: f64| {
            alone(
                &went(&settings, newest, others),
                &settings,
                &mut Default::default(),
            )
            .map(|change| (change.raised(), change.evidence))
        };
        assert_eq!(judged(0.8, 0.8), None, "eighty percent is no pass");
        assert!(matches!(
            judged(0.95, 0.95),
            Some((true, Evidence::Newest(_)))
        ));
        assert_eq!(
            judged(1.0, 0.6),
            Some((false, Evidence::TheRest { accuracy_pct: 60.0 }))
        );
    }
}
