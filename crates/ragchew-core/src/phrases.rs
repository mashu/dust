//! The phrase bank: the ways an act is worded, by how much the operator says.
//!
//! Two rules keep the bank honest with the parser. A value of the *other*
//! station's never follows a topic keyword (`FB {HIS_ANT}`, not
//! `NICE ANT {HIS_ANT}`), or the listener would take it for the speaker's. And
//! a report heard is never sent back as digits, for the same reason.

use crate::act::Act;
use crate::topic::Topic;

type List = &'static [&'static str];

/// The words for one act.
#[derive(Clone, Copy)]
pub(crate) struct Bank {
    pub terse: List,
    pub plain: List,
    pub chatty: List,
}

/// The phrases the bank has for `act`, whoever is talking.
pub fn bank_phrases(act: Act) -> impl Iterator<Item = &'static str> {
    let Bank {
        terse,
        plain,
        chatty,
    } = words_for(act);
    terse.iter().chain(plain).chain(chatty).copied()
}

/// Whether `text` is word for word a phrase the bank has for an act that
/// frames an over, carries a fact or answers what was heard: a roger, a
/// thank-you, a greeting, a word on free talk or a remark on a fact, a
/// question, a goodbye. Of the bank's phrases only free talk is left out.
pub fn is_frame_phrase(text: &str) -> bool {
    const PLAIN: [Act; 19] = [
        Act::Cq,
        Act::Qrz,
        Act::AnswerCq,
        Act::Header,
        Act::Roger,
        Act::RogerPart,
        Act::Greet,
        Act::GreetName,
        Act::ThanksCall,
        Act::ThanksReport,
        Act::Decline,
        Act::FreeAck,
        Act::NilCopy,
        Act::HandOver,
        Act::ThanksQso,
        Act::Excuse,
        Act::Farewell,
        Act::SignOff,
        Act::Final,
    ];
    let about = |topic| {
        [
            Act::Tell(topic),
            Act::Again(topic),
            Act::Ask(topic),
            Act::Wonder(topic),
            Act::Remark(topic),
        ]
    };
    PLAIN
        .into_iter()
        .chain(Topic::ALL.into_iter().flat_map(about))
        .any(|act| bank_phrases(act).any(|phrase| phrase == text))
}

const fn bank(terse: List, plain: List, chatty: List) -> Bank {
    Bank {
        terse,
        plain,
        chatty,
    }
}

