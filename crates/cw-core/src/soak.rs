//! A randomised soak over the domain: settings from anywhere, sessions driven
//! by an adversarial event stream, and the invariants checked at every step.
//!
//! The unit tests describe behaviour somebody thought of. This describes what
//! must hold whatever happens, which is where the cases nobody thought of turn
//! up. It is deterministic — every failure prints the seed that produced it.
//!
//! Every property runs on one range of seeds, 2,000 from 0 unless
//! `DUST_SOAK_FIRST` moves it and `DUST_SOAK_SEEDS` sizes it ([`SoakSeeds`]):
//! `DUST_SOAK_FIRST=600000000000 cargo test -p cw-core soak::` runs seeds
//! the floors were not measured on ([`Fewest`]), `DUST_SOAK_SEEDS=20000`
//! ten times as many, and a failure comes back with the same two.

#![cfg(test)]

use std::ops::Range;

use crate::auto_level::apply_auto_level;
use crate::band::resolve_pileup;
use crate::callsign::{CALLSIGN_TIER_MIN, parse_callsign};
use crate::contest::bot::{Copied, copy_of};
use crate::contest::{FLUTTER_DEPTH, FLUTTER_RATE_HZ, QRS_MOST};
use crate::level::LEVEL_MIN;
use crate::machine::{GroupSource, SessionEffect, SessionEvent, SessionMachine};
use crate::mono::whole_ms;
use crate::recognition::{CharTimes, KeyLog, Keys, copy_times, recognise};
use crate::score::MIN_RESPONSE_MS_PER_CHAR;
use crate::session::SendStart;
use crate::timing::SEND_RELEASE_SEC;
use crate::{
    Aim, Answered, AutoLevelCounters, CALLSIGN_TIER_MAX, CallerHabits, CharSamplingState,
    CharSetMode, ContestEffect, ContestEvent, ContestKind, ContestMachine, ContestPhase, CopyTally,
    Evidence, FILTER_WIDTH_MAX, FILTER_WIDTH_MIN, Fields, MonoMs, OpKey, PILEUP_LEVEL_MAX_DB,
    PILEUP_LEVEL_MIN_DB, PILEUP_SPREAD_MAX, PILEUP_SPREAD_MIN, PauseWhy, Placed, QsoError,
    RECOGNITION_MAX_MS, Rng, RowStatus, RunStyle, STATIONS_MAX, STATIONS_MIN, Sampler, ScoredQso,
    Sender, SessionId, SessionPhase, SessionResult, SplitMix64, Standing, TrainingSettings,
    Transmission, WPM_MIN, align_group, compute_char_pool, contest_score, evaluate_auto_level,
    generate_training_group, normalize_call, parse_exchange, plan_morse_playback_for,
    plan_transmission, plan_turn, read_number, resolve_station,
};

/// The seeds the soak runs: `seeds` from `first`. By default 2,000 from 0,
/// enough to be worth running on every commit and cheap enough to; turn
/// them up when hunting, and move them to run seeds no run has seen. The
/// failures name the seed they came from, so a deep run reproduces exactly
/// on a short one from that seed. A property keys what it draws on the seed
/// itself, so a seed runs alike in any range that holds it, and the contest
/// soak takes 4½ times `seeds` (9,000 by default): ranges that far apart
/// share no seed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SoakSeeds {
    first: u64,
    seeds: u64,
}

impl SoakSeeds {
    /// The variable that moves the range: its first seed.
    const FIRST: &str = "DUST_SOAK_FIRST";
    /// The variable that sizes it: how many seeds a property runs at most.
    const SEEDS: &str = "DUST_SOAK_SEEDS";
    /// The range every commit runs.
    const DEFAULT: Self = Self {
        first: 0,
        seeds: 2_000,
    };
    /// The fewest seeds a range holds, so that a property run on a
    /// twentieth of them runs on one at least.
    const FEWEST: u64 = 20;

    /// The range `first` and `seeds` give, as their variables are set:
    /// either unset or empty, the default's. A whole number may be grouped
    /// with `_`, as `20_000`; anything else is refused, naming its
    /// variable, rather than run as the default, and so is a range that
    /// would run past the last seed there is. Fewer than [`Self::FEWEST`]
    /// seeds are that many.
    fn read(first: Option<&str>, seeds: Option<&str>) -> Self {
        let number = |name: &str, given: Option<&str>| {
            let given = given.map(str::trim).filter(|given| !given.is_empty())?;
            let digits = given.replace('_', "");
            let whole = digits.bytes().all(|digit| digit.is_ascii_digit());
            Some(
                digits
                    .parse::<u64>()
                    .ok()
                    .filter(|_| whole)
                    .unwrap_or_else(|| panic!("{name}={given} is not a whole number")),
            )
        };
        let read = Self {
            first: number(Self::FIRST, first).unwrap_or(Self::DEFAULT.first),
            seeds: number(Self::SEEDS, seeds)
                .map_or(Self::DEFAULT.seeds, |seeds| seeds.max(Self::FEWEST)),
        };
        assert!(
            read.end().is_some(),
            "{}={} and {}={} run past the last seed there is",
            Self::FIRST,
            read.first,
            Self::SEEDS,
            read.seeds
        );
        read
    }

    /// The range this run of the tests was given, read once.
    fn given() -> Self {
        static GIVEN: std::sync::OnceLock<SoakSeeds> = std::sync::OnceLock::new();
        *GIVEN.get_or_init(|| {
            let var = |name: &str| match std::env::var(name) {
                Ok(value) => Some(value),
                Err(std::env::VarError::NotPresent) => None,
                Err(std::env::VarError::NotUnicode(value)) => {
                    panic!("{name}={value:?} is not a whole number")
                }
            };
            Self::read(var(Self::FIRST).as_deref(), var(Self::SEEDS).as_deref())
        })
    }

    /// How many seeds a property runs at most.
    fn count(self) -> u64 {
        self.seeds
    }

    /// The first `count` seeds of the range.
    fn range(self, count: u64) -> Range<u64> {
        self.first..self.first + count
    }

    /// The seeds past [`Self::count`] that the session soak gets to answers
    /// on, half as many: on the first ones a session mostly counts down and
    /// ends before any group is answered, so on these a count down of a
    /// second in a few, none in the rest, the box shut or not, no end for a
    /// while, and now and then a send, its copy and its news that fit.
    fn answering(self) -> u64 {
        self.seeds / 2
    }

    /// The contest soak's runs of single callers, half as many again as
    /// [`Self::count`]: the runs are shared among the contests, and a
    /// Sprint's exchange, three fields long, is put wrong by a slip or junk
    /// more often than a lone number, so fewer of its QSOs reach the log
    /// with a slip in the call, and the floor of each kind needs more runs
    /// to stand on.
    fn contest(self) -> u64 {
        self.seeds + self.seeds / 2
    }

    /// The contest soak's pile-ups, twice [`Self::contest`]: a caller that
    /// hears you go to someone else drops out of its QSO, and Enter sends
    /// the caller you go on to your exchange rather than a TU that logs it
    /// at once, so fewer of a pile-up's QSOs reach the log with a slip in
    /// the call; and since POTA joined, the runs are shared among seven,
    /// whose hunters wait out the one signing off before they call, so
    /// fewer again.
    fn pileup(self) -> u64 {
        2 * self.contest()
    }

    /// The seeds the contest soak runs `style` on: single callers on the
    /// first [`Self::contest`], pile-ups on the [`Self::pileup`] after them,
    /// so a failure's seed says which.
    fn contest_runs(self, style: RunStyle) -> Range<u64> {
        match style {
            RunStyle::Single => self.range(self.contest()),
            RunStyle::Pileup => {
                let first = self.first + self.contest();
                first..first + self.pileup()
            }
        }
    }

    /// Where the furthest range of seeds ends, the contest soak's
    /// pile-ups, if that is a seed there is.
    fn end(self) -> Option<u64> {
        let contest = self.seeds.checked_add(self.seeds / 2)?;
        contest.checked_mul(3)?.checked_add(self.first)
    }
}

/// The range is read as its variables are set, and with neither, every
/// property runs the seeds it always ran: the session soak's answering
/// seeds after the first 2,000, the contest soak's single callers on 0 to
/// 2,999 and its pile-ups on 3,000 to 8,999. Moved, each split falls at the
/// same place in the range. The environment is left alone: a test that set
/// it would race the others.
#[test]
fn soak_seeds_are_read_as_set() {
    let read = |first, seeds| SoakSeeds::read(first, seeds);
    assert_eq!(read(None, None), SoakSeeds::DEFAULT);
    assert_eq!(read(Some(""), Some(" ")), SoakSeeds::DEFAULT);
    let moved = read(Some("31415926535"), None);
    assert_eq!((moved.first, moved.count()), (31_415_926_535, 2_000));
    assert_eq!(read(None, Some("20_000")).count(), 20_000);
    assert_eq!(read(None, Some("5")).count(), SoakSeeds::FEWEST);
    let at = SoakSeeds::DEFAULT;
    assert_eq!(at.range(at.count() + at.answering()), 0..3_000);
    assert_eq!(at.contest_runs(RunStyle::Single), 0..3_000);
    assert_eq!(at.contest_runs(RunStyle::Pileup), 3_000..9_000);
    assert_eq!(
        moved.contest_runs(RunStyle::Pileup),
        31_415_929_535..31_415_935_535
    );
    let deep = read(Some("1_000_000"), Some("20000"));
    assert_eq!(deep.range(deep.count() / 4), 1_000_000..1_005_000);
    let last = read(Some(&(u64::MAX - 9_000).to_string()), None);
    assert_eq!(last.end(), Some(u64::MAX));
}

#[test]
#[should_panic(expected = "DUST_SOAK_SEEDS=2k is not a whole number")]
fn soak_seeds_that_are_no_number_are_refused() {
    let _ = SoakSeeds::read(None, Some("2k"));
}

#[test]
#[should_panic(expected = "DUST_SOAK_FIRST=-1 is not a whole number")]
fn a_first_seed_below_zero_is_refused() {
    let _ = SoakSeeds::read(Some("-1"), None);
}

#[test]
#[should_panic(expected = "run past the last seed there is")]
fn a_range_past_the_last_seed_is_refused() {
    let _ = SoakSeeds::read(Some(&(u64::MAX - 8_999).to_string()), None);
}

/// The fewest of a count a soak saw in any range of the default size it was
/// measured over, held as a rate per seed: a run of the soak must count that
/// rate over the seeds it runs, less a tolerance, whatever its range and
/// size ([`Fewest::floor`]). The tolerance is half the fewest at the default
/// size and grows as the square root of the seeds run, as a count's spread
/// does: it keeps a floor clear of a range's luck, as the ranges measured
/// show, and of a short run's, and still fails a count that has all but
/// gone, where the checks it feeds would pass on nothing. To measure them
/// again, `DUST_SOAK_TALLY=1 cargo test -p cw-core soak:: -- --nocapture`
/// prints every count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fewest(u32);

impl Fewest {
    /// What a run of `seeds` seeds must count, where a range of the
    /// default size runs `default_seeds`: the fewest seen times `size`, the
    /// run's size against the default's, less half the fewest times the
    /// square root of `size`, rounded down. That is half the fewest at the
    /// default size, three times the fewest at four times it, and none at a
    /// quarter of it or less.
    fn floor(self, seeds: u64, default_seeds: u64) -> u64 {
        let size = seeds as f64 / default_seeds as f64;
        let floor = f64::from(self.0) * (size - size.sqrt() / 2.0);
        // Rounded down, none below nothing, and as many as there can be
        // for a run past counting.
        floor.max(0.0) as u64
    }
}

/// What a soak counted across its seeds, each beside the fewest a range of
/// the default size saw.
struct Counted {
    what: String,
    count: u64,
    fewest: Fewest,
}

impl Counted {
    fn new(what: impl Into<String>, count: impl Into<u64>, fewest: u32) -> Self {
        Self {
            what: what.into(),
            count: count.into(),
            fewest: Fewest(fewest),
        }
    }
}

/// Holds every count of `soak` to its floor, counted over `seeds`, where a
/// range of the default size runs `default_seeds` of them: what keeps the
/// checks it feeds from going quiet. A count under its floor says how far
/// under, over which seeds. With `DUST_SOAK_TALLY` set to anything, every
/// count is printed first, held or not, to measure the rates again (the
/// test harness shows it with `--nocapture`, or where a test fails).
fn hold_to_floors(soak: &str, counted: &[Counted], seeds: Range<u64>, default_seeds: u64) {
    let (first, made) = (seeds.start, seeds.end - seeds.start);
    if std::env::var_os("DUST_SOAK_TALLY").is_some_and(|tally| !tally.is_empty()) {
        for Counted {
            what,
            count,
            fewest,
        } in counted
        {
            eprintln!(
                "tally {soak}: {what}: {count} over {made} seeds from {first} (the fewest seen {})",
                fewest.0
            );
        }
    }
    for Counted {
        what,
        count,
        fewest,
    } in counted
    {
        let floor = fewest.floor(made, default_seeds);
        assert!(
            *count >= floor,
            "{soak}: only {count} {what} over {made} seeds from {first}, under the floor of {floor}"
        );
    }
}

