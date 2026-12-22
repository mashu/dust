//! What the operators' abbreviations and Q-codes mean.
//!
//! The parser knows every word here. A host can show the meanings to someone
//! learning, and the corpus tools offer them to whatever writes the free talk.

/// Every abbreviation and Q-code, with what it means.
pub const GLOSSARY: &[(&str, &str)] = &[
    ("AA", "all after"),
    ("AB", "all before"),
    ("ABT", "about"),
    ("ADR", "address"),
    ("AGN", "again"),
    ("ANR", "another"),
    ("ANT", "antenna"),
    ("AR", "end of message"),
    ("ARND", "around"),
    ("ARRL", "American Radio Relay League"),
    ("AS", "wait"),
    ("B4", "before"),
    ("BCI", "broadcast interference"),
    ("BCNU", "be seeing you"),
    ("BK", "break"),
    ("BN", "all between"),
    ("BTR", "better"),
    ("BTU", "back to you"),
    ("BUG", "semiautomatic mechanical key"),
    ("BURO", "QSL bureau"),
    ("C", "yes, correct"),
    ("CALL", "callsign"),
    ("CBA", "callbook address"),
    ("CFM", "confirm"),
    ("CK", "check"),
    ("CL", "clear, closing the station"),
    ("CLG", "calling"),
    ("CONDX", "conditions"),
    ("COS", "because"),
    ("CPY", "copy"),
    ("CQ", "calling any station"),
    ("CS", "callsign"),
    ("CTL", "control"),
    ("CU", "see you"),
    ("CUAGN", "see you again"),
    ("CUD", "could"),
    ("CUL", "see you later"),
    ("CUZ", "because"),
    ("CW", "continuous wave, Morse"),
    ("CX", "conditions"),
    ("DE", "from, this is"),
    ("DN", "down"),
    ("DR", "dear"),
    ("DX", "distance, foreign stations"),
    ("EMRG", "emergency"),
    ("ENUF", "enough"),
    ("ES", "and"),
    ("FB", "fine business, good"),
    ("FER", "for"),
    ("FM", "from"),
    ("FREQ", "frequency"),
    ("FWD", "forward"),
    ("GA", "good afternoon, or go ahead"),
    ("GB", "goodbye"),
    ("GD", "good"),
    ("GE", "good evening"),
    ("GG", "going"),
    ("GL", "good luck"),
    ("GM", "good morning"),
    ("GN", "good night"),
    ("GND", "ground"),
    ("GUD", "good"),
    ("GX", "ground"),
    ("HEE", "laughter"),
    ("HI", "laughter"),
    ("HPE", "hope"),
    ("HR", "here, hear"),
    ("HV", "have"),
    ("HW", "how, how copy"),
    ("II", "I say again"),
    ("IMP", "impedance"),
    ("K", "over"),
    ("KN", "over, the station named only"),
    ("LID", "poor operator"),
    ("MH", "metres high"),
    ("MILS", "milliamperes"),
    ("MNI", "many"),
    ("MSG", "message"),
    ("N", "no, nine"),
    ("NIL", "nothing"),
    ("NR", "number, near"),
    ("NW", "now"),
    ("NX", "noise, noisy"),
    ("OB", "old boy"),
    ("OC", "old chap"),
    ("OK", "okay"),
    ("OM", "old man, any male operator"),
    ("OO", "official observer"),
    ("OOTC", "Old Old Timers Club"),
    ("OP", "operator"),
    ("OT", "old timer"),
    ("OTC", "Old Timers Club"),
    ("PLS", "please"),
    ("PSE", "please"),
    ("PWR", "power"),
    ("PX", "prefix"),
    ("QCWA", "Quarter Century Wireless Association"),
    ("R", "received, or are"),
    ("RCVR", "receiver"),
    ("RDY", "ready"),
    ("RFI", "radio-frequency interference"),
    ("RIG", "radio apparatus"),
    ("RPRT", "report"),
    ("RPT", "repeat, or report"),
    ("RST", "readability, strength, tone"),
    ("RTTY", "radioteletype"),
    ("RX", "receiver"),
    ("SAE", "self-addressed envelope"),
    ("SASE", "self-addressed stamped envelope"),
    ("SED", "said"),
    ("SEZ", "says"),
    ("SFR", "so far"),
    ("SIG", "signal"),
    ("SIGS", "signals"),
    ("SK", "end of contact, or a silent key"),
    ("SKED", "schedule"),
    ("SN", "soon"),
    ("SNR", "signal-to-noise ratio"),
    ("SRI", "sorry"),
    ("SSB", "single sideband"),
    ("STN", "station"),
    ("T", "zero"),
    ("TEMP", "temperature"),
    ("TFC", "traffic"),
    ("TKS", "thanks"),
    ("TMW", "tomorrow"),
    ("TNX", "thanks"),
    ("TRE", "there"),
    ("TT", "that"),
    ("TU", "thank you"),
    ("TVI", "television interference"),
    ("TX", "transmit, transmitter"),
    ("TXRX", "transceiver"),
    ("TXT", "text"),
    ("U", "you"),
    ("UFB", "ultra fine business, very good"),
    ("UR", "your, you are"),
    ("URS", "yours"),
    ("VX", "voice, or old man"),
    ("VY", "very"),
    ("W", "watts"),
    ("WA", "word after"),
    ("WB", "word before"),
    ("WDS", "words"),
    ("WID", "with"),
    ("WKD", "worked"),
    ("WKG", "working"),
    ("WL", "will"),
    ("WUD", "would"),
    ("WX", "weather"),
    ("XCVR", "transceiver"),
    ("XMTR", "transmitter"),
    ("XYL", "wife"),
    ("YF", "wife"),
    ("YL", "young lady, any female operator"),
    ("YR", "your, you are"),
    ("Z", "Zulu time, UTC"),
    ("ZX", "zero beat"),
    ("33", "greeting between YLs"),
    ("44", "handshake"),
    ("55", "wishing success"),
    ("72", "best wishes, low power"),
    ("73", "best regards"),
    ("77", "long live CW"),
    ("88", "love and kisses"),
    ("99", "get lost"),
    ("QRA", "name of your station"),
    ("QRG", "exact frequency"),
    ("QRH", "does my frequency vary"),
    ("QRI", "how is my tone"),
    ("QRK", "signal intelligibility"),
    ("QRL", "are you busy, or this frequency is busy"),
    ("QRM", "interference"),
    ("QRN", "static"),
    ("QRO", "increase power, high power"),
    ("QRP", "decrease power, low power"),
    ("QRQ", "send faster"),
    ("QRS", "send slower"),
    ("QRT", "stop sending"),
    ("QRU", "nothing for you"),
    ("QRV", "ready"),
    ("QRW", "tell him you are calling"),
    ("QRX", "wait, when will you call again"),
    ("QRZ", "who is calling me"),
    ("QSA", "signal strength"),
    ("QSB", "fading"),
    ("QSD", "defective keying"),
    ("QSG", "send so many messages at a time"),
    ("QSK", "break-in"),
    ("QSL", "acknowledge receipt, or a QSL card"),
    ("QSM", "repeat the last message"),
    ("QSO", "a contact"),
    ("QSP", "relay to"),
    ("QST", "call to all amateurs, or the ARRL magazine"),
    ("QSV", "send a series of Vs"),
    ("QSW", "will you transmit on"),
    ("QSX", "will you listen for"),
    ("QSY", "change frequency"),
    ("QSZ", "send each word more than once"),
    ("QTA", "cancel message number"),
    ("QTB", "do you agree with my word count"),
    ("QTC", "messages to send"),
    ("QTH", "location"),
    ("QTR", "what is your time"),
    ("QTV", "stand guard for you"),
    ("QTX", "keep your station open"),
    ("QUA", "news of"),
];

