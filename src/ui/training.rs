use cw_core::{ChosenSpeed, CountdownTo, GROUP_SIZE_MAX, MonoMs, SKIPPED, answer_length_matches};
use dioxus::core::Runtime;
use dioxus::prelude::*;

use crate::state::{AnswerOutbox, TypedAnswer};
use crate::time::{mono_ms, sleep_ms};
use crate::ui::discard::{DiscardAsk, DiscardButton, Discarded, use_discard_ask};
use crate::ui::paddle::PaddleKeys;
use crate::ui::widgets::{
    CharacterComparison, INPUT_METHOD_KEY_CODE, Icon, IconName, ProgressHeader, StatusDot,
    TOUCH_BUILD, control_id, html_bool, key_code,
};

/// Incomplete answers wait this long before the session sees them. Short
/// enough that a pause still lands well before auto-confirm would have cared,
/// long enough that a burst of keys is one Input, not one per character.
pub(crate) const INPUT_COMMIT_DEBOUNCE_MS: u32 = 48;

const _: () = assert!(INPUT_COMMIT_DEBOUNCE_MS < cw_core::AUTO_CONFIRM_DELAY_MS);

/// The most the answer box takes, in characters: twice what the session
/// keeps of an answer to the longest group, itself twice the group's length
/// ([`GROUP_SIZE_MAX`]). Nothing the session would keep is cut, spaces among
/// it and all; a page pasted in is.
pub(crate) const ANSWER_LEN_MAX: usize = 4 * GROUP_SIZE_MAX as usize;

/// Whether the box in focus is the one being answered: the current group's,
/// not answered yet. Between two groups it is not, for the focus has moved on
/// to the next group, which is still to be sent, while the current group is
/// the one just answered.
pub(crate) fn focused_box_open(current: usize, focused: usize, confirmed: &[bool]) -> bool {
    current == focused && !confirmed.get(focused).copied().unwrap_or(false)
}

/// The progress header, kept out of the view that updates on every key.
#[component]
pub fn TrainingProgress(
    focused: usize,
    total: usize,
    playing: bool,
    /// The group just answered, with a mistake in it, is sent once more.
    #[props(default)]
    reviewing: bool,
    /// The box in focus is the one being answered ([`focused_box_open`]).
    open: bool,
    repeat_total: u32,
    repeat_done: u32,
    /// Seconds left before the next group, while the session counts down.
    countdown: Option<u32>,
    /// The session is on hold until it is resumed.
    #[props(default)]
    paused: bool,
) -> Element {
    let send_index = (repeat_done + 1).min(repeat_total.max(1));
    let status = if paused {
        "Paused".to_string()
    } else if let Some(left) = countdown {
        format!("Starting in {left}")
    } else if playing && repeat_total > 1 {
        format!("Sending {send_index} of {repeat_total}")
    } else if playing {
        "Sending".to_string()
    } else if reviewing {
        "Once more".to_string()
    } else if open {
        "Your turn".to_string()
    } else {
        // Between two groups, for a word space and the pause after a group:
        // the box below waits for the next one and takes no typing, so it is
        // nobody's turn yet.
        "Next group…".to_string()
    };
    let dot = if playing || reviewing {
        StatusDot::Live
    } else if open && !paused {
        StatusDot::Ready
    } else {
        StatusDot::Waiting
    };
    let pct = if total == 0 {
        0.0
    } else {
        ((focused + 1) as f64 / total as f64) * 100.0
    };
    rsx! {
        div { style: "display: contents;",
            ProgressHeader {
                status,
                dot,
                figure: format!("{} / {total}", focused + 1),
                pct,
            }
        }
    }
}

/// The answer being typed into the open box.
///
/// Typing stays in the box, and waits in the [`AnswerOutbox`]. The session is
/// handed it when its length matches the group, or once it has sat still for
/// the debounce — or, by the runtime, the moment anything else happens to the
/// session first: Enter, End session, Exit, the answer window closing.
///
/// A key redraws nothing. The box is a controlled input, and drawing it writes
/// its `value` again whether or not it changed; on the desktop and mobile
/// builds that write reaches the page a frame later, over whatever was typed
/// in the meantime, and the key typed in between is lost for good. What is
/// typed is in the box already, so while it is open the box is drawn only for
/// what it has not seen: a letter the keypad or the paddles keyed. Its card is
/// drawn without it ([`AnswerBox`]).
#[derive(Clone, Copy, PartialEq)]
struct AnswerDraft {
    /// The text in the box. Not reactive: a key is in the box before it is
    /// here, and drawing the box for it would only write it back.
    text: CopyValue<String>,
    /// Moved on when `text` changes in a way the box has not seen, which
    /// draws the box again. Only the box reads it, so it redraws that box
    /// alone.
    repaint: Signal<u64>,
    /// The group `text` is the answer to.
    at: CopyValue<Option<usize>>,
    outbox: AnswerOutbox,
    /// Moved on by every key and every new group: a debounce that finds it
    /// moved stands down.
    epoch: CopyValue<u64>,
    /// The view the debounce belongs to, so one still waiting ends with it,
    /// whoever started it — a key in the box, the keypad, or the paddles.
    owner: ScopeId,
    on_change: EventHandler<TypedAnswer>,
}

impl AnswerDraft {
    /// A draft that starts out as `held`: the group and answer the box opens
    /// on, if it opens on anything.
    fn use_new(
        outbox: AnswerOutbox,
        on_change: EventHandler<TypedAnswer>,
        held: impl FnOnce() -> Option<(usize, String)>,
    ) -> Self {
        use_hook(|| {
            let (at, text) = held().map_or((None, String::new()), |(idx, text)| (Some(idx), text));
            Self {
                text: CopyValue::new(text),
                repaint: Signal::new(0),
                at: CopyValue::new(at),
                outbox,
                epoch: CopyValue::new(0),
                owner: dioxus::core::current_scope_id(),
                on_change,
            }
        })
    }