pub(crate) fn words_for(act: Act) -> Bank {
    match act {
        Act::Cq => bank(
            &[
                "CQ CQ DE {MY_CALL} {MY_CALL} K",
                "CQ DE {MY_CALL} {MY_CALL} K",
            ],
            &[
                "CQ CQ CQ DE {MY_CALL} {MY_CALL} {MY_CALL} K",
                "CQ CQ CQ DE {MY_CALL} {MY_CALL} PSE K",
                "CQ CQ DE {MY_CALL} {MY_CALL} {MY_CALL} K",
                "CQ CQ CQ DE {MY_CALL} {MY_CALL} PLS K",
                "QRL? DE {MY_CALL} = CQ CQ CQ DE {MY_CALL} {MY_CALL} K",
            ],
            &[
                "CQ CQ CQ DE {MY_CALL} {MY_CALL} {MY_CALL} = CQ CQ CQ DE {MY_CALL} {MY_CALL} {MY_CALL} PSE K",
                "CQ CQ CQ CQ DE {MY_CALL} {MY_CALL} {MY_CALL} PSE K",
                "QRL? QRL? DE {MY_CALL} = CQ CQ CQ DE {MY_CALL} {MY_CALL} {MY_CALL} PSE K",
            ],
        ),
        Act::Qrz => bank(
            &["QRZ? DE {MY_CALL} K"],
            &[
                "QRZ? DE {MY_CALL} K",
                "QRZ? QRZ? DE {MY_CALL} K",
                "QRZ? UR CS? DE {MY_CALL} K",
            ],
            &[
                "SRI QRZ? DE {MY_CALL} {MY_CALL} K",
                "SRI NIL CPY QRZ? DE {MY_CALL} K",
            ],
        ),
        Act::AnswerCq => bank(
            &["{HIS_CALL} DE {MY_CALL} K"],
            &[
                "{HIS_CALL} DE {MY_CALL} {MY_CALL} K",
                "{HIS_CALL} DE {MY_CALL} {MY_CALL} {MY_CALL} K",
                "{HIS_CALL} DE {MY_CALL} {MY_CALL} AR",
            ],
            &[
                "{HIS_CALL} {HIS_CALL} DE {MY_CALL} {MY_CALL} {MY_CALL} K",
                "{HIS_CALL} DE {MY_CALL} {MY_CALL} PSE K",
                "{HIS_CALL} DE {MY_CALL} {MY_CALL} PLS K",
            ],
        ),
        Act::Header => bank(
            &["{HIS_CALL} DE {MY_CALL}"],
            &["{HIS_CALL} DE {MY_CALL}"],
            &[
                "{HIS_CALL} DE {MY_CALL}",
                "{HIS_CALL} {HIS_CALL} DE {MY_CALL}",
            ],
        ),
        Act::Roger => bank(
            &["R", "R R", "QSL"],
            &["R R", "R R R", "R R FB", "QSL", "R R QSL", "OK OK"],
            &[
                "R R SOLID CPY",
                "R R ALL CPY",
                "R R FB CPY",
                "R R ALL OK",
                "R R UFB CPY",
                "QSL ALL",
                "R R CFM ALL",
            ],
        ),
        Act::RogerPart => bank(
            &["R"],
            &[
                "R PART CPY",
                "R MOST CPY",
                "R R BUT QSB",
                "R BUT QRM",
                "R BUT QRN HR",
                "R MOST CPY BUT NX",
            ],
            &[
                "R R MOST CPY BUT QSB",
                "R OM BUT SIG FADING",
                "R R SRI BAD QSB HR",
                "R BUT QRM ON FREQ HR",
                "R R BUT UR SIGS DN IN QSB",
                "R MOST CPY BUT HV NX HR",
            ],
        ),
        Act::Greet => bank(
            &["{GREETING}"],
            &[
                "{GREETING} OM",
                "{GREETING} DR OM",
                "{GREETING} OB",
                "{GREETING} YL",
            ],
            &[
                "{GREETING} DR OM",
                "{GREETING} DR YL",
                "{GREETING} OM ES HELLO",
                "{GREETING} OB",
                "{GREETING} OC",
                "{GREETING} OT",
            ],
        ),
        Act::GreetName => bank(
            &["{GREETING} {HIS_NAME}"],
            &["{GREETING} {HIS_NAME}", "{GREETING} DR {HIS_NAME}"],
            &[
                "{GREETING} DR {HIS_NAME}",
                "VY NICE TO MEET U {HIS_NAME}",
                "FB {HIS_NAME} ES {GREETING}",
                "TKS {HIS_NAME} ES {GREETING}",
            ],
        ),
        Act::ThanksCall => bank(
            &["TU", "TNX CALL", "TKS CALL"],
            &[
                "TNX FER CALL",
                "TNX FER THE CALL",
                "TU FER CALL",
                "TKS FER CALL",
                "TKS FER CLG",
                "TNX FER UR CALL",
            ],
            &[
                "MNI TNX FER CALL",
                "VY TNX FER THE CALL",
                "GLAD U CALLED ES TNX",
                "MNI TKS FER CLG ME",
                "TNX FER CLG ME OM",
            ],
        ),
        Act::ThanksReport => bank(
            &["TNX RPRT", "TU"],
            &[
                "TNX FER RPRT",
                "TNX FER THE RPRT",
                "TU FER RPRT",
                "TKS FER RPRT",
                "TNX FER SIG RPRT",
            ],
            &["MNI TNX FER FB RPRT", "VY TNX FER RPRT", "TKS FER UFB RPRT"],
        ),
        Act::Tell(topic) => tell(topic),
        Act::Again(topic) => again(topic),
        Act::Decline => bank(
            &["SRI NO INFO"],
            &["SRI NO INFO", "SRI NIL INFO"],
            &["SRI OM NO INFO ON THAT", "SRI NIL INFO HR"],
        ),
        Act::Ask(topic) => ask(topic),
        Act::Wonder(topic) => wonder(topic),
        Act::Remark(topic) => remark(topic),
        Act::FreeAck => bank(
            &["R", "FB", "QSL", "OK", "C"],
            &[
                "R FB",
                "R TNX INFO",
                "FB OM",
                "R TKS",
                "QSL OM",
                "UFB",
                "OK OM",
            ],
            &[
                "R R FB OM",
                "HI HI FB",
                "R TNX FER INFO",
                "VY FB",
                "HEE HEE FB",
                "UFB OM",
                "R TKS FER INFO OM",
                "TNX FER KIND WDS OM",
            ],
        ),
        Act::Chat => bank(
            &[
                "CONDX FB",
                "BAND OK TODAY",
                "NICE SIG",
                "CW IS FUN",
                "CX UFB",
                "NX HR",
                "QSB HR",
                "QRN HR",
                "LOTS OF QRM",
            ],
            &[
                "CONDX VY GD TODAY",
                "CONDX BTR THAN YESTERDAY",
                "CX NOT SO GUD TODAY",
                "BAND IS QUIET TODAY",
                "BAND IS NOISY TODAY",
                "NICE TO WORK U",
                "GLAD TO HEAR U",
                "ENJOYING THE CW TODAY",
                "LOTS OF QRN HR TODAY",
                "NOT MANY ON THE BAND",
                "FIRST QSO TODAY HI",
                "SIGS BUILDING NW",
                "MNI STNS ON BAND TODAY",
                "WKD SOME DX B4 U",
                "HV A SKED LATER",
                "WL QSY SN",
                "NEW PX FER ME",
                "QRM ON FREQ B4 U CAME",
                "RFI FM NEIGHBOUR HR",
                "SSB STNS CLOSE BY HI",
                "SNR POOR TODAY",
                "TT QSB IS BAD",
                "TRE IS QRN ARND",
                "ENUF QRN FER TODAY HI",
                "TMW IS A BIG DAY HR",
                "QRG IS CLEAR HR",
                "LOTS OF DX ARND",
                "RX IS QUIET FER ONCE",
                "URS IS THE FIRST SIG TODAY",
                "NEW RCVR IS FB",
                "QSA GD HR",
                "UR QRK IS FB",
                "UR QRI IS FB",
                "UR NOTE FB NO QRH",
                "NIL QTC HR",
                "UR STN SOUNDS FB",
            ],
            &[
                "BEEN SENDING CW ALL DAY HI",
                "BAND OPENED UP NICELY THIS AFTERNOON",
                "ALWAYS NICE TO HAVE A CHAT ON CW",
                "JUST BACK FROM A WALK WITH THE DOG",
                "BUSY DAY AT HOME BUT NW TIME FER RADIO",
                "CW KEEPS THE BRAIN WORKING HI",
                "SLOW DAY HR SO GLAD TO FIND U",
                "TRYING TO KEEP MY FIST TIDY TODAY HI",
                "SHACK IS NICE ES WARM TONIGHT",
                "XYL SEZ I SPEND TOO MUCH TIME ON THE RADIO HI",
                "YF SED DINNER AFTER THIS QSO HI",
                "TRIED RTTY ONCE BUT CW IS BTR",
                "OT FRIEND HR JOINED QCWA",
                "OT FRIEND HR IS IN THE OOTC",
                "SAW IT ON THE ARRL PAGE",
                "A FRIEND HR JUST JOINED OTC",
                "READ ABT IT IN QST",
                "OUR CLUB HAS A TFC NET",
                "NEIGHBOUR SED HE GOT TVI HI",
                "SOLVED MY BCI AT LAST",
                "BAD GND IN THE SHACK HI",
                "HV SKED WID A FRIEND TMW",
                "WKD MNI DX STNS B4 U",
                "WUD LIKE TO TRY QRP SN",
                "U HV A FB FIST",
                "UR CW IS UFB",
                "UR QSK WKG FB",
                "NICE ZX ON UR FREQ OM",
                "CUD NOT HEAR ANR SIG ARND U",
                "GG TO TRY QRO ONE DAY HI",
                "WKG ON A NEW GX SYSTEM",
                "HV A MSG FM A FRIEND ON THE NET",
                "OO SED MY NOTE IS CLEAN HI",
                "U R LOUD COS BAND IS OPEN",
                "CUZ OF QRN I NEARLY MISSED U",
                "SFR SO GD WID THE QSB",
                "STN HR IS A BIT OF A MESS HI",
                "MUST CK THE GND SN",
                "HV A MSG TO FWD ON THE NET",
                "FIXED THE IMP MATCH AT LAST",
                "FINALS PULL MNI MILS HI",
                "PHONE JUST GOT A TXT HI",
                "CW BTR THAN VX HI",
                "BTR AT QRS THAN QRQ HI",
                "KEEPS THE FIST IN CTL HI",
                "TEMP IN THE SHACK IS LOW HI",
            ],
        ),
        Act::NilCopy => bank(
            &["AGN?", "PSE AGN", "PSE RPT"],
            &[
                "SRI NIL CPY PSE AGN",
                "SRI QSB PSE AGN",
                "PSE AGN",
                "PLS RPT",
                "SRI NIL PSE RPT",
            ],
            &[
                "SRI OM NIL CPY PSE AGN",
                "SRI QRM HR PSE AGN",
                "SRI NO CPY PSE AGN",
                "SRI QRN HR PSE RPT ALL",
                "AS SRI QRM PSE RPT",
            ],
        ),
        Act::HandOver => bank(
            &["{HIS_CALL} DE {MY_CALL} K", "DE {MY_CALL} K", "BK"],
            &[
                "HW CPY? {HIS_CALL} DE {MY_CALL} KN",
                "HW? {HIS_CALL} DE {MY_CALL} K",
                "{HIS_CALL} DE {MY_CALL} KN",
                "SO HW? {HIS_CALL} DE {MY_CALL} KN",
                "BTU {HIS_CALL} DE {MY_CALL} KN",
                "GA {HIS_CALL} DE {MY_CALL} KN",
                "{HIS_CALL} DE {MY_CALL} AR",
            ],
            &[
                "SO HW CPY OM? {HIS_CALL} DE {MY_CALL} KN",
                "BTU OM {HIS_CALL} DE {MY_CALL} KN",
                "OK BTU {HIS_CALL} DE {MY_CALL} KN",
                "OK OM HW CPY? {HIS_CALL} DE {MY_CALL} KN",
                "HW R U CPY? {HIS_CALL} DE {MY_CALL} KN",
                "OK GA {HIS_CALL} DE {MY_CALL} KN",
            ],
        ),
        Act::ThanksQso => bank(
            &["TNX QSO", "TU", "TKS QSO"],
            &[
                "TNX FER QSO",
                "TNX FER QSO {HIS_NAME}",
                "TNX FER FB QSO",
                "TU FER QSO",
                "TKS FER QSO",
                "TKS FER FB QSO {HIS_NAME}",
                "TU FER QSO {HIS_NAME}",
            ],
            &[
                "MNI TNX FER FB QSO {HIS_NAME}",
                "TNX FER NICE QSO {HIS_NAME}",
                "VY TNX FER FB QSO DR {HIS_NAME}",
                "TNX FER CHAT {HIS_NAME}",
                "MNI TNX FER FB QSO",
                "TNX FER UFB QSO",
                "MNI TKS FER UFB QSO DR {HIS_NAME}",
            ],
        ),
        Act::Excuse => bank(
            &["MUST QRT", "QRU HR"],
            &["MUST QRT NW", "TIME TO GO NW", "QRU HR", "MUST GO NW"],
            &[
                "MUST QRT NW FER DINNER HI",
                "MUST QRT NW SRI",
                "TIME FER COFFEE HI",
                "DINNER RDY HI",
                "BAND GETTING NOISY HR",
                "XYL SEZ DINNER RDY HI",
                "YF CLG ME HI",
                "QRT SN FER DINNER",
                "ENUF FER TODAY HI",
            ],
        ),
        Act::Farewell => bank(
            &["73", "73 GL", "GL 73", "72"],
            &[
                "73 ES GL",
                "VY 73",
                "73 73",
                "73 ES GD DX",
                "BEST 73",
                "CUAGN 73",
                "CUL 73",
                "BCNU 73",
                "72 ES GL",
                "GN ES 73",
                "GB ES 73",
            ],
            &[
                "HPE CUAGN SN 73 ES GL",
                "73 ES BEST DX",
                "HPE CU AGN VY 73",
                "MNI 73 ES GD DX",
                "CUAGN 73 ES GD HEALTH",
                "BCNU OM 73",
                "CUL OM VY 73",
                "73 ES 77",
                "73 ES 55",
                "77 ES GL",
                "72 ES 77",
                "GN OM 73 ES GL",
                "GB OM 73 ES GL",
            ],
        ),
        Act::SignOff => bank(
            &["{HIS_CALL} DE {MY_CALL} SK", "DE {MY_CALL} SK"],
            &[
                "{HIS_CALL} DE {MY_CALL} SK",
                "{HIS_CALL} DE {MY_CALL} SK TU",
                "{HIS_CALL} DE {MY_CALL} SK CL",
            ],
            &[
                "{HIS_CALL} DE {MY_CALL} SK TU",
                "{HIS_CALL} DE {MY_CALL} SK E E",
                "{HIS_CALL} DE {MY_CALL} SK CL",
            ],
        ),
        Act::Final => bank(
            &["E E", "E"],
            &["TU E E", "E E", "73 E E", "CUL E E"],
            &["73 TU E E", "TU 73 E E", "BCNU E E"],
        ),
    }
}

