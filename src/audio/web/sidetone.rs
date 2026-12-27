//! The paddle's sidetone: one oscillator, gated along the keying envelope's
//! edge, each edge played a constant lead after the instant it was keyed
//! ([`SidetoneGate`]).

use std::cell::RefCell;
use std::rc::Rc;

use gloo_timers::callback::Interval;
use web_sys::{
    AudioContext, AudioContextState, AudioParam, GainNode, OscillatorNode, OscillatorType,
};

use super::param::ramp_to;
use super::reported_latency;
use crate::audio::ToneRequest;
use crate::audio::shape::{
    ClockWatch, GATE_RAMP_SEC, GateStep, SidetoneClocks, SidetoneGate, ToneShape,
};
use crate::audio::tone::SIDETONE_LEAD_MARGIN_SEC;

/// A browser renders this many frames at a time, at the least: nothing
/// scheduled sooner than one of them ahead of its clock is sure to play as
/// it was scheduled.
const RENDER_QUANTUM: f64 = 128.0;

/// How often the context's clock is read against the keyer's
/// ([`ClockWatch`]): in step with no buffer a device is likely to have, so
/// the readings fall all over its jumps.
const CLOCK_READ_MS: u32 = 37;

/// The sidetone's oscillator, its gate and its level, made the first time a
/// key asks for them and kept running, so a squeeze is a gain change, not
/// a node start.
#[derive(Default)]
pub struct Sidetone {
    running: Option<Nodes>,
    gate: SidetoneGate,
    /// The level last asked for, and the edge's shape.
    level: f32,
    shape: Option<ToneShape>,
    /// The context's clock, watched while the context is awake.
    watch: Option<Watch>,
}

/// The context's clock, read against the keyer's for as long as this lives.
struct Watch {
    clock: Rc<RefCell<ClockWatch>>,
    _reader: Interval,
}

impl Watch {
    fn start(ctx: &AudioContext) -> Self {
        let clock = Rc::new(RefCell::new(ClockWatch::default()));
        let reader = Interval::new(CLOCK_READ_MS, {
            let (clock, ctx) = (Rc::clone(&clock), ctx.clone());
            move || {
                if ctx.state() == AudioContextState::Running {
                    clock
                        .borrow_mut()
                        .read(performance_now_sec(), ctx.current_time());
                }
            }
        });
        Self {
            clock,
            _reader: reader,
        }
    }
}

struct Nodes {
    osc: OscillatorNode,
    gate: GainNode,
    level: GainNode,
}

impl Sidetone {
    /// Play `tone` into `into`: its level from now, and the gate opening or
    /// closing at the edge it was keyed for.
    pub fn set(
        &mut self,
        ctx: &AudioContext,
        into: &GainNode,
        tone: ToneRequest,
    ) -> Result<(), String> {
        if self.running.is_none() {
            self.running = Some(start(ctx, into)?);
        }
        let Some(nodes) = &self.running else {
            return Ok(());
        };
        let current = ctx.current_time();
        if tone.gain != self.level {
            // A volume moved, not a key: eased, as the receiver's gate is.
            ramp_to(
                &nodes.level.gain(),
                tone.gain,
                current,
                current + GATE_RAMP_SEC,
            );
            self.level = tone.gain;
        }
        let shape = ToneShape {
            rise_sec: f64::from(tone.rise_sec),
            smoothing: f64::from(tone.smoothing),
        };
        self.shape = Some(shape);
        let now = performance_now_sec();
        let watch = self.watch.get_or_insert_with(|| Watch::start(ctx));
        let clocks = clocks(ctx, Some(watch), now, current);
        if let Some((at, steps)) = self.gate.edge(tone.on, now - tone.ago_sec, clocks, shape) {
            if tone.on {
                let _ = nodes.osc.frequency().set_value_at_time(tone.hz, at);
            }
            play(&nodes.gate.gain(), at, &steps);
        }
        Ok(())
    }

