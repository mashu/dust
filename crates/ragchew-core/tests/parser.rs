//! Reading overs as operators send them.

use ragchew_core::{Topic, looks_like_call, parse_over};

fn fact(over: &str, topic: Topic) -> Option<String> {
    parse_over(over).facts.get(topic).map(str::to_string)
}

#[test]
fn a_first_over_reads_whole() {
    let over = parse_over(
        "SA0KAM DE SO5KM = GM OM ES TNX FER CALL = UR RST 579 579 = \
         NAME MATEUSZ MATEUSZ = QTH KISTA KISTA = HW CPY? SA0KAM DE SO5KM KN",
    );
    assert_eq!(over.to.as_deref(), Some("SA0KAM"));
    assert_eq!(over.from.as_deref(), Some("SO5KM"));
    assert_eq!(over.facts.get(Topic::Report), Some("579"));
    assert_eq!(over.facts.get(Topic::Name), Some("MATEUSZ"));
    assert_eq!(over.facts.get(Topic::Qth), Some("KISTA"));
    assert!(over.asks.is_empty());
    assert!(!over.closing);
    assert!(over.understood());
}

#[test]
fn it_reads_without_any_breaks() {
    let over = parse_over(
        "SO5KM DE SA0KAM R R GM UR 599 599 NAME HR JAN JAN QTH IS KRAKOW KRAKOW \
         RIG KX3 PWR 5W ANT EFHW HW? SO5KM DE SA0KAM K",
    );
    assert_eq!(over.facts.get(Topic::Report), Some("599"));
    assert_eq!(over.facts.get(Topic::Name), Some("JAN"));
    assert_eq!(over.facts.get(Topic::Qth), Some("KRAKOW"));
    assert_eq!(over.facts.get(Topic::Rig), Some("KX3"));
    assert_eq!(over.facts.get(Topic::Power), Some("5W"));
    assert_eq!(over.facts.get(Topic::Antenna), Some("EFHW"));
    assert!(over.roger);
}

#[test]
fn lower_case_and_angle_brackets_are_read_too() {
    let over = parse_over("name jan, qth krakow <BT> 73 <SK>");
    assert_eq!(over.facts.get(Topic::Name), Some("JAN"));
    assert_eq!(over.facts.get(Topic::Qth), Some("KRAKOW"));
    assert!(over.closing);
}

#[test]
fn doubled_and_tripled_values_are_one_value() {
    assert_eq!(
        fact("QTH KRAKOW KRAKOW KRAKOW K", Topic::Qth).as_deref(),
        Some("KRAKOW")
    );
    assert_eq!(
        fact("QTH NEW YORK NEW YORK K", Topic::Qth).as_deref(),
        Some("NEW YORK")
    );
    assert_eq!(
        fact("QTH NEW YORK NEW K", Topic::Qth).as_deref(),
        Some("NEW YORK")
    );
}

#[test]
fn cut_numbers_are_read() {
    assert_eq!(fact("UR 5NN", Topic::Report).as_deref(), Some("599"));
    assert_eq!(
        fact("UR RST 57N 57N", Topic::Report).as_deref(),
        Some("579")
    );
    assert_eq!(fact("RST IS 449", Topic::Report).as_deref(), Some("449"));
    assert_eq!(
        fact("UR SIG VY GD 579", Topic::Report).as_deref(),
        Some("579")
    );
}

#[test]
fn a_report_mentioned_is_not_a_report_given() {
    assert_eq!(fact("TNX FER RPRT = NAME JAN", Topic::Report), None);
    assert_eq!(fact("FB SIG HR = NAME JAN", Topic::Report), None);
}

