//! The first lesson: a learner's first two letters, by ear, in a few minutes.
//!
//! It starts before a session does. A session asks what was sent, which a
//! learner who has never heard a letter cannot say; the lesson lets each
//! letter be heard and seen first, then asks which one it was, then sends
//! two together, then three. Nothing in it is timed: every task waits for
//! its answer, and can be heard again as often as it takes.
//!
//! It is no session: nothing of it is scored, kept, or counted towards a
//! level, and it runs on a sound of its own ([`lesson_settings`]), whatever
//! the learner's settings. Practice as it ships is a good deal harder, so a
//! lesson that is over can have it start where the lesson left off
//! ([`start_from_lesson`]), as long as those settings are nobody's choice
//! yet.

use crate::morse::{LCWO_SEQUENCE, morse_for};
use crate::rng::Rng;
use crate::session::GroupResult;
use crate::settings::{
    CharSetMode, Experience, RangeSetting, TrainingSettings, VOLUME_MAX, compute_char_pool,
};

/// How many letters the first lesson teaches.
pub const LESSON_LETTERS_FIRST: usize = 2;
/// The most a lesson holds, one added at a time: past these, practice adds
/// the next.
pub const LESSON_LETTERS_MAX: usize = 5;

/// How often a lesson asks which letter it sent.
const TELLS: usize = 6;
/// The groups it sends after that: so many, of so many letters.
const GROUPS: [(usize, usize); 2] = [(5, 2), (3, 3)];

/// One speed for every letter, the slowest a preset sends at.
const CHAR_WPM: f64 = 15.0;
/// The gaps of a group, stretched, so that each letter is heard out before
/// the next begins.
const GROUP_WPM: f64 = 10.0;
/// One pitch, in the middle of what a rig is set to.
const TONE_HZ: f64 = 600.0;

/// One thing a lesson asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LessonTask {
    /// Hear a letter while it is shown. Nothing to answer.
    Meet(char),
    /// Hear one letter, and say which it was.
    Tell(char),
    /// Hear a few together, and type them.
    Copy(String),
}

impl LessonTask {
    /// What it sends.
    pub fn sent(&self) -> String {
        match self {
            Self::Meet(letter) | Self::Tell(letter) => letter.to_string(),
            Self::Copy(group) => group.clone(),
        }
    }

    /// Whether `other` is asked in the same part of the lesson: the letters
    /// to meet, those to tell apart, and the groups of each length.
    fn same_part(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Meet(_), Self::Meet(_)) | (Self::Tell(_), Self::Tell(_)) => true,
            (Self::Copy(a), Self::Copy(b)) => a.len() == b.len(),
            _ => false,
        }
    }
}

/// A lesson, and how far into it the learner is.
#[derive(Clone, Debug, PartialEq)]
pub struct Lesson {
    letters: Vec<char>,
    tasks: Vec<LessonTask>,
    at: usize,
    typed: String,
    /// The groups copied so far, as they were answered.
    copied: Vec<GroupResult>,
}

impl Lesson {
    /// The first lesson, on `letters`.
    pub fn first(letters: &[char], rng: &mut impl Rng) -> Self {
        Self::on(letters, 0, rng)
    }

    /// The lesson after one more letter: only the last of `letters` is new
    /// to the learner, and it comes in half of what is asked and in every
    /// group.
    pub fn with_newest(letters: &[char], rng: &mut impl Rng) -> Self {
        Self::on(letters, letters.len().saturating_sub(1), rng)
    }

    /// A lesson on `letters`, those from `new_from` on not met before.
    fn on(letters: &[char], new_from: usize, rng: &mut impl Rng) -> Self {
        let (old, new) = letters.split_at(new_from);
        let mut tasks: Vec<LessonTask> = new.iter().copied().map(LessonTask::Meet).collect();
        if !new.is_empty() {
            tasks.extend(tells(old, new, rng).into_iter().map(LessonTask::Tell));
            for (count, length) in GROUPS {
                tasks.extend(
                    groups(letters, new, count, length, rng)
                        .into_iter()
                        .map(LessonTask::Copy),
                );
            }
        }
        Self {
            letters: letters.to_vec(),
            tasks,
            at: 0,
            typed: String::new(),
            copied: Vec::new(),
        }
    }

