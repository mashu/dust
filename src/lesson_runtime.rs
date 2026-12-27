//! Runs a lesson ([`cw_core::Lesson`]): what a press does to it, and what is
//! sent when.
//!
//! It plays as a preview does, not as a session: nothing it asks is timed,
//! kept or counted. The first lesson leaves the learner's settings unused,
//! their volume aside, and once it is over it leaves practice to start where
//! it left off, for a learner who has not practised yet nor chosen
//! otherwise. The later ones, on a character a level just brought in
//! ([`meet`]) and on what a session missed ([`practise_missed`]), change
//! nothing.

use cw_core::{
    LESSON_LETTERS_FIRST, LESSON_LETTERS_MAX, Lesson, LessonKind, LessonTask, Missed, SplitMix64,
    lesson_letters, start_as_shipped, start_from_lesson, to_meet,
};
use dioxus::prelude::*;

use crate::playback::start_lesson_send;
use crate::state::{AppCtx, Screen};
use crate::time::{seed_rng, sleep_ms};

/// The quiet before a task is sent, once it is on the screen: long enough to
/// see what is asked, and to be listening when it comes.
pub(crate) const BEFORE_SEND_MS: u32 = 700;

/// How long a right answer shows before the lesson goes on by itself. A
/// wrong one stays until Next, as there is something to hear again.
pub(crate) const RIGHT_SHOWS_MS: u32 = 1_100;

/// Open the first lesson at its start, with the guided setup closed. A
/// learner who opens it has chosen where to start, and is not asked again.
pub fn open(ctx: AppCtx) {
    if ctx.session_running() {
        return;
    }
    ctx.chose_a_start();
    let mut tour = ctx.tour;
    tour.set(None);
    come_from(ctx, Screen::Home);
    start(ctx, LESSON_LETTERS_FIRST);
}

/// On to the lesson's screen, which leads back to `from`.
fn come_from(mut ctx: AppCtx, from: Screen) {
    ctx.go_to(Screen::Lesson);
    ctx.lesson_from.set(from);
}

/// Meet the character a level just brought in ([`to_meet`]): heard and
/// named, told from what sounds like it, and copied in pairs, before it
/// comes in a group. At the speed of the last session, which the next one
/// will be near.
pub fn meet(ctx: AppCtx) {
    if ctx.session_running() {
        return;
    }
    let (found, speed) = {
        let sessions = ctx.sessions.peek();
        let last = sessions.last();
        (
            to_meet(&ctx.settings.peek(), &sessions),
            last.map(|last| (last.char_wpm, last.effective_wpm)),
        )
    };
    let Some((character, known)) = found else {
        return;
    };
    let from = *ctx.screen.peek();
    come_from(ctx, from);
    let mut rng = SplitMix64::new(seed_rng());
    set(ctx, Lesson::meet(character, &known, speed, &mut rng));
}

/// Practise what the session just finished missed.
pub fn practise_missed(ctx: AppCtx, missed: &Missed) {
    if ctx.session_running() {
        return;
    }
    let from = *ctx.screen.peek();
    come_from(ctx, from);
    set(
        ctx,
        Lesson::on_missed(missed, &mut SplitMix64::new(seed_rng())),
    );
}

/// Leave the lesson for the screen it was opened from.
pub fn leave(ctx: AppCtx) {
    let from = *ctx.lesson_from.peek();
    ctx.go_to(from);
}

/// Put `new` on the screen, and send what it asks first: from the press
/// itself, as a browser lets sound start only in one.
fn set(ctx: AppCtx, new: Lesson) {
    let mut lesson = ctx.lesson;
    lesson.set(Some(new));
    send(ctx, BEFORE_SEND_MS);
}

/// Start a first lesson on the first `count` letters. Past the first two,
/// only the last is new.
fn start(ctx: AppCtx, count: usize) {
    let letters = lesson_letters(&ctx.settings.peek(), count);
    let mut rng = SplitMix64::new(seed_rng());
    let new = if count > LESSON_LETTERS_FIRST {
        Lesson::with_newest(&letters, &mut rng)
    } else {
        Lesson::first(&letters, &mut rng)
    };
    set(ctx, new);
}

/// How many letters the lesson on screen is on.
fn count(ctx: AppCtx) -> usize {
    let lesson = ctx.lesson.peek();
    lesson
        .as_ref()
        .map_or(LESSON_LETTERS_FIRST, |lesson| lesson.letters().len())
}

/// The lesson over again, on the same letters: the same tasks, in another
/// order.
pub fn again(ctx: AppCtx) {
    let over = ctx.lesson.peek().clone();
    if let Some(over) = over {
        set(ctx, over.again(&mut SplitMix64::new(seed_rng())));
    }
}

