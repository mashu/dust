//! QSOs between other stations, for the Listen screen: ragchews and
//! contests, one conversation after another until it is stopped, on the
//! sound the settings give everything else.
//!
//! Each conversation is written before its first send ([`cw_core::overhear`])
//! and played turn by turn as a contest run plays its turns, but that both
//! ends of it come through the receiver. This is not a session: nobody
//! answers, nothing is scored, stored or learned from.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use cw_core::{
    MonoMs, OverheardQsos, OverheardTurn, PlannedTransmission, QsoKind, Rng, Sampler, Sender,
    SplitMix64, StreamShow, TrainingSettings, Turn, overhear, plan_turn,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;

use super::{PAGE_OUT_OF_SIGHT_DRAWS_NOTHING, start_preview};
use crate::page_hidden::out_of_sight;
use crate::player::{AudioError, Lease, SendNews};
use crate::state::{AppCtx, Overheard, OverheardLine, OverheardWho, Preview};
use crate::time::{local_hour, mono_ms, seed_rng};

/// How many lines stay up for a glance back: a contest's last few QSOs, or
/// a long ragchew whole.
const LINES_KEPT: usize = 40;

/// How long the band is left to itself between one conversation and the
/// next, in milliseconds, as after tuning on to another.
const BETWEEN_MS: (f64, f64) = (2_500.0, 5_000.0);

/// How often lines held back while the page is out of sight ask whether it
/// is back, in milliseconds.
const LOOKS_AGAIN_MS: u32 = 1_000;

/// The Listen screen's QSOs between other stations, of what the settings
/// choose, until they are stopped. Asked for while they play, they go on to
/// another conversation at once.
pub fn start_overhearing(ctx: AppCtx) {
    let AppCtx {
        settings,
        mut overheard,
        ..
    } = ctx;
    let last = overheard.peek().as_ref().map(|heard| heard.kind);
    start_preview(ctx, Preview::Overheard, |lease, first| {
        overheard.set(None);
        // Its callers lean on the same weak characters a session's would.
        let sampler = ctx.sampler(&first, seed_rng());
        let board = Board::new(overheard, PAGE_OUT_OF_SIGHT_DRAWS_NOTHING);
        loop_qsos(lease, settings, sampler, board, last)
    });
}

/// Play one conversation after another until the lease ends, `last` having
/// been the one before: each of what the settings choose as it starts, and
/// on the settings as they are then.
async fn loop_qsos(
    lease: Lease,
    settings: Signal<TrainingSettings>,
    mut sampler: Sampler,
    board: Board,
    mut last: Option<QsoKind>,
) -> Result<(), AudioError> {
    let mut rng = SplitMix64::new(seed_rng());
    loop {
        let settings_now = settings.peek().clone().clamp();
        let kind = settings_now.playback.listen_qsos.next(last, &mut rng);
        last = Some(kind);
        let heard = overhear(rng.seed(), &settings_now, &mut sampler, kind, local_hour());
        play_conversation(&lease, settings, settings_now, heard, &board).await?;
        lease
            .sleep(rng.pick_in_range(BETWEEN_MS.0, BETWEEN_MS.1) as u32)
            .await?;
    }
}