    /// What the box for `idx` shows while the draft is its own. Reading it
    /// subscribes the caller to the draft's rewrites — before the first one
    /// too, since a keyed letter is what can make the draft this box's.
    fn read_for(self, idx: usize) -> Option<String> {
        let _ = self.repaint.read();
        self.peek_for(idx)
    }

    fn peek_for(self, idx: usize) -> Option<String> {
        (*self.at.peek() == Some(idx)).then(|| self.text.peek().clone())
    }

    /// The box for `idx` now holds `text`, so nothing is drawn for it: what
    /// is new in it keyed at `keyed`, or typed for you, untimed, at `None`.
    /// The session is handed it at once when its length matches the group's
    /// — auto-confirm starts from there — and otherwise once typing has
    /// paused, or sooner if anything happens to the session first. Past
    /// what the box takes ([`ANSWER_LEN_MAX`]) it is cut, and the box drawn
    /// as it is kept.
    fn edit(mut self, idx: usize, mut text: String, sent: &str, keyed: Option<MonoMs>) {
        let cut = text.char_indices().nth(ANSWER_LEN_MAX).map(|(at, _)| at);
        if let Some(at) = cut {
            text.truncate(at);
        }
        let full = answer_length_matches(sent, &text);
        self.at.set(Some(idx));
        self.text.set(text.clone());
        if cut.is_some() {
            self.redraw();
        }
        self.outbox.hold(idx, text, keyed);
        let epoch = self.cancel_pending();
        if full {
            self.hand_over();
            return;
        }
        // Spawned from inside the view's own scope, which is what ties the
        // pause to it: a session ending on the heels of a key takes the view
        // away, and the pause goes with it rather than waking to a draft that
        // is gone. (`Runtime::spawn` on a scope id does not.)
        Runtime::current().in_scope(self.owner, || {
            spawn(async move {
                sleep_ms(INPUT_COMMIT_DEBOUNCE_MS).await;
                if *self.epoch.peek() == epoch {
                    self.hand_over();
                }
            })
        });
    }

    /// The keypad or a paddle keyed `letter` into the box for `idx` at
    /// `keyed`. The page has not seen it, so the box is drawn again to show
    /// it.
    fn push(self, idx: usize, letter: char, sent: &str, keyed: Option<MonoMs>) {
        let mut text = self.peek_for(idx).unwrap_or_default();
        text.push(letter);
        self.edit(idx, text, sent, keyed);
        self.redraw();
    }

    /// The keypad's ⌫ took the last character out of the box for `idx`.
    fn pop(self, idx: usize, sent: &str) {
        let mut text = self.peek_for(idx).unwrap_or_default();
        if text.pop().is_some() {
            self.edit(idx, text, sent, None);
            self.redraw();
        }
    }

    /// Hand the session whatever is waiting. A debounce still waiting has
    /// nothing left to do.
    fn hand_over(self) {
        self.cancel_pending();
        if let Some(answer) = self.outbox.take() {
            self.on_change.call(answer);
        }
    }

    /// A new group is up, or this one is over: the pause has nothing left to
    /// wait for, and a finished group's draft is gone. Whatever was typed is
    /// with the session already — only the session moves a group on, and it
    /// takes what is waiting first. A finished group moves up to the slot
    /// above, drawn from what the session holds, and the box is drawn empty
    /// for the next one.
    fn settle(mut self, finished: bool) {
        self.cancel_pending();
        if finished {
            self.at.set(None);
            self.text.set(String::new());
            self.redraw();
        }
    }

    /// Draw the box again, for a change it has not seen — or to put back
    /// what a box that is not taking typing was typed into.
    fn redraw(mut self) {
        *self.repaint.write() += 1;
    }

    fn cancel_pending(mut self) -> u64 {
        let next = self.epoch.peek().wrapping_add(1);
        self.epoch.set(next);
        next
    }
}

/// Whether the phone's own keyboard is kept away from the answer box.
///
/// The keypad under the groups types into it instead, so the keyboard would
/// only cover the screen — and come and go with every group, moving
/// everything above it each time. A keyboard plugged in or paired still
/// types into the box: `none` asks only that no keyboard be drawn on screen.
pub(crate) const ANSWER_INPUT_MODE: &str = "none";

/// Whether this build's webview hands over the key that ends an input
/// method's composition, Enter or Space, once the composition is over, not
/// as composing, as WebKit's does on a Mac and an iPhone: there only its
/// moment tells it from a key of the field's own ([`InputMethod`]). The
/// tests take it so too.
const KEY_AFTER_COMPOSITION: bool = cfg!(any(target_os = "macos", target_os = "ios", test));

/// How soon after a composition ends a key is still the one that ended it:
/// the two come together, far sooner than a key pressed after.
const COMPOSITION_END_MS: u64 = 100;

/// Whether `key`, at `code`, can end a composition: Enter, which takes what
/// was composed, and Space, which chooses a candidate or finishes a
/// syllable.
fn ends_composition(key: &Key, code: Code) -> bool {
    *key == Key::Enter || code == Code::Space || *key == Key::Character(" ".to_string())
}

/// Whether the browser says `key`, at `code`, which it gave `key_code`, was
/// the input method's: an Enter or a Space with the input method's code.
fn coded_as_input_methods(key: &Key, code: Code, key_code: u32) -> bool {
    key_code == INPUT_METHOD_KEY_CODE && ends_composition(key, code)
}

/// What a field typed in knows of the input method: when its composition
/// last ended, until the next key is pressed in it, which may be the Enter
/// or the Space that ended it ([`KEY_AFTER_COMPOSITION`]).
#[derive(Clone, Copy)]
pub(crate) struct InputMethod(CopyValue<Option<u64>>);

impl InputMethod {
    pub(crate) fn use_field() -> Self {
        Self(use_hook(|| CopyValue::new(None)))
    }