    /// Close the gate as soon as it can be closed, along its edge.
    pub fn silence(&mut self, ctx: &AudioContext) {
        let (Some(nodes), Some(shape)) = (&self.running, self.shape) else {
            return;
        };
        let now = performance_now_sec();
        let clocks = clocks(ctx, self.watch.as_ref(), now, ctx.current_time());
        if let Some((at, steps)) = self.gate.edge(false, now, clocks, shape) {
            play(&nodes.gate.gain(), at, &steps);
        }
    }

    /// Whether nothing has been keyed for a while, so that what is keyed
    /// next begins afresh.
    pub fn is_quiet(&self) -> bool {
        self.gate.is_quiet(performance_now_sec())
    }

    /// The context is being put to sleep: its clock stops, and is watched
    /// anew from the next tone.
    pub fn sleep(&mut self) {
        self.watch = None;
    }
}

impl Drop for Sidetone {
    fn drop(&mut self) {
        if let Some(nodes) = self.running.take() {
            let _ = nodes.osc.stop();
        }
    }
}

/// The keyer's clock, which is the page's: `performance.now()`, in seconds.
fn performance_now_sec() -> f64 {
    web_sys::window()
        .and_then(|window| window.performance())
        .map_or(0.0, |performance| performance.now() / 1_000.0)
}

/// Where the keyer's clock, at `now`, and the context's, at `current`,
/// stand. How far ahead the context's runs is what the watch on it has
/// found; until it has, one device buffer past this reading. An edge is
/// meant to sound a quantum and the margin after that, so it is in hand
/// before the buffer it falls in is rendered.
fn clocks(ctx: &AudioContext, watch: Option<&Watch>, now: f64, current: f64) -> SidetoneClocks {
    let quantum = RENDER_QUANTUM / f64::from(ctx.sample_rate()).max(1.0);
    let read = current - now;
    let furthest = watch.and_then(|watch| {
        let mut clock = watch.clock.borrow_mut();
        clock.read(now, current);
        clock.furthest_ahead()
    });
    let ahead = furthest.map_or_else(
        || read + reported_latency(ctx, "baseLatency").max(quantum),
        |furthest| furthest.max(read),
    );
    SidetoneClocks {
        now,
        ahead,
        soonest: current + quantum,
        lead: quantum + SIDETONE_LEAD_MARGIN_SEC,
    }
}

/// Put `steps` on `param` from `at`, in place of whatever was to play from
/// then: their first finishes the line being drawn when they begin.
fn play(param: &AudioParam, at: f64, steps: &[GateStep]) {
    let _ = param.cancel_scheduled_values(at);
    for step in steps {
        let GateStep::Ramp(level, when) = *step;
        let _ = param.linear_ramp_to_value_at_time(level, when);
    }
}

fn start(ctx: &AudioContext, into: &GainNode) -> Result<Nodes, String> {
    let osc = ctx
        .create_oscillator()
        .map_err(|e| format!("live osc: {e:?}"))?;
    let gate = ctx.create_gain().map_err(|e| format!("live gain: {e:?}"))?;
    let level = ctx
        .create_gain()
        .map_err(|e| format!("live level: {e:?}"))?;
    osc.set_type(OscillatorType::Sine);
    let now = ctx.current_time();
    osc.frequency()
        .set_value_at_time(500.0, now)
        .map_err(|e| format!("live freq: {e:?}"))?;
    for gain in [&gate, &level] {
        gain.gain()
            .set_value_at_time(0.0, now)
            .map_err(|e| format!("live mute: {e:?}"))?;
    }
    osc.connect_with_audio_node(&gate)
        .map_err(|e| format!("live osc connect: {e:?}"))?;
    gate.connect_with_audio_node(&level)
        .map_err(|e| format!("live gate connect: {e:?}"))?;
    level
        .connect_with_audio_node(into)
        .map_err(|e| format!("live out: {e:?}"))?;
    osc.start().map_err(|e| format!("live start: {e:?}"))?;
    Ok(Nodes { osc, gate, level })
}