/// Play `heard`, each turn after the quiet before it, on `sound`, showing
/// each send on `board` as `settings` ask when its turn starts.
async fn play_conversation(
    lease: &Lease,
    settings: Signal<TrainingSettings>,
    mut sound: TrainingSettings,
    heard: OverheardQsos,
    board: &Board,
) -> Result<(), AudioError> {
    // Each station's fading is in its tones, so the send itself has none.
    sound.band.qsb_enabled = false;
    board.begin(heard.kind);
    // Which start of a send may show its lines: a send tried again starts
    // its lines over, and one over leaves none for its timers to show.
    let showing = Rc::new(Cell::new(0u64));
    for overheard in &heard.turns {
        if overheard.quiet_ms > 0 {
            let quiet_ms = u32::try_from(overheard.quiet_ms).unwrap_or(u32::MAX);
            lease.sleep(quiet_ms).await?;
        }
        let Some(transcript) = overheard.turn.transcript() else {
            continue;
        };
        let plan = plan_turn(&overheard.turn, &sound);
        let show = settings.peek().playback.stream_show;
        let steps = steps_of(&overheard.turn, &plan, show);
        let sends: Rc<[OneSend]> = sends_of(&heard, overheard, board).into();
        let started = {
            let (lease, board, showing) = (lease.clone(), board.clone(), showing.clone());
            let (steps, sends) = (steps.clone(), sends.clone());
            move |news: SendNews<'_>| {
                let SendNews::Started(start) = news else {
                    return;
                };
                showing.set(showing.get() + 1);
                board.start_over(&sends);
                spawn_forever(show_steps(
                    lease.clone(),
                    board.clone(),
                    steps.clone(),
                    sends.clone(),
                    start.heard_at(),
                    (showing.clone(), showing.get()),
                ));
            }
        };
        let asked = lease.ask_to_send();
        lease
            .send_planned(asked, &plan, &transcript, &sound, None, started)
            .await?;
        // Whatever its timers have not come to yet.
        showing.set(showing.get() + 1);
        board.show_whole(&sends);
    }
    Ok(())
}

/// Take each of `steps` as it is heard, `heard_at` being when the first
/// sample of its turn is, for as long as `shows` is the start of the send
/// that may.
async fn show_steps(
    lease: Lease,
    board: Board,
    steps: Vec<Step>,
    sends: Rc<[OneSend]>,
    heard_at: MonoMs,
    shows: (Rc<Cell<u64>>, u64),
) {
    let (showing, mine) = shows;
    for step in steps {
        loop {
            let due = heard_at.plus(step.at_ms).since(MonoMs(mono_ms()));
            if due == 0 {
                break;
            }
            // Lines held back are looked at again meanwhile: an over of a
            // ragchew may have most of a minute to go.
            let waits = u32::try_from(due).unwrap_or(u32::MAX);
            let waits = if board.behind.get() {
                waits.min(LOOKS_AGAIN_MS)
            } else {
                waits
            };
            if lease.sleep(waits).await.is_err() || showing.get() != mine {
                return;
            }
            board.put_up();
        }
        if showing.get() != mine {
            return;
        }
        board.show(&sends[step.send], step.shown, step.sounding);
    }
}

/// One send of a turn, as its line needs it.
#[derive(Clone, Debug)]
struct OneSend {
    /// Its number, of every send played.
    number: u64,
    who: Sender,
    call: Option<String>,
    text: String,
    qso: u32,
}

/// The sends of `overheard`, a turn of `heard`, numbered on from those
/// `board` has had.
fn sends_of(heard: &OverheardQsos, overheard: &OverheardTurn, board: &Board) -> Vec<OneSend> {
    let segments = &overheard.turn.segments;
    let first = board.sends.get();
    board.sends.set(first + segments.len() as u64);
    segments
        .iter()
        .zip(&overheard.qsos)
        .zip(first..)
        .map(|((segment, qso), number)| OneSend {
            number,
            who: segment.who,
            call: heard.call_of(segment.who).map(str::to_string),
            text: segment.text.clone(),
            qso: *qso,
        })
        .collect()
}

/// One change to what shows of a turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    /// When it is due, in milliseconds after the turn is first heard.
    at_ms: u64,
    /// Which of the turn's sends it is of, by its place in it.
    send: usize,
    /// How much of its text shows from then, in bytes.
    shown: usize,
    /// Whether it is still being sent then.
    sounding: bool,
}