    /// The letters it can send, and so the keys that answer it.
    pub fn letters(&self) -> &[char] {
        &self.letters
    }

    /// What it asks now, or nothing once it is over.
    pub fn task(&self) -> Option<&LessonTask> {
        self.tasks.get(self.at)
    }

    /// Which of its tasks it is on, from nought.
    pub fn at(&self) -> usize {
        self.at
    }

    /// Where the task now asked stands in its part of the lesson, from one,
    /// and how many that part has: the second of six letters to tell.
    pub fn place(&self) -> (usize, usize) {
        let Some(now) = self.task() else {
            return (0, 0);
        };
        let of_part =
            |tasks: &[LessonTask]| tasks.iter().filter(|task| task.same_part(now)).count();
        (of_part(&self.tasks[..=self.at]), of_part(&self.tasks))
    }

    /// How much of the lesson is behind, in percent.
    pub fn percent_done(&self) -> f64 {
        if self.tasks.is_empty() {
            return 100.0;
        }
        self.at as f64 / self.tasks.len() as f64 * 100.0
    }

    /// What has been typed of the answer.
    pub fn typed(&self) -> &str {
        &self.typed
    }

    /// Whether it waits for letters to be typed.
    pub fn takes_letters(&self) -> bool {
        match self.task() {
            Some(LessonTask::Tell(_) | LessonTask::Copy(_)) => self.outcome().is_none(),
            Some(LessonTask::Meet(_)) | None => false,
        }
    }

    /// Whether the answer is right, once it is whole: nothing while letters
    /// are still to come, and nothing for a letter to meet.
    pub fn outcome(&self) -> Option<bool> {
        let sent = match self.task()? {
            LessonTask::Meet(_) => return None,
            asked => asked.sent(),
        };
        (self.typed.chars().count() >= sent.chars().count()).then(|| self.typed == sent)
    }

    /// Type `letter`, if the lesson waits for one and has it. Says whether
    /// it was taken.
    pub fn type_letter(&mut self, letter: char) -> bool {
        let letter = letter.to_ascii_uppercase();
        let taken = self.takes_letters() && self.letters.contains(&letter);
        if taken {
            self.typed.push(letter);
        }
        taken
    }

    /// Take back the last letter typed, while the answer is not whole.
    pub fn delete(&mut self) {
        if self.takes_letters() {
            self.typed.pop();
        }
    }

    /// Go on to the next task, from a letter met or an answer given. A task
    /// still waiting for its answer stays.
    pub fn next(&mut self) {
        let Some(task) = self.task() else {
            return;
        };
        if let Some(correct) = self.outcome() {
            if let LessonTask::Copy(sent) = task {
                let sent = sent.clone();
                self.copied.push(GroupResult {
                    sent,
                    received: self.typed.clone(),
                    correct,
                });
            }
        } else if !matches!(task, LessonTask::Meet(_)) {
            return;
        }
        self.typed.clear();
        self.at += 1;
    }

    /// The groups copied, in the order they were sent.
    pub fn copied(&self) -> &[GroupResult] {
        &self.copied
    }

    /// How many of them were copied right.
    pub fn right(&self) -> usize {
        self.copied.iter().filter(|group| group.correct).count()
    }

    /// Whether they went well enough for one more letter: four in five.
    pub fn went_well(&self) -> bool {
        !self.copied.is_empty() && self.right() * 5 >= self.copied.len() * 4
    }
}

/// The letters to tell apart, in the order they are sent: every new letter
/// alike, and where there are others, as many of those as of the new.
fn tells(old: &[char], new: &[char], rng: &mut impl Rng) -> Vec<char> {
    let mut old = old.to_vec();
    shuffle(&mut old, rng);
    let new_ones = if old.is_empty() { TELLS } else { TELLS / 2 };
    let mut sent: Vec<char> = new.iter().copied().cycle().take(new_ones).collect();
    sent.extend(old.iter().copied().cycle().take(TELLS - new_ones));
    shuffle(&mut sent, rng);
    sent
}