    /// A composition in the field has ended.
    pub(crate) fn ended(mut self) {
        if KEY_AFTER_COMPOSITION {
            self.0.set(Some(mono_ms()));
        }
    }

    /// Whether `pressed`, a key pressed in the field, is the input
    /// method's: any key while it composes, Enter and Space among them; and
    /// the Enter or the Space that ended a composition, which a browser
    /// gives the input method's code ([`INPUT_METHOD_KEY_CODE`]) and a
    /// webview hands over as it ended.
    pub(crate) fn has(mut self, pressed: &KeyboardData) -> bool {
        let (key, code) = (pressed.key(), pressed.code());
        if pressed.is_composing()
            || key_code(pressed).is_some_and(|coded| coded_as_input_methods(&key, code, coded))
        {
            return true;
        }
        let Some(ended) = *self.0.peek() else {
            return false;
        };
        self.0.set(None);
        ends_composition(&key, code) && mono_ms().saturating_sub(ended) <= COMPOSITION_END_MS
    }
}

/// Put the cursor in group `idx`'s box, so a keyboard types straight into
/// it.
fn focus_box(idx: usize) {
    // Tests have no page to run it on, and the harness is not asked to look
    // for the box.
    #[cfg(not(test))]
    crate::page::focus_by_id(&format!("group-input-{idx}"), crate::page::Caret::AsIs);
    #[cfg(test)]
    let _ = idx;
}

/// The open group: its number, how many times it has been sent, and the box
/// it is answered in.
///
/// It is the one place an answer is typed, for every group of the session,
/// and the same box all the while: a box that came and went with each group
/// took the focus with it, and with the focus the keyboard.
#[component]
fn OpenCard(
    idx: usize,
    sent: String,
    /// The box takes typing: the group has been sent, or the lock is off.
    live: bool,
    send_badge: Option<String>,
    placeholder: &'static str,
    /// Enter goes on from the missed group shown above, though the box
    /// takes no typing yet.
    goes_on: bool,
    /// No group is left to answer: the last one is being sent once more.
    /// The box stays, for Enter to go on from, and says so.
    over: bool,
    draft: AnswerDraft,
    on_confirm: EventHandler<()>,
) -> Element {
    // A box that opens takes the focus, so a keyboard types straight into
    // it. One that has it already keeps it, and nothing moves.
    use_effect(use_reactive!(|idx, live| {
        if live {
            focus_box(idx);
        }
    }));
    rsx! {
        div {
            id: if over { "group-card-over".to_string() } else { format!("group-card-{idx}") },
            class: "group focused",
            div { class: "row-between",
                div { class: "row", style: "gap: 0.35rem;",
                    span { class: "badge current",
                        if over {
                            "End"
                        } else {
                            "{idx + 1}"
                        }
                    }
                    if let Some(badge) = send_badge {
                        span { class: "badge current", "{badge}" }
                    }
                }
                // Unseen at the end, but there: the row keeps its height, and
                // the keypad under it its place.
                span {
                    class: "sent",
                    visibility: if over { "hidden" },
                    "•••"
                }
            }
            AnswerBox {
                idx,
                sent,
                live,
                placeholder,
                goes_on,
                draft,
                on_confirm,
            }
        }
    }
}

/// The group just answered, dimmed, above the open one: what was sent, what
/// you copied, and whether it was right. While a missed one is sent once
/// more it is what to look at, and is not dimmed.
#[component]
fn PreviousCard(idx: usize, sent: String, received: String, reviewing: bool) -> Element {
    let received = received.trim().to_ascii_uppercase();
    let correct = received.eq_ignore_ascii_case(&sent);
    rsx! {
        div {
            id: "group-card-{idx}",
            class: if reviewing { "group done review" } else { "group done" },
            div { class: "row-between",
                span { class: "badge", "{idx + 1}" }
                div { class: "row", style: "gap: 0.4rem;",
                    span { class: "sent", "{sent}" }
                    span { class: if correct { "badge good" } else { "badge bad" },
                        Icon { name: if correct { IconName::Check } else { IconName::X } }
                    }
                }
            }
            div { style: "margin-top: 0.5rem;",
                CharacterComparison { sent, received }
            }
        }
    }
}

/// The box a group is answered in.
///
/// A component of its own so that its card can be drawn without it. Drawing
/// the box writes its `value` again, whether or not it changed, and on the
/// desktop and mobile builds that write reaches the page a frame later, over
/// whatever was typed in the meantime. The card is drawn again for things the
/// box has nothing to do with — the send counter, while a group repeats with
/// the box open — and given props to compare, the box is skipped then.
///
/// It is never disabled or read-only, not even while a group is sent with
/// the lock on: either takes the focus away, and on a phone the keyboard
/// with it. A box that is not taking typing turns away what reaches it
/// instead, and draws itself again over it.
#[component]
fn AnswerBox(
    idx: usize,
    sent: String,
    live: bool,
    placeholder: &'static str,
    goes_on: bool,
    draft: AnswerDraft,
    on_confirm: EventHandler<()>,
) -> Element {
    let shown = draft.read_for(idx).unwrap_or_default();
    let skipped_in = sent.clone();
    let input_method = InputMethod::use_field();
    rsx! {
        input {
            id: "group-input-{idx}",
            class: if live { "answer" } else { "answer locked" },
            aria_label: "Answer for group {idx + 1}",
            value: "{shown}",
            placeholder,
            autocomplete: "off",
            autocorrect: "off",
            autocapitalize: "characters",
            spellcheck: false,
            enterkeyhint: "done",
            inputmode: ANSWER_INPUT_MODE,
            maxlength: "{ANSWER_LEN_MAX}",
            lang: "zxx",
            oninput: move |e| {
                // The key's moment, before anything else is done with it.
                let keyed = MonoMs(mono_ms());
                if live {
                    draft.edit(idx, e.value(), &sent, Some(keyed));
                } else {
                    draft.redraw();
                }
            },
            oncompositionend: move |_| input_method.ended(),
            // `[` and `]` are paddles: the app's root keys them and keeps
            // them out of the box.
            onkeydown: move |e| {
                if !live {
                    // Enter goes on from a missed group being shown.
                    if goes_on
                        && e.key() == Key::Enter
                        && !e.is_auto_repeating()
                        && !input_method.has(&e)
                    {
                        on_confirm.call(());
                    }
                    // Typing is turned away; a key that types nothing is
                    // the page's as ever, so the keyboard can still leave
                    // the box for the buttons.
                    if !types_nothing(&e) {
                        e.prevent_default();
                    }
                    return;
                }
                // An input method composing a character has its own Enter,
                // which ends the composition, and its own Space.
                if input_method.has(&e) {
                    return;
                }
                // What is typed reaches the session ahead of the confirm. A
                // key held down repeats; only its press is an Enter.
                if e.key() == Key::Enter && !e.is_auto_repeating() {
                    on_confirm.call(());
                }
                // Space skips a character not caught, as the keypad's does:
                // the box holds its place, and a group goes on as soon as the
                // rest is in. The space itself never reaches the box.
                if e.key() == Key::Character(" ".to_string()) {
                    e.prevent_default();
                    draft.push(idx, SKIPPED, &skipped_in, Some(MonoMs(mono_ms())));
                }
            },
        }
    }
}