/// A floor is the rate seen scaled to the seeds a run makes, less a
/// tolerance that grows as their square root: half the fewest seen at the
/// default size, more than the fewest from twice the size up, and none for
/// a run of a quarter of the default size or less, where luck alone could
/// leave a rare count short.
#[test]
fn a_floor_scales_with_the_seeds_run() {
    assert_eq!(Fewest(86).floor(3_000, 3_000), 43);
    assert_eq!(Fewest(87).floor(3_000, 3_000), 43);
    assert_eq!(Fewest(86).floor(12_000, 3_000), 258);
    assert_eq!(Fewest(86).floor(30_000, 3_000), 724);
    assert_eq!(Fewest(86).floor(1_500, 3_000), 12);
    assert_eq!(Fewest(86).floor(750, 3_000), 0);
    assert_eq!(Fewest(5_651).floor(30, 3_000), 0);
    assert_eq!(Fewest(4).floor(3_000, 3_000), 2);
    assert_eq!(Fewest(0).floor(30_000, 3_000), 0);
    assert_eq!(Fewest(6_000).floor(u64::MAX, 3_000), u64::MAX);
}

/// Settings from anywhere, including values no screen would ever produce.
fn wild_settings(rng: &mut SplitMix64) -> TrainingSettings {
    let mut s = TrainingSettings::default();
    s.curriculum.level = rng.usize_in(0, 60) as u32;
    s.curriculum.digits_level = rng.usize_in(0, 20) as u32;
    s.curriculum.mixed_letters_percent = rng.usize_in(0, 200) as u32;
    s.curriculum.num_groups = rng.usize_in(0, 40) as u32;
    s.curriculum.min_group_size = rng.usize_in(0, 20) as u32;
    s.curriculum.max_group_size = rng.usize_in(0, 20) as u32;
    s.curriculum.link_group_size = rng.f64() < 0.5;
    s.curriculum.adaptive_group_size = rng.f64() < 0.5;
    s.playback.adaptive_speed = rng.f64() < 0.5;
    s.curriculum.aim = Aim::ALL[rng.usize_in(0, 2)];
    s.curriculum.char_set_mode = match rng.usize_in(0, 4) {
        0 => CharSetMode::Koch,
        1 => CharSetMode::Digits,
        2 => CharSetMode::Mixed,
        3 => CharSetMode::Words,
        _ => CharSetMode::Callsign,
    };
    s.curriculum.callsign_level = rng.usize_in(0, 20) as u32;
    // A list as it might be stored by hand: lower case, duplicates, words
    // Morse cannot send, one too long for a group. Or none at all.
    let words = [
        "cq",
        "CQ",
        "",
        "ÄRGER",
        "73",
        "R/P",
        "AAAAAAAAAAAAAAAAAAAAAAAAA",
        "qth",
    ];
    s.curriculum.word_list = words
        .iter()
        .filter(|_| rng.f64() < 0.5)
        .map(|word| (*word).to_string())
        .collect();
    if rng.f64() < 0.5 {
        let take = rng.usize_in(0, 10);
        s.curriculum.custom_sequence = "KMURESNAPTLWI0123456789".chars().take(take).collect();
        s.curriculum.sequence_is_custom = true;
    }
    s.playback.char_wpm_min = rng.pick_in_range(-10.0, 120.0);
    s.playback.char_wpm_max = rng.pick_in_range(-10.0, 120.0);
    s.playback.effective_wpm_min = rng.pick_in_range(-10.0, 120.0);
    s.playback.effective_wpm_max = rng.pick_in_range(-10.0, 120.0);
    s.playback.link_char_to_effective = rng.f64() < 0.5;
    s.playback.extra_word_space_multiplier = rng.pick_in_range(-5.0, 30.0);
    s.playback.group_timeout = rng.pick_in_range(-5.0, 600.0);
    s.playback.group_pause_sec = rng.pick_in_range(-5.0, 40.0);
    s.playback.replay_missed = rng.f64() < 0.5;
    s.playback.countdown_sec = rng.usize_in(0, 40) as u32;
    s.playback.group_repeat_min = rng.usize_in(0, 12) as u32;
    s.playback.group_repeat_max = rng.usize_in(0, 12) as u32;
    s.playback.fist_variation = rng.pick_in_range(-1.0, 4.0);
    s.band.qsb_depth = rng.pick_in_range(-1.0, 4.0);
    s.band.qsb_rate_hz = rng.pick_in_range(-1.0, 40.0);
    s.band.qrn_level = rng.pick_in_range(-1.0, 4.0);
    s.band.noise_level = rng.pick_in_range(-1.0, 4.0);
    s.band.agc_enabled = rng.f64() < 0.5;
    s.band.filter_shape = match rng.usize_in(0, 2) {
        0 => crate::settings::FilterShape::Soft,
        1 => crate::settings::FilterShape::Sharp,
        _ => crate::settings::FilterShape::Peaked,
    };
    s.band.filter_width_hz = rng.pick_in_range(-500.0, 6_000.0);
    s.band.stations_min = rng.usize_in(0, 12) as u32;
    s.band.stations_max = rng.usize_in(0, 12) as u32;
    s.band.pileup_spread_hz = rng.pick_in_range(-100.0, 2_000.0);
    s.band.pileup_level_db = rng.pick_in_range(-20.0, 90.0);
    s.band.side_tone_min = rng.pick_in_range(-100.0, 4_000.0);
    s.band.side_tone_max = rng.pick_in_range(-100.0, 4_000.0);
    s.band.volume_min = rng.pick_in_range(-1.0, 4.0);
    s.band.volume_max = rng.pick_in_range(-1.0, 4.0);
    s.curriculum.callsign_country_balance = rng.usize_in(0, 200) as u32;
    s
}

/// What the trainer needs to be true of any settings before it starts.
fn check_clamped(s: &TrainingSettings, seed: u64) {
    let once = s.clone().clamp();
    assert_eq!(
        once.clone().clamp(),
        once,
        "clamp must settle in one pass (seed {seed})"
    );
    let c = &once.curriculum;
    assert!(c.num_groups >= 1, "seed {seed}");
    assert!(
        (CALLSIGN_TIER_MIN..=CALLSIGN_TIER_MAX).contains(&c.callsign_level),
        "seed {seed}"
    );
    assert!(c.callsign_country_balance <= 100, "seed {seed}");
    assert!(c.min_group_size >= 1, "seed {seed}");
    assert!(c.max_group_size >= c.min_group_size, "seed {seed}");
    let p = &once.playback;
    assert!(
        p.char_wpm_min.is_finite() && p.char_wpm_min > 0.0,
        "seed {seed}"
    );
    assert!(p.char_wpm_max >= p.char_wpm_min, "seed {seed}");
    assert!(
        p.effective_wpm_min.is_finite() && p.effective_wpm_min > 0.0,
        "seed {seed}"
    );
    assert!(p.effective_wpm_max >= p.effective_wpm_min, "seed {seed}");
    assert!(
        (0.0..=1.0).contains(&p.fist_variation),
        "seed {seed}: fists stray by {}",
        p.fist_variation
    );
    assert!(p.group_repeat_min >= 1, "seed {seed}");
    assert!(p.group_repeat_max >= p.group_repeat_min, "seed {seed}");
    // Zero is the "wait for me" setting, so only a negative or wild one is wrong.
    assert!(
        p.group_timeout.is_finite() && p.group_timeout >= 0.0,
        "seed {seed}"
    );
    assert!(
        p.group_pause_sec.is_finite() && (0.0..=15.0).contains(&p.group_pause_sec),
        "seed {seed}"
    );
    assert!(
        p.countdown_sec <= crate::settings::COUNTDOWN_MAX_SEC,
        "seed {seed}"
    );
    let b = &once.band;
    assert!(
        b.side_tone_min > 0.0 && b.side_tone_max >= b.side_tone_min,
        "seed {seed}"
    );
    assert!((0.0..=1.0).contains(&b.volume_min), "seed {seed}");
    assert!(
        b.volume_max >= b.volume_min && b.volume_max <= 1.0,
        "seed {seed}"
    );
    assert!(
        (FILTER_WIDTH_MIN..=FILTER_WIDTH_MAX).contains(&b.filter_width_hz),
        "seed {seed}: the receiver came out {} Hz wide",
        b.filter_width_hz
    );
    // And what is built from it passes the whole side-tone range, however
    // the two were set, without ever going wider than a receiver is built.
    let built = crate::band::FilterDesign::from_settings(&once).width_hz();
    assert!(
        built >= b.filter_width_hz && built <= crate::band::MAX_RECEIVER_WIDTH_HZ,
        "seed {seed}: asked for {} Hz, built {built} Hz",
        b.filter_width_hz
    );
    assert!(
        (0.0..=1.0).contains(&b.noise_level) && (0.0..=1.0).contains(&b.qrn_level),
        "seed {seed}: the band came out at noise {} and static {}",
        b.noise_level,
        b.qrn_level
    );
    assert!(
        (STATIONS_MIN..=STATIONS_MAX).contains(&b.stations_min)
            && (b.stations_min..=STATIONS_MAX).contains(&b.stations_max),
        "seed {seed}: {}..{} stations",
        b.stations_min,
        b.stations_max
    );
    assert!(
        (PILEUP_SPREAD_MIN..=PILEUP_SPREAD_MAX).contains(&b.pileup_spread_hz),
        "seed {seed}: the pile-up spans {} Hz",
        b.pileup_spread_hz
    );
    assert!(
        (PILEUP_LEVEL_MIN_DB..=PILEUP_LEVEL_MAX_DB).contains(&b.pileup_level_db),
        "seed {seed}: the pile-up is {} dB down",
        b.pileup_level_db
    );
    assert!(
        !compute_char_pool(&once).is_empty(),
        "a session can always be started (seed {seed})"
    );
}

#[test]
fn any_settings_clamp_into_something_the_trainer_can_start_from() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x9E37_79B9).wrapping_add(1));
        let settings = wild_settings(&mut rng);
        check_clamped(&settings, seed);

        // And the clamped settings really do produce a sendable group.
        let settings = settings.clamp();
        let group = generate_training_group(&settings, &mut CharSamplingState::default(), &mut rng);
        assert!(
            !group.is_empty(),
            "an empty group is never sendable (seed {seed})"
        );
        if settings.curriculum.char_set_mode == CharSetMode::Callsign {
            // A callsign is as long as it is; the group-size settings have no
            // say over it, which is why the screen hides them in this mode.
            assert!(
                parse_callsign(&group).is_some(),
                "seed {seed}: {group:?} is not a callsign"
            );
        } else if settings.curriculum.char_set_mode == CharSetMode::Words {
            // A word is sent whole, and only one the list kept.
            assert!(
                settings.words().contains(&group.as_str()),
                "seed {seed}: {group:?} is not one of the words"
            );
        } else {
            assert!(
                group.chars().count() >= settings.curriculum.min_group_size as usize,
                "seed {seed}: {group:?}"
            );
            assert!(
                group.chars().count() <= settings.curriculum.max_group_size as usize,
                "seed {seed}: {group:?}"
            );
        }
        // The pool, not `active_alphabet`: in Mixed mode that one is the letter
        // progression, and the sender draws digits alongside it.
        let pool = compute_char_pool(&settings);
        assert!(
            group.chars().all(|ch| pool.contains(&ch)),
            "seed {seed}: {group:?} strays outside {pool:?}"
        );

        let plan =
            plan_morse_playback_for(&group, &settings, &resolve_station(&settings, &mut rng));
        assert!(
            plan.duration_sec.is_finite() && plan.duration_sec > 0.0,
            "seed {seed}"
        );
        assert!(
            plan.resolved_char_wpm.is_finite() && plan.resolved_char_wpm > 0.0,
            "seed {seed}"
        );
        assert!(!plan.events.is_empty(), "seed {seed}");
        for event in &plan.events {
            assert!(
                event.start_sec.is_finite() && event.start_sec >= 0.0,
                "seed {seed}"
            );
            assert!(
                event.duration_sec.is_finite() && event.duration_sec > 0.0,
                "seed {seed}"
            );
            assert!(
                event.frequency_hz.is_finite() && event.frequency_hz > 0.0,
                "seed {seed}"
            );
            assert!(
                event.start_sec + event.keyed_sec <= plan.duration_sec + 1e-6,
                "seed {seed}: a tone is keyed past the end of the plan"
            );
            assert!(
                event.end_sec() <= plan.duration_sec + settings.band.steepness / 1000.0 + 1e-6,
                "seed {seed}: a tone sounds on past the plan by more than its fall"
            );
            assert!(
                event
                    .envelope
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=1.0).contains(v)),
                "seed {seed}: envelope off the rails"
            );
        }
    }
}