fn tell(topic: Topic) -> Bank {
    match topic {
        Topic::Report => bank(
            &["UR {MY_REPORT}", "UR {MY_REPORT} {MY_REPORT}"],
            &[
                "UR RST {MY_REPORT} {MY_REPORT}",
                "UR {MY_REPORT} {MY_REPORT}",
                "RST {MY_REPORT} {MY_REPORT}",
                "UR RPRT {MY_REPORT} {MY_REPORT}",
                "UR SIGS {MY_REPORT} {MY_REPORT}",
            ],
            &[
                "UR RST {MY_REPORT} {MY_REPORT} IN {MY_QTH}",
                "UR SIG {MY_REPORT} {MY_REPORT}",
                "UR RST IS {MY_REPORT} {MY_REPORT}",
                "UR SIGS HR {MY_REPORT} {MY_REPORT}",
            ],
        ),
        Topic::Name => bank(
            &["NAME {MY_NAME}", "OP {MY_NAME}", "NAME {MY_NAME} {MY_NAME}"],
            &[
                "NAME {MY_NAME} {MY_NAME}",
                "NAME HR {MY_NAME} {MY_NAME}",
                "OP {MY_NAME} {MY_NAME}",
                "NAME IS {MY_NAME} {MY_NAME}",
                "OP HR {MY_NAME} {MY_NAME}",
            ],
            &[
                "NAME HR IS {MY_NAME} {MY_NAME}",
                "MY NAME IS {MY_NAME} {MY_NAME}",
                "NAME HR {MY_NAME} {MY_NAME} {MY_NAME}",
                "OP HR IS {MY_NAME} {MY_NAME}",
            ],
        ),
        Topic::Qth => bank(
            &["QTH {MY_QTH}", "QTH {MY_QTH} {MY_QTH}"],
            &[
                "QTH {MY_QTH} {MY_QTH}",
                "QTH HR {MY_QTH} {MY_QTH}",
                "QTH IS {MY_QTH} {MY_QTH}",
            ],
            &[
                "QTH HR IS {MY_QTH} {MY_QTH}",
                "MY QTH IS {MY_QTH} {MY_QTH}",
                "QTH NR {MY_QTH} {MY_QTH}",
            ],
        ),
        Topic::Rig => bank(
            &["RIG {MY_RIG}", "TX {MY_RIG}"],
            &[
                "RIG {MY_RIG}",
                "RIG HR {MY_RIG}",
                "RIG IS {MY_RIG}",
                "TRX {MY_RIG}",
                "TXRX {MY_RIG}",
                "XCVR HR {MY_RIG}",
                "XMTR HR {MY_RIG}",
            ],
            &[
                "RIG HR IS {MY_RIG}",
                "MY RIG IS {MY_RIG}",
                "TXRX HR IS {MY_RIG}",
                "XCVR IS {MY_RIG}",
            ],
        ),
        Topic::Power => bank(
            &["PWR {MY_POWER}"],
            &["PWR {MY_POWER}", "PWR HR {MY_POWER}", "RUNNING {MY_POWER}"],
            &[
                "PWR IS {MY_POWER}",
                "PWR ABT {MY_POWER}",
                "RUNNING ABT {MY_POWER}",
            ],
        ),
        Topic::Antenna => bank(
            &["ANT {MY_ANT}"],
            &["ANT {MY_ANT}", "ANT HR {MY_ANT}", "ANT IS {MY_ANT}"],
            &["ANT HR IS {MY_ANT}", "MY ANT IS {MY_ANT}"],
        ),
        Topic::Weather => bank(
            &["WX {MY_WX}"],
            &[
                "WX {MY_WX}",
                "WX HR {MY_WX}",
                "WX IS {MY_WX}",
                "WX NW {MY_WX}",
            ],
            &["WX HR IS {MY_WX}", "WX TODAY {MY_WX}"],
        ),
        Topic::Age => bank(
            &["AGE {MY_AGE}"],
            &["AGE {MY_AGE}", "AGE HR {MY_AGE}", "AGE {MY_AGE} YRS"],
            &["AGE IS {MY_AGE}", "MY AGE IS {MY_AGE} YRS"],
        ),
        Topic::Since => bank(
            &["HAM SINCE {MY_SINCE}"],
            &[
                "HAM SINCE {MY_SINCE}",
                "LIC SINCE {MY_SINCE}",
                "QRV SINCE {MY_SINCE}",
            ],
            &["LICENSED SINCE {MY_SINCE}", "BEEN HAM SINCE {MY_SINCE}"],
        ),
        Topic::Job => bank(
            &["JOB {MY_JOB}"],
            &["JOB {MY_JOB}", "JOB HR {MY_JOB}", "OCC {MY_JOB}"],
            &["MY JOB IS {MY_JOB}", "JOB IS {MY_JOB}"],
        ),
        Topic::Key => bank(
            &["KEY {MY_KEY}"],
            &["KEY {MY_KEY}", "KEY HR {MY_KEY}", "KEY IS {MY_KEY}"],
            &["KEY HR IS {MY_KEY}", "MY KEY IS {MY_KEY}"],
        ),
        Topic::Qsl => bank(
            &["QSL VIA {MY_QSL}"],
            &["QSL VIA {MY_QSL}", "QSL OK VIA {MY_QSL}"],
            &["PSE QSL VIA {MY_QSL}", "MY QSL VIA {MY_QSL}"],
        ),
    }
}

