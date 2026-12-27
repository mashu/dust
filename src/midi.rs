//! MIDI devices, as something to listen to: a paddle on a small USB adapter
//! sends notes, and [`crate::ui::paddle`] keys them.
//!
//! A browser is asked through its Web MIDI, which it may not have (Safari
//! has none, and so no browser on an iPhone) and which it asks the learner
//! about before a page hears any. The desktop and iOS builds ask the system
//! through midir. On Android midir links a library that came with version
//! 10, without which the app would not open on 7 to 9, so that build asks
//! Android's Java instead, which has had MIDI since version 6.
//!
//! Every device is listened to, plugged in before or after, as nothing
//! tells a paddle from another device but the notes it sends.

#[cfg(all(feature = "native-midi", target_os = "android", not(test)))]
mod android;
#[cfg(test)]
pub mod fake;
#[cfg(all(feature = "native-midi", not(target_os = "android"), not(test)))]
mod native;
#[cfg(not(any(test, feature = "web", feature = "native-midi")))]
mod none;
#[cfg(all(feature = "web", not(test)))]
mod web;

#[cfg(all(feature = "native-midi", target_os = "android", not(test)))]
pub use android::{Listening, asks_first, listen};
#[cfg(test)]
pub use fake::{Listening, asks_first, listen};
#[cfg(all(feature = "native-midi", not(target_os = "android"), not(test)))]
pub use native::{Listening, asks_first, listen};
#[cfg(not(any(test, feature = "web", feature = "native-midi")))]
pub use none::{Listening, asks_first, listen};
#[cfg(all(feature = "web", not(test)))]
pub use web::{Listening, asks_first, listen};

/// Whether this build can listen to MIDI at all. Whether a browser can, or
/// a phone, it says once it is asked ([`MidiRefusal::NotHere`]).
pub const HAS_MIDI: bool = cfg!(any(test, feature = "web", feature = "native-midi"));

/// What a listener is told. A browser says all of it; the system is never
/// told not to, and a build with no MIDI says only that.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MidiNews {
    /// A message a device sent, whole.
    Message(Vec<u8>),
    /// The devices there are, when listening starts and whenever they
    /// change.
    Devices(MidiDevices),
    /// There is no listening, and why.
    Refused(MidiRefusal),
}

/// The devices there are, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiDevices {
    pub heard: Vec<String>,
    /// Those that would not open, as another program has them: on Windows,
    /// one program at a time hears a device.
    pub busy: Vec<String>,
}

#[cfg(any(test, all(feature = "native-midi", target_os = "android")))]
impl MidiDevices {
    /// The devices as Android's activity tells of them, a line each: `heard
    /// <name>`, or `busy <name>` for one that would not open.
    fn read(lines: &str) -> Self {
        let mut devices = Self::default();
        for line in lines.lines() {
            match line.split_once(' ') {
                Some(("heard", name)) => devices.heard.push(name.to_string()),
                Some(("busy", name)) => devices.busy.push(name.to_string()),
                _ => {}
            }
        }
        devices
    }
}

/// Why no MIDI can be listened to.
#[cfg_attr(not(feature = "web"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiRefusal {
    /// The browser, or the phone, has no MIDI.
    NotHere,
    /// The browser was told not to let the page hear it.
    Blocked,
    /// The system has it and would not open it.
    Failed,
}

/// Whether `name`, as the system gives it, is no device but Linux's own
/// loop back from one program to another, which is always there and would
/// always be listed as one.
#[cfg(any(
    test,
    feature = "web",
    all(feature = "native-midi", not(target_os = "android"))
))]
fn is_loop(name: &str) -> bool {
    name.starts_with("Midi Through")
}

#[cfg(test)]
mod tests {
    use super::{MidiDevices, is_loop};

    #[test]
    fn androids_devices_are_read_a_line_each() {
        let devices = MidiDevices::read("heard Vail Adapter\nbusy Other one\n");
        assert_eq!(devices.heard, ["Vail Adapter"]);
        assert_eq!(devices.busy, ["Other one"]);
        assert_eq!(MidiDevices::read(""), MidiDevices::default());
    }

    #[test]
    fn the_loop_back_on_linux_is_no_device() {
        assert!(is_loop("Midi Through:Midi Through Port-0 14:0"));
        assert!(is_loop("Midi Through Port-0"));
        assert!(!is_loop("Paddle MIDI"));
    }
}