/// What shows of `turn`, played as `plan`, and when, as `show` has it: each
/// send once it is over, from the moment it starts, or each of its
/// characters just after it has sounded.
fn steps_of(turn: &Turn, plan: &PlannedTransmission, show: StreamShow) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    // Nobody in it is you, so the plan's others are its segments in order.
    for (send, (segment, sound)) in turn.segments.iter().zip(&plan.others).enumerate() {
        let (Some(first), Some(last)) = (sound.chars.first(), sound.chars.last()) else {
            continue;
        };
        let whole = segment.text.len();
        let mut step = |at_sec: f64, shown: usize, sounding: bool| {
            steps.push(Step {
                at_ms: (at_sec * 1_000.0).ceil() as u64,
                send,
                shown,
                sounding,
            });
        };
        match show {
            StreamShow::AfterGroup => {}
            StreamShow::FromTheStart => step(first.start_sec, whole, true),
            StreamShow::ByLetter => {
                for (span, next) in sound.chars.iter().zip(&sound.chars[1..]) {
                    let shown = segment.text[..next.at].trim_end().len();
                    step(span.end_sec, shown, true);
                }
            }
        }
        step(last.end_sec, whole, false);
    }
    steps.sort_by_key(|step| step.at_ms);
    steps
}

/// The lines heard, kept here and put up on the screen as they change: but
/// with `held_back`, not while the page is out of sight and would draw
/// nothing, when they go up together once it is back.
#[derive(Clone)]
struct Board {
    up: Signal<Option<Overheard>>,
    kept: Rc<RefCell<Kept>>,
    /// Something kept is not up yet.
    behind: Rc<Cell<bool>>,
    /// How many sends have been played or are about to be.
    sends: Rc<Cell<u64>>,
    held_back: bool,
}

/// What a [`Board`] keeps of the conversations heard.
#[derive(Default)]
struct Kept {
    /// Which conversation is on, counted from 1, and what it is.
    conversation: u32,
    kind: Option<QsoKind>,
    /// Who has been heard out in it, and so may be named as they start.
    heard_out: Vec<Sender>,
    lines: Vec<OverheardLine>,
}

impl Board {
    fn new(up: Signal<Option<Overheard>>, held_back: bool) -> Self {
        Self {
            up,
            kept: Rc::default(),
            behind: Rc::default(),
            sends: Rc::default(),
            held_back,
        }
    }

    /// Change what is kept, and put it up.
    fn change(&self, with: impl FnOnce(&mut Kept)) {
        with(&mut self.kept.borrow_mut());
        self.behind.set(true);
        self.put_up();
    }

    /// Put up what is not up yet, if the page is there to draw it.
    fn put_up(&self) {
        if !self.behind.get() || (self.held_back && out_of_sight()) {
            return;
        }
        let now = {
            let kept = self.kept.borrow();
            kept.kind.map(|kind| Overheard {
                kind,
                lines: kept.lines.clone(),
            })
        };
        self.behind.set(false);
        let mut up = self.up;
        up.set(now);
    }

    /// A conversation of `kind` begins, its stations not heard before.
    fn begin(&self, kind: QsoKind) {
        self.change(|kept| {
            kept.conversation += 1;
            kept.kind = Some(kind);
            kept.heard_out.clear();
        });
    }

    /// The turn `sends` make starts, or starts over: nothing of it shows.
    fn start_over(&self, sends: &[OneSend]) {
        let Some(first) = sends.first().map(|send| send.number) else {
            return;
        };
        if self
            .kept
            .borrow()
            .lines
            .iter()
            .any(|line| line.send >= first)
        {
            self.change(|kept| kept.lines.retain(|line| line.send < first));
        }
    }

    /// Show the first `shown` bytes of what `send` says.
    fn show(&self, send: &OneSend, shown: usize, sounding: bool) {
        self.change(|kept| kept.show(send, shown, sounding));
    }

    /// Show every one of `sends` whole, none of them sounding.
    fn show_whole(&self, sends: &[OneSend]) {
        self.change(|kept| {
            for send in sends {
                kept.show(send, send.text.len(), false);
            }
        });
    }
}

impl Kept {
    fn show(&mut self, send: &OneSend, shown: usize, sounding: bool) {
        let Some(kind) = self.kind else {
            return;
        };
        let whole = shown >= send.text.len();
        if whole && !self.heard_out.contains(&send.who) {
            self.heard_out.push(send.who);
        }
        let who = match &send.call {
            None => OverheardWho::Qrm,
            Some(call) if self.heard_out.contains(&send.who) => OverheardWho::Call(call.clone()),
            Some(_) => OverheardWho::NotYet,
        };
        let line = OverheardLine {
            send: send.number,
            who,
            calls_cq: send.who == Sender::Caller(0),
            text: send.text[..shown].to_string(),
            sounding,
            conversation: self.conversation,
            kind,
            qso: send.qso,
        };
        match self.lines.iter_mut().find(|held| held.send == send.number) {
            Some(held) => *held = line,
            None => self.lines.push(line),
        }
        let extra = self.lines.len().saturating_sub(LINES_KEPT);
        self.lines.drain(..extra);
    }
}

