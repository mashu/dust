//! How sending has gone, on a tab of Stats: the shares sent right and the speed of the groups, and each character as the Letter accuracy
//! card has it of copying, the ones that need the most work first.

use cw_core::{
    CharacterDiagnostic, GroupsSent, LEFT_OUT, RecognitionBands, SendingRecord, UNREADABLE,
};
use dioxus::prelude::*;

use crate::ui::letters::row_view;
use crate::ui::widgets::{CardHead, IconName, pretty_number};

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
    let letters: Vec<CharacterDiagnostic> = record.letters();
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
                p { class: "muted hint", "Nothing sent yet. Practise sending, and the characters that need work come first here." }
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
                    for letter in &letters {
                        {
                            let came_out = came_out(&record, letter.letter);
                            row_view(letter, RecognitionBands::default(), false, came_out)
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
            ..SendingTries::default()
        });
        record
    }

    fn html(record: SendingRecord) -> String {
        Ui::new(SendingProgress, SendingProgressProps { record }).html()
    }

    #[test]
    fn nothing_sent_yet_says_so() {
        let html = html(SendingRecord::default());
        assert!(html.contains("Nothing sent yet"), "{html}");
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
    }

    #[test]
    fn no_group_sent_yet_has_no_share_of_them() {
        let html = html(record(&[('K', "KC")], &[]));
        assert_eq!(html.matches(">—<").count(), 2, "{html}");
    }
}