fn again(topic: Topic) -> Bank {
    match topic {
        Topic::Report => bank(
            &["UR {MY_REPORT} {MY_REPORT} {MY_REPORT}"],
            &[
                "UR RST {MY_REPORT} {MY_REPORT} {MY_REPORT}",
                "RST {MY_REPORT} {MY_REPORT} {MY_REPORT}",
                "UR RST {MY_REPORT} II {MY_REPORT}",
            ],
            &["OK UR RST IS {MY_REPORT} {MY_REPORT} {MY_REPORT}"],
        ),
        Topic::Name => bank(
            &["NAME {MY_NAME} {MY_NAME} {MY_NAME}"],
            &[
                "NAME {MY_NAME} {MY_NAME} {MY_NAME}",
                "OK NAME IS {MY_NAME} {MY_NAME} {MY_NAME}",
                "NAME {MY_NAME} II {MY_NAME}",
            ],
            &["OK OM NAME IS {MY_NAME} {MY_NAME} {MY_NAME} {MY_NAME}"],
        ),
        Topic::Qth => bank(
            &["QTH {MY_QTH} {MY_QTH} {MY_QTH}"],
            &[
                "QTH {MY_QTH} {MY_QTH} {MY_QTH}",
                "OK QTH IS {MY_QTH} {MY_QTH} {MY_QTH}",
                "QTH {MY_QTH} II {MY_QTH}",
            ],
            &["OK OM QTH IS {MY_QTH} {MY_QTH} {MY_QTH}"],
        ),
        other => tell(other),
    }
}

