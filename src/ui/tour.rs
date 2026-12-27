//! The guided setup: the two settings that fit the trainer to a learner who
//! knows some Morse already, then a first group copied, one step at a time,
//! with the control to press pointed at on the page. Whoever is new to Morse
//! has the first lesson instead (src/ui/lesson.rs).
//!
//! It starts on Settings, with how fast to go and how many characters to
//! send, so the session after it is one worth keeping: it goes on when the
//! guide is done. Next and Back go to the screen their step is on, and the
//! steps of the session move on by themselves once they are done. Each move
//! knows whether the settings, or the session, show it made already. So the
//! guide follows whatever is done with the real controls: it ticks a move
//! off however it was made, and points at the next.
//!
//! Show me makes the moves still to make, one at a time and pointing at each
//! first, through the same calls the controls make: it picks a preset,
//! raises the level by one, presses Start training, and types the group it
//! heard into the box the way a keyed letter goes in.
//!
//! In Contest mode the guide is a run's: start one, then each part of the run
//! screen in turn, the clock to the way out, then discard the run. Next never
//! starts it, as a run's sound is not to come unasked: away from the run
//! screen, its steps point the way to Start contest instead.
//!
//! It points by the ids the controls carry ([`control_id`]), the run screen's
//! parts among them, in a style rule of its own.

use cw_core::{
    CharSetMode, ContestPhase, ContestView, Experience, GroupSession, SessionPhase,
    TrainingSettings, compute_char_pool,
};
use dioxus::core::Task;
use dioxus::prelude::*;

use crate::contest_runtime::refocus_run;
use crate::page::bring_into_sight;
use crate::session_runtime::{abort_run, start_session};
use crate::state::{AppCtx, Screen, Tour};
use crate::time::{POLL_MS, sleep_ms};
use crate::ui::discard::Discarded;
use crate::ui::paddle::PaddleKeys;
use crate::ui::widgets::{Icon, IconName, TOUCH_BUILD, control_id, html_bool, keep_focus};

/// How long Show me points at a control before it makes the move there.
const POINT_MS: u32 = 700;
/// How long a move it made stays in sight before it points at the next.
const SHOWN_MS: u32 = 500;
/// How long Show me spends on each letter it types.
const LETTER_MS: u32 = 250;

/// What a step goes by: the settings, the screen, what the learner has done
/// since the guide opened, the group a running session is on, and whether a
/// run is paused.
struct Seen<'a> {
    settings: &'a TrainingSettings,
    screen: Screen,
    tour: Tour,
    group: Option<usize>,
    paused: bool,
}

/// One thing to do, on one control.
#[derive(Clone, Copy, Debug)]
enum Move {
    /// Start a session.
    Start,
    /// Copy a group into its box.
    Answer,
    /// Leave the session, or the run, without keeping it.
    Discard,
    /// Start a contest run: by its own button, or Show me's press of it.
    StartRun,
    /// Pick one of the experience presets. Show me takes Intermediate.
    Pace,
    /// Raise the level past its first. Show me raises it by one.
    Level,
}

/// Whether any group of `session` has been answered: confirmed with
/// something typed, not let go by.
fn any_answered(session: &GroupSession) -> bool {
    (0..session.group_count())
        .filter_map(|index| session.group(index))
        .any(|group| group.confirmed() && !group.input().trim().is_empty())
}

impl Move {
    /// What it reads as on the guide.
    fn label(self) -> &'static str {
        match self {
            Self::Start => "Start training",
            Self::Answer => "Type the group",
            Self::Discard => "Discard",
            Self::StartRun => "Start contest",
            Self::Pace => "Your experience",
            Self::Level => "Your level",
        }
    }

    /// Whether it is made.
    fn done(self, seen: &Seen) -> bool {
        let settings = seen.settings;
        match self {
            Self::Start | Self::StartRun => seen.tour.started,
            Self::Answer => seen.tour.answered,
            Self::Discard => seen.tour.left,
            Self::Pace => Experience::of(settings).is_some(),
            Self::Level => {
                settings.curriculum.char_set_mode.levels() && settings.active_level() > 1
            }
        }
    }

    /// Make it, the way its control does.
    async fn make(self, ctx: AppCtx, keys: PaddleKeys) {
        let mut settings = ctx.settings;
        match self {
            Self::Start | Self::Discard => self.take_there(ctx),
            // Show me was asked to start it, and its sound with it.
            Self::StartRun => start_session(ctx),
            Self::Answer => copy_group(ctx, keys).await,
            Self::Pace => Experience::Intermediate.apply(&mut settings.write()),
            Self::Level => {
                let mut settings = settings.write();
                // A word list has no level: Koch has.
                if !settings.curriculum.char_set_mode.levels() {
                    settings.set_char_set_mode(CharSetMode::Koch);
                }
                let next = settings.active_level() + 1;
                settings.set_active_level(next);
            }
        }
    }

    /// Make a move that takes the learner somewhere, at once: what Next does
    /// for a step left undone, so the step after it is on the screen it
    /// expects. A group copied would have to wait for its send, so Next
    /// leaves that one to the learner, and nothing else needs doing. A run
    /// is left to the learner to start too: its callers would be sound
    /// nobody asked for, and the steps after point the way to it instead.
    fn take_there(self, ctx: AppCtx) {
        match self {
            Self::Start => start_session(ctx),
            Self::Discard => abort_run(ctx),
            _ => {}
        }
    }

    /// The ids of the controls it is made on, as their screen draws them now.
    fn targets(self, seen: &Seen) -> Vec<String> {
        match self {
            Self::Start | Self::StartRun => vec![control_id("btn", "start training")],
            // The box of the group being sent, which opens once it is.
            Self::Answer => seen
                .group
                .map(|index| format!("group-input-{index}"))
                .into_iter()
                .collect(),
            // Discard asks once more, and the Discard that confirms it
            // stands in its row.
            Self::Discard => vec![
                control_id("btn", "discard"),
                Discarded::Session.confirm_id(),
                Discarded::Run.confirm_id(),
            ],
            Self::Pace => vec![control_id("select", "experience")],
            // A level is offered once there are characters to learn: Koch
            // first.
            Self::Level if !seen.settings.curriculum.char_set_mode.levels() => {
                vec![control_id("seg", "Koch")]
            }
            Self::Level => vec!["field-level".to_string()],
        }
    }
}

/// A part of the run screen, which a step of the contest guide shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunPart {
    /// What the run is, its clock, the QSOs, the rate and your speed.
    Bar,
    /// What to do next, and what Enter sends.
    Hint,
    /// TX and RX.
    Air,
    /// The Call and Exchange fields.
    Fields,
    /// What the exchange reads as.
    Reading,
    /// The message keys, and the keypad where touch is how you type.
    Keys,
    /// The log.
    Log,
    /// Pause, End run and Discard.
    Actions,
}

impl RunPart {
    /// Whether a paused run draws it. What you type with, and the lines
    /// about what you type, give way to the paused card and its Resume.
    fn drawn_paused(self) -> bool {
        matches!(self, Self::Bar | Self::Log | Self::Actions)
    }

    /// The ids it is drawn with, the one to bring into sight first: where
    /// touch is how you type, the keypad before the keys left beside it,
    /// and elsewhere the keys, the keypad showing only on a touch screen.
    /// While the run is `paused`, a part it does not draw is pointed at by
    /// Resume, which brings it back.
    fn targets(self, paused: bool) -> Vec<String> {
        let run = |part| control_id("run", part);
        if paused && !self.drawn_paused() {
            return vec![control_id("btn", "resume")];
        }
        match self {
            Self::Bar => vec![run("bar")],
            Self::Hint => vec![run("hint")],
            Self::Air => vec![run("air")],
            Self::Fields => vec![run("fields")],
            Self::Reading => vec![run("reads")],
            Self::Keys if TOUCH_BUILD => vec!["keypad".to_string(), run("keys")],
            Self::Keys => vec![run("keys"), "keypad".to_string()],
            Self::Log => vec![run("log")],
            Self::Actions => vec![run("actions")],
        }
    }

    /// Whether what points at it is drawn near the head of the screen, where
    /// the guide, docked over the head of a session, would cover it: Resume
    /// is, at the top of a paused run's card.
    fn near_head(self, paused: bool) -> bool {
        (paused && !self.drawn_paused())
            || matches!(
                self,
                Self::Bar | Self::Hint | Self::Air | Self::Fields | Self::Reading
            )
    }
}