/// Keys about `now`, as many as a box might hold, in order or not, some
/// untimed, some corrections.
fn random_keys(rng: &mut SplitMix64, now: u64) -> Keys<MonoMs> {
    let at: Vec<Option<MonoMs>> = (0..rng.usize_in(0, 14))
        .map(|_| {
            (rng.f64() < 0.9)
                .then(|| MonoMs((now + rng.usize_in(0, 6_000) as u64).saturating_sub(3_000)))
        })
        .collect();
    let corrected = (0..at.len()).filter(|_| rng.f64() < 0.2).collect();
    Keys { at, corrected }
}

/// A send's start as the runtime might report it: any speed, character ends
/// as many as the group's or not, in order or not, through any delay.
fn random_start(rng: &mut SplitMix64, now: u64) -> SendStart {
    SendStart {
        char_wpm: rng.pick_in_range(0.0, 60.0),
        effective_wpm: rng.pick_in_range(0.0, 60.0),
        output_at: MonoMs(now + rng.usize_in(0, 200) as u64),
        char_ends_ms: (0..rng.usize_in(0, 14))
            .map(|_| rng.usize_in(0, 6_000) as u32)
            .collect(),
        first_char_ms: rng.usize_in(0, 600) as u32,
        latency_ms: rng.usize_in(0, 500) as u32,
    }
}

/// One of everything the runtime can send, including events for the wrong
/// group and timers that are already stale.
fn random_event(rng: &mut SplitMix64, now: u64, groups: usize, timers: &[u64]) -> SessionEvent {
    let index = rng.usize_in(0, groups.saturating_sub(1).max(1));
    // Whatever a keyboard or a paste can produce, not just tidy call signs.
    const KEYS: [char; 12] = [
        'K', 'M', 'u', 'r', '5', ' ', '\n', '\t', 'é', '中', '.', '\u{200b}',
    ];
    let text: String = (0..rng.usize_in(0, 12))
        .map(|_| KEYS[rng.usize_in(0, KEYS.len() - 1)])
        .collect();
    match rng.usize_in(0, 10) {
        0 => match rng.f64() {
            draw if draw < 0.1 => SessionEvent::PlaybackHeldUp { index },
            draw if draw < 0.2 => {
                let from_sec = rng.pick_in_range(0.0, 6.0);
                SessionEvent::PlaybackMissed {
                    index,
                    from_sec,
                    until_sec: from_sec + rng.pick_in_range(0.0, 2.0),
                }
            }
            _ => SessionEvent::PlaybackEnded {
                index,
                duration_sec: rng.pick_in_range(0.0, 5.0),
            },
        },
        1 => SessionEvent::PlaybackStopped { index },
        2 => SessionEvent::Input {
            index,
            text,
            keys: random_keys(rng, now),
        },
        3 => SessionEvent::Confirm,
        // A timer the machine started, or one it never did.
        4 => SessionEvent::TimerFired {
            id: timers
                .get(rng.usize_in(0, timers.len()))
                .copied()
                .unwrap_or(rng.usize_in(0, 40) as u64),
        },
        5 => SessionEvent::FinishNow,
        6 => SessionEvent::TimerFired {
            id: timers.last().copied().unwrap_or(0),
        },
        7 => SessionEvent::PlaybackStarted {
            index,
            start: random_start(rng, now),
        },
        // The page going out of sight and coming back, at any moment.
        8 => SessionEvent::Pause,
        9 => SessionEvent::Resume,
        _ => SessionEvent::Abort,
    }
}

/// Adaptive group size draws every length inside the range the settings
/// allow, whatever has been copied before it and however badly.
#[test]
fn adaptive_lengths_never_leave_the_range() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count() / 4) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x9E37_79B9).wrapping_add(3));
        let mut settings = wild_settings(&mut rng).clamp();
        settings.curriculum.adaptive_group_size = true;
        let shortest = settings.curriculum.min_group_size as usize;
        let longest = settings.curriculum.max_group_size as usize;
        let mut sampler = Sampler::new(&[], &settings, seed);
        for _ in 0..30 {
            let (group, _) = sampler.next_group(&settings);
            if settings.curriculum.char_set_mode.draws_characters() {
                let length = group.chars().count();
                assert!(
                    (shortest..=longest).contains(&length),
                    "seed {seed}: {length} outside {shortest}..={longest}"
                );
            }
            let mut answer: String = group.chars().filter(|_| rng.f64() < 0.8).collect();
            if rng.f64() < 0.1 {
                answer.push('X');
            }
            sampler.learn(Answered {
                sent: &group,
                received: &answer,
                copied: &CopyTally::of(&group, &answer),
                played: None,
            });
        }
    }
}

/// The fewest groups the session soak scored and timed over the 3,000
/// seeds of a range of the default size, in the nine ranges
/// [`SINGLE_FEWEST`] was measured over, both in the one from
/// 9,000,000,000,000: its floors ([`Fewest`]).
const SESSION_FEWEST: [(&str, u32); 2] = [("groups scored", 5_638), ("groups timed", 25)];

#[test]
fn no_run_of_events_can_put_a_session_somewhere_impossible() {
    // Across every seed: groups scored, and groups timed. Each is held to
    // its floor, or the checks on them below would have next to nothing to
    // check.
    let (mut scored, mut timed) = (0u64, 0u64);
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count() + seeds.answering()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x2545_F491).wrapping_add(7));
        let mut settings = wild_settings(&mut rng).clamp();
        // Past the first `count` seeds of the range, by its place in it.
        let answering = seed - seeds.first >= seeds.count();
        if answering {
            settings.playback.countdown_sec = u32::from(rng.f64() < 0.25);
            settings.playback.lock_input_during_group_playback = rng.f64() < 0.5;
        }
        // Half the answering seeds never pause, so that what is heard of a
        // group there is only what its sends plan.
        let pausing = !answering || rng.f64() < 0.5;
        let groups = settings.curriculum.num_groups.max(1) as usize;
        let sampler = Sampler::new(&[], &settings, seed);
        let (mut machine, mut effects) =
            SessionMachine::start(SessionId::new(seed), MonoMs(0), settings.clone(), sampler);

        let mut now = 0u64;
        let mut timers: Vec<u64> = Vec::new();
        // Where the current group's characters were last said to end, for
        // keys that follow them.
        let mut ends: Vec<MonoMs> = Vec::new();
        // Paused at some point: a send a pause cuts short is heard as well
        // as those it plans.
        let mut paused = false;
        for step in 0..200 {
            check_effects(&effects, groups, seed, step);
            timers.extend(effects.iter().filter_map(|effect| match effect {
                SessionEffect::StartTimer { id, .. } => Some(*id),
                _ => None,
            }));
            now += rng.usize_in(0, 4_000) as u64;
            // A session that has already finished or aborted is done: whatever
            // arrives late — a send that was in flight, a timer, a keystroke —
            // must be dropped, not turned into more work.
            let was_terminal = machine.is_terminal();
            let mut event = random_event(&mut rng, now, groups, &timers);
            if answering && step < 150 {
                if matches!(event, SessionEvent::Abort | SessionEvent::FinishNow) {
                    event = SessionEvent::Confirm;
                }
                if rng.f64() < 0.3 {
                    event = coherent(&mut rng, &machine, &mut ends, event, now);
                }
            }
            if !pausing
                && matches!(
                    event,
                    SessionEvent::Pause | SessionEvent::PlaybackStopped { .. }
                )
            {
                event = SessionEvent::TimerFired {
                    id: timers.last().copied().unwrap_or(0),
                };
            }
            let answered = machine.session().any_confirmed();
            let was_paused = matches!(machine.phase(), SessionPhase::Paused { .. });
            let was_counting = matches!(machine.phase(), SessionPhase::Countdown { .. });
            let was_reviewing = matches!(machine.phase(), SessionPhase::Review { .. });
            effects = machine.apply(event.clone(), MonoMs(now));
            paused |= matches!(machine.phase(), SessionPhase::Paused { .. });
            // A pause lets the audio go and starts nothing, or, with the
            // last group answered and being shown, ends the session; once
            // paused, nothing but Resume, End session or Discard does
            // anything.
            let last_shown = was_reviewing && machine.is_terminal();
            if event == SessionEvent::Pause && !was_paused && !was_terminal && !last_shown {
                assert!(
                    effects.is_empty() || effects == [SessionEffect::ReleaseAudio],
                    "seed {seed} step {step}: a pause did {effects:?}"
                );
            }
            if was_paused
                && !matches!(
                    event,
                    SessionEvent::Resume | SessionEvent::FinishNow | SessionEvent::Abort
                )
            {
                assert!(
                    effects.is_empty(),
                    "seed {seed} step {step}: {event:?} moved a paused session: {effects:?}"
                );
            }
            if was_terminal {
                assert!(
                    effects.is_empty(),
                    "seed {seed} step {step}: {event:?} restarted a finished session: {effects:?}"
                );
            }
            // Typing, and what a send says of itself as it goes, reach the
            // session from inside the box and the send: they may start a
            // timer, never stop the sound or end the session under them.
            if matches!(
                event,
                SessionEvent::Input { .. }
                    | SessionEvent::PlaybackStarted { .. }
                    | SessionEvent::PlaybackHeldUp { .. }
                    | SessionEvent::PlaybackMissed { .. }
            ) {
                assert!(
                    effects
                        .iter()
                        .all(|effect| matches!(effect, SessionEffect::StartTimer { .. })),
                    "seed {seed} step {step}: {event:?} did {effects:?}"
                );
            }
            // Once a group is answered, only Discard leaves without keeping
            // the session: End session keeps it, and a send stopped or
            // failed pauses it.
            if answered && event != SessionEvent::Abort {
                assert!(
                    !effects.contains(&SessionEffect::AbortToHome),
                    "seed {seed} step {step}: {event:?} threw away answered groups"
                );
            }

            let view = machine.session().view();
            assert!(
                view.repeat_done <= view.repeat_total,
                "seed {seed} step {step}: {view:?} after {event:?}"
            );
            if let SessionPhase::Playing { index }
            | SessionPhase::RepeatGap { index }
            | SessionPhase::AwaitingAnswer { index } = machine.phase()
            {
                assert!(
                    index < groups,
                    "seed {seed} step {step}: phase points at group {index} of {groups}"
                );
            }
            // Only a group answered with a mistake is shown and sent again.
            if let SessionPhase::Review { index, .. } = machine.phase() {
                let group = machine.session().group(index);
                assert!(
                    settings.playback.replay_missed
                        && group.is_some_and(|g| g.confirmed() && g.input() != g.sent()),
                    "seed {seed} step {step}: reviewing {group:?}"
                );
            }
            // Only the start and Resume count down: never a group sent again
            // for some of it unheard, as a learner is about to type.
            if let SessionPhase::Countdown { remaining } = machine.phase() {
                assert!(
                    remaining >= 1 && (was_counting || event == SessionEvent::Resume),
                    "seed {seed} step {step}: {event:?} counted down from {remaining}"
                );
            }
            if let SessionPhase::Paused { index, .. } = machine.phase() {
                assert!(
                    index < groups
                        && machine
                            .session()
                            .group(index)
                            .is_some_and(|g| !g.confirmed() && !g.sent().is_empty()),
                    "seed {seed} step {step}: paused on group {index}, which is answered or empty"
                );
                assert!(
                    machine.session().view().locked,
                    "seed {seed} step {step}: typing into a paused session"
                );
            }
            if let SessionPhase::InterGroupGap { next } = machine.phase() {
                assert!(
                    next < groups,
                    "seed {seed} step {step}: gap points past the end"
                );
                assert!(
                    machine
                        .session()
                        .group(next)
                        .is_some_and(|g| !g.sent().is_empty()),
                    "seed {seed} step {step}: waiting on a group that has nothing to send"
                );
            }
        }

        // Whatever happened, the session can still be scored and stored.
        let result = machine.session().result(now, "2026-01-01".into());
        assert!(
            (0.0..=1.0).contains(&result.accuracy),
            "seed {seed}: accuracy {} is not a fraction",
            result.accuracy
        );
        assert!(
            result.score.is_finite() && result.score >= 0.0,
            "seed {seed}"
        );
        assert!(result.groups.len() <= groups, "seed {seed}");
        assert!(
            result
                .group_timings
                .iter()
                .all(|t| t.time_to_complete_ms >= MIN_RESPONSE_MS_PER_CHAR),
            "seed {seed}: an answer quicker than anyone types"
        );
        // With no pause, a group is heard no more often than it is planned
        // to be sent: a send made again for one some of whose characters
        // went unheard takes the lost one's place.
        if !paused {
            let answered = (0..machine.session().group_count()).filter(|&index| {
                machine
                    .session()
                    .group(index)
                    .is_some_and(|group| group.confirmed() && !group.sent().is_empty())
            });
            for (index, timing) in answered.zip(&result.group_timings) {
                let repeats = machine.session().group_repeats(index);
                assert!(
                    timing.sends <= repeats,
                    "seed {seed}: group {index} heard {} times, sent {repeats}",
                    timing.sends
                );
            }
        }
        // A group's keys are its answer's, and what is read from them is the
        // rule's, whatever the runtime said.
        for (group, timing) in result.groups.iter().zip(&result.group_timings) {
            let Some(times) = &timing.char_times else {
                continue;
            };
            assert_eq!(
                times.keys.len(),
                group.received.chars().count(),
                "seed {seed}: keys for {:?}",
                group.received
            );
            let recognised = recognise(&group.sent, &group.received, times);
            assert_eq!(
                recognised,
                stated_rule(&group.sent, &group.received, times),
                "seed {seed}: {group:?} {times:?}"
            );
            assert_eq!(
                copy_times(&group.sent, &group.received, times),
                stated_copy_rule(&group.sent, &group.received, times),
                "seed {seed}: copied {group:?} {times:?}"
            );
            timed += u64::from(recognised.iter().any(Option::is_some));
        }
        scored += result.groups.len() as u64;
    }
    let counted = [scored, timed]
        .into_iter()
        .zip(SESSION_FEWEST)
        .map(|(count, (what, fewest))| Counted::new(what, count, fewest))
        .collect::<Vec<_>>();
    let default = SoakSeeds::DEFAULT;
    hold_to_floors(
        "the session soak",
        &counted,
        seeds.range(seeds.count() + seeds.answering()),
        default.count() + default.answering(),
    );
}