#[cfg(test)]
mod tests {
    use cw_core::{ContestKind, QsoChoice, morse_for};

    use super::*;
    use crate::audio::fake::{Recorder, Started};
    use crate::page_hidden::set_out_of_sight;
    use crate::testing::{Harness, Ui, run, test_settings};

    /// Settings that play `choice` fast, so a test has less to wait for.
    fn plays(choice: QsoChoice) -> TrainingSettings {
        let mut settings = test_settings();
        settings.playback.char_wpm_min = 45.0;
        settings.playback.char_wpm_max = 45.0;
        settings.playback.listen_qsos = choice;
        settings
    }

    /// The app on Listen's QSOs, on `settings`.
    fn listening(settings: TrainingSettings) -> (Ui, Rc<Recorder>) {
        let (mut ui, recorder) = Ui::app_with_settings(settings);
        ui.click("btn-listen-to-letters");
        ui.click("seg-qsos");
        (ui, recorder)
    }

    /// The lines the page shows: who each is under, and its text.
    fn lines(ui: &Ui) -> Vec<(String, String)> {
        let html = ui.html();
        let within = |line: &str, class: &str| {
            line.split_once(&format!("<span class=\"{class}\">"))
                .and_then(|(_, rest)| rest.split_once("</span>"))
                .map(|(text, _)| text.replace("<!--node-id-->", "").replace("<!--#-->", ""))
                .unwrap_or_default()
        };
        html.split("<li class=\"qso-line over-line")
            .skip(1)
            .map(|line| (within(line, "over-who"), within(line, "call")))
            .collect()
    }

    /// What each send had in it, in the order they went out.
    fn sent(starts: &[Started]) -> Vec<String> {
        starts
            .iter()
            .flat_map(|start| start.transcript.others.iter())
            .map(|other| other.text.clone())
            .collect()
    }

    /// How far into a send its last tone ends, in milliseconds.
    fn ends_ms(start: &Started) -> u64 {
        let tones = start.plan.others.iter().flat_map(|plan| &plan.events);
        let last = tones
            .map(|tone| tone.start_sec + tone.duration_sec)
            .fold(0.0, f64::max);
        (last * 1_000.0) as u64
    }

    /// A ragchew on Listen, whatever the character set: both stations
    /// through the receiver and none of it yours, each line under its call
    /// once it has been heard and not before, until Stop; and nothing kept.
    #[test]
    fn a_ragchew_is_overheard_line_by_line() {
        run(|| async {
            let (mut ui, recorder) = listening(plays(QsoChoice::Ragchew));
            assert!(ui.has("Two other stations"), "{}", ui.html());
            ui.click("btn-play-qsos");
            assert_eq!(recorder.starts().len(), 1, "the first CQ at once");
            assert!(ui.has(">Ragchew<"), "{}", ui.html());
            assert!(ui.has("Listening…"));
            let first = recorder.starts()[0].clone();
            ui.advance(ends_ms(&first).saturating_sub(100)).await;
            assert!(lines(&ui).is_empty(), "{:?}", lines(&ui));
            assert!(ui.run_until(1_000, |ui| lines(ui).len() == 1).await);
            assert!(ui.run_until(180_000, |ui| lines(ui).len() >= 4).await);
            let shown = lines(&ui);
            let starts = recorder.starts();
            for start in &starts {
                assert!(start.transcript.text.is_empty(), "none of it is yours");
                assert!(start.plan.wanted.events.is_empty());
                assert_eq!(start.plan.muted_until, None);
                assert_eq!(start.qsb, None, "each fades in its own tones");
                assert_eq!(start.plan.others.len(), 1, "one at a time");
            }
            assert_eq!(
                shown
                    .iter()
                    .map(|(_, text)| text.clone())
                    .collect::<Vec<_>>(),
                sent(&starts)[..shown.len()]
            );
            // Over and over, each under a call its own over has in it.
            let (one, two) = (&shown[0].0, &shown[1].0);
            assert_ne!(one, two);
            for (at, (who, text)) in shown.iter().enumerate() {
                assert_eq!(who, if at % 2 == 0 { one } else { two });
                assert!(text.contains(who.as_str()), "{who}: {text}");
            }
            ui.click("btn-stop");
            let played = recorder.starts().len();
            ui.advance(60_000).await;
            assert_eq!(recorder.starts().len(), played, "nothing more");
            assert!(ui.has("QSOs heard"));
            assert_eq!(lines(&ui)[..shown.len()], shown, "what was heard stays");
            assert!(!ui.has("over-line cq sounding"));
            assert!(ui.with_app(|ctx| ctx.sessions.peek().is_empty()));
            assert!(ui.store.load_sessions().is_empty());
            // Leaving the screen lets the lines go.
            ui.click("btn-listen-back");
            assert!(ui.with_app(|ctx| ctx.overheard.peek().is_none()));
        });
    }