/// `count` groups of `length` letters, each with one of the `new` in it and
/// none the same as the one before it, so an answer is never the last one
/// over again.
fn groups(
    letters: &[char],
    new: &[char],
    count: usize,
    length: usize,
    rng: &mut impl Rng,
) -> Vec<String> {
    let mut sent: Vec<String> = Vec::with_capacity(count);
    for _ in 0..count {
        let mut group: Vec<char> = (0..length).map(|_| letters[pick(letters, rng)]).collect();
        let kept = pick(&group, rng);
        group[kept] = new[pick(new, rng)];
        if sent
            .last()
            .is_some_and(|last| last.chars().eq(group.iter().copied()))
        {
            // Another letter beside the new one, which stays.
            let beside = (kept + 1) % length;
            let on = letters.iter().position(|ch| *ch == group[beside]);
            group[beside] = letters[(on.unwrap_or(0) + 1) % letters.len()];
        }
        sent.push(group.into_iter().collect());
    }
    sent
}

/// A place in `of`, each as likely.
fn pick(of: &[char], rng: &mut impl Rng) -> usize {
    rng.usize_in(0, of.len().saturating_sub(1))
}

fn shuffle(letters: &mut [char], rng: &mut impl Rng) {
    for at in (1..letters.len()).rev() {
        letters.swap(at, rng.usize_in(0, at));
    }
}

/// The first `count` letters to teach, in the learner's own unlock order:
/// the ones practice starts on too. Letters only, as a digit is five
/// elements long; an order with too few of them goes on with LCWO's.
pub fn lesson_letters(settings: &TrainingSettings, count: usize) -> Vec<char> {
    let mut letters: Vec<char> = Vec::with_capacity(count);
    for ch in settings.sequence().iter().chain(LCWO_SEQUENCE) {
        let ch = ch.to_ascii_uppercase();
        if letters.len() < count
            && ch.is_ascii_alphabetic()
            && morse_for(ch).is_some()
            && !letters.contains(&ch)
        {
            letters.push(ch);
        }
    }
    letters
}

/// What a lesson is sent with. Of the learner's own settings, `own`, only
/// the volume carries over.
pub fn lesson_settings(own: &TrainingSettings) -> TrainingSettings {
    let mut settings = TrainingSettings::default();
    sound_as_a_lesson(&mut settings);
    settings.band.master_volume = own.band.master_volume;
    settings
}

/// One speed, one pitch and one strength, keyed as a keyer keys, with
/// nothing on the band but the letters.
fn sound_as_a_lesson(settings: &mut TrainingSettings) {
    settings.playback.link_char_to_effective = false;
    for (which, value) in [
        (RangeSetting::CharWpm, CHAR_WPM),
        (RangeSetting::EffectiveWpm, GROUP_WPM),
        (RangeSetting::SideTone, TONE_HZ),
        (RangeSetting::Volume, VOLUME_MAX),
    ] {
        settings.set_range_linked(which, true);
        settings.set_range_min(which, value);
    }
    settings.playback.fist_variation = 0.0;
    settings.band.qsb_enabled = false;
    settings.band.qrn_enabled = false;
    settings.band.noise_enabled = false;
}

/// Practice as a lesson on `letters` letters leaves it, over the settings as
/// they ship: those letters, a level each after the first two, in a novice's
/// groups, sounding as the lesson did.
fn start_after(letters: usize) -> TrainingSettings {
    let mut settings = TrainingSettings::default();
    sound_as_a_lesson(&mut settings);
    Experience::Novice.apply(&mut settings);
    settings.set_char_set_mode(CharSetMode::Koch);
    let past_the_first = letters.saturating_sub(LESSON_LETTERS_FIRST);
    settings.set_active_level(crate::level::LEVEL_MIN + past_the_first as u32);
    settings
}

