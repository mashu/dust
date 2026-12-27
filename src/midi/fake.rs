//! MIDI for tests: devices plugged in, and what they send, by hand.

use std::cell::{Cell, RefCell};

use dioxus::prelude::Callback;

use super::{MidiDevices, MidiNews, MidiRefusal};

thread_local! {
    static LISTENER: RefCell<Option<Callback<MidiNews>>> = const { RefCell::new(None) };
    static ASKS: Cell<bool> = const { Cell::new(false) };
    static LISTENED: Cell<usize> = const { Cell::new(0) };
}

/// Listened to until this is dropped.
pub struct Listening;

impl Drop for Listening {
    fn drop(&mut self) {
        LISTENER.set(None);
    }
}

pub async fn asks_first() -> bool {
    ASKS.get()
}

pub fn listen(news: Callback<MidiNews>) -> Listening {
    LISTENER.set(Some(news));
    LISTENED.set(LISTENED.get() + 1);
    Listening
}

/// Have the browser ask the learner before it lets the page hear MIDI, or
/// not.
pub fn ask_first(asks: bool) {
    ASKS.set(asks);
}

/// How many times listening was started, since this was last asked.
pub fn take_listened() -> usize {
    LISTENED.take()
}

/// Whether anything is listening now.
pub fn listened_to() -> bool {
    LISTENER.with_borrow(Option::is_some)
}

fn tell(news: MidiNews) {
    if let Some(listener) = LISTENER.with_borrow(|listener| *listener) {
        listener.call(news);
    }
}

/// These devices are plugged in, and no other.
pub fn plug_in(names: &[&str]) {
    tell(MidiNews::Devices(MidiDevices {
        heard: names.iter().map(ToString::to_string).collect(),
        busy: Vec::new(),
    }));
}

/// The one device there is, another program has.
pub fn plug_in_busy(name: &str) {
    tell(MidiNews::Devices(MidiDevices {
        heard: Vec::new(),
        busy: vec![name.to_string()],
    }));
}

pub fn refuse(why: MidiRefusal) {
    tell(MidiNews::Refused(why));
}

/// A device sends `message`.
pub fn send(message: &[u8]) {
    tell(MidiNews::Message(message.to_vec()));
}