    /// Every contest can be overheard, in any mode: three QSOs of a station
    /// that is not yours, then another station's, on and on.
    #[test]
    fn contests_are_overheard_one_station_after_another() {
        run(|| async {
            for kind in [ContestKind::Wpx, ContestKind::Pota, ContestKind::Sprint] {
                let (mut ui, recorder) = listening(plays(QsoChoice::Contest(kind)));
                ui.click("btn-play-qsos");
                assert!(ui.has(&format!(">{}<", kind.label())), "{}", ui.html());
                let again = ui
                    .run_until(400_000, |ui| {
                        ui.html().matches("class=\"over-begins").count() == 2
                    })
                    .await;
                assert!(again, "{kind:?}: {:?}", lines(&ui));
                let heard = ui.with_app(|ctx| ctx.overheard.peek().clone());
                let heard = heard.expect("QSOs heard");
                assert_eq!(heard.kind, QsoKind::Contest(kind));
                let first: Vec<&OverheardLine> = heard
                    .lines
                    .iter()
                    .filter(|line| line.conversation == 1)
                    .collect();
                assert_eq!(first.iter().map(|line| line.qso).max(), Some(3));
                let runs = |talk| {
                    heard
                        .lines
                        .iter()
                        .find(|line| line.conversation == talk && line.calls_cq)
                        .map(|line| line.who.clone())
                };
                assert_ne!(runs(1), runs(2), "{kind:?}: another station");
                assert!(recorder.starts().iter().all(|start| {
                    start.transcript.text.is_empty() && !start.plan.others.is_empty()
                }));
                ui.click("btn-stop");
            }
        });
    }

    /// Nobody has to ask for the next one: a mix goes on from ragchew to
    /// contest to the next with no press after Play.
    #[test]
    fn they_go_on_by_themselves_until_stopped() {
        run(|| async {
            let (mut ui, recorder) = listening(plays(QsoChoice::Mix));
            ui.click("btn-play-qsos");
            let mut kinds: Vec<(u32, QsoKind)> = Vec::new();
            while kinds.len() < 5 {
                let newest = ui.with_app(|ctx| {
                    let heard = ctx.overheard.peek();
                    let line = heard.as_ref().and_then(|heard| heard.lines.last());
                    line.map(|line| (line.conversation, line.kind))
                });
                if let Some(newest) = newest
                    && kinds.last() != Some(&newest)
                {
                    kinds.push(newest);
                }
                let sent = recorder.starts().len();
                let next = ui.run_until(120_000, |_| recorder.starts().len() > sent);
                assert!(next.await, "it went quiet after {kinds:?}");
            }
            let numbers: Vec<u32> = kinds.iter().map(|(number, _)| *number).collect();
            assert_eq!(numbers, [1, 2, 3, 4, 5], "one after another");
            assert!(
                kinds.windows(2).all(|two| two[0].1 != two[1].1),
                "{kinds:?}"
            );
            ui.click("btn-stop");
        });
    }