/// Words the bots do not say: an insult, things meant for particular people or
/// clubs, and a word that should not be simulated.
pub const NOT_FOR_BOTS: &[&str] = &["33", "44", "88", "99", "EMRG", "LID"];

/// Words that end a QSO, or are only sent when one is ending. They have no
/// place in free talk.
const GOODBYES: &[&str] = &[
    "55", "72", "73", "77", "BCNU", "CL", "CU", "CUAGN", "CUL", "GB", "GN", "QRT", "SK",
];

/// Procedure, cut numbers and units: a QSO's scaffolding, which free talk has
/// no use for.
const SCAFFOLDING: &[&str] = &["AR", "BK", "CQ", "DE", "K", "KN", "N", "QRZ", "T", "W", "Z"];

/// What `word` means, if it is one of the operators' words.
pub fn meaning(word: &str) -> Option<&'static str> {
    GLOSSARY
        .iter()
        .find(|(known, _)| *known == word)
        .map(|(_, meaning)| *meaning)
}

/// Whether free talk may use `word`: letters only, apart from `B4`, and no
/// goodbye, no scaffolding, and nothing the bots do not say.
pub fn fit_for_free_talk(word: &str) -> bool {
    (word.bytes().all(|b| b.is_ascii_uppercase()) || word == "B4")
        && !GOODBYES.contains(&word)
        && !SCAFFOLDING.contains(&word)
        && !NOT_FOR_BOTS.contains(&word)
}

/// The words free talk may use, with what they mean.
pub fn free_talk_words() -> impl Iterator<Item = (&'static str, &'static str)> {
    GLOSSARY
        .iter()
        .copied()
        .filter(|(word, _)| fit_for_free_talk(word))
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn every_word_is_there_once_and_can_be_sent() {
        let mut words: Vec<&str> = GLOSSARY.iter().map(|(word, _)| *word).collect();
        for word in &words {
            assert!(
                word.bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()),
                "{word}"
            );
        }
        let all = words.len();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), all);
    }

    #[test]
    fn every_list_names_real_words() {
        for word in NOT_FOR_BOTS.iter().chain(GOODBYES).chain(SCAFFOLDING) {
            assert!(meaning(word).is_some(), "{word}");
        }
    }

    #[test]
    fn free_talk_keeps_to_words_that_say_nothing_structural() {
        for word in ["FB", "QSB", "B4", "CONDX", "UFB"] {
            assert!(fit_for_free_talk(word), "{word}");
        }
        for word in ["73", "SK", "LID", "99", "K", "DE", "CQ", "FT8"] {
            assert!(!fit_for_free_talk(word), "{word}");
        }
    }
}