fn ask(topic: Topic) -> Bank {
    match topic {
        Topic::Report => bank(
            &["RST?", "UR RST?"],
            &[
                "PSE RST AGN",
                "SRI RST AGN?",
                "UR RST?",
                "PSE RPT RST",
                "PLS RPT UR RST",
                "WA RST?",
                "AA RST?",
            ],
            &["SRI MISSED UR RST PSE AGN", "SRI QSB PSE RST AGN"],
        ),
        Topic::Name => bank(
            &["NAME?", "UR NAME?"],
            &[
                "PSE NAME AGN",
                "SRI NAME AGN?",
                "UR NAME?",
                "PSE RPT NAME",
                "PLS RPT UR NAME",
                "WA NAME?",
                "AA NAME?",
            ],
            &["SRI MISSED UR NAME PSE AGN", "SRI QSB PSE NAME AGN"],
        ),
        Topic::Qth => bank(
            &["QTH?", "UR QTH?"],
            &[
                "PSE QTH AGN",
                "SRI QTH AGN?",
                "UR QTH?",
                "PSE RPT QTH",
                "PLS RPT UR QTH",
                "WA QTH?",
                "AA QTH?",
            ],
            &["SRI MISSED UR QTH PSE AGN", "SRI QSB PSE QTH AGN"],
        ),
        other => wonder(other),
    }
}