/// The letter a first lesson after this one adds, while there is one to
/// add.
pub fn letter_to_add(ctx: AppCtx) -> Option<char> {
    let lesson = ctx.lesson.read();
    let lesson = lesson.as_ref()?;
    let count = lesson.letters().len();
    if lesson.kind() != LessonKind::First || count >= LESSON_LETTERS_MAX {
        return None;
    }
    lesson_letters(&ctx.settings.read(), count + 1)
        .get(count)
        .copied()
}

/// On to a lesson with one more letter.
pub fn add_letter(ctx: AppCtx) {
    start(ctx, (count(ctx) + 1).min(LESSON_LETTERS_MAX));
}

/// Send what the lesson asks about now, `after_ms` from now; once it is
/// over, nothing, and what was still sounding stops.
fn send(ctx: AppCtx, after_ms: u32) {
    let sent = {
        let lesson = ctx.lesson.peek();
        lesson.as_ref().and_then(Lesson::task).map(LessonTask::sent)
    };
    match sent {
        Some(text) => start_lesson_send(ctx, text, after_ms),
        None => ctx.stop_audio(),
    }
}

/// Send it again, at once, as often as asked.
pub fn hear(ctx: AppCtx) {
    send(ctx, 0);
}

/// Go on to the next task, and send it. A task still waiting for its answer
/// stays, and so does what is sounding.
pub fn next(ctx: AppCtx) {
    let mut lesson = ctx.lesson;
    let went_on = lesson.with_mut(|lesson| {
        lesson.as_mut().is_some_and(|lesson| {
            let at = lesson.at();
            lesson.next();
            lesson.at() != at
        })
    });
    if went_on {
        if lesson.peek().as_ref().is_some_and(|on| on.task().is_none()) {
            ease_practice(ctx);
        }
        send(ctx, BEFORE_SEND_MS);
    }
}

/// Have practice start where the lesson just over left off: the settings as
/// they ship would follow two slow, clean letters with digits, twice the
/// speed and a band of noise. As the lesson ends, and not as it is left, so
/// that an app closed on its last screen opens on it too.
///
/// Before a first session only, as after one the level is practice's own to
/// move, and only over settings nobody has chosen ([`start_from_lesson`]).
fn ease_practice(ctx: AppCtx) {
    if *ctx.standard_start.peek() || !ctx.sessions.peek().is_empty() {
        return;
    }
    let letters = {
        let lesson = ctx.lesson.peek();
        lesson
            .as_ref()
            .filter(|on| on.kind() == LessonKind::First)
            .map(|on| on.letters().to_vec())
    };
    let Some(letters) = letters else {
        return;
    };
    let mut start = ctx.settings.peek().clone();
    if start_from_lesson(&mut start, &letters) {
        let mut settings = ctx.settings;
        settings.set(start);
    }
}

/// Practice on its standard settings after all, and left on them by every
/// lesson from here on.
pub fn use_standard_start(ctx: AppCtx) {
    let (mut settings, mut standard_start) = (ctx.settings, ctx.standard_start);
    start_as_shipped(&mut settings.write());
    standard_start.set(true);
}

/// Take back the last letter of an answer not whole yet.
pub fn delete(ctx: AppCtx) {
    let mut lesson = ctx.lesson;
    if let Some(lesson) = lesson.write().as_mut() {
        lesson.delete();
    }
}

/// Answer with `letter`. The one that makes the answer whole has it looked
/// at: right, and the lesson goes on in a moment; wrong, and what was sent
/// is sent again, now that the screen shows it.
pub fn type_letter(ctx: AppCtx, letter: char) {
    let mut lesson = ctx.lesson;
    let answered = lesson.with_mut(|lesson| {
        let lesson = lesson.as_mut()?;
        lesson
            .type_letter(letter)
            .then(|| Some((lesson.at(), lesson.outcome()?)))
            .flatten()
    });
    match answered {
        Some((at, true)) => {
            // The screen's, so it goes with it. Next may have been pressed
            // meanwhile, or the lesson started over: only the answer that is
            // still up is gone on from.
            spawn(async move {
                sleep_ms(RIGHT_SHOWS_MS).await;
                let still_up = lesson
                    .peek()
                    .as_ref()
                    .is_some_and(|lesson| lesson.at() == at && lesson.outcome() == Some(true));
                if still_up {
                    next(ctx);
                }
            });
        }
        Some((_, false)) => send(ctx, BEFORE_SEND_MS),
        None => {}
    }
}