/// `event` made the current group's: a send starting now, its characters
/// ending 300 ms apart, kept in `ends`; its own copy, each key a moment
/// after its character ended; or what its send says of itself as it goes
/// and ends. Anything else as it was.
fn coherent(
    rng: &mut SplitMix64,
    machine: &SessionMachine<Sampler>,
    ends: &mut Vec<MonoMs>,
    event: SessionEvent,
    now: u64,
) -> SessionEvent {
    let current = machine.session().current_group();
    let sent = machine
        .session()
        .group(current)
        .map(|group| group.sent().to_string())
        .unwrap_or_default();
    let length = sent.chars().count() as u32;
    match event {
        SessionEvent::PlaybackStarted { start, .. } => {
            let char_ends_ms: Vec<u32> = (1..=length).map(|at| at * 300).collect();
            *ends = char_ends_ms
                .iter()
                .map(|end| MonoMs(now).plus(u64::from(*end)))
                .collect();
            SessionEvent::PlaybackStarted {
                index: current,
                start: SendStart {
                    output_at: MonoMs(now),
                    char_ends_ms,
                    first_char_ms: 0,
                    latency_ms: 0,
                    ..start
                },
            }
        }
        SessionEvent::Input { .. } => SessionEvent::Input {
            index: current,
            keys: Keys {
                at: ends
                    .iter()
                    .map(|end| Some(end.plus(100 + rng.usize_in(0, 250) as u64)))
                    .collect(),
                corrected: Vec::new(),
            },
            text: sent,
        },
        SessionEvent::PlaybackEnded { duration_sec, .. } => SessionEvent::PlaybackEnded {
            index: current,
            duration_sec,
        },
        SessionEvent::PlaybackMissed {
            from_sec,
            until_sec,
            ..
        } => SessionEvent::PlaybackMissed {
            index: current,
            from_sec,
            until_sec,
        },
        SessionEvent::PlaybackHeldUp { .. } => SessionEvent::PlaybackHeldUp { index: current },
        other => other,
    }
}

/// Where the answer first differs from what was sent, if it is not as long;
/// and whether position `at` is in its place: in an answer as long, every
/// one; else one before the difference, unless it and all up to the
/// difference are one letter, which the character at the difference, sent
/// or typed, repeats: then any of them could be the one missed or added.
fn in_place<'a>(sent: &'a [char], typed: &'a [char]) -> impl Fn(usize) -> bool + 'a {
    let n = sent.len();
    let differs = (0..n.max(typed.len()))
        .find(|&i| sent.get(i) != typed.get(i))
        .unwrap_or(n);
    move |at: usize| {
        if typed.len() == n {
            return true;
        }
        let letter = sent[at];
        let one_letter = (at..differs).all(|i| sent[i] == letter);
        let repeated = sent.get(differs) == Some(&letter) || typed.get(differs) == Some(&letter);
        at < differs && !(one_letter && repeated)
    }
}

/// The copy-time rule of docs/recognition.md, stated plainly and position
/// by position, for the soaks to hold [`copy_times`] to: for a group of more
/// than one character with a first key, the earliest of them once its first
/// position has one, not typed along (the box shut, or that key past when
/// the last character reached you and the slack, and past 400 ms after the
/// first ended and the slack), each letter typed
/// right in its place and not put right, timed from the group's end as
/// heard for the first, from the key before it for the rest, unless that
/// one was put right; never from a moment at or after its own key.
fn stated_copy_rule(sent: &str, received: &str, times: &CharTimes) -> Vec<Option<u32>> {
    let sent: Vec<char> = sent.chars().collect();
    let typed: Vec<char> = received.chars().collect();
    let n = sent.len();
    if n == 0 || times.ends.len() != n {
        return vec![None; n];
    }
    let key = |at: usize| times.keys.get(at).copied().flatten().map(u64::from);
    let reached = |at: usize| u64::from(times.ends[at]) + u64::from(times.latency_ms) + 100;
    let along_by = reached(n - 1).max(reached(0) + 400);
    let first = key(0).and(times.keys.iter().flatten().min().map(|k| u64::from(*k)));
    let copied = n > 1 && first.is_some_and(|first| !times.box_open || first > along_by);
    if !copied {
        return vec![None; n];
    }
    let in_place = in_place(&sent, &typed);
    let corrected = |at: usize| times.corrected.contains(&at);
    let heard = u64::from(times.ends[n - 1]) + u64::from(times.latency_ms);
    (0..n)
        .map(|at| {
            let k = key(at)?;
            let from = match at {
                0 => heard,
                _ if corrected(at - 1) => return None,
                _ => key(at - 1)?,
            };
            let typed_right = in_place(at) && typed.get(at) == Some(&sent[at]);
            (typed_right && !corrected(at) && k > from).then(|| {
                u32::try_from(k - from)
                    .unwrap_or(u32::MAX)
                    .min(RECOGNITION_MAX_MS)
            })
        })
        .collect()
}

/// The rule of docs/recognition.md, stated plainly and position by
/// position, for the soaks to hold [`recognise`] to.
fn stated_rule(sent: &str, received: &str, times: &CharTimes) -> Vec<Option<u32>> {
    let sent: Vec<char> = sent.chars().collect();
    let typed: Vec<char> = received.chars().collect();
    let n = sent.len();
    if n == 0 || times.ends.len() != n {
        return vec![None; n];
    }
    let key = |at: usize| times.keys.get(at).copied().flatten();
    let reached = |at: usize| u64::from(times.ends[at]) + u64::from(times.latency_ms) + 100;
    // The first key, the earliest of them once the first position has one,
    // in by when the last character reached you, or by 400 ms after the
    // first ended, the delay and the slack on top.
    let first = key(0).and(times.keys.iter().flatten().min().copied());
    let along_by = reached(n - 1).max(reached(0) + 400);
    if n > 1 && !(times.box_open && first.is_some_and(|k| u64::from(k) <= along_by)) {
        return vec![None; n];
    }
    let in_place = in_place(&sent, &typed);
    (0..n)
        .map(|at| {
            let k = key(at)?;
            let end = times.ends[at];
            let typed_right = in_place(at) && typed.get(at) == Some(&sent[at]);
            let own = !times.corrected.contains(&at);
            let heard = u64::from(k) >= u64::from(end) + 100;
            let keeping_up =
                at == 0 || key(at - 1).is_some_and(|before| u64::from(before) <= reached(at));
            (typed_right && own && heard && keeping_up).then(|| (k - end).min(RECOGNITION_MAX_MS))
        })
        .collect()
}

/// Whatever a send's sound and the keys after it say, the rule reads them
/// as it is stated: over sends of every length, typed right, wrong, short
/// and long, early and late, with the box open or shut, through any delay.
#[test]
fn a_recognition_time_is_only_ever_what_the_rule_says() {
    const SENDABLE: [char; 8] = ['K', 'M', 'U', 'R', 'E', '5', '/', '?'];
    let mut timed = 0usize;
    let mut copy_timed = 0usize;
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x9E37_79B9).wrapping_add(3));
        // Repeated letters now and then, where a short answer is ambiguous.
        let sent: String = (0..rng.usize_in(1, 8))
            .map(|_| {
                let top = if rng.f64() < 0.3 {
                    1
                } else {
                    SENDABLE.len() - 1
                };
                SENDABLE[rng.usize_in(0, top)]
            })
            .collect();
        let length = sent.chars().count();
        let mut at = rng.usize_in(0, 400) as u32;
        let mut ends: Vec<u32> = (0..length)
            .map(|_| {
                at += rng.usize_in(150, 600) as u32;
                at
            })
            .collect();
        match rng.usize_in(0, 9) {
            0 => {
                ends.pop();
            }
            1 => ends.push(at + 300),
            _ => {}
        }
        let mut typed: Vec<char> = sent.chars().collect();
        for ch in typed.iter_mut() {
            if rng.f64() < 0.1 {
                *ch = 'T';
            }
        }
        match rng.usize_in(0, 7) {
            0 => {
                typed.pop();
            }
            1 => typed.push('E'),
            2 if typed.len() > 1 => {
                typed.remove(rng.usize_in(0, typed.len() - 1));
            }
            _ => {}
        }
        let lag_most = if rng.f64() < 0.5 { 700 } else { 4_000 };
        let keys: Vec<Option<u32>> = (0..typed.len())
            .map(|i| {
                let from = ends.get(i).copied().unwrap_or(at);
                (rng.f64() < 0.95)
                    .then(|| (from + rng.usize_in(0, lag_most) as u32).saturating_sub(200))
            })
            .collect();
        let corrected = (0..keys.len()).filter(|_| rng.f64() < 0.15).collect();
        let times = CharTimes {
            ends,
            keys,
            corrected,
            latency_ms: if rng.f64() < 0.5 {
                0
            } else {
                rng.usize_in(0, 400) as u32
            },
            box_open: rng.f64() < 0.7,
        };
        let typed: String = typed.into_iter().collect();
        let recognised = recognise(&sent, &typed, &times);
        assert_eq!(recognised.len(), length, "seed {seed}");
        assert_eq!(
            recognised,
            stated_rule(&sent, &typed, &times),
            "seed {seed}: {sent} as {typed}, {times:?}"
        );
        let copied = copy_times(&sent, &typed, &times);
        assert_eq!(
            copied,
            stated_copy_rule(&sent, &typed, &times),
            "seed {seed}: copied {sent} as {typed}, {times:?}"
        );
        assert!(
            recognised.iter().all(Option::is_none) || copied.iter().all(Option::is_none),
            "seed {seed}: timed both ways: {sent} as {typed}, {times:?}"
        );
        timed += recognised.iter().flatten().count();
        copy_timed += copied.iter().flatten().count();
    }
    // Some thousands of characters are timed over the seeds; one for every
    // four seeds is a floor that keeps these checks from going quiet, and
    // one for every eight of the copy-timed.
    assert!(
        timed > usize::try_from(seeds.count() / 4).unwrap_or(0),
        "only {timed} timed"
    );
    assert!(
        copy_timed > usize::try_from(seeds.count() / 8).unwrap_or(0),
        "only {copy_timed} copy-timed"
    );
}

/// Every effect a machine hands back has to be one the runtime can act on.
fn check_effects(effects: &[SessionEffect], groups: usize, seed: u64, step: usize) {
    for effect in effects {
        match effect {
            SessionEffect::Play { index, text } => {
                assert!(
                    *index < groups,
                    "seed {seed} step {step}: play past the end"
                );
                assert!(!text.is_empty(), "seed {seed} step {step}: an empty send");
            }
            SessionEffect::StartTimer { ms, .. } => {
                assert!(*ms > 0, "seed {seed} step {step}: a zero-length timer");
            }
            SessionEffect::StopAudio
            | SessionEffect::ReleaseAudio
            | SessionEffect::PersistAndShowResults
            | SessionEffect::AbortToHome => {}
        }
    }
}