fn wonder(topic: Topic) -> Bank {
    match topic {
        Topic::Report => bank(&["RST?"], &["UR RST?"], &["UR RST?"]),
        Topic::Name => bank(&["NAME?"], &["UR NAME?"], &["UR NAME?"]),
        Topic::Qth => bank(&["QTH?"], &["UR QTH?"], &["WHAT IS UR QTH?"]),
        Topic::Rig => bank(
            &["UR RIG?"],
            &["UR RIG?", "WHAT RIG?", "WHAT RIG UR USING?", "UR TXRX?"],
            &["WHAT RIG UR USING OM?", "WHAT IS UR RIG?"],
        ),
        Topic::Power => bank(
            &["UR PWR?"],
            &["UR PWR?", "WHAT PWR?"],
            &["WHAT PWR UR RUNNING?"],
        ),
        Topic::Antenna => bank(
            &["UR ANT?"],
            &["UR ANT?", "WHAT ANT?"],
            &["WHAT ANT UR USING?", "WHAT ANT UR USING OM?"],
        ),
        Topic::Weather => bank(
            &["UR WX?"],
            &["UR WX?", "HW WX THERE?", "HW WX TRE?"],
            &["HW IS WX THERE?", "HW IS UR WX?", "HW IS WX TRE?"],
        ),
        Topic::Age => bank(&["AGE?"], &["UR AGE?"], &["UR AGE OM?"]),
        Topic::Since => bank(
            &["HAM SINCE?"],
            &["HW LONG HAM?", "HAM SINCE?"],
            &["HW LONG HAM OM?", "LICENSED SINCE?"],
        ),
        Topic::Job => bank(
            &["UR JOB?"],
            &["UR JOB?", "WHAT JOB?"],
            &["WHAT IS UR JOB?"],
        ),
        Topic::Key => bank(
            &["UR KEY?"],
            &["UR KEY?", "WHAT KEY?"],
            &["WHAT KEY UR USING?"],
        ),
        Topic::Qsl => bank(&["QSL VIA?"], &["QSL VIA?"], &["UR QSL VIA?"]),
    }
}