/// Put what [`start_after`] decides as it is in `from`: which characters are
/// sent, how many together, how fast, and how they sound. The switches that
/// would have the trainer vary any of it go with it. Every other setting
/// stays.
fn put_start(settings: &mut TrainingSettings, from: &TrainingSettings) {
    let (c, p, b) = (&from.curriculum, &from.playback, &from.band);
    settings.curriculum.char_set_mode = c.char_set_mode;
    settings.curriculum.level = c.level;
    settings.curriculum.min_group_size = c.min_group_size;
    settings.curriculum.max_group_size = c.max_group_size;
    settings.curriculum.link_group_size = c.link_group_size;
    settings.curriculum.adaptive_group_size = c.adaptive_group_size;
    settings.playback.char_wpm_min = p.char_wpm_min;
    settings.playback.char_wpm_max = p.char_wpm_max;
    settings.playback.link_char_wpm = p.link_char_wpm;
    settings.playback.effective_wpm_min = p.effective_wpm_min;
    settings.playback.effective_wpm_max = p.effective_wpm_max;
    settings.playback.link_effective_wpm = p.link_effective_wpm;
    settings.playback.link_char_to_effective = p.link_char_to_effective;
    settings.playback.adaptive_speed = p.adaptive_speed;
    settings.playback.fist_variation = p.fist_variation;
    settings.band.side_tone_min = b.side_tone_min;
    settings.band.side_tone_max = b.side_tone_max;
    settings.band.volume_min = b.volume_min;
    settings.band.volume_max = b.volume_max;
    settings.band.link_volume = b.link_volume;
    settings.band.qsb_enabled = b.qsb_enabled;
    settings.band.qrn_enabled = b.qrn_enabled;
    settings.band.noise_enabled = b.noise_enabled;
    settings.band.stations_min = b.stations_min;
    settings.band.stations_max = b.stations_max;
}

/// Whether `settings` hold everything [`put_start`] would put from `from`.
fn holds_start(settings: &TrainingSettings, from: &TrainingSettings) -> bool {
    let mut put = settings.clone();
    put_start(&mut put, from);
    put == *settings
}

/// Have practice start where a lesson on `letters` left off. Says whether it
/// did.
///
/// Only settings nobody has chosen are changed: all of what it sets has to
/// be as it ships, or as a lesson on fewer letters left it. One of them set
/// by hand, and all of them stay. So do they where the unlock order would
/// not bring in just these letters, as one that opens on digits.
pub fn start_from_lesson(settings: &mut TrainingSettings, letters: &[char]) -> bool {
    let unchosen = holds_start(settings, &TrainingSettings::default())
        || (LESSON_LETTERS_FIRST..letters.len())
            .any(|fewer| holds_start(settings, &start_after(fewer)));
    if !unchosen {
        return false;
    }
    let mut start = settings.clone();
    put_start(&mut start, &start_after(letters.len()));
    if compute_char_pool(&start) != letters {
        return false;
    }
    *settings = start;
    true
}

/// The letters practice starts on, while it is as a lesson left it
/// ([`start_from_lesson`]).
pub fn starts_from_lesson(settings: &TrainingSettings) -> Option<Vec<char>> {
    (LESSON_LETTERS_FIRST..=LESSON_LETTERS_MAX)
        .any(|count| holds_start(settings, &start_after(count)))
        .then(|| compute_char_pool(settings))
}