#[test]
fn questions_are_asks_and_not_values() {
    for (text, topic) in [
        ("NAME?", Topic::Name),
        ("UR NAME?", Topic::Name),
        ("PSE NAME AGN", Topic::Name),
        ("SRI NAME AGN?", Topic::Name),
        ("SRI MISSED UR NAME PSE AGN", Topic::Name),
        ("QTH?", Topic::Qth),
        ("RST?", Topic::Report),
        ("SRI QSB PSE RST AGN", Topic::Report),
        ("SRI MISSED UR RST PSE AGN", Topic::Report),
        ("WHAT RIG UR USING?", Topic::Rig),
        ("WHAT RIG UR USING OM?", Topic::Rig),
        ("WHAT IS UR RIG?", Topic::Rig),
        ("UR PWR?", Topic::Power),
        ("WHAT ANT?", Topic::Antenna),
        ("HW WX THERE?", Topic::Weather),
        ("HW IS UR WX?", Topic::Weather),
        ("HW LONG HAM?", Topic::Since),
        ("HAM SINCE?", Topic::Since),
        ("LICENSED SINCE?", Topic::Since),
        ("UR JOB?", Topic::Job),
        ("WHAT KEY UR USING?", Topic::Key),
        ("QSL VIA?", Topic::Qsl),
    ] {
        let over = parse_over(text);
        assert!(over.asks.contains(topic), "{text} should ask for {topic:?}");
        assert!(!over.facts.has(topic), "{text} is no value of {topic:?}");
    }
}

#[test]
fn a_bare_request_for_a_repeat_is_read() {
    assert!(parse_over("PSE AGN").again);
    assert!(parse_over("AGN?").again);
    assert!(parse_over("?").again);
    assert!(!parse_over("HW CPY? SA0KAM DE SO5KM KN").again);
}

#[test]
fn values_that_look_like_other_things_are_kept() {
    assert_eq!(fact("AGE 73 K", Topic::Age).as_deref(), Some("73"));
    assert!(!parse_over("AGE 73 K").closing);
    assert_eq!(fact("AGE IS 73 K", Topic::Age).as_deref(), Some("73"));
    assert!(!parse_over("AGE HR IS 73 K").closing);
    assert_eq!(fact("ANT G5RV K", Topic::Antenna).as_deref(), Some("G5RV"));
    assert_eq!(
        fact("RIG K3S PWR 100 W", Topic::Rig).as_deref(),
        Some("K3S")
    );
    assert_eq!(
        fact("RIG K3S PWR 100 W", Topic::Power).as_deref(),
        Some("100W")
    );
    assert_eq!(
        fact("WX SUNNY ES WARM 24C K", Topic::Weather).as_deref(),
        Some("SUNNY ES WARM 24C")
    );
    assert_eq!(
        fact("WX TEMP 73 ES DRY", Topic::Weather).as_deref(),
        Some("TEMP 73 ES DRY")
    );
    assert!(!parse_over("WX TEMP 73 ES DRY").closing);
    assert_eq!(
        fact("HAM SINCE 1978", Topic::Since).as_deref(),
        Some("1978")
    );
    assert_eq!(fact("QSL OK VIA BURO", Topic::Qsl).as_deref(), Some("BURO"));
}

#[test]
fn a_callsign_ends_a_value_it_cannot_be_part_of() {
    assert_eq!(
        fact("QTH KRAKOW SA0KAM SO5KM KN", Topic::Qth).as_deref(),
        Some("KRAKOW")
    );
}

#[test]
fn qrz_is_a_question_only_as_a_question() {
    assert!(parse_over("QRZ? DE SO5KM K").qrz);
    assert!(!parse_over("QSL VIA QRZ").qrz);
    assert_eq!(fact("QSL VIA QRZ K", Topic::Qsl).as_deref(), Some("QRZ"));
}

#[test]
fn saying_goodbye_is_read() {
    for text in [
        "73",
        "TNX 73 ES GL SK",
        "CUAGN",
        "HPE CU AGN",
        "MUST QRT NW",
    ] {
        assert!(parse_over(text).closing, "{text}");
    }
    assert!(!parse_over("HW CPY").closing);
}

#[test]
fn callsigns_are_told_from_what_looks_like_them() {
    for call in [
        "SO5KM",
        "SA0KAM",
        "K1ABC",
        "9A1A",
        "3DA0RU",
        "SO5KM/P",
        "OH2/SO5KM",
    ] {
        assert!(looks_like_call(call), "{call}");
    }
    for word in [
        "5NN", "599", "73", "100W", "12C", "10M", "KX3", "IC7300", "FT991A", "NAME",
    ] {
        assert!(!looks_like_call(word), "{word}");
    }
}

#[test]
fn nothing_read_is_nothing_understood() {
    assert!(!parse_over("").understood());
    assert!(!parse_over("XQZJ").understood());
    assert!(parse_over("BEEN ON ALL DAY").understood());
}