#[test]
fn scoring_holds_for_anything_a_listener_can_type() {
    const KEYS: [char; 14] = [
        'K', 'M', 'U', 'R', 'E', '5', '0', 'x', ' ', '\n', 'é', '中', '.', '\u{200b}',
    ];
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0xA24B_AED4).wrapping_add(3));
        let sent: String = (0..rng.usize_in(0, 12))
            .map(|_| KEYS[rng.usize_in(0, 6)])
            .collect();
        let received: String = (0..rng.usize_in(0, 14))
            .map(|_| KEYS[rng.usize_in(0, KEYS.len() - 1)])
            .collect();

        // The alignment may pad either side, but it may never lose a character
        // or put one back in a different order: the whole letter-level score
        // rests on the pairing being faithful.
        let pairs = align_group(&sent, &received);
        let aligned_sent: String = pairs.iter().filter_map(|p| p.sent_char).collect();
        assert_eq!(
            aligned_sent,
            sent.to_ascii_uppercase(),
            "seed {seed}: the alignment lost or reordered what was sent"
        );
        let aligned_received: String = pairs.iter().filter_map(|p| p.received_char).collect();
        assert_eq!(
            aligned_received,
            received.to_ascii_uppercase(),
            "seed {seed}: the alignment lost or reordered what was heard"
        );
        assert!(
            pairs
                .iter()
                .all(|p| p.sent_char.is_some() || p.received_char.is_some()),
            "seed {seed}: an alignment pair with nothing in it"
        );
        assert!(
            pairs
                .iter()
                .all(|p| !p.matched || p.sent_char == p.received_char),
            "seed {seed}: a pair counted as a match without matching"
        );

        let tally = CopyTally::of(&sent, &received);
        let overall = tally.accuracy();
        assert!(
            (0.0..=1.0).contains(&overall),
            "seed {seed}: {overall} is not a fraction for {sent:?}/{received:?}"
        );
        for (ch, acc) in &tally.sent {
            assert!(
                acc.correct <= acc.total && acc.total > 0,
                "seed {seed}: {ch:?} scored {}/{}",
                acc.correct,
                acc.total
            );
        }
        // Hearing exactly what was sent is always full marks — unless there
        // was nothing to hear, which scores nothing rather than everything.
        let perfect = CopyTally::of(&sent, &sent).accuracy();
        assert_eq!(
            perfect,
            if sent.is_empty() { 0.0 } else { 1.0 },
            "seed {seed}: {sent:?} against itself"
        );
    }
}

/// Settings have to survive the trip to storage and back, and to survive
/// coming back from a build that did not have every field yet. The platform
/// notes promise that updating never clears anything; this is that promise,
/// tested.
#[test]
fn settings_survive_storage_and_older_saves() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x1D87_2B41).wrapping_add(11));
        let settings = wild_settings(&mut rng).clamp();

        let json = serde_json::to_string(&settings).expect("settings serialize");
        let back: TrainingSettings = serde_json::from_str(&json).expect("settings load");
        assert_eq!(
            back, settings,
            "seed {seed}: a round trip changed the settings"
        );
        // Nothing of what this build wrote is kept as a later build's: its
        // own saves are written as ever.
        let saved: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&json).expect("an object");
        let kept = back.clamp().keeping_values_of(&saved).unread_values;
        assert!(kept.is_empty(), "seed {seed}: kept as unread: {kept:?}");

        // An older save: one section is missing entirely. It has to load, and
        // what it does carry has to come back unchanged.
        let mut object: serde_json::Value = serde_json::from_str(&json).expect("object");
        let keys: Vec<String> = object
            .as_object()
            .expect("an object")
            .keys()
            .cloned()
            .collect();
        let dropped = &keys[rng.usize_in(0, keys.len() - 1)];
        object
            .as_object_mut()
            .expect("an object")
            .remove(dropped)
            .expect("the key was there");
        let older: TrainingSettings = serde_json::from_value(object.clone()).unwrap_or_else(|e| {
            panic!("seed {seed}: a save without {dropped:?} would not load: {e}")
        });
        let repaired = older.clamp();
        assert_eq!(
            repaired.clone().clamp(),
            repaired,
            "seed {seed}: an older save did not settle"
        );
        // Nor anything an older build wrote, though this build reads some
        // of it as something else, from what the older save lacks.
        let older_save = object.as_object().expect("an object");
        let kept = repaired.clone().keeping_values_of(older_save).unread_values;
        assert!(
            kept.is_empty(),
            "seed {seed}: without {dropped:?}, kept as unread: {kept:?}"
        );
        assert!(
            !compute_char_pool(&repaired).is_empty(),
            "seed {seed}: a save without {dropped:?} left nothing to practise"
        );
    }
}

/// The trainer moves your level for you. However long it runs and whatever
/// you score, it has to leave settings the trainer can still start from — and
/// it has to stay inside the alphabet you are actually practising.
#[test]
fn auto_levelling_never_walks_the_settings_out_of_range() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x6C07_8965).wrapping_add(5));
        let mut settings = wild_settings(&mut rng).clamp();
        settings.auto_level.auto_adjust_level = true;
        settings.auto_level.auto_adjust_above_threshold_count = rng.usize_in(0, 5) as u32;
        settings.auto_level.auto_adjust_below_threshold_count = rng.usize_in(0, 5) as u32;
        settings.auto_level.auto_adjust_threshold = rng.pick_in_range(
            crate::ADJUST_THRESHOLD_MIN_PCT,
            crate::ADJUST_THRESHOLD_MAX_PCT,
        );
        let mut counters = AutoLevelCounters::default();
        let mut history: Vec<crate::session::SessionResult> = Vec::new();

        for round in 0..30 {
            // A session of what is in play, copied as it may be.
            let mut session = crate::session::SessionResult::empty_for_test();
            session.timestamp = round + 1;
            session.char_set_mode = settings.curriculum.char_set_mode;
            session.level = settings.active_level();
            session.digits_level = settings.level(crate::LevelAxis::Digits);
            session.alphabet_fingerprint = settings.alphabet_fingerprint();
            let pool = compute_char_pool(&settings);
            let (own, others) = (rng.f64(), rng.f64());
            for _ in 0..rng.usize_in(0, 40) {
                let sent: String = (0..5)
                    .map(|_| pool[rng.usize_in(0, pool.len() - 1)])
                    .collect();
                let received: String = sent
                    .chars()
                    .map(|c| {
                        let share = if Some(&c) == pool.last() { own } else { others };
                        if rng.f64() < share { c } else { '#' }
                    })
                    .collect();
                session.tally.add(&sent, &received);
                session.groups.push(crate::session::GroupResult {
                    correct: sent == received,
                    sent,
                    received,
                });
            }
            session.accuracy = session.tally.accuracy();
            let change = evaluate_auto_level(&session, &history, &settings, &mut counters);
            history.push(session);
            if let Some(change) = change {
                assert_eq!(
                    change.from.abs_diff(change.to),
                    1,
                    "seed {seed} round {round}: a level moved by more than one"
                );
                assert!(change.to >= LEVEL_MIN, "seed {seed} round {round}");
                let for_it = match change.evidence {
                    Evidence::Session { accuracy_pct, .. } => accuracy_pct >= change.threshold_pct,
                    Evidence::Newest(newest) => newest.standing() == Standing::KeepsUp,
                    Evidence::TheRest { accuracy_pct } => accuracy_pct >= change.threshold_pct,
                };
                assert_eq!(
                    change.raised(),
                    for_it,
                    "seed {seed} round {round}: a session moved the level against itself"
                );
                apply_auto_level(&mut settings, &change);
            }
            assert_eq!(
                settings.clone().clamp(),
                settings,
                "seed {seed} round {round}: auto-levelling left settings needing a clamp"
            );
            assert!(
                !compute_char_pool(&settings).is_empty(),
                "seed {seed} round {round}: nothing left to practise"
            );
            assert!(
                settings.active_level() <= settings.max_active_level(),
                "seed {seed} round {round}: level past the end of the alphabet"
            );
        }
    }
}

/// Callsigns are the one group the trainer does not draw character by
/// character, so they get their own sweep: whatever the tier, what comes out
/// has to be a callsign a radio could send and the app could score.
#[test]
fn every_callsign_the_trainer_can_send_is_a_real_one() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count()) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0xB5297A4D).wrapping_add(17));
        let mut settings = wild_settings(&mut rng).clamp();
        settings.curriculum.char_set_mode = CharSetMode::Callsign;
        settings.curriculum.callsign_level =
            rng.usize_in(CALLSIGN_TIER_MIN as usize, CALLSIGN_TIER_MAX as usize) as u32;
        let tier = settings.curriculum.callsign_level;
        let pool = compute_char_pool(&settings);
        let mut next = CharSamplingState::default();

        let call = generate_training_group(&settings, &mut next, &mut rng);
        assert!(
            parse_callsign(&call).is_some(),
            "seed {seed} tier {tier}: {call:?} is not a callsign"
        );
        assert!(
            call.chars().all(|ch| pool.contains(&ch)),
            "seed {seed} tier {tier}: {call:?} strays outside the pool"
        );
        // Whatever was sent has to be counted, or coverage balancing goes blind.
        for ch in call.chars() {
            assert!(
                next.session_sample_counts.get(&ch).copied().unwrap_or(0) > 0,
                "seed {seed}: {ch:?} was sent but not counted"
            );
        }

        // And it has to be sendable, at whatever speed the settings ask for.
        let plan = plan_morse_playback_for(&call, &settings, &resolve_station(&settings, &mut rng));
        assert!(
            plan.duration_sec.is_finite() && plan.duration_sec > 0.0,
            "seed {seed}: {call:?} has no length"
        );
        assert!(
            !plan.events.is_empty(),
            "seed {seed}: {call:?} made no tones"
        );
    }
}

/// However the band is set, the receiver has to produce something a person
/// could listen to: finite, inside full scale, and actually audible rather
/// than a dead stream of zeros.
#[test]
fn no_band_setting_makes_an_unlistenable_receiver() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count() / 20) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x27D4_EB2D).wrapping_add(19));
        let mut settings = wild_settings(&mut rng).clamp();
        settings.band.qrn_enabled = true;
        settings.band.noise_enabled = true;
        let settings = settings.clamp();

        let mut mixer = crate::band::BandMixer::new(16_000, &settings, seed | 1);
        let mut out = vec![0.0f32; 16_000];
        mixer.fill_background(&mut out);

        assert!(
            out.iter().all(|s| s.is_finite()),
            "seed {seed}: the band produced something that is not a number"
        );
        // A crash close enough to pin the receiver is a real thing, and the
        // limiter is what catches it. What must never happen is the output
        // *living* at full scale, which is a runaway rather than a crash.
        let pinned = out.iter().filter(|s| s.abs() >= 1.0).count();
        assert!(
            out.iter().all(|s| s.abs() <= 1.0),
            "seed {seed}: the band went past full scale"
        );
        assert!(
            pinned * 20 < out.len(),
            "seed {seed}: {pinned} of {} samples sat at full scale",
            out.len()
        );
        let loudest = out.iter().fold(0.0f32, |a, s| a.max(s.abs()));
        // The floor is continuous, so any of it is heard at once. Static is a
        // Poisson process: at the bottom of its control a quiet second with no
        // sferic in it is the truth, not a fault, so it only has to be heard
        // once it is busy enough that a silent second would be absurd.
        if settings.band.noise_level > 0.05 || settings.band.qrn_level > 0.5 {
            assert!(
                loudest > 1e-6,
                "seed {seed}: the band was switched on and made no sound"
            );
        }
    }
}

/// However the band is set, a pile-up has to stay answerable: the station you
/// are copying is the strongest, everyone else is off its frequency, and
/// nothing runs past the send they are laid over.
#[test]
fn a_pile_up_is_always_something_you_could_copy() {
    let seeds = SoakSeeds::given();
    for seed in seeds.range(seeds.count() / 4) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x85EB_CA6B).wrapping_add(29));
        let settings = wild_settings(&mut rng).clamp();
        let mut state = CharSamplingState::default();
        let wanted_text = generate_training_group(&settings, &mut state, &mut rng);
        let voice = resolve_station(&settings, &mut rng);
        let texts: Vec<String> = (0..settings.band.stations_max)
            .map(|_| generate_training_group(&settings, &mut state, &mut rng))
            .collect();
        let others = resolve_pileup(&settings, &voice, &wanted_text, &texts, &mut rng);

        assert!(
            others.len() < settings.band.stations_max as usize,
            "seed {seed}: more stations than the settings allow"
        );
        // Note what the floor does *not* promise. It says how many call, not
        // how many you end up hearing: a caller with nowhere to sit inside a
        // narrow passband is one the receiver does not give you, which is the
        // filter doing exactly what it is for. `the_floor_is_how_many_call`
        // pins the floor itself, where there is room for everyone.
        for other in &others {
            assert!(
                other.voice.volume < voice.volume,
                "seed {seed}: an interferer outgunned the station you want"
            );
            assert!(other.voice.tone_hz > 0.0 && other.voice.tone_hz.is_finite());
            assert_ne!(other.text, wanted_text, "seed {seed}: a duplicate call");
        }

        let sent = Transmission {
            text: wanted_text,
            voice,
            others,
        };
        let planned = plan_transmission(&sent, &settings);
        let ends_at = planned.wanted.duration_sec;
        for plan in &planned.others {
            for event in &plan.events {
                assert!(
                    event.start_sec + event.keyed_sec <= ends_at + 1e-9,
                    "seed {seed}: a station ran past the send"
                );
                assert!(event.frequency_hz.is_finite() && event.frequency_hz > 0.0);
                assert!(event.target_gain.is_finite() && event.target_gain >= 0.0);
            }
        }
    }
}

