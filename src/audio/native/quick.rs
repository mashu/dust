//! Android's quick stream: the paddle's sidetone a few hundredths of a
//! second sooner than an ordinary one plays it.
//!
//! Android has two ways to the speaker. The one an app is given unless it
//! asks passes through the system's mixer and buffers sized for music, and
//! what is keyed can be heard a tenth of a second late. The other is made
//! for instruments: a few milliseconds at a time, straight to the device
//! where the phone allows it. cpal has no way to ask for that one, so this
//! opens it through oboe, the library cpal plays by.
//!
//! It is given only at the rate the phone plays at itself ([`own_rate`]):
//! at another, the system converts what is played, on the slow way.

use oboe::{
    AudioOutputCallback, AudioOutputStreamSafe, AudioStream, AudioStreamAsync, AudioStreamBuilder,
    AudioStreamSafe, DataCallbackResult, DefaultStreamValues, PerformanceMode, SharingMode, Stereo,
};

use super::StreamWords;
use crate::audio::mixer::{Output, clock_sec};

/// How many of the device's bursts wait in its buffer to begin with: one
/// playing, and one behind it. Each time that runs dry, one more.
const BURSTS: i32 = 2;

/// The frames made room for before the stream starts, as the callback is
/// not to allocate: many times what this stream asks for at once.
const SCRATCH_FRAMES: usize = 4_096;

/// The quick stream, playing until it is dropped.
pub type Stream = AudioStreamAsync<oboe::Output, Speaker>;

/// What the stream calls for each burst.
pub struct Speaker {
    output: Output,
    words: StreamWords,
    /// One mono frame for each asked for, played on both sides.
    scratch: Vec<f32>,
    /// How often the buffer had run dry, as last counted.
    ran_dry: i32,
}

/// Open the quick stream at `rate`, playing `output`.
pub fn open(rate: u32, output: Output, words: StreamWords) -> Result<Stream, String> {
    // Before Android 8 the device's own burst has to be asked for; from
    // there on this does nothing. One that cannot say is played by a guess.
    let _ = DefaultStreamValues::init();
    let mut stream = AudioStreamBuilder::default()
        .set_output()
        .set_performance_mode(PerformanceMode::LowLatency)
        // To itself where the phone has it so, and shared where not.
        .set_sharing_mode(SharingMode::Exclusive)
        .set_sample_rate(i32::try_from(rate).map_err(|e| e.to_string())?)
        .set_format::<f32>()
        .set_channel_count::<Stereo>()
        .set_format_conversion_allowed(true)
        .set_channel_conversion_allowed(true)
        .set_callback(Speaker {
            output,
            words,
            scratch: vec![0.0; SCRATCH_FRAMES],
            ran_dry: 0,
        })
        .open_stream()
        .map_err(|e| format!("Quick stream: {e}"))?;
    let burst = stream.get_frames_per_burst();
    if burst > 0 {
        let _ = stream.set_buffer_size_in_frames(burst * BURSTS);
    }
    stream
        .start()
        .map_err(|e| format!("Quick stream start: {e}"))?;
    Ok(stream)
}

impl Speaker {
    /// Let one more burst wait in the buffer if it has run dry since this
    /// was last asked: a phone that cannot keep up with so little gets as
    /// much as it needs, and no more.
    fn keep_up(&mut self, stream: &mut dyn AudioOutputStreamSafe) {
        let Ok(ran_dry) = stream.get_xrun_count() else {
            return;
        };
        if ran_dry > self.ran_dry {
            let more = stream.get_buffer_size_in_frames() + stream.get_frames_per_burst();
            let _ = stream.set_buffer_size_in_frames(more);
        }
        self.ran_dry = ran_dry;
    }
}

impl AudioOutputCallback for Speaker {
    type FrameType = (f32, Stereo);

    /// Headphones pulled out end the stream, and the next thing to sound
    /// opens another.
    fn on_error_before_close(&mut self, _: &mut dyn AudioOutputStreamSafe, err: oboe::Error) {
        self.words.erred(&err.into());
    }

    fn on_audio_ready(
        &mut self,
        stream: &mut dyn AudioOutputStreamSafe,
        frames: &mut [(f32, f32)],
    ) -> DataCallbackResult {
        if !self.words.called(clock_sec()) {
            frames.fill((0.0, 0.0));
            return DataCallbackResult::Continue;
        }
        if self.scratch.len() < frames.len() {
            self.scratch.resize(frames.len(), 0.0);
        }
        let mono = &mut self.scratch[..frames.len()];
        // How far behind the speaker is goes unsaid, as for the ordinary
        // stream on Android.
        self.output.fill(mono, 0);
        for (frame, sample) in frames.iter_mut().zip(mono) {
            *frame = (*sample, *sample);
        }
        self.keep_up(stream);
        DataCallbackResult::Continue
    }
}

/// The rate the phone's own output runs at, if it says: `AudioManager`'s
/// `PROPERTY_OUTPUT_SAMPLE_RATE`.
pub fn own_rate() -> Option<u32> {
    use dioxus::mobile::wry::prelude::jni::objects::{JString, JValue};

    let rate = crate::jvm::with_activity(|env, activity| {
        let audio = env.new_string("audio")?;
        let manager = env
            .call_method(
                activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&audio)],
            )?
            .l()?;
        let name = env.new_string("android.media.property.OUTPUT_SAMPLE_RATE")?;
        let rate = env
            .call_method(
                &manager,
                "getProperty",
                "(Ljava/lang/String;)Ljava/lang/String;",
                &[JValue::Object(&name)],
            )?
            .l()?;
        if rate.is_null() {
            return Ok(None);
        }
        let rate: String = env.get_string(&JString::from(rate))?.into();
        Ok(Some(rate))
    })
    .ok()??;
    rate.parse().ok().filter(|rate| *rate > 0)
}