/// Type the group being answered into its box, a letter at a time, once the
/// box opens: the session sends the group first.
///
/// Only what the box is missing: a letter typed there already, by the
/// learner or by a Show me a pause cut short, is not typed again. Show me
/// used to type the whole group after it, and the box read `NN9XF` for
/// `N9XF`. A box holding something else is the learner's to put right.
async fn copy_group(ctx: AppCtx, keys: PaddleKeys) {
    // The group being answered, and what its box holds.
    let answering = move || {
        ctx.runtime
            .peek()
            .as_ref()
            .map(|session| match session.phase() {
                SessionPhase::AwaitingAnswer { index } => session.group(index).map(|group| {
                    let held = ctx
                        .answer
                        .waiting_for(index)
                        .unwrap_or_else(|| group.input().to_string());
                    (group.sent().to_string(), held)
                }),
                _ => None,
            })
    };
    loop {
        match answering() {
            // There is no session to answer in.
            None => return,
            Some(Some(_)) => break,
            Some(None) => sleep_ms(POLL_MS).await,
        }
    }
    // A moment to see the box open before it fills.
    sleep_ms(POINT_MS).await;
    // A box closed meanwhile, or complete, takes no more.
    while let Some(Some((sent, held))) = answering() {
        let Some(letter) = next_letter(&sent, &held) else {
            return;
        };
        if !keys.type_letter(letter) {
            return;
        }
        sleep_ms(LETTER_MS).await;
    }
}

/// The letter of `sent` a box holding `held` takes next, if it holds the
/// start of it and not all of it.
fn next_letter(sent: &str, held: &str) -> Option<char> {
    let mut want = sent.chars();
    for typed in held.chars() {
        if !want.next()?.eq_ignore_ascii_case(&typed) {
            return None;
        }
    }
    want.next()
}

/// Whether `step_move` is made, as the app stands now.
fn made_now(ctx: AppCtx, step_move: Move) -> bool {
    let settings = ctx.settings.peek();
    let seen = Seen {
        settings: &settings,
        screen: *ctx.screen.peek(),
        tour: ctx.tour.peek().unwrap_or_default(),
        group: ctx.runtime.peek().as_ref().map(GroupSession::current_group),
        paused: run_paused(ctx.contest.peek().as_ref()),
    };
    step_move.done(&seen)
}

/// Whether the run `view` shows, where there is one, is paused.
fn run_paused(view: Option<&ContestView>) -> bool {
    view.is_some_and(|view| matches!(view.phase, ContestPhase::Paused { .. }))
}

/// One stop on the guide.
struct Step {
    title: &'static str,
    text: &'static str,
    moves: &'static [Move],
    /// What it shows of the run screen, for a step with nothing to do but
    /// look.
    shows: Option<RunPart>,
    /// The screen its controls are on, where it has one of its own.
    screen: Option<Screen>,
    /// It moves on by itself once its moves are made, as making them takes
    /// the learner to where the next step is.
    moves_on: bool,
}

const STEPS: &[Step] = &[
    Step {
        title: "Your pace",
        text: "Experience sets how long the groups are and how fast they come. Pick the nearest to you: Intermediate suits most who know some letters.",
        moves: &[Move::Pace],
        shows: None,
        screen: Some(Screen::Settings),
        moves_on: false,
    },
    Step {
        title: "What you know",
        text: "Each level brings in one more character, or in Callsigns a harder kind of call. Raise it until what you are sent is what you know; from there the trainer adds the next as you copy well.",
        moves: &[Move::Level],
        shows: None,
        screen: Some(Screen::Settings),
        moves_on: false,
    },
    Step {
        title: "Start a session",
        text: "That is all the setting up. Press Start training: the trainer sends a group of characters, and you copy it by ear.",
        moves: &[Move::Start],
        shows: None,
        screen: Some(Screen::Home),
        moves_on: true,
    },
    Step {
        title: "Copy a group",
        text: "Listen to the group and type each character as you hear it, on the keypad or a keyboard; Space skips one you missed. Once you have started, it waits for you to finish.",
        moves: &[Move::Answer],
        shows: None,
        screen: Some(Screen::Training),
        moves_on: true,
    },
    Step {
        title: "All set",
        text: "That is the whole drill: hear a group, type it. End session keeps what you have copied, whenever you press it; Discard leaves without. The rest is on Settings, where the ⓘ on a card says what its options do.",
        moves: &[],
        shows: None,
        screen: Some(Screen::Training),
        moves_on: false,
    },
];

/// The guide in Contest mode: a run started, each part of its screen in
/// turn, and the run discarded. A run's screen has a keypad where touch is
/// how you type, and message keys elsewhere.
const CONTEST_STEPS: &[Step] = &[
    Step {
        title: "Start a run",
        text: "Press Start contest. Home first asks for anything your contest sends that is missing, such as your call. After the countdown your first CQ goes out by itself, and a station answers.",
        moves: &[Move::StartRun],
        shows: None,
        screen: Some(Screen::Home),
        moves_on: true,
    },
    Step {
        title: "The clock",
        text: "What you are running, and the clock against the run's length. Under the bar, the QSOs you have logged, your own speed, which − and + move, and in time your rate or pace.",
        moves: &[],
        shows: Some(RunPart::Bar),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "What Enter does",
        text: "This line says what to do next. Enter always sends what the QSO needs: CQ, the call you typed with your exchange, ? for what you missed, or TU, which logs the QSO.",
        moves: &[],
        shows: Some(RunPart::Hint),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "TX and RX",
        text: "TX is what is still to go of your message; RX counts the stations sending. A station still sending cannot hear you, so wait for it to finish. What they send is yours to copy by ear, unless Show copy is on.",
        moves: &[],
        shows: Some(RunPart::Air),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "Call and Exchange",
        text: if TOUCH_BUILD {
            "Type the call you hear, then what the station sends you. ␣\u{a0}Space moves between the two."
        } else {
            "Type the call you hear, then what the station sends you. Space moves between the two, and on the paddles, so does a word-length pause after a letter."
        },
        moves: &[],
        shows: Some(RunPart::Fields),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "Reads as",
        text: "How the exchange reads as you type it, field by field. While part of it cannot be read, Enter sends nothing: put it right first.",
        moves: &[],
        shows: Some(RunPart::Reading),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: if TOUCH_BUILD {
            "The keypad"
        } else {
            "Message keys"
        },
        text: if TOUCH_BUILD {
            "The keypad types into the field with the cursor, and ␣\u{a0}Space moves between the fields. Its big key sends what Enter would, and says what. CQ, ?\u{a0}Again and Wipe stay above it."
        } else {
            "Every message has a key and a button: F1\u{a0}CQ, F7\u{a0}?\u{a0}Again, Esc\u{a0}stops what you send. The buttons Enter would press now are lit. On a touch screen, a keypad shows; its big key sends what Enter would."
        },
        moves: &[],
        shows: Some(RunPart::Keys),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "The log",
        text: "Each QSO you log, newest first. Once the station is done with you, it says how the QSO checked: clean, or what you copied wrong.",
        moves: &[],
        shows: Some(RunPart::Log),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "Pause and end",
        text: "Pause stops the clock and the band, and so does leaving the app. End run keeps the run and shows its results, with both scores; Discard throws it away.",
        moves: &[],
        shows: Some(RunPart::Actions),
        screen: Some(Screen::Training),
        moves_on: false,
    },
    Step {
        title: "Discard the run",
        text: "That is the whole run screen. Press Discard, then Discard again, to leave without keeping this run.",
        moves: &[Move::Discard],
        shows: None,
        screen: Some(Screen::Training),
        moves_on: true,
    },
    Step {
        title: "All set",
        text: "Your call and exchange, the contest, and how the callers come are all on Settings. Every run you keep is under Stats → History, with its log. Start a run from Practice.",
        moves: &[],
        shows: None,
        screen: None,
        moves_on: false,
    },
];

/// The steps of the guide `tour` is: a contest run's, or the settings to
/// start from and the first session on them.
fn steps(tour: Tour) -> &'static [Step] {
    if tour.contest { CONTEST_STEPS } else { STEPS }
}

/// Whether every move of step `at` is made.
fn step_done(at: usize, seen: &Seen) -> bool {
    steps(seen.tour)
        .get(at)
        .is_some_and(|step| step.moves.iter().all(|step_move| step_move.done(seen)))
}

/// The move the guide points at: the one Show me is making, or else the
/// first still to make.
fn pointed(step: &Step, seen: &Seen, showing: Option<usize>) -> Option<usize> {
    showing.or_else(|| {
        step.moves
            .iter()
            .position(|step_move| !step_move.done(seen))
    })
}

/// The control that goes to `screen` from `from`, where there is one: its
/// nav button, or for the training screen, Start on the practice screen,
/// and the way to that from anywhere else.
fn way_to(screen: Screen, from: Screen) -> Option<String> {
    match screen {
        Screen::Home => Some(control_id("nav", "practice")),
        Screen::Settings => Some(control_id("nav", "settings")),
        Screen::Stats => Some(control_id("nav", "stats")),
        Screen::Training if from == Screen::Home => Some(control_id("btn", "start training")),
        Screen::Training => way_to(Screen::Home, from),
        Screen::Results | Screen::Listen | Screen::Lesson | Screen::Sending => None,
    }
}