/// The fewest of each count the contest soak saw in a range of the default
/// size of one style, over the ranges it was measured on: its floors, as
/// rates ([`Fewest`]). They are each kind of QSO, the QSOs logged in each
/// contest and under each of the callers' habits (the fewest of any), what
/// real and rough habits bring ([`HabitsHeard::brought`]), and the copies
/// kept with their sound. The rarer come seldom by design: `ENN` in one
/// message in twenty that sends a report nobody copies, a fumble once from
/// one careless caller in ten, in the two contests with serials, and an
/// early exchange from one operator in twenty whose call you sent wrong or
/// asked for with a partial.
#[derive(Clone, Copy, Debug)]
struct ContestFewest {
    outcomes: Outcomes,
    each_contest: u32,
    each_habits: u32,
    real: HabitsHeard,
    rough: HabitsHeard,
    timed: u32,
}

impl ContestFewest {
    /// The fewest seen in runs of `style`.
    fn of(style: RunStyle) -> Self {
        match style {
            RunStyle::Single => SINGLE_FEWEST,
            RunStyle::Pileup => PILEUP_FEWEST,
        }
    }

    /// The fewest heard under `habits` of what they bring.
    fn heard(self, habits: CallerHabits) -> HabitsHeard {
        match habits {
            CallerHabits::Easy => HabitsHeard::default(),
            CallerHabits::Real => self.real,
            CallerHabits::Rough => self.rough,
        }
    }
}

/// The fewest seen in 3,000 runs of single callers, over the nine ranges
/// measured: the default's, from seed 0; the review's seven, from
/// 5,000,000, 4,294,967,296, 77,777,777,777, 31,415,926,535,
/// 1,099,511,627,776, 9,000,000,000,000 and 271,828,182,845; and one from
/// 1,000,000. Beside each, the range that saw it, by its first seed.
const SINGLE_FEWEST: ContestFewest = ContestFewest {
    outcomes: Outcomes {
        // from seed 9_000_000_000_000
        clean: 774,
        // from seed 31_415_926_535
        busted: 86,
        // from seed 31_415_926_535
        field: 189,
        // from seed 5_000_000
        nil: 327,
        // from seed 9_000_000_000_000
        lost: 1329,
    },
    // ARRL DX, from seed 9_000_000_000_000
    each_contest: 129,
    // real habits, from seed 5_000_000
    each_habits: 386,
    real: HabitsHeard {
        // from seed 5_000_000
        cut: 332,
        // from seed 1_000_000
        enn: 23,
        // never brought
        fumbled: 0,
        // never brought
        early: 0,
        // never brought
        qrm: 0,
    },
    rough: HabitsHeard {
        // from seed 4_294_967_296
        cut: 458,
        // from seed 4_294_967_296
        enn: 26,
        // from seed 9_000_000_000_000
        fumbled: 9,
        // from seed 271_828_182_845
        early: 4,
        // from seed 271_828_182_845
        qrm: 437,
    },
    // from seed 9_000_000_000_000
    timed: 144,
};

/// The fewest seen in 6,000 pile-ups, those after the single callers of
/// the same nine ranges, as [`SINGLE_FEWEST`] names them.
const PILEUP_FEWEST: ContestFewest = ContestFewest {
    outcomes: Outcomes {
        // from seed 1_000_000
        clean: 1389,
        // from seed 1_099_511_627_776
        busted: 124,
        // from seed 1_099_511_627_776
        field: 428,
        // from seed 271_828_182_845
        nil: 389,
        // from seed 0
        lost: 4288,
    },
    // Simple QSO, from seed 9_000_000_000_000
    each_contest: 234,
    // real habits, from seed 31_415_926_535
    each_habits: 688,
    real: HabitsHeard {
        // from seed 1_099_511_627_776
        cut: 1127,
        // from seed 77_777_777_777
        enn: 65,
        // never brought
        fumbled: 0,
        // never brought
        early: 0,
        // never brought
        qrm: 0,
    },
    rough: HabitsHeard {
        // from seed 9_000_000_000_000
        cut: 1197,
        // from seed 271_828_182_845
        enn: 73,
        // from seed 1_099_511_627_776
        fumbled: 41,
        // from seed 0
        early: 23,
        // from seed 271_828_182_845
        qrm: 882,
    },
    // from seed 0
    timed: 70,
};

/// Settings from anywhere, in Contest mode, of run `style`: any contest, a
/// call from a few that read in different ways and are on either side of
/// ARRL DX, none among them, a name or none, a state or none, Labrador among
/// them, a zone or none, any power, a Field Day class and a section or none,
/// Yukon's among them, callers of any habits, and runs short enough to
/// reach their end.
fn contest_settings(rng: &mut SplitMix64, style: RunStyle) -> TrainingSettings {
    const CALLS: [&str; 8] = [
        "DL1ABC",
        "K1ABC",
        "VP2E/DL1ABC",
        "JA1XYZ",
        "W1AW/4",
        "VO2AB",
        "KH6XYZ",
        "",
    ];
    let mut s = wild_settings(rng);
    s.curriculum.char_set_mode = CharSetMode::Contest;
    s.contest.contest_style = style;
    let kinds = ContestKind::ALL;
    s.contest.contest_kind = kinds[rng.usize_in(0, kinds.len() - 1)];
    s.contest.my_call = CALLS[rng.usize_in(0, CALLS.len() - 1)].to_string();
    s.contest.my_name = ["MAT", ""][rng.usize_in(0, 1)].to_string();
    s.contest.my_state = ["MA", "", "DX", "LB"][rng.usize_in(0, 3)].to_string();
    s.contest.my_zone = [0, 0, 14, 40][rng.usize_in(0, 3)];
    s.contest.my_power = ["100", "KW", "5", "1K"][rng.usize_in(0, 3)].to_string();
    s.contest.my_class = ["1D", "3A", "12F"][rng.usize_in(0, 2)].to_string();
    s.contest.my_section = ["EMA", "", "DX", "YT"][rng.usize_in(0, 3)].to_string();
    s.contest.contest_minutes = [1, 2, 3, 4, 0][rng.usize_in(0, 4)];
    s.contest.contest_habits = CallerHabits::ALL[rng.usize_in(0, CallerHabits::ALL.len() - 1)];
    s.clamp()
}

/// `text` one edit off: a character changed, dropped or added.
fn one_edit_off(text: &str, rng: &mut SplitMix64) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let at = rng.usize_in(0, chars.len());
    match rng.usize_in(0, 2) {
        0 if at < chars.len() => chars[at] = if chars[at] == 'X' { 'Y' } else { 'X' },
        1 if at < chars.len() => {
            chars.remove(at);
        }
        _ => chars.insert(at, '7'),
    }
    chars.into_iter().collect()
}

/// A key and its fields: 40% as heard, a quarter of those with the call
/// heard before the last, as an operator logging a QSO it forgot types it;
/// 20% one edit off, 10% empty, 10% a partial, 20% junk.
fn contest_key(rng: &mut SplitMix64, now: u64, seen: &Seen) -> ContestEvent {
    use OpKey::*;
    const KEYS: [OpKey; 15] = [
        Esm,
        Cq,
        Exchange,
        Tu,
        MyCall,
        HisCall,
        HisCallAndExchange,
        B4,
        Again,
        Nil,
        NrQuery,
        TuAndLog,
        LogOnly,
        Wipe,
        StopTx,
    ];
    const JUNK: [char; 14] = [
        'K', '5', 'X', 'Y', 'Z', '?', '/', ' ', 'é', '中', 't', '1', 'N', '\u{200b}',
    ];
    let key = if rng.f64() < 0.6 {
        Esm
    } else {
        KEYS[rng.usize_in(0, KEYS.len() - 1)]
    };
    let junk = |rng: &mut SplitMix64| -> String {
        (0..rng.usize_in(0, 9))
            .map(|_| JUNK[rng.usize_in(0, JUNK.len() - 1)])
            .collect()
    };
    let (call, heard) = (seen.call.as_str(), seen.exch.as_str());
    let draw = rng.f64();
    let (call, exch) = if draw < 0.1 {
        (seen.previous.clone(), heard.to_string())
    } else if draw < 0.4 {
        (call.to_string(), heard.to_string())
    } else if draw < 0.6 {
        (one_edit_off(call, rng), one_edit_off(heard, rng))
    } else if draw < 0.7 {
        (String::new(), String::new())
    } else if draw < 0.8 {
        (call.chars().take(2).chain(['?']).collect(), String::new())
    } else {
        (junk(rng), junk(rng))
    };
    let stamp = |rng: &mut SplitMix64| MonoMs(now.saturating_sub(rng.usize_in(0, 3_000) as u64));
    let call_edited = stamp(rng);
    let exch_complete = (rng.f64() < 0.7).then(|| stamp(rng));
    // Each character keyed a moment before the next, the last as its field
    // was last edited, drawing nothing more from the stream; in a text of
    // an odd length of three or more, its second character slipped first
    // and put right.
    let keyed = |chars: Vec<char>, last: MonoMs| {
        let mut log = KeyLog::default();
        for typed in 1..=chars.len() {
            let at = Some(MonoMs(
                last.0.saturating_sub(150 * (chars.len() - typed) as u64),
            ));
            if typed == 2 && chars.len() >= 3 && chars.len() % 2 == 1 {
                let slip = if chars[1] == 'Q' { 'Z' } else { 'Q' };
                log.typed([chars[0], slip], at);
                log.typed([chars[0]], at);
            }
            log.typed(chars[..typed].iter().copied(), at);
        }
        log
    };
    let call_keys = keyed(
        normalize_call(&call).replace('?', "").chars().collect(),
        call_edited,
    );
    let exch_keys = keyed(
        exch.chars().map(|c| c.to_ascii_uppercase()).collect(),
        exch_complete.unwrap_or(call_edited),
    );
    let fields = Fields {
        call,
        exch,
        call_edited,
        exch_complete,
        call_keys,
        exch_keys,
        ..Fields::default()
    };
    ContestEvent::Key {
        key,
        fields: Box::new(fields),
    }
}

/// What came of every contest run across the seeds, to show the soak
/// reached every kind of QSO.
#[derive(Clone, Copy, Debug, Default)]
struct Outcomes {
    clean: u32,
    busted: u32,
    field: u32,
    nil: u32,
    lost: u32,
}

impl Outcomes {
    /// Each kind of QSO, and how many came up.
    fn counts(&self) -> [(&'static str, u32); 5] {
        [
            ("clean", self.clean),
            ("busted", self.busted),
            ("field error", self.field),
            ("NIL", self.nil),
            ("lost", self.lost),
        ]
    }
}

/// What a contest soak run has seen of the machine's effects: every id
/// handed out, the turns and timers among them, the last call and exchange
/// a listener would have copied from the callers, and the call before it.
#[derive(Debug, Default)]
struct Seen {
    ids: std::collections::BTreeSet<u64>,
    turns: Vec<u64>,
    timers: Vec<u64>,
    call: String,
    exch: String,
    previous: String,
    heard: HabitsHeard,
    /// What each station sent last, whole, to tell the rest of it carried
    /// on over your key from a message of its own.
    sent: Vec<(Sender, String)>,
}

/// What a contest soak run has heard of its callers' habits: numbers sent
/// cut, reports sent as `ENN`, serials fumbled and put right, exchanges
/// sent early with a call put right, and messages of QRM.
#[derive(Debug, Default, Clone, Copy)]
struct HabitsHeard {
    cut: u32,
    enn: u32,
    fumbled: u32,
    early: u32,
    qrm: u32,
}

impl HabitsHeard {
    fn add(&mut self, other: Self) {
        self.cut += other.cut;
        self.enn += other.enn;
        self.fumbled += other.fumbled;
        self.early += other.early;
        self.qrm += other.qrm;
    }

    /// The counts of what `habits` bring, with what each counts: nothing
    /// under easy ones, numbers cut and `ENN` under real ones, and all five
    /// under rough ones.
    fn brought(self, habits: CallerHabits) -> Vec<(&'static str, u32)> {
        let brought = match habits {
            CallerHabits::Easy => 0,
            CallerHabits::Real => 2,
            CallerHabits::Rough => 5,
        };
        self.counts().into_iter().take(brought).collect()
    }

