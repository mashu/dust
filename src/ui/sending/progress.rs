//! How sending has gone, on the practice's own screen: the shares sent right
//! and the speed of the groups, and each character as the Letter accuracy
//! card has it of copying, the ones that need the most work first.

use cw_core::{
    CharacterDiagnostic, GroupsSent, LEFT_OUT, RecognitionBands, SendingRecord, UNREADABLE,
};
use dioxus::prelude::*;

use crate::ui::letters::row_view;
use crate::ui::widgets::{CardHead, IconName, control_id, pretty_number};

/// How many characters are listed until every one is asked for: the ones to
/// work on, rather than a page of them under what is being keyed.
const LISTED: usize = 5;

/// What `letter` mostly came out as where it went wrong.
fn came_out(record: &SendingRecord, letter: char) -> Option<String> {
    let (keyed, times) = record.came_out(letter)?;
    let what = match keyed {
        LEFT_OUT => "left out".to_string(),
        UNREADABLE => "came out as no character".to_string(),
        keyed => format!("came out as {keyed}"),
    };
    Some(match times {
        1 => format!("{what} once"),
        2 => format!("{what} twice"),
        times => format!("{what} {times} times"),
    })
}

/// The card.
#[component]
pub fn SendingProgress(record: SendingRecord) -> Element {
    let mut every = use_signal(|| false);
    let letters: Vec<CharacterDiagnostic> = record.letters();
    let listed = if every() { letters.len() } else { LISTED };
    let whole = |value: Option<f64>, unit: &str| {
        value.map_or("—".to_string(), |value| {
            format!("{}{unit}", pretty_number(value.round()))
        })
    };
    let groups = record.groups();
    let group_share = groups.map_or("—".to_string(), |GroupsSent { tries, right, .. }| {
        format!("{right} of {tries}")
    });
    rsx! {
        div { id: "sending-progress", class: "card stack-sm",
            CardHead {
                icon: IconName::Chart,
                title: "How you send",
                note: "How often each comes out right the first time",
            }
            if letters.is_empty() {
                p { class: "muted hint", "Send a few characters to see which need work." }
            } else {
                div { class: "grid-3",
                    div { class: "kpi emerald",
                        div { class: "tiny", "Letters right" }
                        div { class: "value", {whole(record.right_pct(), "%")} }
                    }
                    div { class: "kpi indigo",
                        div { class: "tiny", "Groups right" }
                        div { class: "value", "{group_share}" }
                    }
                    div { class: "kpi blue",
                        div { class: "tiny", "Group WPM" }
                        div { class: "value",
                            {whole(groups.and_then(|groups| groups.wpm), "")}
                        }
                    }
                }
                div { class: "stat-rows", role: "list",
                    for letter in letters.iter().take(listed) {
                        {
                            let came_out = came_out(&record, letter.letter);
                            row_view(letter, RecognitionBands::default(), false, came_out)
                        }
                    }
                }
                if letters.len() > LISTED {
                    button {
                        id: control_id("btn", "every character sent"),
                        class: if every() { "link-toggle board-more open" } else { "link-toggle board-more" },
                        onclick: move |_| every.toggle(),
                        if every() {
                            "Show the {LISTED} to work on"
                        } else {
                            "Show all {letters.len()}"
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Ui;
    use cw_core::{GroupTry, LetterTry, SendingTries};

    fn record(letters: &[(char, &str)], groups: &[Option<f64>]) -> SendingRecord {
        let letters = letters.iter().flat_map(|(asked, keyed)| {
            let asked = *asked;
            keyed.chars().map(move |keyed| LetterTry { asked, keyed })
        });
        let groups = groups.iter().map(|wpm| GroupTry {
            right: wpm.is_some(),
            wpm: *wpm,
        });
        let mut record = SendingRecord::default();
        record.add(&SendingTries {
            letters: letters.collect(),
            groups: groups.collect(),
        });
        record
    }

    fn html(record: SendingRecord) -> String {
        Ui::new(SendingProgress, SendingProgressProps { record }).html()
    }

    #[test]
    fn nothing_sent_yet_says_so() {
        let html = html(SendingRecord::default());
        assert!(html.contains("Send a few characters"), "{html}");
        assert!(!html.contains("kpi"), "{html}");
    }

    /// The characters that need work come first, with what each mostly came
    /// out as; the groups with how many were right and how fast.
    #[test]
    fn the_characters_to_work_on_come_first() {
        let html = html(record(
            &[
                ('K', "KKKKKKKKKK"),
                ('C', "CKKCKK"),
                ('S', "SSSSI*S_"),
                ('E', "E"),
            ],
            &[Some(16.4), None, Some(18.0)],
        ));
        let at = |text: &str| {
            html.find(text)
                .unwrap_or_else(|| panic!("no {text}: {html}"))
        };
        let row = |letter: &str| at(&format!("id=\"letter-{letter}\""));
        assert!(row("c") < row("s") && row("s") < row("e"));
        assert!(row("e") < row("k"));
        at("came out as K 4 times");
        at("left out once");
        at("2 of 3");
        at(">17<");
        assert!(!html.contains("Show all"), "four are listed as they are");
    }

    /// The few to work on, until every one is asked for.
    #[test]
    fn every_character_is_a_press_away() {
        let letters = ["K", "M", "U", "R", "E", "S", "N"];
        let letters = letters.map(|ch| (ch.chars().next().expect("one"), ch));
        let record = record(&letters, &[]);
        let mut ui = Ui::new(SendingProgress, SendingProgressProps { record });
        let rows = |ui: &Ui| ui.html().matches("role=\"listitem\"").count();
        assert_eq!(rows(&ui), LISTED);
        assert!(ui.has("Show all 7"), "{}", ui.html());
        ui.click("btn-every-character-sent");
        assert_eq!(rows(&ui), 7);
        assert!(ui.has("Show the 5 to work on"));
    }

    #[test]
    fn no_group_sent_yet_has_no_share_of_them() {
        let html = html(record(&[('K', "KC")], &[]));
        assert_eq!(html.matches(">—<").count(), 2, "{html}");
    }
}
