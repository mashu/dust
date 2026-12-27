//! The system's MIDI, through midir: ALSA on Linux, CoreMIDI on macOS and
//! iOS, WinMM on Windows.

use std::rc::Rc;

use dioxus::core::{Task, spawn_forever};
use dioxus::prelude::Callback;
use midir::{Ignore, MidiInput, MidiInputConnection};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{MidiDevices, MidiNews, MidiRefusal, is_loop};
use crate::time::sleep_ms;

/// How often the devices are looked at for one plugged in or pulled out:
/// midir tells of neither.
const LOOK_EVERY_MS: u32 = 1_000;

/// What the system calls Dust, where it lists what listens to MIDI.
const CLIENT: &str = "Dust";

/// The devices listened to, until this is dropped.
pub struct Listening {
    looking: Task,
    hearing: Task,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.looking.cancel();
        self.hearing.cancel();
    }
}

/// Nothing is asked of the learner here.
pub async fn asks_first() -> bool {
    false
}

/// Listen to every device there is, and to each that comes. `news` is
/// called on the app's own thread, though midir hears a device on another.
pub fn listen(news: Callback<MidiNews>) -> Listening {
    let (sender, receiver) = unbounded_channel();
    // On the app's thread, the main one, too: on macOS the list of devices
    // follows them only where the thread that first asked runs the
    // system's event loop.
    let looking = spawn_forever(look(Devices::new(sender), news));
    let hearing = spawn_forever(hear(receiver, news));
    Listening { looking, hearing }
}

async fn hear(mut messages: UnboundedReceiver<Vec<u8>>, news: Callback<MidiNews>) {
    while let Some(message) = messages.recv().await {
        news.call(MidiNews::Message(message));
    }
}

async fn look(mut devices: Devices, news: Callback<MidiNews>) {
    let mut said = None;
    loop {
        let found = devices.look();
        let refused = matches!(found, MidiNews::Refused(_));
        if said.as_ref() != Some(&found) {
            news.call(found.clone());
            said = Some(found);
        }
        // A system with no MIDI has none a second later either, and ALSA
        // logs each try. The learner can ask again.
        if refused {
            return;
        }
        sleep_ms(LOOK_EVERY_MS).await;
    }
}

/// A device listened to for as long as this is kept.
struct Heard {
    id: String,
    name: String,
    _connection: MidiInputConnection<()>,
}

struct Devices {
    /// What lists the devices: midir gives up the one it connects with.
    lister: Option<MidiInput>,
    heard: Vec<Heard>,
    sender: Rc<UnboundedSender<Vec<u8>>>,
}

impl Devices {
    fn new(sender: UnboundedSender<Vec<u8>>) -> Self {
        Self {
            lister: None,
            heard: Vec::new(),
            sender: Rc::new(sender),
        }
    }

    /// Listen to the devices that have come, let go of those that have
    /// gone, and say how it stands.
    fn look(&mut self) -> MidiNews {
        if self.lister.is_none() {
            self.lister = MidiInput::new(CLIENT).ok();
        }
        let Some(lister) = &self.lister else {
            return MidiNews::Refused(MidiRefusal::Failed);
        };
        let ports = lister.ports();
        self.heard
            .retain(|heard| ports.iter().any(|port| port.id() == heard.id));
        let mut busy = Vec::new();
        for port in &ports {
            let id = port.id();
            // One pulled out as it is asked about has no name to give.
            let Ok(name) = lister.port_name(port) else {
                continue;
            };
            if is_loop(&name) || self.heard.iter().any(|heard| heard.id == id) {
                continue;
            }
            let name = shown(&name);
            match self.connect(port) {
                Some(connection) => self.heard.push(Heard {
                    id,
                    name,
                    _connection: connection,
                }),
                None => busy.push(name),
            }
        }
        MidiNews::Devices(MidiDevices {
            heard: self.heard.iter().map(|heard| heard.name.clone()).collect(),
            busy,
        })
    }

    fn connect(&self, port: &midir::MidiInputPort) -> Option<MidiInputConnection<()>> {
        let mut input = MidiInput::new(CLIENT).ok()?;
        // Nothing a paddle sends: long messages, the clock, and the sign
        // of life some devices send three times a second.
        input.ignore(Ignore::All);
        let sender = UnboundedSender::clone(&self.sender);
        input
            .connect(
                port,
                "Paddle",
                move |_, message, ()| {
                    // Refused only once nobody listens any more.
                    let _ = sender.send(message.to_vec());
                },
                (),
            )
            .ok()
    }
}

/// A device's name as the app shows it. ALSA's is the device's, its port's
/// and their numbers, "Paddle:Paddle MIDI 1 24:0": the device's is enough.
fn shown(name: &str) -> String {
    let device = if cfg!(target_os = "linux") {
        name.split(':').next().unwrap_or(name)
    } else {
        name
    };
    device.trim().to_string()
}