    /// Skip leaves the conversation on for another, of another kind in a
    /// mix; so does a choice the one on is not of, which is kept; and one
    /// it is of leaves it playing.
    #[test]
    fn another_choice_plays_at_once() {
        run(|| async {
            let (mut ui, recorder) = listening(plays(QsoChoice::Mix));
            let on = |ui: &mut Ui| {
                ui.with_app(|ctx| ctx.overheard.peek().as_ref().map(|heard| heard.kind))
            };
            ui.click("btn-play-qsos");
            for _ in 0..6 {
                let before = on(&mut ui);
                assert!(before.is_some());
                ui.click("btn-skip-qso");
                ui.advance(50).await;
                assert_ne!(on(&mut ui), before, "never the same twice");
            }
            ui.click("seg-contests");
            ui.click("pill-pota");
            ui.advance(50).await;
            assert_eq!(on(&mut ui), Some(QsoKind::Contest(ContestKind::Pota)));
            let pota = QsoChoice::Contest(ContestKind::Pota);
            let chosen = |ui: &mut Ui| ui.with_app(|ctx| ctx.settings.peek().playback.listen_qsos);
            assert_eq!(chosen(&mut ui), pota);
            let played = recorder.starts().len();
            ui.click("pill-any-contest");
            ui.click("seg-a-mix");
            ui.advance(50).await;
            assert_eq!(chosen(&mut ui), QsoChoice::Mix);
            assert_eq!(recorder.starts().len(), played, "it plays on");
            ui.click("seg-ragchews");
            ui.advance(50).await;
            assert_eq!(on(&mut ui), Some(QsoKind::Ragchew));
            let played = recorder.starts().len();
            ui.click("seg-long");
            ui.advance(50).await;
            assert_eq!(recorder.starts().len(), played + 1, "a long one instead");
            ui.click("btn-stop");
        });
    }

    /// The other side of Listen opens in silence, and what it plays puts
    /// the QSOs away.
    #[test]
    fn the_two_sides_of_listen_never_sound_together() {
        run(|| async {
            let (mut ui, recorder) = listening(plays(QsoChoice::Ragchew));
            ui.click("btn-play-qsos");
            ui.click("seg-characters-and-groups");
            assert!(ui.with_app(|ctx| *ctx.preview.peek() == Preview::Idle));
            assert!(ui.has("btn-stream-groups"), "{}", ui.html());
            assert!(!ui.has("btn-play-qsos"));
            let played = recorder.starts().len();
            ui.advance(30_000).await;
            assert_eq!(recorder.starts().len(), played);
            ui.click("btn-stream-groups");
            assert!(ui.with_app(|ctx| ctx.overheard.peek().is_none()));
            ui.click("seg-qsos");
            assert!(ui.with_app(|ctx| *ctx.preview.peek() == Preview::Idle));
            assert!(ui.has("btn-play-qsos"));
        });
    }

    /// Letter by letter, a line grows as it is heard, and its station is
    /// named only once it has been heard out: its label gave away the call
    /// still to be copied.
    #[test]
    fn letter_by_letter_names_nobody_before_their_call_is_heard() {
        run(|| async {
            let mut settings = plays(QsoChoice::Ragchew);
            settings.playback.stream_show = StreamShow::ByLetter;
            let (mut ui, recorder) = listening(settings);
            ui.click("btn-play-qsos");
            assert!(ui.run_until(5_000, |ui| !lines(ui).is_empty()).await);
            let whole = sent(&recorder.starts())[0].clone();
            let mut seen = Vec::new();
            while recorder.starts().len() < 3 {
                if let Some((who, text)) = lines(&ui).first().cloned()
                    && text != whole
                {
                    assert_eq!(who, "…", "{text}");
                    assert!(whole.starts_with(&text), "{text} of {whole}");
                    assert!(ui.has("over-line cq sounding"));
                    seen.push(text);
                }
                ui.advance(20).await;
            }
            seen.dedup();
            let letters = whole.chars().filter(|ch| *ch != ' ').count();
            assert_eq!(seen.len(), letters - 1, "one at a time: {seen:?}");
            // Heard once, it is named as it starts again.
            assert!(ui.run_until(5_000, |ui| lines(ui).len() == 3).await);
            assert_eq!(lines(&ui)[2].0, lines(&ui)[0].0);
            assert!(lines(&ui)[2].1.len() < 8, "only just begun");
            ui.click("btn-stop");
            assert!(!ui.has("sounding"), "nothing sounds once stopped");
        });
    }