fn remark(topic: Topic) -> Bank {
    match topic {
        Topic::Rig => bank(
            &["FB RIG", "UFB RIG"],
            &["FB RIG", "FB {HIS_RIG}", "NICE RIG", "UFB RIG"],
            &[
                "VY NICE RIG",
                "FB ON THE {HIS_RIG}",
                "UFB {HIS_RIG}",
                "WUD LIKE A {HIS_RIG} HI",
            ],
        ),
        Topic::Power => bank(
            &["FB"],
            &["FB ON {HIS_POWER}", "FB SIG"],
            &[
                "FB SIG ON {HIS_POWER}",
                "VY FB ON {HIS_POWER}",
                "UFB SIG WID {HIS_POWER}",
            ],
        ),
        Topic::Antenna => bank(
            &["FB ANT"],
            &["FB ANT", "NICE ANT", "FB {HIS_ANT}", "UFB ANT"],
            &["VY NICE ANT", "FB ON THE {HIS_ANT}", "UFB SIG ON TT ANT"],
        ),
        Topic::Weather => bank(
            &["TNX INFO"],
            &["TNX FER INFO", "FB", "TKS FER INFO"],
            &[
                "TNX FER INFO OM",
                "HPE IT GETS BTR",
                "SAME HR MOST OF THE TIME HI",
            ],
        ),
        Topic::Age | Topic::Name | Topic::Qth | Topic::Report => {
            bank(&["FB"], &["TNX FER INFO"], &["TNX FER INFO OM"])
        }
        Topic::Since => bank(
            &["FB"],
            &["FB MNI YRS", "FB OT"],
            &["FB MNI YRS ON THE KEY", "LONG TIME FB", "UFB MNI YRS"],
        ),
        Topic::Job => bank(
            &["FB"],
            &["FB TNX INFO", "FB {HIS_JOB}"],
            &["VY FB {HIS_JOB}"],
        ),
        Topic::Key => bank(
            &["FB KEY"],
            &["FB KEY", "FB {HIS_KEY}"],
            &[
                "UR FIST IS FB",
                "VY NICE FIST HI",
                "FB ON THE {HIS_KEY}",
                "UR FIST IS UFB",
                "UR SENDING FB NO QSD HI",
            ],
        ),
        Topic::Qsl => bank(
            &["R QSL"],
            &["R QSL SURE", "R QSL SURE UR ADR OK"],
            &["R QSL SURE OM", "R QSL SURE WID SAE"],
        ),
    }
}

#[cfg(test)]
mod tests {
    use alloc::collections::BTreeSet;
    use alloc::string::{String, ToString};
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;
    use crate::glossary::{GLOSSARY, NOT_FOR_BOTS, meaning};
    use crate::parser::{Over, parse_over};
    use crate::tables::{ANTENNAS, KEYS, QSL};