/// Whether a key pressed in a box types nothing into it: Tab and Escape, a
/// function key, and any key with Ctrl, Alt or the system's own key held, a
/// shortcut of the browser's or the system's.
fn types_nothing(e: &KeyboardEvent) -> bool {
    let shortcut = Modifiers::CONTROL | Modifiers::ALT | Modifiers::META;
    e.modifiers().intersects(shortcut)
        || matches!(
            e.key(),
            Key::Tab
                | Key::Escape
                | Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        )
}

/// A key on the keypad.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PadKey {
    Char(char),
    Back,
    /// The answer is done.
    Next,
    /// Space: a group's character skipped, or a run's next field, from Call
    /// on to Exchange, a space in Exchange.
    Space,
    /// A run's Enter, named for what it sends.
    Send(String),
}

/// One row of keys, and how the row lays them out: `keypad-row`, with a
/// class of its own for a row that is not ten even keys.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PadRow {
    pub keys: Vec<PadKey>,
    pub class: &'static str,
}

impl PadRow {
    /// A row of ten even keys, one for each of `chars`.
    pub fn chars(chars: &str) -> Self {
        Self {
            keys: chars.chars().map(PadKey::Char).collect(),
            class: "keypad-row",
        }
    }
}

/// The keypad's character rows, top to bottom: digits, then the letters as a
/// keyboard has them, with the punctuation a group can hold at the ends.
const PAD_ROWS: [&str; 4] = ["1234567890", "QWERTYUIOP", "ASDFGHJKL/", "ZXCVBNM,.?"];
/// What the bottom row holds before Space, ⌫ and Next.
const PAD_LAST: [char; 2] = ['=', '+'];

/// The keys a group is answered with: every character a group can hold,
/// then Space, which skips a character not caught, ⌫ and Next.
fn group_rows() -> Vec<PadRow> {
    let mut rows: Vec<PadRow> = PAD_ROWS.into_iter().map(PadRow::chars).collect();
    let mut last: Vec<PadKey> = PAD_LAST.into_iter().map(PadKey::Char).collect();
    last.extend([PadKey::Space, PadKey::Back, PadKey::Next]);
    rows.push(PadRow {
        keys: last,
        class: "keypad-row keypad-last",
    });
    rows
}

/// What a character key is called: its id, and what a screen reader says.
fn pad_name(ch: char) -> (String, String) {
    let name = char_name(ch);
    (control_id("key", &name), name)
}

/// What a character is called, aloud and in the page: a mark by its word.
pub(crate) fn char_name(ch: char) -> String {
    match ch {
        '/' => "slash".to_string(),
        ',' => "comma".to_string(),
        '.' => "period".to_string(),
        '?' => "question mark".to_string(),
        '=' => "equals".to_string(),
        '+' => "plus".to_string(),
        _ => ch.to_string(),
    }
}

/// What a key is called and shows: its id, what a screen reader says, what
/// it reads, and its class.
fn pad_face(key: &PadKey) -> (String, String, String, &'static str) {
    match key {
        PadKey::Char(ch) => {
            let (id, label) = pad_name(*ch);
            (id, label, ch.to_string(), "key group-text")
        }
        PadKey::Back => (
            control_id("key", "delete"),
            "Delete".into(),
            "⌫".into(),
            "key key-back",
        ),
        PadKey::Next => (
            control_id("key", "next"),
            "Next".into(),
            "Next".into(),
            "key key-next",
        ),
        PadKey::Space => (
            control_id("key", "space"),
            "Space".into(),
            "␣ Space".into(),
            "key key-space",
        ),
        // Named for what it sends, aloud as on screen; the ↵ after it is
        // drawn apart, so a long label is cut short before it.
        PadKey::Send(label) => (
            control_id("key", "enter"),
            label.clone(),
            label.clone(),
            "key key-next key-send",
        ),
    }
}

