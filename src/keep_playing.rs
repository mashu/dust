//! Keeps the app running while the stream of groups, or QSOs between other
//! stations, play with a phone's screen dark, or another app in front: listened to with the phone put
//! away, on a drive say, the screen left to dim and lock as it will.
//!
//! A phone stops an app nobody looks at, sooner or later, and its sound
//! with it, unless the app says it is playing something:
//!
//! - **Android** is told by a foreground service of the media kind
//!   (`ListenService`, in `android/MainActivity.kt`), which the activity
//!   starts as the stream starts and stops as it stops
//!   (`dustKeepPlaying`). While it runs, the system keeps the app's
//!   process, shows that Dust is playing, and a wake lock of the service's
//!   keeps the processor on with the screen dark.
//! - **iOS** is told once, in the app's Info.plist (`UIBackgroundModes`,
//!   `audio`, in Dioxus.toml): an app of that kind runs on in the
//!   background for as long as its audio session plays, which the stream's
//!   does.
//! - A computer never stops an app for being out of sight, and a browser
//!   on a phone gives a page no say: there the stream stops when the
//!   browser stops the page.
//!
//! Only those two are kept ([`Preview::plays_on`]). A session and a contest run pause out of sight
//! (`crate::page_hidden`), as answering them takes the screen, and the
//! other previews stop.

use dioxus::prelude::*;

use crate::state::Preview;

/// Ask the system to keep the app running for exactly as long as what is
/// listened to out of sight plays.
pub fn use_keep_playing(preview: Signal<Preview>) {
    let wanted = use_memo(move || preview.read().plays_on());
    // What was last asked for, so starting up off asks for nothing.
    let mut held = use_hook(|| CopyValue::new(false));
    use_effect(move || {
        let on = wanted();
        if *held.peek() != on {
            held.set(on);
            keep_playing(on);
        }
    });
    // Let go of as the app goes, should the stream still play then.
    use_drop(move || {
        if *held.peek() {
            keep_playing(false);
        }
    });
}

fn keep_playing(on: bool) {
    #[cfg(test)]
    tests::ASKED.with(|asked| asked.borrow_mut().push(on));
    #[cfg(all(target_os = "android", not(test)))]
    android::keep_playing(on);
    #[cfg(all(not(target_os = "android"), not(test)))]
    let _ = on;
}

#[cfg(all(target_os = "android", not(test)))]
mod android {
    use dioxus::mobile::wry::prelude::jni;

    use crate::jvm::on_activity_thread;

    /// Have the activity start its service, or stop it: on the activity's
    /// own thread, as it starts the service from there. A failure leaves
    /// the stream as it was before there was a service: playing for as
    /// long as the system lets the app run.
    pub fn keep_playing(on: bool) {
        on_activity_thread(move |env, activity| {
            env.call_method(
                activity,
                "dustKeepPlaying",
                "(Z)V",
                &[jni::objects::JValue::Bool(u8::from(on))],
            )?;
            Ok(())
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;

    use crate::testing::{Ui, run, test_settings};

    thread_local! {
        /// What the app asked of the system, in order.
        pub static ASKED: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    fn asked() -> Vec<bool> {
        ASKED.with(|asked| asked.borrow().clone())
    }

    /// The system is asked to keep the app running as the stream starts,
    /// and told it need not as the stream stops: once each, whatever goes
    /// on in between, the page going out of sight and coming back among
    /// it. Nothing else that plays asks.
    #[test]
    fn the_app_is_kept_running_for_exactly_as_long_as_the_stream_plays() {
        run(|| async {
            ASKED.with(|asked| asked.borrow_mut().clear());
            let (mut ui, recorder) = Ui::app_with_settings(test_settings());
            ui.click("btn-listen-to-letters");
            assert_eq!(asked(), Vec::<bool>::new(), "nothing plays yet");
            ui.click("btn-stream-groups");
            assert_eq!(asked(), [true]);
            assert!(ui.run_until(20_000, |_| !recorder.texts().is_empty()).await);
            ui.with_app(|_| crate::page_hidden::hide_page());
            ui.advance(10_000).await;
            ui.with_app(|_| crate::page_hidden::show_page());
            ui.advance(2_000).await;
            assert_eq!(asked(), [true], "kept all the while");
            ui.click("btn-stop");
            assert_eq!(asked(), [true, false]);
        });
    }

    /// And so while QSOs between other stations play, one conversation
    /// after another, and as one is left for the next.
    #[test]
    fn the_app_is_kept_running_while_qsos_are_overheard() {
        run(|| async {
            ASKED.with(|asked| asked.borrow_mut().clear());
            let (mut ui, recorder) = Ui::app_with_settings(test_settings());
            ui.click("btn-listen-to-letters");
            ui.click("seg-qsos");
            assert_eq!(asked(), Vec::<bool>::new(), "nothing plays yet");
            ui.click("btn-play-qsos");
            assert_eq!(asked(), [true]);
            ui.with_app(|_| crate::page_hidden::hide_page());
            let sent = recorder.starts().len();
            assert!(
                ui.run_until(60_000, |_| recorder.starts().len() > sent)
                    .await,
                "it plays on out of sight"
            );
            ui.with_app(|_| crate::page_hidden::show_page());
            ui.click("btn-skip-qso");
            ui.advance(2_000).await;
            assert_eq!(asked(), [true], "kept all the while");
            ui.click("btn-stop");
            assert_eq!(asked(), [true, false]);
        });
    }
}