    fn sample(topic: Topic) -> &'static str {
        match topic {
            Topic::Report => "579",
            Topic::Name => "JOHN",
            Topic::Qth => "KRAKOW",
            Topic::Rig => "KX3",
            Topic::Power => "5W",
            Topic::Antenna => "G5RV",
            Topic::Weather => "SUNNY 12C",
            Topic::Age => "45",
            Topic::Since => "1999",
            Topic::Job => "ENGR",
            Topic::Key => "BENCHER",
            Topic::Qsl => "BURO",
        }
    }

    /// `phrase` with every slot filled, as it goes on the air.
    fn filled(phrase: &str) -> String {
        let mut text = phrase
            .replace("{MY_CALL}", "SO5KM")
            .replace("{HIS_CALL}", "SA0KAM")
            .replace("{GREETING}", "GM");
        for topic in Topic::ALL {
            let name = topic.slot_name();
            text = text
                .replace(&alloc::format!("{{MY_{name}}}"), sample(topic))
                .replace(&alloc::format!("{{HIS_{name}}}"), sample(topic));
        }
        assert!(!text.contains('{'), "{phrase} has a slot this test misses");
        text
    }

    fn every(bank: Bank) -> Vec<&'static str> {
        [bank.terse, bank.plain, bank.chatty].concat()
    }

    #[test]
    fn every_way_of_telling_tells_it() {
        for topic in Topic::ALL {
            for phrase in every(tell(topic)).into_iter().chain(every(again(topic))) {
                let over = parse_over(&filled(phrase));
                assert_eq!(over.facts.get(topic), Some(sample(topic)), "{phrase}");
            }
        }
    }

    #[test]
    fn every_way_of_asking_asks_it() {
        for topic in Topic::ALL {
            for phrase in every(ask(topic)).into_iter().chain(every(wonder(topic))) {
                let over = parse_over(&filled(phrase));
                assert!(over.asks.contains(topic), "{phrase}");
                assert!(!over.facts.has(topic), "{phrase}");
            }
        }
    }

    fn acts_without_a_topic() -> Vec<Act> {
        let mut acts = vec![
            Act::Cq,
            Act::Qrz,
            Act::AnswerCq,
            Act::Header,
            Act::Roger,
            Act::RogerPart,
            Act::Greet,
            Act::GreetName,
            Act::ThanksCall,
            Act::ThanksReport,
            Act::Decline,
            Act::FreeAck,
            Act::Chat,
            Act::NilCopy,
            Act::HandOver,
            Act::ThanksQso,
            Act::Excuse,
            Act::Farewell,
            Act::SignOff,
            Act::Final,
        ];
        acts.extend(Topic::ALL.map(Act::Remark));
        acts
    }

    #[test]
    fn a_fifth_of_the_bank_is_held_and_the_rest_is_taught() {
        use crate::templates::Phrasings;
        let mut acts = acts_without_a_topic();
        for topic in Topic::ALL {
            acts.extend([Act::Tell(topic), Act::Again(topic), Act::Ask(topic)]);
            acts.push(Act::Wonder(topic));
        }
        let mut phrases: Vec<&str> = acts
            .into_iter()
            .flat_map(|act| every(words_for(act)))
            .collect();
        phrases.sort_unstable();
        phrases.dedup();
        let held = phrases
            .iter()
            .filter(|phrase| Phrasings::Held.has(phrase))
            .count();
        for phrase in &phrases {
            assert!(Phrasings::All.has(phrase));
            assert_ne!(Phrasings::Held.has(phrase), Phrasings::Taught.has(phrase));
        }
        let share = held as f32 / phrases.len() as f32;
        assert!((0.15..0.25).contains(&share), "{held} of {}", phrases.len());
    }

    #[test]
    fn nothing_else_reads_as_a_fact_or_a_question() {
        for act in acts_without_a_topic() {
            for phrase in every(words_for(act)) {
                let Over { facts, asks, .. } = parse_over(&filled(phrase));
                assert!(facts.is_empty(), "{phrase} reads as {facts:?}");
                assert!(asks.is_empty(), "{phrase} reads as asking {asks:?}");
            }
        }
    }

    #[test]
    fn the_bank_uses_the_vocabulary_and_nothing_bots_should_not_say() {
        let mut phrases: Vec<&str> = acts_without_a_topic()
            .into_iter()
            .flat_map(|act| every(words_for(act)))
            .collect();
        for topic in Topic::ALL {
            for bank in [tell(topic), again(topic), ask(topic), wonder(topic)] {
                phrases.extend(every(bank));
            }
        }
        // What goes into the slots is sent too.
        phrases.extend(["GM", "GE"]);
        phrases.extend(ANTENNAS.iter().chain(KEYS).chain(QSL));
        let used: BTreeSet<&str> = phrases
            .iter()
            .flat_map(|phrase| phrase.split(' '))
            .map(|word| word.trim_end_matches('?'))
            .filter(|word| meaning(word).is_some())
            .collect();
        for word in NOT_FOR_BOTS {
            assert!(!used.contains(word), "{word} is in the bank");
        }
        let unused: Vec<&str> = GLOSSARY
            .iter()
            .map(|(word, _)| *word)
            .filter(|word| !used.contains(word))
            .collect();
        std::println!(
            "{} of {} words used; unused: {}",
            used.len(),
            GLOSSARY.len(),
            unused.join(" ")
        );
        assert!(used.len() * 5 >= GLOSSARY.len() * 3, "only {}", used.len());
    }

    #[test]
    fn a_closing_is_read_as_one_and_nothing_before_it_is() {
        for phrase in every(words_for(Act::Farewell)) {
            assert!(parse_over(&filled(phrase)).closing, "{phrase}");
        }
        for act in [Act::Roger, Act::ThanksCall, Act::Greet, Act::HandOver] {
            for phrase in every(words_for(act)) {
                assert!(
                    !parse_over(&filled(phrase)).closing,
                    "{}",
                    phrase.to_string()
                );
            }
        }
    }
}