/// Large keys, laid out in the `rows` the screen gives it, to answer or log
/// by touch.
///
/// The phone's keyboard stays away ([`ANSWER_INPUT_MODE`]), so the screen
/// keeps one layout for the whole session. A key takes no focus: a press
/// leaves the box focused, for a keyboard or the paddles to type on into.
///
/// A key types the moment a finger lands on it, the way a phone's own
/// keyboard does. Waiting for the click lost keys: a finger that slid a few
/// pixels as it tapped, as fingers do typing quickly, was taken for the
/// start of a scroll, and the browser sent no click at all. The keypad does
/// not let a scroll start on it either (`touch-action: none`). A press with
/// no finger behind it — a screen reader's — still comes as a click alone,
/// and the click a browser sends after a finger's press is that press, not
/// another.
///
/// Shown wherever touch is how you type: always in the phone and tablet
/// builds, and on the web and desktop whenever the device has a touch
/// screen. A desktop with only a mouse and keyboard has no use for it.
#[component]
pub(crate) fn Keypad(
    open: bool,
    /// Next is open by itself, while the rest wait: it goes on from a missed
    /// group being shown.
    #[props(default)]
    goes_on: bool,
    rows: Vec<PadRow>,
    on_key: Callback<PadKey>,
) -> Element {
    let class = if TOUCH_BUILD {
        "keypad"
    } else {
        "keypad touch-only"
    };
    // The key a press went down on, by its id, so the click after it is not
    // a second: the click that follows that press alone, on that key. A
    // finger that slid off its key sends none, and a click on another key
    // is its own. By its id, since what a run's Enter is called changes as
    // it is pressed.
    let mut pressed_down = use_hook(|| CopyValue::new(None::<String>));
    let key = move |pressed: PadKey| {
        let (id, label, text, class) = pad_face(&pressed);
        let sends = matches!(pressed, PadKey::Send(_));
        let closed = !(open || goes_on && pressed == PadKey::Next);
        let clicked = pressed.clone();
        let (down_on, clicked_on) = (id.to_string(), id.to_string());
        rsx! {
            button {
                id,
                class,
                r#type: "button",
                aria_label: label,
                disabled: html_bool(closed),
                onpointerdown: move |e| {
                    // Nor does the focus move, or any mouse event follow
                    // to move it: the box keeps it.
                    e.prevent_default();
                    pressed_down.set(Some(down_on.clone()));
                    on_key.call(pressed.clone());
                },
                onclick: move |_| {
                    let by_finger = pressed_down.peek().as_ref() == Some(&clicked_on);
                    pressed_down.set(None);
                    if !by_finger {
                        on_key.call(clicked.clone());
                    }
                },
                if sends {
                    span { class: "key-label", "{text}" }
                    span { class: "key-return", "↵" }
                } else {
                    "{text}"
                }
            }
        }
    };
    rsx! {
        div { id: "keypad", class, role: "group", aria_label: "Keypad",
            for row in rows {
                div { class: row.class,
                    for pressed in row.keys {
                        {key(pressed)}
                    }
                }
            }
        }
    }
}

/// "▲ 27 WPM", or "▼ 27/21 WPM" under Farnsworth: the speed adaptive speed
/// chose, and which way it moved.
fn speed_label(speed: ChosenSpeed) -> String {
    let arrow = match speed.change {
        1 => "▲ ",
        -1 => "▼ ",
        _ => "",
    };
    if speed.char_wpm - speed.effective_wpm >= 0.5 {
        format!(
            "{arrow}{:.0}/{:.0} WPM",
            speed.char_wpm, speed.effective_wpm
        )
    } else {
        format!("{arrow}{:.0} WPM", speed.char_wpm)
    }
}

