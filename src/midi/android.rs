//! Android's MIDI, through its Java, which every version the app runs on has
//! (android/MainActivity.kt). The activity opens each device as it is
//! plugged in and queues what they send. A thread of the app's own waits on
//! that queue, so a paddle is heard as it closes, and nothing in Java calls
//! into Rust.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cw_core::MidiStream;
use dioxus::core::{Task, spawn_forever};
use dioxus::mobile::wry::prelude::jni;
use dioxus::prelude::Callback;
use jni::objects::{JByteArray, JString, JValue};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{MidiDevices, MidiNews, MidiRefusal};
use crate::jvm::with_activity;

/// How long one wait on the queue is: no message is held up by it, only the
/// look at whether anybody listens still.
const WAIT_MS: i64 = 1_000;

/// The devices listened to, until this is dropped.
pub struct Listening {
    stopped: Arc<AtomicBool>,
    hearing: Task,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.hearing.cancel();
    }
}

/// Android asks the user nothing about a MIDI device.
pub async fn asks_first() -> bool {
    false
}

/// Listen to every device there is, and to each that comes. `news` is
/// called on the app's own thread.
pub fn listen(news: Callback<MidiNews>) -> Listening {
    let (sender, receiver) = unbounded_channel();
    let stopped = Arc::new(AtomicBool::new(false));
    let waits = {
        let (sender, stopped) = (sender.clone(), stopped.clone());
        std::thread::Builder::new()
            .name("midi".into())
            .spawn(move || wait(&sender, &stopped))
    };
    if waits.is_err() {
        // Refused only once nobody listens any more, here as below.
        let _ = sender.send(MidiNews::Refused(MidiRefusal::Failed));
    }
    let hearing = spawn_forever(hear(receiver, news));
    Listening { stopped, hearing }
}

async fn hear(mut heard: UnboundedReceiver<MidiNews>, news: Callback<MidiNews>) {
    while let Some(each) = heard.recv().await {
        news.call(each);
    }
}

/// Wait on what the activity queues, until the listening stops.
fn wait(sender: &UnboundedSender<MidiNews>, stopped: &AtomicBool) {
    let refused = match start() {
        Ok(Some(id)) => {
            let done = queued(id, sender, stopped);
            stop(id);
            done.err().map(|_| MidiRefusal::Failed)
        }
        Ok(None) => Some(MidiRefusal::NotHere),
        Err(_) => Some(MidiRefusal::Failed),
    };
    if let Some(why) = refused {
        let _ = sender.send(MidiNews::Refused(why));
    }
}

fn queued(
    id: i64,
    sender: &UnboundedSender<MidiNews>,
    stopped: &AtomicBool,
) -> jni::errors::Result<()> {
    // Each device's by itself: what one sends does not go on with what
    // another did.
    let mut streams: HashMap<u8, MidiStream> = HashMap::new();
    while !stopped.load(Ordering::Relaxed) {
        let Some(item) = next(id)? else {
            continue;
        };
        // Nothing at all says the devices have changed.
        let Some((port, bytes)) = item.split_first() else {
            let devices = MidiDevices::read(&devices(id)?);
            let _ = sender.send(MidiNews::Devices(devices));
            continue;
        };
        for message in streams.entry(*port).or_default().take(bytes) {
            let _ = sender.send(MidiNews::Message(message));
        }
    }
    Ok(())
}

/// Have the activity listen: the number of the listening, or none on a
/// phone that has no MIDI.
fn start() -> jni::errors::Result<Option<i64>> {
    let id = with_activity(|env, activity| {
        env.call_method(activity, "dustMidiListen", "()J", &[])?.j()
    })?;
    Ok((id != 0).then_some(id))
}

/// The next thing queued, once there is one, or none for as long as the
/// wait is.
fn next(id: i64) -> jni::errors::Result<Option<Vec<u8>>> {
    with_activity(|env, activity| {
        let waits = [JValue::Long(id), JValue::Long(WAIT_MS)];
        let item = env
            .call_method(activity, "dustMidiNext", "(JJ)[B", &waits)?
            .l()?;
        if item.is_null() {
            return Ok(None);
        }
        env.convert_byte_array(JByteArray::from(item)).map(Some)
    })
}

/// The devices as they stand, a line each ([`MidiDevices::read`]).
fn devices(id: i64) -> jni::errors::Result<String> {
    with_activity(|env, activity| {
        let lines = env
            .call_method(
                activity,
                "dustMidiDevices",
                "(J)Ljava/lang/String;",
                &[JValue::Long(id)],
            )?
            .l()?;
        Ok(env.get_string(&JString::from(lines))?.into())
    })
}

fn stop(id: i64) {
    let _ = with_activity(|env, activity| {
        env.call_method(activity, "dustMidiStop", "(J)V", &[JValue::Long(id)])?
            .v()
    });
}
