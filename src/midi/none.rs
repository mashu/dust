//! A build with no MIDI to listen to, which says so.

use dioxus::prelude::Callback;

use super::{MidiNews, MidiRefusal};

pub struct Listening;

pub fn listen(news: Callback<MidiNews>) -> Listening {
    news.call(MidiNews::Refused(MidiRefusal::NotHere));
    Listening
}

pub async fn asks_first() -> bool {
    false
}
