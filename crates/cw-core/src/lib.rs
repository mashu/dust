//! Pure Morse group-training domain: Koch pools, Farnsworth timing, scoring, session machine.
//!
//! No UI, no DOM, no audio backend. The app consumes [`PlaybackPlan`]s and
//! drives a [`SessionMachine`]. What it uses is re-exported here; the modules
//! themselves are private, so anything nobody uses shows up as dead code.

#![forbid(unsafe_code)]

mod aim;
mod alignment;
mod auto_level;
pub mod band;
mod belief;
mod board;
mod buckets;
mod callsign;
mod contest;
mod endurance;
mod heatmap;
mod keyer;
#[cfg(test)]
mod learner_sim;
mod lesson;
mod level;
mod machine;
mod missed;
mod mono;
mod morse;
mod newcomer;
mod numeric;
mod overheard;
mod recognition;
mod rng;
mod rulebook;
mod sampling;
mod score;
mod sending;
mod sequences;
mod session;
mod settings;
#[cfg(test)]
mod soak;
mod span;
mod speed;
mod stats;
mod streak;
mod timing;
mod unknown;

pub use alignment::{AlignmentPair, CopyTally, LetterAccuracy, SKIPPED, align_group};
pub use auto_level::{
    AutoLevelChange, AutoLevelCounters, AutoLevelProgress, Completion, CountersKey, CountersUpdate,
    Evidence, HeldTo, apply_auto_level, auto_level_progress, complete_result, complete_session,
    evaluate_auto_level, level_up_line,
};
pub use belief::{Estimate, EstimatePoint, EstimateReading};
pub use board::{
    BOARD_MIN_GROUPS, BOARD_RUN_MIN_S, BoardEntry, BoardOf, FORM_SESSIONS, RATED_GROUP_CHARS,
    Ranking, RunEntry, TimelinePoint, assisted_runs, board_kinds, board_modes, board_place_at,
    contest_runs, latest_run_length, per_group, rating, run_kinds, run_lengths, score_board,
    score_timeline,
};
pub use buckets::{
    PER_SESSION_UP_TO, POINTS_UP_TO, RECENT_SESSIONS, accuracy_buckets, chart_buckets, chart_day,
};
pub use callsign::{
    CALLSIGN_TIER_DEFAULT, CALLSIGN_TIER_MAX, CALLSIGN_TIER_MIN, CallSpec, CallsignParts,
    Countries, GeneratedCall, call_fault, callers_by_country, continent_name, country_name,
    country_of, country_shares, generate_call, generate_callsign, parse_callsign, tier_adds,
    tier_countries, tier_examples, tier_shape, wpx_prefix,
};
pub use contest::{
    AirView, CallSource, CallerHabits, CallerOdds, CallerStyles, ContestEffect, ContestEvent,
    ContestKind, ContestLog, ContestMachine, ContestPhase, ContestRules, ContestRun, ContestScore,
    ContestView, EntryField, Esm, ExchangeState, FAREWELLS, Fade, Field, Fields, Fill, Form,
    GREETING_HOUR, HeardQsos, HeardTurn, LogRow, MONITOR_LEVEL, MessagePart, Multiplier, MyStation,
    Odd, OddsCard, OpKey, PauseWhy, PerSide, Placed, Points, QsoCheck, QsoError, QsoRecord,
    QsoState, QsoText, ReadField, Reading, RowStatus, RunClock, RunErrors, RunQso, RunStyle,
    RunSummary, SPRINT_SERIALS, STYLE_EVEN, ScoredQso, Scoring, Segment, Sender, SerialFit,
    SerialModel, ShownText, Side, Sides, StoredLog, Styles, Tally, TuCall, Turn, WPX_SERIALS,
    check_qso, contest_score, corner_shares, cut_power, cut_serial, cut_zone, esm, filter_capacity,
    greeting, hear_qsos, home_continent, home_country, into_shape, keyed_token, loggable,
    message_text, normalize_call, parse_exchange, place_name, plan_turn, qso_numbers, rate_at,
    read_number, section_name, send_power, send_report, send_serial, send_zone, shape_corners,
    shares_without, space_to_call, toggle_corner,
};
pub use endurance::{
    DROP_POINTS, ENDURANCE_MIN_SESSIONS, Endurance, EndurancePoint, GROUPS_A_STRETCH,
    MINUTES_A_STRETCH, StretchUnit, WARM_UP_POINTS, endurance,
};
pub use heatmap::{
    HEATMAP_MONTHS, HeatmapCell, HeatmapColorMode, HeatmapGrid, HeatmapMonth, build_heatmap,
};
pub use keyer::{
    KeyedLetter, Keyer, KeyerMode, KeyerOutput, LetterSent, MidiNote, MidiNotes, MidiStream,
    Paddle, ToneEdge, midi_contact, paddle_from_bracket,
};
pub use lesson::{
    LESSON_LETTERS_FIRST, LESSON_LETTERS_MAX, Lesson, LessonKind, LessonTask, lesson_letters,
    lesson_settings, start_as_shipped, start_from_lesson, starts_from_lesson,
};
pub use machine::{
    AUTO_CONFIRM_DELAY_MS, AnswerClose, GroupSource, SessionEffect, SessionEvent, SessionMachine,
};
pub use missed::Missed;
pub use mono::MonoMs;
pub use morse::{MAX_DIGITS_LEVEL, morse_for};
pub use newcomer::{
    ENOUGH_TRIES, FAIR_TRY, FAR_BEHIND, KEEPS_UP_WITHIN, Newcomer, Standing, to_meet,
};
pub use overheard::{OverheardQsos, OverheardTurn, QsoKind, overhear};
#[cfg(any(test, feature = "test-fixtures"))]
pub use recognition::first_key_late_ms;
pub use recognition::{
    ALONG_FLOOR_MS, CharTimes, CopyTime, KEEPING_UP_MS, KeyLog, Keys, REACTION_MIN_MS,
    RECOGNITION_BAND_MAX_MS, RECOGNITION_BAND_MIN_MS, RECOGNITION_MAX_MS, RECOGNITION_MIN_TRIES,
    RECOGNITION_WINDOW, Recognition, RecognitionBand, RecognitionBands, RecognitionEdge,
    answer_chars, copied_after, copy_times, recognise, typed_along,
};
pub use rng::{Rng, SplitMix64};
pub use sampling::{CharSamplingState, Sampler, SamplerPrior, generate_training_group};
pub use sending::{
    Asking, Compared, GroupTry, GroupsSent, LEFT_OUT, LetterTry, PairTry, Sending, SendingRecord,
    SendingTries, UNREADABLE, Went, sendable_characters, sending_settings,
};
pub use sequences::{PresetId, SEQUENCE_PRESETS, SequenceChoice, SequencePreset};
pub use session::{
    Answered, ChosenSpeed, CountdownTo, Group, GroupResult, GroupSession, SESSION_FORMAT,
    SendStart, SessionId, SessionPhase, SessionResult, SessionTiming, SessionView, UnreadKeys,
    Untimed, answer_length_matches, settle_clock_ahead,
};
pub use settings::{
    ADJUST_COUNT_MAX, ADJUST_THRESHOLD_MAX_PCT, ADJUST_THRESHOLD_MIN_PCT, AgcDecay, Aim,
    AutoLevelSettings, BandSettings, CONTEST_MINUTES_MAX, COUNTDOWN_MAX_SEC,
    COUNTRY_BALANCE_DEFAULT, COVERAGE_STRENGTH_MAX, CharSetMode, ContestPreset, ContestSettings,
    CurriculumSettings, DEFAULT_FILTER_WIDTH_HZ, ERROR_WEIGHT_MAX, EXTRA_WORD_SPACE_MAX,
    EXTRA_WORD_SPACE_MIN, Experience, FILTER_WIDTH_MAX, FILTER_WIDTH_MIN, FilterShape,
    GROUP_PAUSE_MAX_SEC, GROUP_REPEAT_MAX, GROUP_REPEAT_MIN, GROUP_SIZE_MAX, GROUP_SIZE_MIN,
    GROUP_TIMEOUT_MAX_SEC, HUNTER_DX_PERCENT, LevelAxis, MASTER_VOLUME_MAX, MASTER_VOLUME_MIN,
    MY_CALL_MAX, MY_NAME_MAX, MY_POWER_MAX, MY_SENDING_MAX_DB, MY_SENDING_OFF_DB, MY_ZONE_MAX,
    MixedAutoLevelAxis, NUM_GROUPS_MAX, NUM_GROUPS_MIN, PILEUP_LEVEL_MAX_DB, PILEUP_LEVEL_MIN_DB,
    PILEUP_SPREAD_MAX, PILEUP_SPREAD_MIN, PlaybackSettings, PracticeWindow, QSB_DEPTH_MAX_DB,
    QSB_RATE_MAX_HZ, QSB_RATE_MIN_HZ, QsoChoice, RF_GAIN_MAX_DB, RF_GAIN_MIN_DB, RagchewLength,
    RangeSetting, RangeValues, SENDING_PAUSE_MAX_SEC, SIDE_TONE_MAX_HZ, SIDE_TONE_MIN_HZ,
    STARTER_WORDS, STATIONS_MAX, STATIONS_MIN, STEEPNESS_MAX_MS, STEEPNESS_MIN_MS, SettingsSection,
    SpeedPath, StreamShow, StyleChoice, TrainingSettings, UnreadValue, VOLUME_MAX, VOLUME_MIN,
    WORD_LIST_MAX, WPM_MAX, WPM_MIN, WordList, adaptive_speed_on, adapts_group_size, adapts_speed,
    aim_section, characters_in_play, class_reading, clean_word, compute_char_pool,
    current_practice_window, newest_unlocked, power_reading, section_code, state_code,
    unlocked_practice_count,
};
pub use span::LengthForecast;
pub use speed::SpeedForecast;
pub use stats::{
    AccuracyPoint, BUILDING_MIN_ACCURACY, BigramCell, BigramHeatmap, CharTally,
    CharacterDiagnostic, ConfusionEntry, EARLIER_TRIES, GROUP_START_BIGRAM_TOKEN,
    HARD_PAIR_MIN_TRIES, HARD_PAIR_RATIO, HardPair, MASTERED_MIN_ACCURACY, MASTERED_MIN_ATTEMPTS,
    MasteryStatus, MistakeStats, RECENT_TRIES, SamplingRow, SessionCopy, SessionHistoryRow,
    SessionRecognition, SessionUntimed, accuracy_chart, best_accuracy, character_diagnostics,
    group_length_forecast, history_order, history_row, mastered_count, mistake_stats,
    overall_accuracy, practised_modes, sampling_rows, session_copy, session_recognition,
    session_untimed, span_history, speed_forecast, speed_history,
};
pub use streak::{StreakState, StreakStatus, compute_streak_status};
pub use timing::{
    EnvelopePoint, EnvelopeShape, Interferer, LISTEN_LETTER_GAP_MS, PlannedTransmission,
    PlaybackPlan, SEND_RELEASE_SEC, StationVoice, ToneEvent, Transmission,
    compute_after_group_gap_ms, compute_group_gap_for_wpm, edge_gain, envelope_shape,
    plan_morse_playback_for, plan_transmission, resolve_station,
};