/// The open group, the one before it, the keypad, and the way out of the
/// session.
///
/// Only two groups are on screen, each in a slot of its own that does not
/// move: the one just answered above, dimmed, with how it went, and the open
/// one below it, with the box. The keypad takes the room under them that a
/// keyboard would have.
///
/// The answer box is local: [`AnswerDraft`] says when the session hears it.
/// Typing itself does not clone the session.
#[component]
pub fn TrainingView(
    current: usize,
    groups: Vec<String>,
    inputs: Vec<String>,
    confirmed: Vec<bool>,
    focused: usize,
    playing: bool,
    /// The current group, answered with a mistake, is sent once more with
    /// its answer shown.
    #[props(default)]
    reviewing: bool,
    locked: bool,
    repeat_total: u32,
    repeat_done: u32,
    /// The current group is being sent again, some of a send of it having
    /// gone unheard.
    #[props(default)]
    again: bool,
    /// Seconds left before the next group, while the session counts down.
    countdown: Option<u32>,
    /// Which group the count down leads to.
    #[props(default = CountdownTo::First)]
    countdown_to: CountdownTo,
    /// The session is on hold until Resume.
    #[props(default)]
    paused: bool,
    /// It is on hold because its sound stopped, rather than the page going
    /// out of sight.
    #[props(default)]
    sound_stopped: bool,
    /// It is on hold because the learner pressed the system's Back.
    #[props(default)]
    held: bool,
    /// The speed adaptive speed chose for the current group, if it chose.
    #[props(default)]
    speed: Option<ChosenSpeed>,
    /// Where the box's text waits on its way to the session.
    answer: AnswerOutbox,
    on_change: EventHandler<TypedAnswer>,
    on_confirm: EventHandler<()>,
    on_submit: EventHandler<()>,
    on_stop: EventHandler<()>,
    #[props(default)] on_resume: EventHandler<()>,
) -> Element {
    let send_index = (repeat_done + 1).min(repeat_total.max(1));
    let asking = use_discard_ask(Discarded::Session);
    let current_done = confirmed.get(current).copied().unwrap_or(false);
    // The open box is never drawn from the session, so a view drawn afresh
    // on a session under way — after a hot reload, say — starts its draft
    // from whatever the session holds of the open answer.
    let draft = AnswerDraft::use_new(answer, on_change, || {
        let held = inputs.get(current).filter(|_| !current_done)?;
        (!held.is_empty()).then(|| (current, held.clone()))
    });
    // The open slot shows the group in focus: the one being sent or
    // answered, or, between two groups, the one about to be sent.
    let open = focused;
    let open_done = confirmed.get(open).copied().unwrap_or(false);
    let is_active = focused_box_open(current, focused, &confirmed);
    let awaiting_play = !is_active && !open_done;
    let input_locked = (locked && is_active) || awaiting_play;
    let live = is_active && !input_locked;
    let sent_now = groups.get(current).cloned().unwrap_or_default();
    // The paddles key into the box while the keyboard can, along with the
    // send when typing is not locked while it plays: a letter timed from its
    // first contact, though it goes in only once its letter space has run
    // out.
    let keys = use_context::<PaddleKeys>();
    {
        let sent_now = sent_now.clone();
        keys.use_answer_box(live, move |letter, keyed| {
            draft.push(current, letter, &sent_now, keyed);
        });
    }
    // A letter keyed in full is in the answer when it closes, even with its
    // letter space still running out; and auto-confirm waits for a letter
    // still being keyed, as it would for a key still being typed.
    answer.use_entry(move || keys.finish_letter(), move || keys.letter_open());
    use_effect(use_reactive!(|current, current_done| {
        let _ = current;
        draft.settle(current_done);
        // A letter half keyed for one group is not the next one's.
        keys.stop();
    }));

    let over = reviewing && open == current;
    let placeholder = if paused {
        "Paused"
    } else if over {
        "No more groups"
    } else if countdown.is_some() {
        "Get ready…"
    } else if awaiting_play {
        "Waiting…"
    } else if input_locked {
        "Listening…"
    } else if live {
        "Type the group"
    } else {
        "Waiting…"
    };
    // The missed group being sent once more is shown there, the last one
    // too, which has no group after it to stand above.
    let previous = if reviewing {
        Some(current)
    } else {
        open.checked_sub(1)
            .filter(|&idx| confirmed.get(idx).copied().unwrap_or(false))
    };
    let on_key = use_callback(move |pressed: PadKey| {
        let keyed = MonoMs(mono_ms());
        if !live {
            // Next goes on from a missed group being shown, as Enter does.
            if reviewing && pressed == PadKey::Next {
                on_confirm.call(());
            }
            return;
        }
        match pressed {
            PadKey::Char(ch) => draft.push(current, ch, &sent_now, Some(keyed)),
            PadKey::Back => draft.pop(current, &sent_now),
            PadKey::Next => on_confirm.call(()),
            // A character not caught, skipped: its place held, and on.
            PadKey::Space => draft.push(current, SKIPPED, &sent_now, Some(keyed)),
            // A run's key: the keys a group is answered with have none.
            PadKey::Send(_) => {}
        }
    });
    // One short line. How to key with the paddles is the settings screen's to
    // say, beside the paddles, not something to read with a group to copy.
    // Each fits one line of a narrow phone, so the groups below never move
    // as it changes.
    let hint = if paused && sound_stopped {
        "Sound stopped — Resume to carry on."
    } else if paused && held {
        "Paused — Back again ends it, kept."
    } else if paused {
        "Paused while the page was out of sight."
    } else if countdown.is_some() {
        match countdown_to {
            CountdownTo::First => "Get ready — the first group is coming.",
            CountdownTo::Next => "Get ready — the next group is coming.",
            CountdownTo::Again => "Get ready — the group is coming again.",
        }
    } else if again {
        // Sent again with no count down and the box as it was: the line
        // only says why the same group is heard once more.
        "Part of it did not play — once more."
    } else if playing && locked && repeat_total > 1 {
        // The box opens after the last send, and keys after a group is sent
        // again are not timed; sent once, it is copied, and has a copy time.
        "Listen — typing locked, so not timed."
    } else if playing && locked {
        "Listen — the box opens when it ends."
    } else if playing {
        "Listen, or type along."
    } else if live {
        "Type what you heard."
    } else {
        "Next group on its way."
    };
    rsx! {
        div { style: "display: contents;",
            div { class: "card",
                div { class: "train-head",
                    p { class: "muted train-hint",
                        if reviewing {
                            // By the keys that answer a group: Next where
                            // there is a keypad, and Enter.
                            span { class: if !TOUCH_BUILD { "touch-only" }, "Next or " }
                            "Enter skips the replay."
                        } else {
                            "{hint}"
                        }
                    }
                    if let Some(speed) = speed {
                        span {
                            class: match speed.change {
                                1 => "chip speed-chip faster",
                                -1 => "chip speed-chip slower",
                                _ => "chip speed-chip",
                            },
                            title: "Adaptive speed",
                            {speed_label(speed)}
                        }
                    }
                    if repeat_total > 1 {
                        span { class: "chip",
                            Icon { name: IconName::Repeat }
                            "{repeat_total}× per group"
                        }
                    }
                }
                div { class: "train-groups",
                    // Held before the first answer too, so the open group
                    // below it never moves.
                    div { class: "group-slot",
                        if let Some(left) = countdown {
                            div { class: "group countdown", role: "status",
                                span { id: "countdown", class: "countdown-num", "{left}" }
                                span { class: "muted",
                                    match countdown_to {
                                        CountdownTo::First => format!("The first group starts in {left} s"),
                                        CountdownTo::Next => format!("The next group starts in {left} s"),
                                        CountdownTo::Again => format!("The group starts again in {left} s"),
                                    }
                                }
                            }
                        } else if let Some(idx) = previous {
                            PreviousCard {
                                idx,
                                sent: groups.get(idx).cloned().unwrap_or_default(),
                                received: inputs.get(idx).cloned().unwrap_or_default(),
                                reviewing,
                            }
                        } else {
                            div { class: "group placeholder",
                                span { class: "muted", "Each group you answer is checked here." }
                            }
                        }
                    }
                    OpenCard {
                        idx: open,
                        sent: groups.get(open).cloned().unwrap_or_default(),
                        live,
                        send_badge: (playing && repeat_total > 1)
                            .then(|| format!("Send {send_index}/{repeat_total}")),
                        placeholder,
                        goes_on: reviewing,
                        over,
                        draft,
                        on_confirm,
                    }
                }
            }
            Keypad { open: live, goes_on: reviewing, rows: group_rows(), on_key }
            // End session, and Discard, which asks once more first
            // ([`crate::ui::discard`]). Keep it puts the cursor back in the
            // open box.
            div { class: if asking.is_open() { "train-actions asking" } else { "train-actions" },
                if asking.is_open() {
                    DiscardAsk {
                        what: Discarded::Session,
                        on_discard: move |()| on_stop.call(()),
                        on_keep: move |()| {
                            asking.close();
                            if live {
                                focus_box(open);
                            }
                        },
                    }
                } else {
                    if paused {
                        button {
                            id: control_id("btn", "resume"),
                            class: "btn btn-primary",
                            onclick: move |_| on_resume.call(()),
                            Icon { name: IconName::Play }
                            "Resume"
                        }
                    }
                    button {
                        id: control_id("btn", "end session"),
                        class: if paused { "btn btn-secondary" } else { "btn btn-primary" },
                        onclick: move |_| on_submit.call(()),
                        Icon { name: IconName::Flag }
                        "End session"
                    }
                    DiscardButton { asking }
                }
            }
        }
    }
}