    /// Each count, with what it counts.
    fn counts(self) -> [(&'static str, u32); 5] {
        [
            ("cut numbers", self.cut),
            ("ENN", self.enn),
            ("fumbled serials", self.fumbled),
            ("early exchanges", self.early),
            ("QRM messages", self.qrm),
        ]
    }
}

/// Every effect a contest run hands back has to be one the runtime can act
/// on: an id never handed out before, a timer that runs, a turn with
/// something in it, no station sending over itself and no reply past your
/// message; and in a pile-up, its callers sixty hertz apart or more. What
/// the callers' habits bring is tallied, `machine` as the effects left it
/// telling an exchange sent early.
fn check_contest_effects(
    effects: &[ContestEffect],
    machine: &ContestMachine<Sampler>,
    settings: &TrainingSettings,
    seed: u64,
    step: usize,
    seen: &mut Seen,
) {
    for effect in effects {
        match effect {
            ContestEffect::PlayTurn(turn) => {
                assert!(
                    seen.ids.insert(turn.id),
                    "seed {seed} step {step}: id {} again",
                    turn.id
                );
                seen.turns.push(turn.id);
                assert!(!turn.segments.is_empty(), "seed {seed}: an empty turn");
                let planned = plan_turn(turn, settings);
                // Without full break-in the receiver is muted from the
                // turn's start to the end of your message; with it, never.
                let muted = turn
                    .your_end_sec()
                    .filter(|_| !settings.contest.contest_qsk);
                assert_eq!(planned.muted_until, muted, "seed {seed} step {step}");
                for other in &planned.others {
                    assert!(
                        other.duration_sec <= planned.wanted.duration_sec + 1e-9,
                        "seed {seed} step {step}: a reply ends after your message"
                    );
                }
                let callers: Vec<_> = turn
                    .segments
                    .iter()
                    .filter(|segment| segment.who != Sender::You)
                    .collect();
                for (at, caller) in callers.iter().enumerate() {
                    for other in &callers[..at] {
                        // A caller keyed over sends again only once its rest
                        // is done, and so does QRM.
                        let apart_in_time =
                            caller.start_sec >= other.end_sec || other.start_sec >= caller.end_sec;
                        assert!(
                            caller.who != other.who || apart_in_time,
                            "seed {seed} step {step}: a station sends over itself"
                        );
                        // QRM may sit anywhere the filter passes it.
                        if caller.who != other.who
                            && caller.who.is_caller()
                            && other.who.is_caller()
                            && settings.contest.contest_style == RunStyle::Pileup
                        {
                            let apart = (caller.voice.tone_hz - other.voice.tone_hz).abs();
                            assert!(
                                apart >= 60.0 - 1e-6,
                                "seed {seed} step {step}: two callers {apart:.1} Hz apart"
                            );
                        }
                    }
                }
                let rough = settings.contest.contest_habits == CallerHabits::Rough;
                let easy = settings.contest.contest_habits == CallerHabits::Easy;
                for segment in &turn.segments {
                    if segment.who == Sender::Qrm {
                        // QRM comes only with rough habits, and is heard by
                        // nobody as a caller.
                        assert!(rough, "seed {seed} step {step}: QRM under easier habits");
                        seen.heard.qrm += 1;
                        continue;
                    }
                    if segment.who == Sender::You {
                        assert_eq!(segment.fade, None, "seed {seed} step {step}: yours faded");
                        continue;
                    }
                    // Some callers flutter, each within flutter's rates and
                    // depths, under the Band card's flutter alone.
                    if let Some(flutter) = segment.fade.and_then(|fade| fade.flutter) {
                        let (slowest, fastest) = FLUTTER_RATE_HZ;
                        let (shallowest, deepest) = FLUTTER_DEPTH;
                        assert!(
                            settings.contest.contest_flutter
                                && (slowest..=fastest).contains(&flutter.rate_hz())
                                && (shallowest - 1e-9..=deepest + 1e-9).contains(&flutter.depth()),
                            "seed {seed} step {step}: a flutter of {:.1} Hz, {:.2} deep",
                            flutter.rate_hz(),
                            flutter.depth()
                        );
                    }
                    // A caller sends within the Speed card's ranges, drawn
                    // evenly or from your copy: its spacing within its own
                    // wherever its characters are as fast as its slowest,
                    // and never outrunning them. It is slower only as it
                    // slows down for you under easy habits, by QRS_MOST at
                    // most, and never under the card's slowest speed.
                    let (voice, p) = (segment.voice, &settings.playback);
                    let slack = if easy { 1.0 - QRS_MOST } else { 1.0 };
                    let floor = |wpm: f64| (wpm * slack).max(WPM_MIN).min(wpm);
                    assert!(
                        voice.char_wpm <= p.char_wpm_max + 1e-9
                            && voice.char_wpm >= floor(p.char_wpm_min) - 1e-9
                            && voice.effective_wpm
                                <= voice.char_wpm.min(p.effective_wpm_max) + 1e-9
                            && voice.effective_wpm
                                >= floor(p.effective_wpm_min).min(voice.char_wpm) - 1e-9,
                        "seed {seed} step {step}: a caller at {:.2}/{:.2} WPM, the ranges \
                         {}–{} and {}–{}",
                        voice.char_wpm,
                        voice.effective_wpm,
                        p.char_wpm_min,
                        p.char_wpm_max,
                        p.effective_wpm_min,
                        p.effective_wpm_max
                    );
                    let words: Vec<&str> = segment.text.split_whitespace().collect();
                    let fumbled = words.iter().any(|word| word.ends_with("EEEEE"));
                    let enn = words.contains(&"ENN");
                    assert!(
                        !fumbled || rough,
                        "seed {seed} step {step}: a fumbled serial under easier habits: {}",
                        segment.text
                    );
                    assert!(
                        !enn || !easy,
                        "seed {seed} step {step}: ENN under easy habits: {}",
                        segment.text
                    );
                    seen.heard.fumbled += u32::from(fumbled);
                    seen.heard.enn += u32::from(enn);
                    // The rest of a send carried on over your key is a
                    // piece of what the station was sending, not a message
                    // of its own: the tail of a call can read as a report
                    // (`5NN` of R5NN).
                    let last = seen.sent.iter_mut().find(|(who, _)| *who == segment.who);
                    let rest = last.as_ref().is_some_and(|(_, whole)| {
                        whole.len() > segment.text.len() && whole.ends_with(&segment.text)
                    });
                    match last {
                        _ if rest => {}
                        Some((_, whole)) => whole.clone_from(&segment.text),
                        None => seen.sent.push((segment.who, segment.text.clone())),
                    }
                    let copied = if rest { None } else { copy_of(&segment.text) };
                    let (call, exch) = match copied {
                        Some(Copied::Call(call)) => (Some(call), None),
                        Some(Copied::Correction(call, exch)) => {
                            // A correction carrying an exchange from a station
                            // still waiting for yours: a careless operator's,
                            // under rough habits alone.
                            let early = exch.is_some() && machine.sends_exchange_early(segment.who);
                            assert!(
                                !early || rough,
                                "seed {seed} step {step}: an early exchange under easier habits"
                            );
                            seen.heard.early += u32::from(early);
                            (Some(call), exch)
                        }
                        Some(Copied::Exchange(exch)) => (None, Some(exch)),
                        None => (None, None),
                    };
                    if let Some(call) = call
                        && seen.call != call
                    {
                        seen.previous = std::mem::replace(&mut seen.call, call.to_string());
                    }
                    if let Some(exch) = exch {
                        // Callers with easy habits send their numbers in
                        // plain digits: a report is all that goes cut.
                        let rules = settings.contest.contest_kind.rules();
                        let reading = parse_exchange(rules, settings.contest.side(), &exch);
                        // A kilowatt is written with a letter, and is no
                        // number cut.
                        let cut = reading.fields.iter().any(|read| {
                            read.field.numeric()
                                && read.token.chars().any(|c| c.is_ascii_alphabetic())
                                && read_number(&read.token).is_some()
                        });
                        assert!(
                            !cut || !easy,
                            "seed {seed} step {step}: a number sent cut under easy habits: {exch}"
                        );
                        seen.heard.cut += u32::from(cut);
                        seen.exch = exch;
                    }
                }
            }
            ContestEffect::StartTimer { id, ms } => {
                assert!(
                    seen.ids.insert(*id),
                    "seed {seed} step {step}: id {id} again"
                );
                assert!(*ms > 0, "seed {seed} step {step}: a zero-length timer");
                seen.timers.push(*id);
            }
            _ => {}
        }
    }
}

/// One of everything the runtime and a careless operator can send a run at
/// `now`: keys, news of the turn on the air or of a stale one, timers by
/// any id, pauses stamped no earlier than `shown_at`, when the run was
/// last shown, resumes, speed changes and early ends.
fn random_contest_event(
    rng: &mut SplitMix64,
    now: u64,
    shown_at: u64,
    seen: &Seen,
) -> ContestEvent {
    // Mostly the latest id, sometimes an older one, now and then one never
    // handed out.
    let pick = |rng: &mut SplitMix64, ids: &[u64]| {
        if ids.is_empty() || rng.f64() < 0.1 {
            rng.usize_in(0, 60) as u64
        } else if rng.f64() < 0.7 {
            ids[ids.len() - 1]
        } else {
            ids[rng.usize_in(0, ids.len() - 1)]
        }
    };
    let draw = rng.f64();
    if draw < 0.36 {
        contest_key(rng, now, seen)
    } else if draw < 0.46 {
        ContestEvent::TurnStarted {
            id: pick(rng, &seen.turns),
            heard_from: MonoMs(now + rng.usize_in(0, 200) as u64),
            output_from: MonoMs(now + rng.usize_in(0, 200) as u64),
        }
    } else if draw < 0.61 {
        ContestEvent::TurnEnded {
            id: pick(rng, &seen.turns),
        }
    } else if draw < 0.615 {
        ContestEvent::TurnHeldUp {
            id: pick(rng, &seen.turns),
        }
    } else if draw < 0.62 {
        let from_sec = rng.pick_in_range(0.0, 4.0);
        ContestEvent::TurnMissed {
            id: pick(rng, &seen.turns),
            from_sec,
            until_sec: from_sec + rng.pick_in_range(0.0, 2.5),
        }
    } else if draw < 0.65 {
        ContestEvent::TurnCancelled {
            id: pick(rng, &seen.turns),
        }
    } else if draw < 0.67 {
        ContestEvent::TurnFailed {
            id: pick(rng, &seen.turns),
        }
    } else if draw < 0.87 {
        ContestEvent::TimerFired {
            id: pick(rng, &seen.timers),
        }
    } else if draw < 0.91 {
        // Stamped as late as the heartbeat stamps one: never before the run
        // was last shown, at the event before.
        ContestEvent::Pause {
            why: [PauseWhy::You, PauseWhy::Hidden, PauseWhy::Sound][rng.usize_in(0, 2)],
            at: MonoMs(
                now.saturating_sub(rng.usize_in(0, 2_500) as u64)
                    .max(shown_at),
            ),
        }
    } else if draw < 0.97 {
        ContestEvent::Resume
    } else if draw < 0.995 {
        ContestEvent::Speed {
            delta: [2, -2, 9, -40][rng.usize_in(0, 3)],
        }
    } else {
        ContestEvent::FinishNow
    }
}

/// One contest soak run: every event applied, with when, what each gave,
/// the machine as it ended, and when the run started and ended.
struct SoakRun {
    events: Vec<(ContestEvent, MonoMs)>,
    effects: Vec<Vec<ContestEffect>>,
    machine: ContestMachine<Sampler>,
    started: Option<u64>,
    ended: Option<u64>,
    heard: HabitsHeard,
}

/// Soak a run of seed `seed`, on events of its own or those of `replay`.
fn contest_run(
    seed: u64,
    settings: &TrainingSettings,
    replay: Option<&[(ContestEvent, MonoMs)]>,
) -> SoakRun {
    let mut rng = SplitMix64::new(seed.wrapping_mul(0x4F1B_BCDD).wrapping_add(31));
    let sampler = Sampler::new(&[], settings, seed);
    let (mut machine, first) = ContestMachine::start(seed, MonoMs(0), settings.clone(), sampler);
    let mut applied = Vec::new();
    let mut all_effects = vec![first.clone()];
    let mut seen = Seen::default();
    let mut now = 0u64;
    let mut shown = 0u64;
    let mut shown_at = 0u64;
    let mut started = (machine.phase() == ContestPhase::Running).then_some(0);
    let mut ended = None;
    let mut effects = first;
    let steps = replay.map_or(400, <[_]>::len);
    for step in 0..steps {
        check_contest_effects(&effects, &machine, settings, seed, step, &mut seen);
        let (event, at) = match replay {
            Some(events) => events[step].clone(),
            None => {
                now += match rng.usize_in(0, 9) {
                    0 => 0,
                    1..=6 => rng.usize_in(0, 1_500) as u64,
                    _ => rng.usize_in(0, 6_000) as u64,
                };
                let event = random_contest_event(&mut rng, now, shown_at, &seen);
                (event, MonoMs(now))
            }
        };
        let was_terminal = machine.is_terminal();
        let lost = machine.nil_and_lost_copies();
        effects = machine.apply(event.clone(), at);
        // A continuation takes over from the turn on the air where that
        // one leaves off: never so soon after the key that the turn on the
        // air could not be ridden down first.
        for effect in &effects {
            if let ContestEffect::PlayTurn(turn) = effect {
                assert!(
                    turn.starts_at
                        .is_none_or(|starts| starts >= at.plus(whole_ms(SEND_RELEASE_SEC))),
                    "seed {seed} step {step}: a turn to start too soon after its key"
                );
            }
        }
        // A station you left for another, or whose QSO ended with another
        // station's call in the Call field, keeps the call you had for it,
        // and a NIL logged for a station you left is no copy of the one you
        // work: no copy lost or charged now is a call another station took
        // from you.
        let crossed = machine.crossed_since(&lost);
        assert!(
            crossed.is_empty(),
            "seed {seed} step {step}: lost or NIL copies that are another station's call: {crossed:?}"
        );
        if was_terminal {
            assert!(
                effects.is_empty(),
                "seed {seed} step {step}: {event:?} after the end"
            );
        }
        if started.is_none() && machine.phase() == ContestPhase::Running {
            started = Some(at.0);
        }
        if !was_terminal && machine.is_terminal() {
            ended = Some(at.0);
        }
        let view = machine.view();
        if let Some(mut clock) = view.clock {
            let reading = clock.elapsed_ms(at);
            // The one step back by design: a send whose every retry failed
            // gives its retries back as time paused, whether that pauses
            // the run or, past its limit all the same, ends it.
            let failed = matches!(event, ContestEvent::TurnFailed { .. })
                && matches!(
                    view.phase,
                    ContestPhase::Paused {
                        why: PauseWhy::Sound
                    } | ContestPhase::Finished
                );
            assert!(
                reading >= shown || failed,
                "seed {seed} step {step}: the clock went back"
            );
            shown = reading;
        }
        shown_at = at.0;
        applied.push((event, at));
        all_effects.push(effects.clone());
    }
    SoakRun {
        events: applied,
        effects: all_effects,
        machine,
        started,
        ended,
        heard: seen.heard,
    }
}

/// Contest runs driven by a stream of anything the runtime and a careless
/// operator can send (§13 of the design): keys with fields as heard, a slip
/// off, empty, partial or junk; turn news for the turn on the air and for
/// stale ones; timers by any id; pauses, resumes, hidden pages and early
/// ends. Whatever happens, the run stays whole and keeps what it should, a
/// run of single callers and a pile-up alike.
#[test]
fn no_run_of_events_can_put_a_contest_run_somewhere_impossible() {
    for style in RunStyle::ALL {
        soak_contest_runs(style);
    }
}

/// The contest soak, every seed a run of `style`, on the seeds of its own
/// ([`SoakSeeds::contest_runs`]).
fn soak_contest_runs(style: RunStyle) {
    let mut outcomes = Outcomes::default();
    // QSOs logged in each contest, so every one is seen to be soaked, and
    // under each of the callers' habits, with what was heard of them.
    let mut logged_in: std::collections::BTreeMap<&str, u32> = Default::default();
    let mut logged_with: std::collections::BTreeMap<&str, u32> = Default::default();
    let mut heard_with: std::collections::BTreeMap<&str, HabitsHeard> = Default::default();
    // Copies kept with their sound's timeline, as the rule could time them.
    let mut timed_groups = 0u32;
    for seed in SoakSeeds::given().contest_runs(style) {
        let mut rng = SplitMix64::new(seed.wrapping_mul(0x2F7A_9C35).wrapping_add(37));
        let mut settings = contest_settings(&mut rng, style);
        // Show copy on every third run, set by the seed so that every other
        // draw is as it was: it changes only the copies the groups keep. The
        // callers' speed follows your copy on every other run, set so too.
        settings.contest.contest_show_copy = seed % 3 == 0;
        settings.contest.contest_adapt_speed = seed % 2 == 0;
        // Full break-in on half the runs, so callers sending across your
        // message are heard on some and muted on the rest; flutter on two
        // in five, drawn from streams of their own as it is.
        settings.contest.contest_qsk = seed % 4 < 2;
        settings.contest.contest_flutter = seed % 5 < 2;
        let SoakRun {
            mut events,
            mut machine,
            started,
            ended,
            heard,
            ..
        } = contest_run(seed, &settings, None);
        let with = settings.contest.contest_habits.name();
        heard_with.entry(with).or_default().add(heard);
        let finished_at = ended.unwrap_or_else(|| {
            let end = events.last().map_or(0, |(_, at)| at.0) + 1;
            let lost = machine.nil_and_lost_copies();
            let _ = machine.apply(ContestEvent::FinishNow, MonoMs(end));
            let crossed = machine.crossed_since(&lost);
            assert!(
                crossed.is_empty(),
                "seed {seed}: lost at the end, copies that are another station's call: {crossed:?}"
            );
            events.push((ContestEvent::FinishNow, MonoMs(end)));
            end
        });
        let view = machine.view();
        let result = machine.result(finished_at, "2026-10-20".into());
        // One station, one copy: every station worked, logged or lost has
        // its groups in exactly one of its QSOs, however often it was
        // logged or lost.
        for (station, copies) in machine.copies_by_station() {
            assert_eq!(
                copies, 1,
                "seed {seed}: station {station} copied {copies} times"
            );
        }
        assert!(
            view.log
                .iter()
                .all(|row| matches!(row.status, RowStatus::Checked(_))),
            "seed {seed}: a row is still waiting at the end"
        );
        assert!(
            result.score.is_finite() && result.score >= 0.0,
            "seed {seed}"
        );
        assert!((0.0..=1.0).contains(&result.accuracy), "seed {seed}");
        assert!(
            result
                .group_timings
                .iter()
                .zip(&result.groups)
                .all(|(t, g)| t.time_to_complete_ms
                    >= MIN_RESPONSE_MS_PER_CHAR * g.sent.chars().count() as f64),
            "seed {seed}: a copy quicker than anyone types"
        );
        // A copy is timed by the rule alone, from the sound of what was
        // sent and the keys of what was kept, and nothing with Show copy.
        for (group, timing) in result.groups.iter().zip(&result.group_timings) {
            let Some(times) = &timing.char_times else {
                continue;
            };
            timed_groups += 1;
            assert!(
                !settings.contest.contest_show_copy,
                "seed {seed}: timed with Show copy"
            );
            assert_eq!(
                times.ends.len(),
                group.sent.chars().count(),
                "seed {seed}: {group:?} {times:?}"
            );
            assert!(
                times.keys.is_empty() || times.keys.len() == group.received.chars().count(),
                "seed {seed}: {group:?} {times:?}"
            );
            assert!(
                times.corrected.iter().all(|at| *at < times.keys.len()),
                "seed {seed}: {group:?} {times:?}"
            );
            assert!(
                times.ends.windows(2).all(|pair| pair[0] < pair[1]),
                "seed {seed}: {times:?}"
            );
            assert_eq!(
                recognise(&group.sent, &group.received, times),
                stated_rule(&group.sent, &group.received, times),
                "seed {seed}: {group:?} {times:?}"
            );
        }
        let json = serde_json::to_string(&result).expect("a run serializes");
        let back: SessionResult = serde_json::from_str(&json).expect("a run reads back");
        assert_eq!(back, result, "seed {seed}: the round trip changed the run");
        let Some(log) = &result.contest else {
            assert!(result.groups.is_empty(), "seed {seed}: groups with no log");
            continue;
        };
        let run = log
            .run(result.groups.len())
            .unwrap_or_else(|| panic!("seed {seed}: the log does not read back"));
        let rules = settings.contest.contest_kind.rules();
        assert_eq!(run.kind, rules.kind.name(), "seed {seed}");
        // A run with Show copy on is marked assisted, by its log and its
        // mark alike.
        assert_eq!(
            run.assisted, settings.contest.contest_show_copy,
            "seed {seed}"
        );
        assert_eq!(result.assisted(), run.assisted, "seed {seed}");
        let owned: u32 = run.qsos.iter().map(|qso| qso.g).sum();
        assert_eq!(owned as usize, result.groups.len(), "seed {seed}");
        let limit_ms = u64::from(run.limit_s) * 1_000;
        assert!(run.run_ms <= limit_ms, "seed {seed}: ran past the limit");
        let span = started.map_or(0, |started| finished_at - started);
        if run.run_ms < limit_ms {
            assert_eq!(run.run_ms + run.paused_ms, span, "seed {seed}");
        } else {
            assert!(run.run_ms + run.paused_ms <= span, "seed {seed}");
        }
        let mut last = 0;
        let mut logged = 0;
        for qso in &run.qsos {
            assert!(qso.t >= last, "seed {seed}: QSO times went back");
            assert!(
                qso.t <= run.run_ms && qso.h <= qso.t,
                "seed {seed}: {qso:?}"
            );
            last = qso.t;
            // A contest without serials sends none.
            let serial = |n: u32| if rules.serial { n } else { 0 };
            if qso.k == "lost" {
                assert_eq!(
                    qso.nr,
                    serial(logged + 1),
                    "seed {seed}: a lost QSO's serial"
                );
                outcomes.lost += 1;
            } else {
                logged += 1;
                assert_eq!(qso.nr, serial(logged), "seed {seed}: serials run 1, 2, 3…");
            }
        }
        assert_eq!(logged, view.qsos, "seed {seed}");
        *logged_in.entry(rules.kind.name()).or_default() += logged;
        *logged_with.entry(with).or_default() += logged;
        let checks: Vec<ScoredQso<'_>> = view
            .log
            .iter()
            .filter_map(|row| match &row.status {
                RowStatus::Checked(check) => Some(ScoredQso {
                    call: &row.call,
                    fields: &row.fields,
                    check,
                    placed: Placed::of(&row.call),
                }),
                RowStatus::Pending => None,
            })
            .collect();
        for scored in &checks {
            let errors = &scored.check.errors;
            if errors.contains(&QsoError::Nil) {
                outcomes.nil += 1;
            } else if scored.check.is_clean() {
                outcomes.clean += 1;
            }
            if errors
                .iter()
                .any(|error| matches!(error, QsoError::Call { .. }))
            {
                outcomes.busted += 1;
            }
            if errors
                .iter()
                .any(|error| matches!(error, QsoError::Field(_)))
            {
                outcomes.field += 1;
            }
        }
        match rules.scoring {
            Some(scoring) => {
                let live = contest_score(&scoring, &run.me(), &checks);
                let stored = run.score(&result.groups).expect("a stored run scores");
                assert_eq!(
                    stored, live,
                    "seed {seed}: the stored run scores differently"
                );
                assert!(stored.verified.score <= stored.raw.score, "seed {seed}");
            }
            None => assert_eq!(run.score(&result.groups), None, "seed {seed}"),
        }
        // Its results list each QSO logged as the run's own log did.
        let listed = run
            .log(&result.groups, &result.group_timings)
            .expect("a stored run lists its QSOs");
        let listed: Vec<_> = listed.iter().filter(|qso| qso.n.is_some()).collect();
        assert_eq!(listed.len(), view.log.len(), "seed {seed}");
        for (row, qso) in view.log.iter().zip(listed) {
            assert_eq!(
                (&qso.call, qso.at_ms, qso.wpm, qso.asked),
                (&row.call, row.at_ms, row.wpm, row.asked),
                "seed {seed}: QSO {} lists otherwise than it ran",
                row.n
            );
            assert_eq!(
                Some(&row.status),
                qso.check.clone().map(RowStatus::Checked).as_ref(),
                "seed {seed}: QSO {} checks otherwise than it ran",
                row.n
            );
        }

        // The same events, replayed, make the same run.
        let replays: Vec<_> = (0..2)
            .map(|_| {
                let replay = contest_run(seed, &settings, Some(&events));
                let result = replay.machine.result(finished_at, "2026-10-20".into());
                (replay.effects, result)
            })
            .collect();
        assert_eq!(replays[0], replays[1], "seed {seed}: a replay differed");
        assert_eq!(
            replays[0].1, result,
            "seed {seed}: the replay is another run"
        );
    }
    // Every kind of QSO came up, many times over, and every contest. Every
    // habit of the callers was soaked, and what each brings came up:
    // numbers cut and `ENN` under real and rough habits, and under rough
    // ones serials fumbled and put right, exchanges sent early, and QRM.
    // And some copies were kept with their sound in every style, pile-ups
    // too, where most calls are heard over another's. Each at its rate.
    let fewest = ContestFewest::of(style);
    let mut counted = Vec::new();
    for ((kind, count), (_, least)) in outcomes.counts().into_iter().zip(fewest.outcomes.counts()) {
        counted.push(Counted::new(format!("{kind} QSOs"), count, least));
    }
    for kind in ContestKind::ALL {
        let count = logged_in.get(kind.name()).copied().unwrap_or(0);
        let what = format!("QSOs logged in {}", kind.label());
        counted.push(Counted::new(what, count, fewest.each_contest));
    }
    for habits in CallerHabits::ALL {
        let name = habits.name();
        let count = logged_with.get(name).copied().unwrap_or(0);
        let what = format!("QSOs logged under {name} habits");
        counted.push(Counted::new(what, count, fewest.each_habits));
        let heard = heard_with.get(name).copied().unwrap_or_default();
        let least = fewest.heard(habits).brought(habits);
        for ((what, count), (_, least)) in heard.brought(habits).into_iter().zip(least) {
            counted.push(Counted::new(
                format!("{what} under {name} habits"),
                count,
                least,
            ));
        }
    }
    let what = "copies kept with their sound";
    counted.push(Counted::new(what, timed_groups, fewest.timed));
    let default = SoakSeeds::DEFAULT.contest_runs(style);
    hold_to_floors(
        &format!("{style:?}"),
        &counted,
        SoakSeeds::given().contest_runs(style),
        default.end - default.start,
    );
}