/// Put practice back to start as it ships, where a lesson has it start from
/// what it taught ([`start_from_lesson`]). Every other setting stays.
pub fn start_as_shipped(settings: &mut TrainingSettings) {
    if starts_from_lesson(settings).is_some() {
        put_start(settings, &TrainingSettings::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::SplitMix64;
    use crate::sequences::{PresetId, SequenceChoice};
    use crate::timing::resolve_station;

    fn first(seed: u64) -> Lesson {
        Lesson::first(&['K', 'M'], &mut SplitMix64::new(seed))
    }

    /// Answer what is asked, right or wrong, and go on.
    fn answer(lesson: &mut Lesson, right: bool) {
        let task = lesson.task().expect("a task").clone();
        if !matches!(task, LessonTask::Meet(_)) {
            let letters = lesson.letters().to_vec();
            for ch in task.sent().chars() {
                let other = letters.iter().copied().find(|other| *other != ch);
                assert!(lesson.type_letter(if right { ch } else { other.expect("another") }));
            }
            assert_eq!(lesson.outcome(), Some(right));
        }
        lesson.next();
    }

    #[test]
    fn it_goes_from_each_letter_alone_to_three_together() {
        for seed in 0..200 {
            let lesson = first(seed);
            assert_eq!(
                lesson.tasks[..2],
                [LessonTask::Meet('K'), LessonTask::Meet('M')]
            );
            let told: Vec<char> = lesson.tasks[2..8]
                .iter()
                .map(|task| match task {
                    LessonTask::Tell(letter) => *letter,
                    other => panic!("{other:?} among the letters to tell"),
                })
                .collect();
            for letter in ['K', 'M'] {
                assert_eq!(told.iter().filter(|ch| **ch == letter).count(), 3);
            }
            let lengths: Vec<usize> = lesson.tasks[8..]
                .iter()
                .map(|task| match task {
                    LessonTask::Copy(group) => group.len(),
                    other => panic!("{other:?} among the groups"),
                })
                .collect();
            assert_eq!(lengths, [2, 2, 2, 2, 2, 3, 3, 3]);
        }
    }

    #[test]
    fn no_group_is_the_one_before_it_over_again() {
        for seed in 0..500 {
            for letters in [
                &['K', 'M'][..],
                &['K', 'M', 'U'],
                &['K', 'M', 'U', 'R', 'E'],
            ] {
                let rng = &mut SplitMix64::new(seed);
                for lesson in [
                    Lesson::first(letters, rng),
                    Lesson::with_newest(letters, rng),
                ] {
                    let sent: Vec<String> = lesson.tasks.iter().map(LessonTask::sent).collect();
                    let groups: Vec<&String> = sent.iter().filter(|text| text.len() > 1).collect();
                    assert!(groups.windows(2).all(|two| two[0] != two[1]), "{groups:?}");
                }
            }
        }
    }

    /// One more letter: only it is met, half of what is asked is it, and it
    /// is in every group, with the letters before it still coming round.
    #[test]
    fn a_letter_added_is_met_and_then_comes_most() {
        for seed in 0..200 {
            let lesson = Lesson::with_newest(&['K', 'M', 'U'], &mut SplitMix64::new(seed));
            assert_eq!(lesson.tasks[0], LessonTask::Meet('U'));
            let told: String = lesson.tasks[1..7].iter().map(LessonTask::sent).collect();
            assert_eq!(told.matches('U').count(), 3, "{told}");
            assert!(told.contains('K') && told.contains('M'), "{told}");
            for task in &lesson.tasks[7..] {
                assert!(task.sent().contains('U'), "{task:?}");
            }
        }
    }

    /// A generator that hands back one number for ever still makes a
    /// lesson.
    #[test]
    fn it_never_hangs_on_a_generator_that_is_stuck() {
        struct Stuck(f64);
        impl Rng for Stuck {
            fn f64(&mut self) -> f64 {
                self.0
            }
        }
        for stuck in [0.0, 0.5, 1.0] {
            assert_eq!(first(1).tasks.len(), 16);
            let lesson = Lesson::first(&['K', 'M'], &mut Stuck(stuck));
            assert_eq!(lesson.tasks.len(), 16);
        }
        assert_eq!(Lesson::first(&[], &mut Stuck(0.0)).task(), None);
    }

    #[test]
    fn a_task_waits_for_its_whole_answer() {
        let mut lesson = first(7);
        assert!(!lesson.type_letter('K'), "a letter to meet takes no answer");
        lesson.next();
        lesson.next();
        let at = lesson.at();
        lesson.next();
        assert_eq!(lesson.at(), at, "went on unanswered");
        assert!(!lesson.type_letter('R'), "not a letter of this lesson");
        while lesson.task().is_some_and(|task| task.sent().len() < 2) {
            answer(&mut lesson, true);
        }
        assert!(lesson.type_letter('k'), "lower case is the letter too");
        assert_eq!((lesson.typed(), lesson.outcome()), ("K", None));
        lesson.delete();
        assert_eq!(lesson.typed(), "");
        for ch in lesson.task().expect("a group").sent().chars() {
            lesson.type_letter(ch);
        }
        assert_eq!(lesson.outcome(), Some(true));
        assert!(!lesson.type_letter('K'), "the answer is whole");
        lesson.delete();
        assert_eq!(lesson.typed().len(), 2, "and is not taken back");
    }

    #[test]
    fn it_counts_the_groups_and_not_the_letters() {
        let mut lesson = first(3);
        while lesson.task().is_some_and(|task| task.sent().len() < 2) {
            answer(&mut lesson, false);
        }
        assert!(lesson.copied().is_empty());
        for right in [true, true, false, true, true, true, true, true] {
            answer(&mut lesson, right);
        }
        assert_eq!(lesson.task(), None);
        assert_eq!((lesson.right(), lesson.copied().len()), (7, 8));
        assert!(lesson.went_well());
        assert_eq!(lesson.percent_done(), 100.0);
        lesson.next();
        assert_eq!(lesson.task(), None, "past its end");

        let mut lesson = first(3);
        while let Some(task) = lesson.task() {
            let right = task.sent().len() != 3;
            answer(&mut lesson, right);
        }
        assert_eq!(lesson.right(), 5);
        assert!(!lesson.went_well());
    }

    #[test]
    fn its_place_is_told_part_by_part() {
        let mut lesson = first(11);
        let mut places = Vec::new();
        while lesson.task().is_some() {
            places.push(lesson.place());
            answer(&mut lesson, true);
        }
        let mut expected = Vec::new();
        for count in [2, 6, 5, 3] {
            expected.extend((1..=count).map(|at| (at, count)));
        }
        assert_eq!(places, expected);
        assert_eq!(lesson.place(), (0, 0));
    }

    #[test]
    fn it_teaches_the_learners_own_order_letters_only() {
        let mut settings = TrainingSettings::default();
        assert_eq!(lesson_letters(&settings, 3), ['K', 'M', 'U']);
        settings.choose_sequence(SequenceChoice::Preset(PresetId::CwAcademy));
        assert_eq!(lesson_letters(&settings, 2), ['E', 'T']);
        settings.type_sequence("5T9");
        assert_eq!(
            lesson_letters(&settings, 3),
            ['T', 'K', 'M'],
            "too few letters of its own"
        );
    }

    /// Every send of a lesson is one voice, whatever the learner's settings
    /// are, and nothing but the volume is taken from them.
    #[test]
    fn it_is_sent_clean_whatever_the_settings() {
        let mut own = TrainingSettings::default();
        own.playback.char_wpm_max = 60.0;
        own.playback.fist_variation = 1.0;
        own.band.stations_max = 5;
        own.band.master_volume = 0.4;
        let before = own.clone();
        let settings = lesson_settings(&own);
        assert_eq!(own, before);
        assert_eq!(settings.clone().clamp(), settings, "out of bounds");
        assert_eq!(settings.band.master_volume, 0.4);
        assert_eq!(settings.band.stations_max, 1);
        assert!(!settings.band.noise_enabled);
        assert!(!settings.band.qsb_enabled && !settings.band.qrn_enabled);
        for seed in 0..20 {
            let voice = resolve_station(&settings, &mut SplitMix64::new(seed));
            assert_eq!((voice.char_wpm, voice.effective_wpm), (15.0, 10.0));
            assert_eq!((voice.tone_hz, voice.volume), (600.0, 1.0));
            assert_eq!((voice.weight, voice.dash_ratio), (1.0, 3.0));
        }
    }

    /// Practice after a lesson: its letters and no others, in twos, in the
    /// very voice the lesson had, on the preset the settings screen calls
    /// Novice. What it does not set stays, the session's length and the
    /// volume among it.
    #[test]
    fn practice_starts_where_the_lesson_left_off() {
        for (count, level) in [(2, 1), (3, 2), (5, 4)] {
            let mut own = TrainingSettings::default();
            own.curriculum.num_groups = 33;
            own.band.master_volume = 0.4;
            let letters = lesson_letters(&own, count);
            let mut settings = own.clone();
            assert_eq!(starts_from_lesson(&settings), None);
            assert!(start_from_lesson(&mut settings, &letters));
            assert_eq!(settings.clone().clamp(), settings, "out of bounds");
            assert_eq!(compute_char_pool(&settings), letters);
            assert_eq!(settings.active_level(), level);
            assert_eq!(starts_from_lesson(&settings), Some(letters));
            assert_eq!(Experience::of(&settings), Some(Experience::Novice));
            assert_eq!(settings.curriculum.num_groups, 33);
            let voice =
                |settings: &TrainingSettings| resolve_station(settings, &mut SplitMix64::new(9));
            assert_eq!(voice(&settings), voice(&lesson_settings(&own)));
            assert!(!settings.band.noise_enabled);
            assert!(!settings.band.qsb_enabled && !settings.band.qrn_enabled);

            start_as_shipped(&mut settings);
            assert_eq!(settings, own, "put back whole");
        }
    }

    /// Everything the start decides is put, so none of it is left behind
    /// half done, and what it is recognised by is all of it.
    #[test]
    fn a_start_is_put_whole() {
        for count in LESSON_LETTERS_FIRST..=LESSON_LETTERS_MAX {
            let mut settings = TrainingSettings::default();
            put_start(&mut settings, &start_after(count));
            assert_eq!(settings, start_after(count));
        }
    }

    /// A lesson with a letter more moves the start on; one with fewer, taken
    /// again, does not take it back.
    #[test]
    fn a_letter_added_moves_the_start_on_and_never_back() {
        let mut settings = TrainingSettings::default();
        assert!(start_from_lesson(&mut settings, &['K', 'M']));
        assert!(start_from_lesson(&mut settings, &['K', 'M', 'U']));
        assert_eq!(compute_char_pool(&settings), ['K', 'M', 'U']);
        let before = settings.clone();
        assert!(!start_from_lesson(&mut settings, &['K', 'M']));
        assert_eq!(settings, before);
    }

    /// One of the settings it would change set by hand, and it changes
    /// none; nor is a level reached or an order that opens on something
    /// else than letters lost to it.
    #[test]
    fn a_choice_of_the_learners_own_is_left_alone() {
        type Choice = fn(&mut TrainingSettings);
        let choices: [Choice; 9] = [
            |s| s.set_char_set_mode(CharSetMode::Callsign),
            |s| s.curriculum.level = 7,
            |s| s.set_range_max(RangeSetting::GroupSize, 5.0),
            |s| s.set_range_max(RangeSetting::CharWpm, 25.0),
            |s| s.playback.adaptive_speed = true,
            |s| s.set_range_min(RangeSetting::SideTone, 500.0),
            |s| s.band.noise_enabled = false,
            |s| s.set_range_max(RangeSetting::Stations, 3.0),
            |s| s.type_sequence("5TKM"),
        ];
        for (at, choose) in choices.into_iter().enumerate() {
            let mut settings = TrainingSettings::default();
            choose(&mut settings);
            let before = settings.clone();
            let letters = lesson_letters(&settings, 2);
            assert!(!start_from_lesson(&mut settings, &letters), "choice {at}");
            assert_eq!(settings, before, "choice {at}");
            start_as_shipped(&mut settings);
            assert_eq!(settings, before, "choice {at} put back unasked");
        }

        // An order of letters is no reason not to: it is what was taught.
        let mut settings = TrainingSettings::default();
        settings.choose_sequence(SequenceChoice::Preset(PresetId::CwAcademy));
        assert!(start_from_lesson(&mut settings, &['E', 'T']));
        assert_eq!(compute_char_pool(&settings), ['E', 'T']);
        // And a change made since is the learner's own.
        settings.set_range_min(RangeSetting::CharWpm, 20.0);
        assert_eq!(starts_from_lesson(&settings), None);
        assert!(!start_from_lesson(&mut settings, &['E', 'T', 'A']));
    }
}