#[cfg(test)]
mod speed_tests {
    use super::{ChosenSpeed, speed_label};

    #[test]
    fn the_chosen_speed_says_which_way_it_moved() {
        let speed = |char_wpm, effective_wpm, change| ChosenSpeed {
            char_wpm,
            effective_wpm,
            change,
        };
        assert_eq!(speed_label(speed(27.0, 27.0, 1)), "▲ 27 WPM");
        assert_eq!(speed_label(speed(24.4, 24.4, -1)), "▼ 24 WPM");
        assert_eq!(speed_label(speed(20.0, 20.0, 0)), "20 WPM");
        assert_eq!(speed_label(speed(25.0, 15.0, 0)), "25/15 WPM", "Farnsworth");
    }
}

#[cfg(test)]
mod tests {
    use super::{PAD_LAST, PAD_ROWS, coded_as_input_methods, pad_name};
    use crate::testing::{Ui, run, test_settings};
    use cw_core::CharSetMode;
    use dioxus::prelude::{Code, Key};

    /// In a browser, an Enter or a Space given the input method's key code
    /// is its own, as WebKit hands over the one that ends a composition
    /// once the composition is over; one given its own code, as Chrome on
    /// Android sends the Enter that ends a word and confirms it, is the
    /// field's, and so is any other key, whatever its code. WebKit's Enter
    /// confirmed a group, or keyed a run's message, mid-word, and its Space
    /// skipped a character, or moved the cursor on.
    #[test]
    fn an_enter_or_a_space_coded_as_the_input_methods_is_its_own() {
        let space = Key::Character(" ".into());
        assert!(coded_as_input_methods(&Key::Enter, Code::Enter, 229));
        assert!(coded_as_input_methods(&Key::Enter, Code::NumpadEnter, 229));
        assert!(coded_as_input_methods(&space, Code::Space, 229));
        assert!(!coded_as_input_methods(&Key::Enter, Code::Enter, 13));
        assert!(!coded_as_input_methods(&space, Code::Space, 32));
        let letter = Key::Character("a".into());
        assert!(!coded_as_input_methods(&letter, Code::KeyA, 229));
    }

