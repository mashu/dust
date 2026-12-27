//! The browser's Web MIDI.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use dioxus::prelude::Callback;
use js_sys::{Array, Object, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    MidiAccess, MidiInput, MidiMessageEvent, MidiPortDeviceState, PermissionState, PermissionStatus,
};

use super::{MidiDevices, MidiNews, MidiRefusal, is_loop};

/// Whether the browser would put a question to the learner now, were it
/// asked for MIDI: it is yet to be told yes or no. A browser that cannot
/// say is taken to ask nothing.
pub async fn asks_first() -> bool {
    async fn state() -> Option<PermissionState> {
        let permissions = web_sys::window()?.navigator().permissions().ok()?;
        let midi = Object::new();
        Reflect::set(&midi, &"name".into(), &"midi".into()).ok()?;
        let status = JsFuture::from(permissions.query(&midi).ok()?).await.ok()?;
        Some(status.unchecked_into::<PermissionStatus>().state())
    }
    state().await == Some(PermissionState::Prompt)
}

/// The devices listened to, until this is dropped.
pub struct Listening(Rc<RefCell<Listener>>);

/// How far asking has come.
enum Listener {
    /// The browser is asked, the learner maybe with it.
    Asked,
    Hearing(Rc<Hearing>),
    /// Nobody listens any more: an answer that comes now is let go.
    Gone,
}

impl Drop for Listening {
    fn drop(&mut self) {
        let was = self.0.replace(Listener::Gone);
        if let Listener::Hearing(hearing) = was {
            hearing.stop();
        }
    }
}

/// The browser's MIDI, and the page's listeners on it.
struct Hearing {
    access: MidiAccess,
    /// Each device taken up, by the browser's id for it, and whether it
    /// opened.
    taken: RefCell<Vec<(String, bool)>>,
    news: Callback<MidiNews>,
    on_message: Closure<dyn FnMut(MidiMessageEvent)>,
    on_change: Closure<dyn FnMut(JsValue)>,
    said: RefCell<Option<MidiDevices>>,
}

/// Ask the browser for its MIDI, and listen to every device there is, and
/// to each that comes.
pub fn listen(news: Callback<MidiNews>) -> Listening {
    let listener = Rc::new(RefCell::new(Listener::Asked));
    // Asked now, in the press that turned it on, rather than from a task.
    let asked = web_sys::window().and_then(|window| {
        let navigator = window.navigator();
        // One without MIDI has no such function to call.
        Reflect::has(&navigator, &"requestMIDIAccess".into())
            .is_ok_and(|has| has)
            .then(|| navigator.request_midi_access())
    });
    spawn_local({
        let listener = listener.clone();
        async move {
            let answer = match asked {
                None => Err(MidiRefusal::NotHere),
                Some(Err(why)) => Err(refusal(&why)),
                Some(Ok(asked)) => JsFuture::from(asked).await.map_err(|why| refusal(&why)),
            };
            if matches!(*listener.borrow(), Listener::Gone) {
                return;
            }
            match answer {
                Ok(access) => {
                    let hearing = Hearing::start(access.unchecked_into(), news);
                    listener.replace(Listener::Hearing(hearing.clone()));
                    hearing.take_up().await;
                }
                Err(why) => news.call(MidiNews::Refused(why)),
            }
        }
    });
    Listening(listener)
}

/// Why the browser refused, by the name of the error it gave.
fn refusal(why: &JsValue) -> MidiRefusal {
    let name = Reflect::get(why, &"name".into())
        .ok()
        .and_then(|name| name.as_string());
    match name.as_deref() {
        Some("NotAllowedError" | "SecurityError") => MidiRefusal::Blocked,
        Some("NotSupportedError") => MidiRefusal::NotHere,
        _ => MidiRefusal::Failed,
    }
}

impl Hearing {
    fn start(access: MidiAccess, news: Callback<MidiNews>) -> Rc<Self> {
        let hearing = Rc::new_cyclic(|hearing: &Weak<Self>| Self {
            access,
            taken: RefCell::new(Vec::new()),
            news,
            on_message: Closure::new(move |event: MidiMessageEvent| {
                if let Ok(message) = event.data() {
                    news.call(MidiNews::Message(message));
                }
            }),
            on_change: Closure::new({
                let hearing = hearing.clone();
                move |_: JsValue| {
                    if let Some(hearing) = hearing.upgrade() {
                        spawn_local(async move { hearing.take_up().await });
                    }
                }
            }),
            said: RefCell::new(None),
        });
        let on_change = hearing.on_change.as_ref().unchecked_ref();
        hearing.access.set_onstatechange(Some(on_change));
        hearing
    }

    /// The devices plugged in now. The browser goes on listing one that was
    /// pulled out, as disconnected.
    fn there(&self) -> Vec<MidiInput> {
        Array::from(&self.access.inputs().values())
            .iter()
            .map(|input| input.unchecked_into::<MidiInput>())
            .filter(|input| input.state() == MidiPortDeviceState::Connected)
            .filter(|input| !is_loop(&input.name().unwrap_or_default()))
            .collect()
    }

    /// Listen to the devices that have come, forget those that have gone,
    /// and say how it stands. Opening one is a change of its own, which
    /// comes round here again and finds it taken up.
    async fn take_up(&self) {
        let there = self.there();
        self.taken
            .borrow_mut()
            .retain(|(id, _)| there.iter().any(|input| input.id() == *id));
        for input in &there {
            let id = input.id();
            if self.taken.borrow().iter().any(|(taken, _)| *taken == id) {
                continue;
            }
            self.taken.borrow_mut().push((id.clone(), true));
            input.set_onmidimessage(Some(self.on_message.as_ref().unchecked_ref()));
            let opened = JsFuture::from(input.open()).await.is_ok();
            for (taken, open) in self.taken.borrow_mut().iter_mut() {
                if *taken == id {
                    *open = opened;
                }
            }
        }
        self.say();
    }

    fn say(&self) {
        let mut devices = MidiDevices::default();
        for input in self.there() {
            let id = input.id();
            let name = input.name().unwrap_or_else(|| "A MIDI device".to_string());
            match self.taken.borrow().iter().find(|(taken, _)| *taken == id) {
                Some((_, true)) => devices.heard.push(name),
                Some((_, false)) => devices.busy.push(name),
                None => {}
            }
        }
        if self.said.borrow().as_ref() != Some(&devices) {
            self.said.replace(Some(devices.clone()));
            self.news.call(MidiNews::Devices(devices));
        }
    }

    /// Take the page's listeners off again, and let go of the devices, for
    /// another program to have.
    fn stop(&self) {
        self.access.set_onstatechange(None);
        for input in self.there() {
            input.set_onmidimessage(None);
            // Answered once it has closed, which nothing here waits for.
            let _ = input.close();
        }
    }
}