/// The controls to point at for move `index` of `step`, or for a step with
/// nothing to do, the part of the run screen it shows: its own, on the
/// screen they are on, and from anywhere else the way to that screen.
fn aim(step: &Step, seen: &Seen, index: usize) -> Vec<String> {
    match (step.screen, step.shows) {
        (Some(screen), _) if screen != seen.screen => {
            way_to(screen, seen.screen).into_iter().collect()
        }
        (_, Some(part)) => part.targets(seen.paused),
        _ => step
            .moves
            .get(index)
            .map(|step_move| step_move.targets(seen))
            .unwrap_or_default(),
    }
}

/// What the learner has to do to see what `step` is about, where it is not
/// on the screen: a run, or a session, to start first, a paused run to
/// carry on, or a session to be done with, which keeps Settings out of
/// reach. The guide points the way, and this says why.
fn to_see(step: &Step, seen: &Seen) -> Option<&'static str> {
    if step.screen == Some(Screen::Settings) && seen.screen == Screen::Training {
        return Some("To see this, end the session first.");
    }
    let to_do = step.moves.iter().any(|step_move| !step_move.done(seen));
    if step.screen != Some(Screen::Training) || !(to_do || step.shows.is_some()) {
        return None;
    }
    let contest = seen.tour.contest;
    match seen.screen {
        Screen::Training => (seen.paused && step.shows.is_some_and(|part| !part.drawn_paused()))
            .then_some("To see this, resume the run."),
        Screen::Home if contest => Some("To see this, start a run: press Start contest."),
        Screen::Home => Some("To see this, start a session: press Start training."),
        _ if contest => Some("To see this, start a run from Practice."),
        _ => Some("To see this, start a session from Practice."),
    }
}

/// The characters groups are drawn from, for the step that sets how many:
/// the guide lies over the foot of the card on a phone, where the card
/// shows them. A word or a callsign is sent whole, as the card has it.
fn in_play(step: &Step, settings: &TrainingSettings) -> Option<String> {
    let whole = matches!(
        settings.curriculum.char_set_mode,
        CharSetMode::Words | CharSetMode::Callsign
    );
    let levels = step
        .moves
        .iter()
        .any(|step_move| matches!(step_move, Move::Level));
    (levels && !whole).then(|| {
        let each: Vec<String> = compute_char_pool(settings)
            .iter()
            .map(char::to_string)
            .collect();
        each.join(" ")
    })
}

/// The move Show me is making on step `at`, if it is making one there.
fn showing_on(showing: Option<(usize, usize)>, at: usize) -> Option<usize> {
    showing.filter(|(on, _)| *on == at).map(|(_, index)| index)
}

/// The rule that points at the controls `ids` name, those of them the page
/// draws. Its pulse is the stylesheet's.
fn pointer_css(ids: &[String]) -> String {
    if ids.is_empty() {
        return String::new();
    }
    let selectors: Vec<String> = ids.iter().map(|id| format!("#{id}")).collect();
    format!(
        "{} {{ outline: 2px solid var(--copper); outline-offset: 2px; animation: tour-ring 1.4s ease-in-out infinite; animation-timing-function: steps(6, jump-none); }}",
        selectors.join(", ")
    )
}

/// Open the guide at its start, on the screen its first step is on: Settings,
/// or in Contest mode the practice screen, where a run starts. From its
/// button in the header, or on a first launch by a learner who knows some
/// Morse already. A first launch is over once it has been opened, and nobody
/// is asked where to start again.
pub fn open(ctx: AppCtx) {
    if ctx.session_running() {
        return;
    }
    let now = Tour {
        contest: in_contest(&ctx.settings.peek()),
        ..Tour::default()
    };
    ctx.chose_a_start();
    let mut tour = ctx.tour;
    tour.set(Some(now));
    go_to_step(ctx, 0);
}

/// Whether the guide for `settings` is the contest run's.
fn in_contest(settings: &TrainingSettings) -> bool {
    settings.curriculum.char_set_mode == CharSetMode::Contest
}

/// Open the guide, or close it if it is open.
fn toggle(ctx: AppCtx) {
    let mut tour = ctx.tour;
    if tour.peek().is_some() {
        tour.set(None);
    } else {
        open(ctx);
    }
}

/// Move on from step `at`. A step that takes the learner somewhere, left
/// undone, is done on the way: Next on Start training starts the session.
/// A run is the exception, left to the learner to start
/// ([`Move::take_there`]).
///
/// A session or a run still going is discarded on the way to any step not
/// on the training screen, however it came to be going: the screen that
/// step is about cannot be reached while it is, and its nav is hidden.
fn next(ctx: AppCtx, at: usize) {
    let now = ctx.tour.peek().unwrap_or_default();
    let away = steps(now)
        .get(at + 1)
        .is_some_and(|step| step.screen != Some(Screen::Training));
    if away && ctx.session_running() {
        abort_run(ctx);
    }
    if let Some(step) = steps(now).get(at).filter(|step| step.moves_on) {
        for step_move in step.moves.iter().copied() {
            if !made_now(ctx, step_move) {
                step_move.take_there(ctx);
            }
        }
    }
    go_to_step(ctx, at + 1);
}

/// Go to step `at`, on the screen it is on where that is one to go to: the
/// training screen comes only with a session or a run, which the step points
/// the way to, and one going keeps the screen.
fn go_to_step(ctx: AppCtx, at: usize) {
    let mut tour = ctx.tour;
    let Some(now) = *tour.peek() else {
        return;
    };
    let screen = steps(now).get(at).and_then(|step| step.screen);
    let mut next = Tour { step: at, ..now };
    // One started and left before the guide asked for it is not the one it
    // asks for on the practice screen, which is still to start.
    if screen == Some(Screen::Home) && !ctx.session_running() {
        next = Tour {
            contest: now.contest,
            step: at,
            ..Tour::default()
        };
    }
    tour.set(Some(next));
    if let Some(to @ (Screen::Home | Screen::Settings)) = screen
        && *ctx.screen.peek() != to
    {
        ctx.go_to(to);
    }
}

/// The way in: a small button in the header.
#[component]
pub fn TourButton() -> Element {
    let ctx = use_context::<AppCtx>();
    let open = ctx.tour.read().is_some();
    rsx! {
        button {
            id: control_id("btn", "guided setup"),
            class: if open { "icon-btn on" } else { "icon-btn" },
            r#type: "button",
            title: "Guided setup",
            aria_label: "Guided setup",
            aria_pressed: open,
            onclick: move |_| toggle(ctx),
            Icon { name: IconName::Help }
        }
    }
}