    /// Every character a group can be sent in has a key, once, and every key
    /// a name of its own.
    #[test]
    fn the_keypad_has_a_key_for_every_character_and_one_only() {
        let keys: Vec<char> = PAD_ROWS
            .iter()
            .flat_map(|row| row.chars())
            .chain(PAD_LAST)
            .collect();
        for ch in ('A'..='Z').chain('0'..='9').chain("/=+?,.".chars()) {
            assert!(cw_core::morse_for(ch).is_some(), "{ch} is not sendable");
            assert_eq!(keys.iter().filter(|&&key| key == ch).count(), 1, "{ch}");
        }
        assert!(keys.iter().all(|&key| cw_core::morse_for(key).is_some()));
        let mut ids: Vec<String> = keys.iter().map(|&key| pad_name(key).0).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), keys.len(), "{ids:?}");
        assert!(ids.contains(&"key-slash".to_string()), "{ids:?}");
        assert!(ids.contains(&"key-a".to_string()), "{ids:?}");
    }

    /// Two groups on screen at most, in their own slots, then the keypad,
    /// then the session's buttons.
    #[test]
    fn only_the_open_group_and_the_one_before_it_are_shown() {
        run(|| async {
            let mut settings = test_settings();
            settings.curriculum.num_groups = 3;
            let (mut ui, _recorder) = Ui::app_with_settings(settings);
            ui.click("btn-start-training");
            let html = ui.html();
            assert!(html.contains(r#"id="group-card-0""#), "{html}");
            assert!(!html.contains(r#"id="group-card-1""#), "{html}");
            assert!(!html.contains(r#"id="group-card-2""#), "{html}");
            assert!(ui.has("Each group you answer is checked here."));
            let at = |needle: &str| {
                html.find(needle)
                    .unwrap_or_else(|| panic!("no {needle} in {html}"))
            };
            assert!(at(r#"id="group-input-0""#) < at(r#"id="key-q""#), "{html}");
            assert!(
                at(r#"id="key-next""#) < at(r#"id="btn-end-session""#),
                "{html}"
            );
            assert_eq!(html.matches("inputmode=\"none\"").count(), 1, "{html}");
        });
    }

    /// A session is drawn as the stylesheet's rule for short phones names it
    /// (`styles_tests.rs`): its root is a `.train`, and the group answered a
    /// `.group.done` with what was sent in its top row beside the mark, then
    /// its comparison, the sent group over the copy, a box for every
    /// character typed past the end. A class renamed, or a wrapper put in,
    /// would leave the keypad's last row under the foot of a 360×640 phone.
    #[test]
    fn a_session_is_drawn_as_the_rule_for_short_phones_names_it() {
        run(|| async {
            let (mut ui, recorder) = Ui::app_with_settings(test_settings());
            ui.click("btn-start-training");
            let your_turn = r#"class="progress-status">Your turn<"#;
            assert!(ui.run_until(5_000, |ui| ui.has(your_turn)).await);
            let sent = recorder.texts().first().cloned().expect("a group was sent");
            ui.type_into("group-input-0", &format!("{sent}XY"));
            ui.press_enter("group-input-0");
            let html = ui.html();
            assert!(html.contains(r#"<div class="stack train">"#), "{html}");
            let top_row = format!(
                r#"<div id="group-card-0" class="group done"><div class="row-between"><span class="badge">1</span><div class="row" style="gap: 0.4rem;"><span class="sent">{sent}</span>"#
            );
            assert!(html.contains(&top_row), "{html}");
            let sent_row: String = sent
                .chars()
                .map(|ch| format!(r#"<span class="ch sent-row">{ch}</span>"#))
                .collect();
            let comparison = format!(
                r#"<div class="stack-sm comparison" style="gap: 3px;"><div class="chars">{sent_row}</div><div class="chars">"#
            );
            assert!(html.contains(&comparison), "{html}");
            let copy = html[html.find(&comparison).expect("the comparison") + comparison.len()..]
                .split("</div>")
                .next()
                .unwrap_or_default();
            assert_eq!(
                copy.matches("<span").count(),
                sent.chars().count() + 2,
                "{copy}"
            );
        });
    }

    /// A group with a mistake stays up with what was sent and is sent once
    /// more before the next goes out, and the keys that answer a group, Next
    /// and Enter, go straight on from it. The last group is no different,
    /// and the results follow.
    #[test]
    fn a_missed_group_is_shown_and_sent_once_more() {
        for skipped in [None, Some("next"), Some("enter")] {
            run(|| async move {
                let mut settings = test_settings();
                settings.playback.replay_missed = true;
                let (mut ui, recorder) = Ui::app_with_settings(settings);
                ui.click("btn-start-training");
                for index in 0..2 {
                    assert!(ui.run_until(5_000, |ui| ui.has("Your turn")).await);
                    let before = recorder.texts();
                    let field = format!("group-input-{index}");
                    ui.type_into(&field, "##");
                    ui.press_enter(&field);
                    assert!(ui.has("Once more"), "{}", ui.html());
                    assert!(ui.has("Enter skips the replay."));
                    assert!(ui.has(r#"class="group done review""#));
                    assert_eq!(ui.has("No more groups"), index == 1);
                    assert!(ui.input_tag("key-k").contains("disabled"));
                    assert!(!ui.input_tag("key-next").contains("disabled"));
                    ui.advance(700).await;
                    assert_eq!(recorder.texts(), before, "time to read it first");
                    match skipped {
                        Some("next") => ui.click("key-next"),
                        Some(_) => ui.press_enter("group-input-1"),
                        _ => {
                            let sent = before.last().expect("a group").clone();
                            let replayed = [before, vec![sent]].concat();
                            assert!(
                                ui.run_until(3_000, |_| recorder.texts() == replayed).await,
                                "{:?}",
                                recorder.texts()
                            );
                            assert!(ui.has("Once more"));
                            assert!(ui.run_until(5_000, |ui| !ui.has("Once more")).await);
                            continue;
                        }
                    }
                    assert!(!ui.has("Once more"), "{}", ui.html());
                }
                assert!(ui.run_until(5_000, |ui| ui.has("Session complete")).await);
                let sessions = ui.store.load_sessions();
                assert_eq!(sessions[0].groups.len(), 2, "no replay is scored");
            });
        }
    }

    /// In every group mode, with no pause after a group or one, Enter leaves
    /// the header saying the next group is coming, beside the plain dot, for
    /// as long as the box waits for it; "Your turn" comes back with the green
    /// dot once the next group's box opens.
    #[test]
    fn between_groups_the_header_waits_with_the_box() {
        const YOUR_TURN: &str = r#"class="progress-status">Your turn<"#;
        const NEXT_GROUP: &str = r#"class="progress-status">Next group…<"#;
        const READY: &str = r#"class="status-dot ready""#;
        const PLAIN: &str = r#"class="status-dot""#;
        for mode in [
            CharSetMode::Koch,
            CharSetMode::Digits,
            CharSetMode::Mixed,
            CharSetMode::Callsign,
            CharSetMode::Words,
        ] {
            for pause in [0.0, 2.0] {
                run(|| async move {
                    let case = format!("{mode:?}, a pause of {pause} s");
                    let mut settings = test_settings();
                    settings.curriculum.char_set_mode = mode;
                    settings.playback.group_pause_sec = pause;
                    let (mut ui, recorder) = Ui::app_with_settings(settings);
                    ui.click("btn-start-training");
                    assert!(ui.run_until(5_000, |ui| ui.has(YOUR_TURN)).await, "{case}");
                    assert!(ui.has(READY), "{case}");
                    let sent = recorder.texts().first().cloned().expect("a group was sent");
                    ui.type_into("group-input-0", &sent);
                    ui.press_enter("group-input-0");
                    let between = |ui: &Ui| {
                        ui.has(NEXT_GROUP)
                            && ui.has(PLAIN)
                            && !ui.has(YOUR_TURN)
                            && !ui.has(READY)
                            && ui.input_tag("group-input-1").contains("Waiting…")
                    };
                    assert!(between(&ui), "{case}: {}", ui.html());
                    if pause > 0.0 {
                        ui.advance(1_000).await;
                        assert!(between(&ui), "{case}: {}", ui.html());
                    }
                    assert!(ui.run_until(5_000, |ui| ui.has(YOUR_TURN)).await, "{case}");
                    assert!(ui.has(READY), "{case}");
                    assert!(!ui.has(NEXT_GROUP), "{case}");
                    assert!(
                        ui.input_tag("group-input-1").contains("Type the group"),
                        "{case}"
                    );
                });
            }
        }
    }
}