    /// The steps of a turn with an answer in it: each send's own, in the
    /// order they are due, ending with it whole and no longer sounding.
    #[test]
    fn a_turns_steps_follow_its_sound() {
        let settings = plays(QsoChoice::Contest(ContestKind::Wpx)).clamp();
        let mut sampler = Sampler::new(&[], &settings, 7);
        let kind = QsoKind::Contest(ContestKind::Wpx);
        let heard = overhear(3, &settings, &mut sampler, kind, 12);
        for OverheardTurn { turn, .. } in &heard.turns {
            let plan = plan_turn(turn, &settings);
            for show in [
                StreamShow::AfterGroup,
                StreamShow::FromTheStart,
                StreamShow::ByLetter,
            ] {
                let steps = steps_of(turn, &plan, show);
                assert!(steps.windows(2).all(|two| two[0].at_ms <= two[1].at_ms));
                for (at, segment) in turn.segments.iter().enumerate() {
                    let its: Vec<Step> = steps
                        .iter()
                        .copied()
                        .filter(|step| step.send == at)
                        .collect();
                    let letters = segment.text.chars().filter(|ch| morse_for(*ch).is_some());
                    let expected = match show {
                        StreamShow::AfterGroup => 1,
                        StreamShow::FromTheStart => 2,
                        StreamShow::ByLetter => letters.count(),
                    };
                    assert_eq!(its.len(), expected, "{show:?}: {}", segment.text);
                    let last = its[its.len() - 1];
                    assert_eq!((last.shown, last.sounding), (segment.text.len(), false));
                    assert!(its[..its.len() - 1].iter().all(|step| step.sounding));
                    let ends = (segment.end_sec * 1_000.0) as u64;
                    assert!(last.at_ms.abs_diff(ends) < 250, "{last:?} against {ends}");
                }
            }
        }
    }

    /// Where a page out of sight draws nothing, nothing is put up for it to
    /// draw: what was heard meanwhile goes up once it is back. And a send
    /// tried again starts its line over.
    #[test]
    fn a_board_out_of_sight_waits_for_the_page() {
        run(|| async {
            let h = Harness::new();
            let up = h.in_app(|| Signal::new(None::<Overheard>));
            let board = Board::new(up, true);
            let send = |number, who, text: &str| OneSend {
                number,
                who: Sender::Caller(who),
                call: Some(format!("W{who}AW")),
                text: text.to_string(),
                qso: 1,
            };
            let texts = move || -> Vec<String> {
                let heard = up.peek();
                let lines = heard.iter().flat_map(|heard| &heard.lines);
                lines.map(|line| line.text.clone()).collect()
            };
            board.begin(QsoKind::Ragchew);
            board.show_whole(&[send(0, 0, "CQ DE W0AW K")]);
            assert_eq!(texts(), ["CQ DE W0AW K"]);
            set_out_of_sight(true);
            let answer = send(1, 1, "W0AW DE W1AW K");
            board.show(&answer, 7, true);
            board.show_whole(std::slice::from_ref(&answer));
            assert_eq!(texts(), ["CQ DE W0AW K"], "nothing to draw");
            assert!(board.behind.get());
            set_out_of_sight(false);
            board.put_up();
            assert_eq!(texts(), ["CQ DE W0AW K", "W0AW DE W1AW K"]);
            assert!(!board.behind.get());
            board.start_over(std::slice::from_ref(&answer));
            assert_eq!(texts(), ["CQ DE W0AW K"]);
            for number in 2..100 {
                board.show_whole(&[send(number, 0, "TU")]);
            }
            assert_eq!(texts().len(), LINES_KEPT, "no more than are kept");
        });
    }
}