/// The guide itself, docked above the nav, or during a session at the head
/// of the screen, or at its foot while it shows a run's head; and the rule
/// that points at the control it means.
#[component]
pub fn TourDock() -> Element {
    let ctx = use_context::<AppCtx>();
    let keys = use_context::<PaddleKeys>();
    let AppCtx {
        mut tour,
        settings,
        screen,
        runtime,
        ..
    } = ctx;
    // The move Show me is making, and the step it is making it on.
    let mut showing = use_signal(|| None::<(usize, usize)>);
    let mut player = use_signal(|| None::<Task>);
    let at = use_memo(move || tour().map(|now| now.step));
    let group = use_memo(move || runtime.read().as_ref().map(GroupSession::current_group));
    let answered = use_memo(move || runtime.read().as_ref().is_some_and(any_answered));
    let paused = use_memo(move || run_paused(ctx.contest.read().as_ref()));

    // The guide follows the mode: picking Contest while it is open, or
    // another mode from Contest, starts that mode's guide from its start.
    let contest = use_memo(move || in_contest(&settings.read()));
    use_effect(move || {
        let contest = contest();
        if tour.peek().is_some_and(|now| now.contest != contest) {
            tour.set(Some(Tour {
                contest,
                ..Tour::default()
            }));
        }
    });

    // Show me stops wherever the guide goes: another step, or away.
    use_effect(move || {
        let _ = at();
        if let Some(task) = player.write().take() {
            task.cancel();
        }
        showing.set(None);
    });

    // Follow what the learner does: a session started, a group answered in
    // it, the session left again. Each session, or run, is followed from
    // its start: one left before, without a group answered or before the
    // guide got to Discard, ticks off nothing for the next, which is still
    // to be left. A step that moves on by itself does so when it is done
    // there, and not when it is come back to done already.
    let mut last = use_hook(|| CopyValue::new(None::<(usize, bool)>));
    let mut on_training = use_hook(|| CopyValue::new(false));
    use_effect(move || {
        let (screen, answered, _) = (screen(), answered(), at());
        // The training screen comes only with a session or a run starting.
        let starting = screen == Screen::Training && !*on_training.peek();
        on_training.set(screen == Screen::Training);
        let Some(before) = *tour.peek() else {
            last.set(None);
            return;
        };
        let mut now = before;
        if starting {
            now.answered = false;
            now.left = false;
        }
        now.started |= screen == Screen::Training;
        now.answered |= now.started && answered;
        now.left |= now.started && screen != Screen::Training;
        let settings = settings.peek();
        let mut seen = Seen {
            settings: &settings,
            screen,
            tour: now,
            group: *group.peek(),
            paused: *paused.peek(),
        };
        let done = step_done(now.step, &seen);
        let moves_on = steps(now).get(now.step).is_some_and(|step| step.moves_on);
        if done && moves_on && *last.peek() == Some((now.step, false)) {
            now.step += 1;
            seen.tour = now;
        }
        last.set(Some((now.step, step_done(now.step, &seen))));
        if now != before {
            tour.set(Some(now));
        }
    });

    // What to bring into sight: the controls pointed at, or once every move
    // of the step is made, those of its first.
    let sight = use_memo(move || {
        let Some(now) = tour() else {
            return Vec::new();
        };
        let Some(step) = steps(now).get(now.step) else {
            return Vec::new();
        };
        let settings = settings.read();
        let seen = Seen {
            settings: &settings,
            screen: screen(),
            tour: now,
            group: group(),
            paused: paused(),
        };
        let shown = showing_on(showing(), now.step);
        let index = pointed(step, &seen, shown).unwrap_or_default();
        aim(step, &seen, index)
    });
    use_effect(move || {
        let ids = sight();
        if !ids.is_empty() {
            bring_into_sight(&ids);
        }
    });

    let Some(now) = tour() else {
        return rsx! {};
    };
    let at = now.step;
    let guide = steps(now);
    let Some(step) = guide.get(at) else {
        return rsx! {};
    };
    let screen_now = screen();
    let shown = showing_on(showing(), at);
    let paused_now = paused();
    let (chips, pointer, first, in_play) = {
        let settings = settings.read();
        let seen = Seen {
            settings: &settings,
            screen: screen_now,
            tour: now,
            group: group(),
            paused: paused_now,
        };
        let pointing = pointed(step, &seen, shown);
        let chips: Vec<(&'static str, &'static str)> = step
            .moves
            .iter()
            .enumerate()
            .map(|(index, step_move)| {
                let class = if step_move.done(&seen) {
                    "tour-move done"
                } else if pointing == Some(index) {
                    "tour-move next"
                } else {
                    "tour-move"
                };
                (step_move.label(), class)
            })
            .collect();
        // A step with nothing to do points at what it shows.
        let pointer = match pointing {
            Some(index) => pointer_css(&aim(step, &seen, index)),
            None if step.shows.is_some() => pointer_css(&aim(step, &seen, 0)),
            None => String::new(),
        };
        (
            chips,
            pointer,
            to_see(step, &seen),
            in_play(step, &settings),
        )
    };
    let all_made = chips.iter().all(|(_, class)| *class == "tour-move done");
    let last_step = at + 1 == guide.len();
    let total = guide.len();
    // A session has the foot of the screen: its answers, and the way out. A
    // step that shows what is drawn near its head docks at its foot instead,
    // clear of it, as a run's screen has no nav there either.
    let shows_head = step.shows.is_some_and(|part| part.near_head(paused_now));
    let dock_class = match screen_now {
        Screen::Training if shows_head => "tour-dock foot",
        Screen::Training => "tour-dock top",
        _ => "tour-dock",
    };
    // On the training screen a click on the guide leaves the cursor where
    // it is being typed, as the header's theme button does, and a press
    // hands a run's field the cursor back: Enter goes on sending or
    // answering, not pressing the guide's button again.
    let hold = move |e: MouseEvent| {
        if screen_now == Screen::Training {
            keep_focus(e);
        }
    };

    let show_me = move |_| {
        refocus_run(ctx);
        let task = spawn(async move {
            let moves = steps(now).get(at).map_or(&[][..], |step| step.moves);
            for (index, step_move) in moves.iter().copied().enumerate() {
                if made_now(ctx, step_move) {
                    continue;
                }
                showing.set(Some((at, index)));
                sleep_ms(POINT_MS).await;
                // The guide went elsewhere while it pointed.
                if (*tour.peek()).map(|now| now.step) != Some(at) {
                    return;
                }
                step_move.make(ctx, keys).await;
                sleep_ms(SHOWN_MS).await;
            }
            showing.set(None);
        });
        player.set(Some(task));
    };

    rsx! {
        div { class: dock_class,
            section { id: "tour-dock", class: "tour", aria_label: "Guided setup",
                div { class: "tour-head",
                    span { class: "eyebrow", "Guided setup · {at + 1} of {total}" }
                    button {
                        id: control_id("tour", "close"),
                        class: "icon-btn",
                        r#type: "button",
                        title: "Close the guided setup",
                        aria_label: "Close the guided setup",
                        onmousedown: hold,
                        onclick: move |_| {
                            tour.set(None);
                            refocus_run(ctx);
                        },
                        Icon { name: IconName::X }
                    }
                }
                div { aria_live: "polite",
                    h3 { class: "tour-title", "{step.title}" }
                    if let Some(first) = first {
                        p { class: "tour-first", "{first}" }
                    }
                    p { class: "tour-text", "{step.text}" }
                    if let Some(in_play) = in_play {
                        p { class: "tour-play",
                            "In play: "
                            span { class: "group-text tour-chars", "{in_play}" }
                        }
                    }
                }
                if !chips.is_empty() {
                    div { class: "tour-moves",
                        for (label, class) in chips {
                            span { class,
                                if class == "tour-move done" {
                                    Icon { name: IconName::Check }
                                }
                                "{label}"
                            }
                        }
                    }
                }
                div { class: "tour-actions",
                    button {
                        id: control_id("tour", "back"),
                        class: "btn btn-secondary btn-sm",
                        r#type: "button",
                        disabled: html_bool(at == 0),
                        onmousedown: hold,
                        onclick: move |_| {
                            go_to_step(ctx, at.saturating_sub(1));
                            refocus_run(ctx);
                        },
                        Icon { name: IconName::Back }
                        "Back"
                    }
                    if !step.moves.is_empty() {
                        button {
                            id: control_id("tour", "show me"),
                            class: "btn btn-secondary btn-sm",
                            r#type: "button",
                            disabled: html_bool(all_made || shown.is_some()),
                            onmousedown: hold,
                            onclick: show_me,
                            Icon { name: IconName::Play }
                            "Show me"
                        }
                    }
                    if last_step {
                        button {
                            id: control_id("tour", "start practising"),
                            class: "btn btn-primary btn-sm tour-next",
                            r#type: "button",
                            onmousedown: hold,
                            // A run keeps the screen, and its field the
                            // cursor.
                            onclick: move |_| {
                                tour.set(None);
                                ctx.go_to(Screen::Home);
                                refocus_run(ctx);
                            },
                            if screen_now == Screen::Training {
                                "Carry on"
                            } else {
                                "Start practising"
                            }
                        }
                    } else {
                        button {
                            id: control_id("tour", "next"),
                            class: if all_made { "btn btn-primary btn-sm tour-next" } else { "btn btn-secondary btn-sm tour-next" },
                            r#type: "button",
                            onmousedown: hold,
                            onclick: move |_| {
                                next(ctx, at);
                                refocus_run(ctx);
                            },
                            "Next"
                        }
                    }
                }
            }
            if !pointer.is_empty() {
                style { "{pointer}" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use cw_core::{CharSetMode, Experience, TrainingSettings, compute_char_pool};
    use dioxus::prelude::ReadableExt;

    use super::{CONTEST_STEPS, LETTER_MS, POINT_MS, SHOWN_MS, STEPS, next_letter, pointer_css};
    use crate::audio::fake::{Call, Recorder};
    use crate::persist::Store;
    use crate::persist::memory::MemoryStore;
    use crate::state::Screen;
    use crate::testing::{Ui, contest_settings, run, stored_session, test_settings};
    use crate::ui::widgets::TOUCH_BUILD;

    /// The guide's steps, by what each is about.
    const PACE: usize = 0;
    const LEVEL: usize = 1;
    const START: usize = 2;
    const COPY: usize = 3;
    const ALL_SET: usize = 4;

    /// Settings on which both of the guide's settings are still to make: a
    /// speed and a size no preset has, on the first level.
    fn needs_everything() -> TrainingSettings {
        let mut settings = test_settings();
        settings.curriculum.char_set_mode = CharSetMode::Koch;
        settings.curriculum.level = 1;
        settings.curriculum.min_group_size = 4;
        settings.curriculum.max_group_size = 4;
        settings.curriculum.link_group_size = true;
        settings.playback.char_wpm_min = 20.0;
        settings.playback.char_wpm_max = 20.0;
        settings.playback.link_char_wpm = true;
        settings.sync_effective_to_char();
        assert_eq!(Experience::of(&settings), None);
        settings
    }

    fn moves_made(ui: &Ui) -> usize {
        ui.html().matches("tour-move done").count()
    }

    /// Whether the guide shows step `at`.
    fn on_step(ui: &Ui, at: usize) -> bool {
        ui.has(&format!("Guided setup · {} of {}", at + 1, STEPS.len()))
    }

    /// Whether the guide shows step `at` of the contest guide.
    fn on_contest_step(ui: &Ui, at: usize) -> bool {
        ui.has(&format!(
            "Guided setup · {} of {}",
            at + 1,
            CONTEST_STEPS.len()
        ))
    }

    /// Whether nothing has sounded: no send, and no band.
    fn silent(recorder: &Recorder) -> bool {
        recorder
            .calls()
            .iter()
            .all(|call| !matches!(call, Call::Start(_) | Call::Band(_)))
    }

    /// Whether a session is going, kept or not yet.
    fn in_session(ui: &mut Ui) -> bool {
        ui.with_app(|ctx| ctx.session_running())
    }

    /// The guide open at step `at`, by Next.
    fn opened_at(settings: TrainingSettings, at: usize) -> (Ui, std::rc::Rc<Recorder>) {
        let (mut ui, recorder) = Ui::app_with_settings(settings);
        ui.click("btn-guided-setup");
        for _ in 0..at {
            ui.click("tour-next");
        }
        assert!(on_step(&ui, at), "{}", ui.html());
        (ui, recorder)
    }

    /// Type the group sent last into the first box, once it opens.
    async fn copy_group_by_hand(ui: &mut Ui, recorder: &Recorder) {
        assert!(ui.run_until(5_000, |ui| ui.has("Your turn")).await);
        let sent = recorder.texts().last().cloned().expect("a group was sent");
        ui.type_into("group-input-0", &sent);
    }

    /// The value the answer box for the first group shows.
    fn first_box(ui: &Ui) -> String {
        let tag = ui.input_tag("group-input-0");
        tag.split("value=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_default()
            .to_string()
    }

    /// The first launch opens the guide for a learner who says they know
    /// some Morse already, or who presses its button there instead, and only
    /// the first: the next launch waits for the button, which still opens it.
    #[test]
    fn a_first_launch_opens_the_guide_when_told_and_no_later_one_does() {
        run(|| async {
            let store = std::rc::Rc::new(MemoryStore::default());
            for way_in in ["btn-know-some-already", "btn-guided-setup"] {
                let store = std::rc::Rc::new(MemoryStore::default());
                let (mut ui, _recorder) = Ui::launch(store.clone());
                assert!(!ui.shows("tour-next"), "it opened before it was asked for");
                ui.click(way_in);
                assert!(on_step(&ui, PACE), "{way_in}: {}", ui.html());
                assert!(ui.has("#select-experience {"), "{}", ui.html());
                assert!(ui.shows("select-experience"), "it points at nothing");
                assert!(store.tutorial_done(), "{way_in} was not remembered");
            }
            let (mut ui, _recorder) = Ui::launch(store.clone());
            ui.click("btn-know-some-already");
            assert_eq!(ui.screen(), "settings");
            ui.click("tour-close");
            ui.click("nav-practice");
            assert!(ui.shows("btn-start-training"), "{}", ui.html());
            drop(ui);

            let (mut ui, _recorder) = Ui::launch(store);
            assert!(!ui.shows("tour-next"), "it opened by itself again");
            ui.click("btn-guided-setup");
            assert!(on_step(&ui, 0));
        });
    }

    /// An install from before the guide has practised already, so it is not
    /// new to the app: the guide waits to be asked, and once asked, it is
    /// remembered as seen.
    #[test]
    fn an_install_with_a_history_is_not_shown_the_guide_unasked() {
        run(|| async {
            let store = std::rc::Rc::new(MemoryStore::default());
            store.save_sessions(&[stored_session("2026-10-01", &[("KM", "KM")])]);
            let (mut ui, _recorder) = Ui::launch(store.clone());
            assert!(!ui.shows("tour-next"), "{}", ui.html());
            assert!(!store.tutorial_done());
            ui.click("btn-guided-setup");
            assert!(on_step(&ui, 0));
            assert!(store.tutorial_done());
        });
    }

    #[test]
    fn the_guide_opens_on_settings_and_closes_again() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(needs_everything());
            assert!(!ui.shows("tour-next"));
            ui.click("btn-guided-setup");
            assert_eq!(ui.screen(), "settings", "its first step is there");
            assert!(on_step(&ui, PACE));
            assert!(ui.has(STEPS[PACE].title));
            assert!(ui.input_tag("tour-back").contains("disabled"));
            assert!(ui.has("#select-experience {"), "{}", ui.html());
            ui.click("tour-close");
            assert!(!ui.shows("tour-next"));
            assert!(!ui.has("tour-ring"), "the pointer stayed up");
            // The header button opens it, and closes it again.
            ui.click("btn-guided-setup");
            assert!(ui.shows("tour-next"));
            ui.click("btn-guided-setup");
            assert!(!ui.shows("tour-next"));
        });
    }

    /// The guide followed by hand on the real controls, each one pointed at
    /// on the page: a preset, the level, Start training, and the group. The
    /// session it asked for is the learner's to go on with. A control
    /// renamed on its screen and not here would leave the guide pointing at
    /// nothing, and fails this.
    #[test]
    fn following_the_guide_by_hand_sets_the_trainer_up_and_goes_on_with_the_session() {
        run(|| async {
            let (mut ui, recorder) = Ui::app_with_settings(needs_everything());
            ui.click("btn-guided-setup");
            for (at, control, set) in [
                (PACE, "select-experience", "advanced"),
                (LEVEL, "field-level", "5"),
            ] {
                assert!(on_step(&ui, at), "{}", ui.html());
                assert_eq!(moves_made(&ui), 0, "{control} was ticked unset");
                assert!(ui.has(&format!("#{control} {{")), "{}", ui.html());
                assert!(ui.shows(control), "{control} is not on the page");
                ui.commit(control, set);
                assert_eq!(moves_made(&ui), 1, "{}", ui.html());
                assert!(!ui.has("tour-ring"), "it is made, and it still points");
                assert!(!ui.input_tag("tour-next").contains("secondary"));
                ui.click("tour-next");
            }
            assert_eq!(ui.screen(), "home", "Next goes where its step is");
            assert!(on_step(&ui, START), "{}", ui.html());
            assert!(ui.has("#btn-start-training {"), "{}", ui.html());
            ui.click("btn-start-training");
            assert_eq!(ui.screen(), "training");
            assert!(on_step(&ui, COPY), "{}", ui.html());
            assert!(
                ui.has("tour-dock top"),
                "the dock leaves a session its foot"
            );
            assert!(ui.has("#group-input-0 {"), "{}", ui.html());
            copy_group_by_hand(&mut ui, &recorder).await;
            assert!(
                ui.run_until(2_000, |ui| on_step(ui, ALL_SET)).await,
                "{}",
                ui.html()
            );
            assert!(ui.has("Carry on"), "{}", ui.html());
            ui.click("tour-start-practising");
            assert!(!ui.shows("tour-next"), "the guide stayed up");
            assert_eq!(ui.screen(), "training");
            assert!(in_session(&mut ui), "the guide took the session with it");
            let set = ui.store.load_settings();
            assert_eq!(Experience::of(&set), Some(Experience::Advanced));
            assert_eq!(set.active_level(), 5);
        });
    }

    #[test]
    fn show_me_on_every_step_sets_the_trainer_up_and_copies_a_group() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(needs_everything());
            ui.click("btn-guided-setup");
            for (at, step) in STEPS.iter().enumerate().take(ALL_SET) {
                assert!(on_step(&ui, at), "not on {}: {}", step.title, ui.html());
                ui.click("tour-show-me");
                if step.moves_on {
                    assert!(
                        ui.run_until(30_000, |ui| on_step(ui, at + 1)).await,
                        "{} did not move on: {}",
                        step.title,
                        ui.html()
                    );
                } else {
                    let budget = 3 * u64::from(POINT_MS + SHOWN_MS);
                    assert!(
                        ui.run_until(budget, |ui| moves_made(ui) == 1).await,
                        "{} was not shown: {}",
                        step.title,
                        ui.html()
                    );
                    ui.click("tour-next");
                }
            }
            assert!(ui.has("badge good"), "the group was not copied right");
            assert!(!ui.shows("tour-show-me"), "there is nothing left to show");
            let set = ui.store.load_settings();
            assert_eq!(Experience::of(&set), Some(Experience::Intermediate));
            assert_eq!(set.active_level(), 2, "one press of +");
        });
    }

    /// Show me copies the group into its box once it has been sent, a letter
    /// at a time, the way keyed letters go in, and gets it right.
    #[test]
    fn show_me_types_the_group_into_its_box_a_letter_at_a_time() {
        run(|| async {
            let (mut ui, recorder) = opened_at(needs_everything(), START);
            ui.click("btn-start-training");
            ui.click("tour-show-me");
            assert!(ui.run_until(5_000, |ui| ui.has("Your turn")).await);
            let sent = recorder.texts().first().cloned().expect("a group was sent");
            assert!(sent.chars().count() > 1, "{sent}");
            assert_eq!(first_box(&ui), "", "it typed before the box was in sight");
            let first: String = sent.chars().take(1).collect();
            assert!(
                ui.run_until(u64::from(3 * POINT_MS), |ui| first_box(ui) == first)
                    .await,
                "the first letter did not go in alone: {}",
                ui.html()
            );
            let budget = u64::from(LETTER_MS) * (sent.chars().count() as u64 + 8);
            assert!(ui.run_until(budget, |ui| on_step(ui, ALL_SET)).await);
            assert!(ui.has("badge good"), "the group was not copied right");
        });
    }

    /// Show me cut short by a pause, and pressed again once resumed, types
    /// only what the box is missing, and the group is copied right. It used
    /// to type the whole group after the letter already there.
    #[test]
    fn show_me_again_types_only_what_the_box_is_missing() {
        run(|| async {
            let (mut ui, recorder) = opened_at(needs_everything(), START);
            ui.click("btn-start-training");
            assert!(ui.run_until(5_000, |ui| ui.has("Your turn")).await);
            let sent = recorder.texts().first().cloned().expect("a group was sent");
            ui.click("tour-show-me");
            let first: String = sent.chars().take(1).collect();
            assert!(
                ui.run_until(u64::from(3 * POINT_MS), |ui| first_box(ui) == first)
                    .await
            );
            ui.with_app(|ctx| {
                crate::session_runtime::send_event(ctx, cw_core::SessionEvent::Pause)
            });
            ui.advance(u64::from(LETTER_MS) * 3).await;
            ui.click("btn-resume");
            ui.click("tour-show-me");
            let budget = u64::from(POINT_MS + LETTER_MS) * (sent.chars().count() as u64 + 8);
            assert!(
                ui.run_until(budget, |ui| on_step(ui, ALL_SET)).await,
                "{}",
                ui.html()
            );
            assert!(ui.has("badge good"), "not copied right: {}", ui.html());
        });
    }

    #[test]
    fn show_me_types_the_letters_a_box_is_missing() {
        assert_eq!(next_letter("N9XF", ""), Some('N'));
        assert_eq!(next_letter("N9XF", "N"), Some('9'));
        assert_eq!(next_letter("N9XF", "n9x"), Some('F'));
        assert_eq!(next_letter("N9XF", "N9XF"), None, "complete");
        assert_eq!(
            next_letter("N9XF", "NX"),
            None,
            "the learner's to put right"
        );
        assert_eq!(next_letter("N9XF", "N9XFF"), None);
    }

    /// Next alone goes from Settings to the practice screen, starts the
    /// session as its step asks, and leaves the group, and the session, to
    /// the learner: nothing is discarded, and closing the guide leaves the
    /// session going.
    #[test]
    fn next_walks_to_a_session_and_leaves_it_going() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(needs_everything());
            ui.click("btn-guided-setup");
            for (at, screen) in [
                (PACE, "settings"),
                (LEVEL, "settings"),
                (START, "home"),
                (COPY, "training"),
            ] {
                assert!(on_step(&ui, at), "it moved on twice: {}", ui.html());
                assert_eq!(ui.screen(), screen, "{}", STEPS[at].title);
                ui.click("tour-next");
            }
            assert!(on_step(&ui, ALL_SET), "{}", ui.html());
            assert_eq!(ui.screen(), "training");
            assert!(in_session(&mut ui), "Next discarded the session");
            ui.click("tour-start-practising");
            assert!(in_session(&mut ui), "closing the guide discarded it");
            assert_eq!(
                Experience::of(&ui.store.load_settings()),
                None,
                "Next set what it was not asked to"
            );
        });
    }

    /// The session ended under the last step, the guide's button goes back
    /// to Practice, and says so.
    #[test]
    fn the_session_ended_the_last_step_goes_back_to_practice() {
        run(|| async {
            let (mut ui, recorder) = opened_at(needs_everything(), START);
            ui.click("btn-start-training");
            copy_group_by_hand(&mut ui, &recorder).await;
            assert!(ui.run_until(2_000, |ui| on_step(ui, ALL_SET)).await);
            ui.click("btn-end-session");
            assert_eq!(ui.screen(), "results");
            assert!(on_step(&ui, ALL_SET), "{}", ui.html());
            assert!(ui.has("Start practising") && !ui.has("Carry on"));
            ui.click("tour-start-practising");
            assert_eq!(ui.screen(), "home");
            assert!(!ui.shows("tour-next"));
        });
    }

    /// A session left without a group answered, then started again, is
    /// followed afresh: the step on copying a group waits for one of the
    /// new session's, saying what to start to get there.
    #[test]
    fn a_session_started_again_is_followed_afresh() {
        run(|| async {
            let (mut ui, recorder) = opened_at(needs_everything(), START);
            ui.click("btn-start-training");
            assert!(on_step(&ui, COPY));
            ui.click("btn-discard");
            ui.click("btn-discard-session");
            assert_eq!(ui.screen(), "home");
            assert!(on_step(&ui, COPY), "{}", ui.html());
            assert!(ui.has("To see this, start a session: press Start training."));
            assert!(ui.has("#btn-start-training {"), "{}", ui.html());
            ui.click("btn-start-training");
            assert!(on_step(&ui, COPY), "{}", ui.html());
            copy_group_by_hand(&mut ui, &recorder).await;
            assert!(
                ui.run_until(2_000, |ui| on_step(ui, ALL_SET)).await,
                "{}",
                ui.html()
            );
        });
    }

    /// A session started and left while the guide was still on Settings is
    /// not the one it asks for later: Start training is still to press, and
    /// pressing it moves the guide on.
    #[test]
    fn a_session_before_it_was_asked_for_ticks_nothing_off() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(needs_everything());
            ui.click("btn-guided-setup");
            ui.click("nav-practice");
            ui.click("btn-start-training");
            ui.click("btn-discard");
            ui.click("btn-discard-session");
            for _ in PACE..START {
                ui.click("tour-next");
            }
            assert!(on_step(&ui, START), "{}", ui.html());
            assert_eq!(moves_made(&ui), 0, "it was ticked off: {}", ui.html());
            ui.click("btn-start-training");
            assert!(on_step(&ui, COPY), "{}", ui.html());
        });
    }

    /// A session started under a step on Settings keeps Settings out of
    /// reach, and the step says so. Next discards it on the way to the next
    /// step there.
    #[test]
    fn next_to_settings_discards_a_session_still_going() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(needs_everything());
            ui.click("btn-guided-setup");
            ui.click("nav-practice");
            ui.click("btn-start-training");
            assert_eq!(ui.screen(), "training");
            assert!(on_step(&ui, PACE), "{}", ui.html());
            assert!(ui.has("To see this, end the session first."));
            ui.click("tour-next");
            assert_eq!(ui.screen(), "settings");
            assert!(on_step(&ui, LEVEL), "{}", ui.html());
            assert!(!ui.has("tour-first"), "{}", ui.html());
            assert!(ui.store.load_sessions().is_empty(), "the session was kept");
        });
    }

    /// Back goes to the screen its step is on, as Next does, and a step
    /// come back to done already stays until Next is pressed.
    #[test]
    fn coming_back_to_a_step_done_already_stays_on_it() {
        run(|| async {
            let (mut ui, _recorder) = opened_at(needs_everything(), LEVEL);
            ui.commit("field-level", "3");
            ui.click("tour-next");
            assert_eq!(ui.screen(), "home");
            ui.click("tour-back");
            assert_eq!(ui.screen(), "settings");
            ui.advance(500).await;
            assert!(on_step(&ui, LEVEL), "{}", ui.html());
            assert_eq!(moves_made(&ui), 1, "the level is set");
            // Back from a session to the step that started it keeps both.
            ui.click("tour-next");
            ui.click("tour-next");
            ui.click("tour-back");
            ui.advance(500).await;
            assert!(on_step(&ui, START), "{}", ui.html());
            assert!(in_session(&mut ui));
            assert_eq!(moves_made(&ui), 1, "it is started");
        });
    }

    /// Away from the screen a step's controls are on, the guide points at
    /// the way there.
    #[test]
    fn away_from_its_screen_a_step_points_the_way_there() {
        run(|| async {
            let (mut ui, _recorder) = opened_at(needs_everything(), PACE);
            ui.click("nav-stats");
            assert!(ui.has("#nav-settings {"), "{}", ui.html());
            ui.click("nav-settings");
            assert!(ui.has("#select-experience {"), "{}", ui.html());
            for _ in PACE..START {
                ui.click("tour-next");
            }
            ui.click("nav-stats");
            assert!(ui.has("#nav-practice {"), "{}", ui.html());
        });
    }

    /// Show me points at a control before it makes the move there.
    #[test]
    fn show_me_points_at_each_control_before_it_makes_the_move() {
        run(|| async {
            let (mut ui, _recorder) = opened_at(needs_everything(), PACE);
            ui.click("tour-show-me");
            assert!(ui.input_tag("tour-show-me").contains("disabled"));
            assert!(ui.has("#select-experience {"));
            ui.advance(u64::from(POINT_MS) / 2).await;
            assert_eq!(moves_made(&ui), 0, "the preset was picked unseen");
            ui.advance(u64::from(POINT_MS)).await;
            assert_eq!(moves_made(&ui), 1, "{}", ui.html());
            assert!(!ui.input_tag("tour-next").contains("secondary"));
        });
    }

    /// Show me on the level is one press of its +: it stops there, and
    /// leaves a level already raised as it is. Whatever it did not reach
    /// before the guide went elsewhere is left too.
    #[test]
    fn show_me_raises_the_level_by_one_and_stops_when_the_guide_moves() {
        run(|| async {
            let (mut ui, _recorder) = opened_at(needs_everything(), LEVEL);
            ui.click("tour-show-me");
            ui.advance(5_000).await;
            assert_eq!(ui.stored_settings().await.active_level(), 2);
            assert!(ui.input_tag("tour-show-me").contains("disabled"));
            for away in ["tour-next", "tour-back", "tour-close"] {
                let (mut ui, _recorder) = opened_at(needs_everything(), LEVEL);
                ui.click("tour-show-me");
                assert!(ui.has("#field-level {"), "{away}");
                ui.click(away);
                ui.advance(5_000).await;
                let stored = ui.stored_settings().await;
                assert_eq!(stored.active_level(), 1, "after {away}");
                assert_eq!(Experience::of(&stored), None, "after {away}");
            }
        });
    }

    /// A word list has no level to raise, and its card shows none: in Words
    /// the level step points at Koch, and Show me picks it first.
    /// On the level's step the guide names the characters in play, as it
    /// covers the card's own on a phone, and they follow the level. Words
    /// and callsigns are sent whole, and no other step has them.
    #[test]
    fn the_level_step_names_the_characters_in_play() {
        run(|| async {
            let (mut ui, _recorder) = opened_at(needs_everything(), LEVEL);
            let named = |ui: &Ui| -> Option<String> {
                let html = ui.html();
                let (_, rest) = html.split_once("tour-chars\">")?;
                Some(rest.split('<').next()?.to_string())
            };
            let pool = |ui: &mut Ui| {
                ui.with_app(|ctx| {
                    let pool = compute_char_pool(&ctx.settings.peek());
                    pool.iter().map(char::to_string).collect::<Vec<_>>()
                })
            };
            let before = pool(&mut ui);
            assert_eq!(named(&ui), Some(before.join(" ")));
            ui.click("more-field-level");
            let after = pool(&mut ui);
            assert_eq!(after.len(), before.len() + 1);
            assert_eq!(named(&ui), Some(after.join(" ")));
            for whole in ["seg-callsigns", "seg-words"] {
                ui.click(whole);
                assert_eq!(named(&ui), None, "{whole}");
            }
            ui.click("tour-back");
            assert_eq!(named(&ui), None);
        });
    }

    #[test]
    fn in_words_the_level_step_picks_koch_first() {
        run(|| async {
            let mut settings = needs_everything();
            settings.curriculum.char_set_mode = CharSetMode::Words;
            let (mut ui, _recorder) = opened_at(settings, LEVEL);
            assert!(!ui.shows("field-level"), "{}", ui.html());
            assert!(ui.has("#seg-koch {"), "{}", ui.html());
            ui.click("tour-show-me");
            assert!(
                ui.run_until(10_000, |ui| moves_made(ui) == 1).await,
                "{}",
                ui.html()
            );
            let stored = ui.stored_settings().await;
            assert_eq!(stored.curriculum.char_set_mode, CharSetMode::Koch);
            assert!(ui.shows("field-level"));
        });
    }

    #[test]
    fn the_pointer_names_every_control_it_is_given() {
        let css = pointer_css(&["field-level".to_string(), "pill-koch".to_string()]);
        assert!(css.starts_with("#field-level, #pill-koch {"), "{css}");
        assert!(css.contains("animation: tour-ring"), "{css}");
        assert!(pointer_css(&[]).is_empty());
        assert!(
            include_str!("../../assets/styles.css").contains("@keyframes tour-ring"),
            "the pointer's pulse is the stylesheet's"
        );
    }

    /// Every move reads as what it does, and the guide asks for four.
    #[test]
    fn each_move_says_what_it_does() {
        let labels = |steps: &[super::Step]| -> Vec<&'static str> {
            steps
                .iter()
                .flat_map(|step| step.moves.iter().map(|step_move| step_move.label()))
                .collect()
        };
        assert_eq!(
            labels(STEPS),
            [
                "Your experience",
                "Your level",
                "Start training",
                "Type the group"
            ]
        );
        assert_eq!(labels(CONTEST_STEPS), ["Start contest", "Discard"]);
    }

    /// In Contest mode the header offers the guide, and it is a run's:
    /// Start contest, then each part of the run screen in turn, pointed at
    /// where it is drawn, the dock clear of it, then the run left by its own
    /// Discard, asked twice, and nothing kept. A part renamed on the run
    /// screen and not here would leave the guide pointing at nothing, and
    /// fails this in either build: where touch is how you type, the keypad.
    #[test]
    fn the_contest_guide_walks_the_run_screen_and_discards_the_run() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(contest_settings());
            assert!(ui.shows("btn-guided-setup"), "no guide in Contest");
            ui.click("btn-guided-setup");
            assert!(on_contest_step(&ui, 0), "{}", ui.html());
            assert!(ui.has(CONTEST_STEPS[0].title));
            assert!(ui.has("#btn-start-training {"), "{}", ui.html());
            ui.click("btn-start-training");
            assert_eq!(ui.screen(), "training");
            for (at, step) in CONTEST_STEPS.iter().enumerate() {
                let Some(part) = step.shows else {
                    continue;
                };
                assert!(
                    on_contest_step(&ui, at),
                    "not on {}: {}",
                    step.title,
                    ui.html()
                );
                assert!(ui.has(step.title), "{}", step.title);
                assert!(!ui.has("tour-first"), "{}: it is on the screen", step.title);
                let ids = part.targets(false);
                assert!(
                    ui.shows(&ids[0]),
                    "{}: no {} to bring into sight",
                    step.title,
                    ids[0]
                );
                assert!(
                    ui.has(&format!("#{} {{", ids.join(", #"))),
                    "{} does not point at {ids:?}: {}",
                    step.title,
                    ui.html()
                );
                let head = part.near_head(false);
                assert_eq!(ui.has("tour-dock foot"), head, "{}", step.title);
                assert_eq!(ui.has("tour-dock top"), !head, "{}", step.title);
                ui.click("tour-next");
            }
            let discard = CONTEST_STEPS.len() - 2;
            assert!(on_contest_step(&ui, discard), "{}", ui.html());
            assert!(
                ui.has("#btn-discard, #btn-discard-session, #btn-discard-run {"),
                "{}",
                ui.html()
            );
            ui.click("btn-discard");
            assert_eq!(ui.screen(), "training", "Discard asks once more");
            assert!(ui.shows("btn-discard-run"));
            ui.click("btn-discard-run");
            assert_eq!(ui.screen(), "home");
            assert!(on_contest_step(&ui, discard + 1), "{}", ui.html());
            assert!(ui.store.load_sessions().is_empty(), "the run was kept");
            ui.click("tour-start-practising");
            assert!(!ui.shows("tour-next"));
        });
    }

    /// A run ended before the guide got to Discard, then another started,
    /// is followed afresh: Discard is still to do, and Next there discards
    /// the run going. It used to be ticked off already, so Next went on
    /// past it, and Start practising closed the guide over the run.
    #[test]
    fn a_run_started_again_is_followed_afresh() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(contest_settings());
            ui.click("btn-guided-setup");
            ui.click("btn-start-training");
            assert!(on_contest_step(&ui, 1), "{}", ui.html());
            ui.click("btn-end-run");
            assert_ne!(ui.screen(), "training");
            if ui.screen() != "home" {
                ui.click("nav-practice");
            }
            ui.click("btn-start-training");
            assert_eq!(ui.screen(), "training");
            let discard = CONTEST_STEPS.len() - 2;
            for _ in 1..discard {
                ui.click("tour-next");
            }
            assert!(on_contest_step(&ui, discard), "{}", ui.html());
            assert_eq!(moves_made(&ui), 0, "Discard was ticked: {}", ui.html());
            ui.click("tour-next");
            assert_eq!(ui.screen(), "home", "Next left the run going");
            assert!(on_contest_step(&ui, discard + 1), "{}", ui.html());
            assert!(ui.with_app(|ctx| ctx.contest.peek().is_none()));
        });
    }

    /// The keys a run's screen shows are the keypad where touch is how you
    /// type, first, as its step's words say; elsewhere the message keys.
    #[test]
    fn the_keys_step_names_what_this_build_types_with() {
        let shows = |part| {
            CONTEST_STEPS
                .iter()
                .find(|step| step.shows == Some(part))
                .expect("a step for it")
        };
        let keys = shows(super::RunPart::Keys);
        let fields = shows(super::RunPart::Fields);
        let first = super::RunPart::Keys.targets(false)[0].clone();
        if TOUCH_BUILD {
            // The keypad's key, as it is labelled.
            assert_eq!((keys.title, first.as_str()), ("The keypad", "keypad"));
            assert!(keys.text.contains("␣\u{a0}Space"), "{}", keys.text);
            assert!(fields.text.contains("␣\u{a0}Space"), "{}", fields.text);
        } else {
            // The keyboard's space bar, no keypad's key.
            assert_eq!((keys.title, first.as_str()), ("Message keys", "run-keys"));
            assert!(keys.text.contains("F1\u{a0}CQ"), "{}", keys.text);
            assert!(fields.text.contains("Space"), "{}", fields.text);
            assert!(!fields.text.contains('␣'), "{}", fields.text);
        }
    }

    /// Next never starts a run, whose callers would be sound nobody asked
    /// for: it moves on, and the steps on the run screen point the way
    /// there, Start contest on Practice and Practice from anywhere else,
    /// each saying that a run shows what it is about. Nothing sounds from
    /// the first step to the last.
    #[test]
    fn next_never_starts_a_run() {
        run(|| async {
            let (mut ui, recorder) = Ui::app_with_settings(contest_settings());
            ui.click("btn-guided-setup");
            for (at, step) in CONTEST_STEPS
                .iter()
                .enumerate()
                .take(CONTEST_STEPS.len() - 1)
            {
                assert!(on_contest_step(&ui, at), "{}", ui.html());
                if step.screen.is_some() {
                    assert!(
                        ui.has("#btn-start-training {"),
                        "{}: {}",
                        step.title,
                        ui.html()
                    );
                }
                let away = step.screen == Some(Screen::Training);
                assert_eq!(
                    ui.has("To see this, start a run: press Start contest."),
                    away,
                    "{}",
                    step.title
                );
                ui.click("tour-next");
                ui.advance(500).await;
                assert_eq!(ui.screen(), "home", "{}", step.title);
            }
            assert!(on_contest_step(&ui, CONTEST_STEPS.len() - 1));
            assert!(ui.with_app(|ctx| ctx.contest.peek().is_none()));
            assert!(silent(&recorder), "{:?}", recorder.calls());
            ui.click("tour-back");
            ui.click("tour-back");
            ui.click("nav-stats");
            assert!(ui.has("#nav-practice {"), "{}", ui.html());
            assert!(
                ui.has("To see this, start a run from Practice."),
                "{}",
                ui.html()
            );
        });
    }

    /// On a paused run, the parts the paused card stands in for are pointed
    /// at by Resume, which brings them back, and their steps say so, the
    /// dock at the foot clear of it; the parts still drawn are pointed at
    /// as ever.
    #[test]
    fn on_a_paused_run_the_guide_points_at_resume() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(contest_settings());
            ui.click("btn-guided-setup");
            ui.click("btn-start-training");
            ui.click("btn-pause");
            assert!(ui.shows("btn-resume"), "{}", ui.html());
            for (at, step) in CONTEST_STEPS.iter().enumerate() {
                let Some(part) = step.shows else {
                    continue;
                };
                assert!(on_contest_step(&ui, at), "{}", ui.html());
                let hidden = !part.drawn_paused();
                let ids = part.targets(true);
                assert!(ui.shows(&ids[0]), "{}: no {}", step.title, ids[0]);
                assert_eq!(ids == ["btn-resume"], hidden, "{}", step.title);
                assert!(
                    ui.has(&format!("#{} {{", ids.join(", #"))),
                    "{}: {}",
                    step.title,
                    ui.html()
                );
                assert_eq!(
                    ui.has("To see this, resume the run."),
                    hidden,
                    "{}",
                    step.title
                );
                if hidden {
                    assert!(ui.has("tour-dock foot"), "{}", step.title);
                }
                ui.click("tour-next");
            }
            ui.click("btn-resume");
            ui.click("tour-back");
            assert!(ui.has("#run-actions {"), "{}", ui.html());
            ui.click("tour-back");
            assert!(ui.has("#run-log {"), "{}", ui.html());
            ui.click("tour-back");
            assert!(!ui.has("tour-first"), "{}", ui.html());
        });
    }

    /// Show me starts the run, as it was asked to, pointing at Start contest
    /// first; and on the Discard step it leaves the run without keeping it.
    #[test]
    fn show_me_starts_a_run_and_discards_it() {
        run(|| async {
            let (mut ui, recorder) = Ui::app_with_settings(contest_settings());
            ui.click("btn-guided-setup");
            ui.click("tour-show-me");
            assert_eq!(ui.screen(), "home", "it pressed before it pointed");
            assert!(
                ui.run_until(u64::from(3 * POINT_MS), |ui| on_contest_step(ui, 1))
                    .await,
                "{}",
                ui.html()
            );
            assert_eq!(ui.screen(), "training");
            assert!(!silent(&recorder), "the run it was asked to start");
            let discard = CONTEST_STEPS.len() - 2;
            for _ in 1..discard {
                ui.click("tour-next");
            }
            assert!(on_contest_step(&ui, discard), "{}", ui.html());
            ui.click("tour-show-me");
            assert!(
                ui.run_until(u64::from(3 * POINT_MS), |ui| on_contest_step(
                    ui,
                    discard + 1
                ))
                .await,
                "{}",
                ui.html()
            );
            assert_eq!(ui.screen(), "home");
            assert!(ui.store.load_sessions().is_empty(), "the run was kept");
        });
    }

    /// The guide follows the mode: picking Contest while it is open starts
    /// the contest guide from its start, and picking another mode the guide
    /// to a first session.
    #[test]
    fn picking_contest_or_leaving_it_starts_that_modes_guide() {
        run(|| async {
            let (mut ui, _recorder) = opened_at(test_settings(), LEVEL);
            ui.click("seg-contest");
            assert!(on_contest_step(&ui, 0), "{}", ui.html());
            assert!(ui.has("#nav-practice {"), "{}", ui.html());
            ui.click("seg-callsigns");
            assert!(on_step(&ui, 0), "{}", ui.html());
        });
    }

    /// On the run screen a click on the guide leaves the cursor in the
    /// run's field, and a press hands it back there, so Enter goes on
    /// sending rather than pressing the guide's button again. Elsewhere a
    /// click is a click.
    #[test]
    fn on_the_run_screen_the_guide_leaves_the_cursor_in_the_field() {
        run(|| async {
            let (mut ui, _recorder) = Ui::app_with_settings(contest_settings());
            ui.click("btn-guided-setup");
            assert!(ui.mouse_down("tour-next"), "on Practice a click is a click");
            ui.click("btn-start-training");
            for id in ["tour-back", "tour-next", "tour-close"] {
                assert!(!ui.mouse_down(id), "{id} took the cursor");
            }
            ui.take_focused();
            ui.click("tour-next");
            assert_eq!(ui.take_focused(), ["field-call"]);

            // A run started under the last step: Start practising closes
            // the guide over it, and the run keeps the cursor.
            let (mut ui, _recorder) = Ui::app_with_settings(contest_settings());
            ui.click("btn-guided-setup");
            for _ in 1..CONTEST_STEPS.len() {
                ui.click("tour-next");
            }
            assert!(ui.mouse_down("tour-start-practising"), "on Practice");
            ui.click("btn-start-training");
            assert!(
                !ui.mouse_down("tour-start-practising"),
                "it took the cursor"
            );
            ui.take_focused();
            ui.click("tour-start-practising");
            assert_eq!(ui.screen(), "training");
            assert!(!ui.shows("tour-next"), "the guide stayed open");
            assert_eq!(ui.take_focused(), ["field-call"]);
        });
    }
}
