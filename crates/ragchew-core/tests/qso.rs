//! Whole QSOs, through the API a host uses.

use ragchew_core::{
    Act, Brief, Composer, Fault, Line, MAX_OVER_CHARS, Next, Part, Piece, Qso, Rng, Side, Slot,
    Slots, Station, Step, Style, Talk, Templates, Topic, check, delexicalise, pieces, sendable,
};

const MISSES: [u32; 6] = [0, 3, 10, 25, 50, 100];

fn pair(seed: u64) -> (Station, Station) {
    let mut rng = Rng::new(seed);
    let utc_hour = rng.below(24) as u32;
    (
        Station::random_at(utc_hour, &mut rng),
        Station::random_at(utc_hour, &mut rng),
    )
}

/// Drive a QSO with no one at the key to its end, and count the steps it took.
fn run_bots<C: Composer>(qso: &mut Qso<C>) -> usize {
    for steps in 0..10_000 {
        match qso.next() {
            Next::Compose => while qso.compose(16) == Step::More {},
            Next::Send { from, .. } => qso.sent(from),
            Next::YourOver => panic!("nobody here is you"),
            Next::Done => return steps,
        }
    }
    panic!("the QSO never ended");
}

fn bots(seed: u64, miss: u32) -> Qso<Templates> {
    let (a, b) = pair(seed);
    let mut qso = Qso::listen(a, b, Templates::new(), seed).with_miss(miss);
    run_bots(&mut qso);
    qso
}

/// A QSO with you sending `overs`, one each time it is your turn. What the
/// bot sends is returned as it was sent; the QSO is left as it stands if your
/// overs run out.
fn work(mut qso: Qso<Templates>, overs: &[&str]) -> (Qso<Templates>, Vec<String>) {
    let mut overs = overs.iter();
    let mut sent = Vec::new();
    for _ in 0..1_000 {
        match qso.next() {
            Next::Compose => while qso.compose(32) == Step::More {},
            Next::Send { from, text } => {
                sent.push(text);
                qso.sent(from);
            }
            Next::YourOver => match overs.next() {
                Some(over) => qso.heard(over),
                None => return (qso, sent),
            },
            Next::Done => return (qso, sent),
        }
    }
    panic!("the QSO never ended");
}

fn you_and_a_bot(seed: u64, talk: Talk) -> Qso<Templates> {
    let mut rng = Rng::new(seed);
    let mut bot = Station::random(&mut rng);
    bot.style.talk = talk;
    Qso::with_you(Station::new("SO5KM"), bot, Templates::new(), seed)
}

const GOOD_ANSWER: &str = "R R GM OM UR RST 579 579 NAME MATEUSZ MATEUSZ QTH KISTA KISTA HW? K";

#[test]
fn every_qso_ends_inside_the_cap() {
    for miss in MISSES {
        for seed in 0..1_500 {
            let qso = bots(seed, miss);
            let overs = qso.log().len();
            assert!(
                (2..=33).contains(&overs),
                "seed {seed}, miss {miss}: {overs} overs"
            );
        }
    }
}

#[test]
fn one_seed_is_one_qso() {
    for miss in MISSES {
        for seed in 0..200 {
            assert_eq!(bots(seed, miss).log(), bots(seed, miss).log());
        }
    }
}

#[test]
fn contacts_worded_from_the_held_phrases_go_as_well_and_read_otherwise() {
    use ragchew_core::Phrasings;
    let said = |seed: u64, phrasings: Phrasings| -> Vec<String> {
        let (a, b) = pair(seed);
        let mut qso = Qso::listen(a, b, Templates::new().saying(phrasings), seed).with_miss(3);
        run_bots(&mut qso);
        assert_eq!(qso.fallbacks(), 0, "seed {seed}, {phrasings:?}");
        let log: Vec<String> = qso.log().iter().map(|line| line.text.clone()).collect();
        assert!(log.len() >= 4, "seed {seed}, {phrasings:?}: {log:?}");
        log
    };
    let mut other = 0;
    for seed in 0..200 {
        // With every phrase to choose from it is the contact it always was.
        assert_eq!(
            said(seed, Phrasings::All),
            bots(seed, 3)
                .log()
                .iter()
                .map(|l| l.text.clone())
                .collect::<Vec<_>>()
        );
        other += usize::from(said(seed, Phrasings::Held) != said(seed, Phrasings::Taught));
    }
    assert_eq!(other, 200);
}

#[test]
fn every_character_of_an_over_knows_the_slot_it_came_from() {
    let (mut calls, mut names, mut places, mut twice) = (0usize, 0usize, 0usize, 0usize);
    for miss in [0, 3, 10] {
        for seed in 0..300 {
            let qso = bots(seed, miss);
            for Line { from, text, slots } in qso.log() {
                assert_eq!(slots.len(), text.chars().count(), "{text}");
                // The words of one slot, each a value as it was sent or a
                // word of one.
                let mut runs: Vec<(Slot, String)> = Vec::new();
                let mut before = None;
                for (c, slot) in text.chars().zip(slots) {
                    // A space is nobody's, also inside a value of two words.
                    assert!(c != ' ' || slot.is_none(), "{text}");
                    match (slot, before) {
                        (Some(slot), Some(last)) if *slot == last => {
                            runs.last_mut().expect("a run").1.push(c);
                        }
                        (Some(slot), _) => runs.push((*slot, c.to_string())),
                        (None, _) => {}
                    }
                    before = *slot;
                }
                let station = qso.station(*from);
                for (slot, value) in &runs {
                    match slot {
                        Slot::MyCall => {
                            assert_eq!(value, &station.call, "{text}");
                            calls += 1;
                        }
                        Slot::Mine(Topic::Name) => {
                            let name = station.facts.get(Topic::Name).unwrap_or_default();
                            assert_eq!(value, name, "{text}");
                            names += 1;
                        }
                        Slot::Mine(Topic::Qth) => {
                            let place = station.facts.get(Topic::Qth).unwrap_or_default();
                            assert!(place.split(' ').any(|word| word == value), "{text}");
                            places += 1;
                        }
                        _ => {}
                    }
                }
                // What an over is for is said more than once in it, often.
                let own_name = runs
                    .iter()
                    .filter(|(slot, _)| *slot == Slot::Mine(Topic::Name))
                    .count();
                twice += usize::from(own_name > 1);
                // And the words around are nobody's: an over is not all
                // slots.
                assert!(slots.iter().any(Option::is_none), "{text}");
            }
        }
    }
    assert!(calls > 5_000, "{calls} calls");
    assert!(names > 1_000, "{names} names");
    assert!(places > 1_000, "{places} places");
    assert!(twice > 500, "{twice} overs with a name said again");
}

#[test]
fn every_over_can_be_sent() {
    for miss in MISSES {
        for seed in 0..1_500 {
            for Line { text, .. } in bots(seed, miss).log() {
                assert!(text.chars().all(sendable), "{text}");
                assert!(text.len() <= MAX_OVER_CHARS, "{text}");
                assert!(!text.contains("  "), "{text}");
                assert!(!text.contains('{'), "{text}");
            }
        }
    }
}

#[test]
fn the_phrase_bank_never_needs_the_fallback() {
    for miss in MISSES {
        for seed in 0..1_500 {
            assert_eq!(bots(seed, miss).fallbacks(), 0, "seed {seed}, miss {miss}");
        }
    }
}

#[test]
fn bots_get_through_miscopied_words() {
    let mut wrong_names = 0;
    let mut unsigned = [0usize; 2];
    for garble in [0, 6, 15] {
        for seed in 0..1_500 {
            let (a, b) = pair(seed);
            let name = a.facts.get(Topic::Name).unwrap_or_default().to_string();
            let mut qso = Qso::listen(a, b, Templates::new(), seed)
                .with_miss(3)
                .with_garble(garble);
            run_bots(&mut qso);
            assert_eq!(qso.fallbacks(), 0, "seed {seed}, garble {garble}");
            let last = qso.log().last().map(|l| l.text.clone()).unwrap_or_default();
            unsigned[usize::from(garble > 2)] +=
                usize::from(!last.contains("SK") && !last.ends_with('E'));
            let copied = qso.copied(Side::B).get(Topic::Name).map(str::to_string);
            wrong_names += usize::from(copied.is_some_and(|c| c != name));
        }
    }
    // A name can be miscopied, as on the air, but it is rare.
    assert!(
        wrong_names < 600,
        "{wrong_names} of 4500 names copied wrong"
    );
}

#[test]
fn on_a_clean_band_each_copies_the_other_exactly() {
    for seed in 0..3_000 {
        let (a, b) = pair(seed);
        let qso = bots(seed, 0);
        assert_eq!(
            qso.copied_call(Side::A),
            Some(b.call.as_str()),
            "seed {seed}"
        );
        assert_eq!(
            qso.copied_call(Side::B),
            Some(a.call.as_str()),
            "seed {seed}"
        );
        for (side, truth) in [(Side::A, &b), (Side::B, &a)] {
            for (topic, value) in qso.copied(side).iter() {
                if topic != Topic::Report {
                    assert_eq!(
                        truth.facts.get(topic),
                        Some(value),
                        "seed {seed}, {topic:?}"
                    );
                }
            }
            for topic in [Topic::Name, Topic::Qth, Topic::Report] {
                assert!(qso.copied(side).has(topic), "seed {seed}, {topic:?}");
            }
        }
    }
}

#[test]
fn reports_cross_over_as_given() {
    let (a, b) = pair(77);
    let mut qso = Qso::listen(a, b, Templates::new(), 77)
        .with_report(Side::A, "449")
        .with_report(Side::B, "599");
    run_bots(&mut qso);
    assert_eq!(qso.copied(Side::B).get(Topic::Report), Some("449"));
    assert_eq!(qso.copied(Side::A).get(Topic::Report), Some("599"));
}

/// How often, over many QSOs, a value copied of the other is not the real one.
fn wrong_share(miss: u32, topic: Topic) -> f64 {
    let (mut wrong, mut copied) = (0, 0);
    for seed in 0..4_000 {
        let (a, b) = pair(seed);
        let qso = bots(seed, miss);
        for (side, truth) in [(Side::A, &b), (Side::B, &a)] {
            if let Some(value) = qso.copied(side).get(topic) {
                copied += 1;
                if truth.facts.get(topic) != Some(value) {
                    wrong += 1;
                }
            }
        }
    }
    f64::from(wrong) / f64::from(copied)
}

#[test]
fn a_lossy_band_rarely_misfiles_a_fact() {
    // Losing a keyword can make the next word look like its value, for a bot
    // as for a tired operator. It has to stay rare.
    assert!(wrong_share(3, Topic::Name) < 0.005);
    assert!(wrong_share(3, Topic::Qth) < 0.01);
    assert!(wrong_share(10, Topic::Name) < 0.02);
    assert!(wrong_share(10, Topic::Qth) < 0.05);
}

#[test]
fn nothing_is_ever_copied_that_was_not_sent() {
    for miss in [0, 3, 10, 25, 50] {
        for seed in 0..1_500 {
            let qso = bots(seed, miss);
            for side in [Side::A, Side::B] {
                let on_air: Vec<&str> = qso
                    .log()
                    .iter()
                    .filter(|line| line.from == side.other())
                    .flat_map(|line| line.text.split(' '))
                    .map(|word| word.trim_end_matches('?'))
                    .collect();
                // A report's cut numbers are read and a power's unit joined.
                for (topic, value) in qso.copied(side).iter() {
                    if !matches!(topic, Topic::Report | Topic::Power) {
                        assert!(
                            value.split(' ').all(|word| on_air.contains(&word)),
                            "seed {seed}, miss {miss}: {topic:?} {value}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn on_a_lossy_band_bots_ask_for_what_they_missed() {
    let asked = (0..500)
        .flat_map(|seed| bots(seed, 25).log().to_vec())
        .filter(|line| {
            [
                "NAME?",
                "NAME AGN",
                "UR NAME PSE",
                "QTH?",
                "QTH AGN",
                "UR QTH PSE",
                "RST?",
                "RST AGN",
                "UR RST PSE",
            ]
            .iter()
            .any(|phrase| line.text.contains(phrase))
        })
        .count();
    assert!(asked > 50, "only {asked} asked");
}

#[test]
fn a_bot_answers_your_cq() {
    let mut rng = Rng::new(3);
    let bot = Station::random(&mut rng);
    let call = bot.call.clone();
    let qso = Qso::with_you_calling(Station::new("SO5KM"), bot, Templates::new(), 3);
    assert_eq!(qso.next(), Next::YourOver);
    let (qso, sent) = work(qso, &["CQ CQ DE SO5KM SO5KM K"]);
    assert!(sent[0].starts_with("SO5KM"), "{}", sent[0]);
    assert!(sent[0].contains(&call), "{}", sent[0]);
    assert_eq!(qso.next(), Next::YourOver);
}

#[test]
fn a_bot_knows_only_the_call_you_sent() {
    let (qso, sent) = work(you_and_a_bot(5, Talk::Plain), &["SA0KAM SA0KAM K"]);
    assert_eq!(qso.copied_call(Side::B), Some("SA0KAM"));
    assert!(sent[1].starts_with("SA0KAM"), "{}", sent[1]);
}

#[test]
fn no_call_gets_a_qrz_and_then_silence() {
    let (qso, sent) = work(
        you_and_a_bot(5, Talk::Plain),
        &["HELLO", "ANYBODY", "NOBODY"],
    );
    assert!(sent[1].contains("QRZ?"));
    assert!(sent[2].contains("QRZ?"));
    assert_eq!(qso.next(), Next::Done);
    assert_eq!(sent.len(), 3);
}

#[test]
fn asked_for_its_call_it_sends_it_again() {
    let mut rng = Rng::new(3);
    let bot = Station::random(&mut rng);
    let call = bot.call.clone();
    let qso = Qso::with_you_calling(Station::new("SO5KM"), bot, Templates::new(), 3);
    let (_, sent) = work(qso, &["CQ DE SO5KM K", "QRZ?"]);
    assert_eq!(sent.len(), 2);
    assert!(
        sent[1].contains(&call) && (sent[1].ends_with('K') || sent[1].ends_with("AR")),
        "{}",
        sent[1]
    );
    assert!(!sent[1].contains("NAME"), "{}", sent[1]);
}

#[test]
fn a_bot_answers_what_you_ask() {
    for seed in 0..200 {
        let mut rng = Rng::new(seed);
        let mut bot = Station::random(&mut rng);
        bot.style.talk = Talk::Chatty;
        let rig = bot.facts.get(Topic::Rig).unwrap().to_string();
        let key = bot.facts.get(Topic::Key).unwrap().to_string();
        let qso = Qso::with_you(Station::new("SO5KM"), bot, Templates::new(), seed);
        let (_, sent) = work(
            qso,
            &["SO5KM K", GOOD_ANSWER, "R R WHAT RIG UR USING? UR KEY? K"],
        );
        let answer = sent.last().unwrap();
        assert!(answer.contains(&rig), "seed {seed}: {answer}");
        assert!(answer.contains(&key), "seed {seed}: {answer}");
    }
}

#[test]
fn a_qsl_via_qrz_is_no_question_about_who_is_calling() {
    let qso = you_and_a_bot(5, Talk::Chatty);
    let (qso, sent) = work(qso, &["SO5KM K", GOOD_ANSWER, "R R QSL VIA QRZ K"]);
    assert_eq!(qso.copied(Side::B).get(Topic::Qsl), Some("QRZ"));
    // A full over, and not its call sent again.
    assert!(sent.last().unwrap().split(' ').count() > 6, "{sent:?}");
}

#[test]
fn a_bot_says_your_name_back() {
    for seed in 0..200 {
        let qso = you_and_a_bot(seed, Talk::Chatty);
        let (qso, _) = work(qso, &["SO5KM K", GOOD_ANSWER]);
        assert_eq!(qso.copied(Side::B).get(Topic::Name), Some("MATEUSZ"));
        assert_eq!(qso.copied(Side::B).get(Topic::Qth), Some("KISTA"));
        assert_eq!(qso.copied(Side::B).get(Topic::Report), Some("579"));
    }
}

#[test]
fn a_bot_asks_for_what_you_left_out_twice_and_lets_it_go() {
    for seed in 0..200 {
        let qso = you_and_a_bot(seed, Talk::Terse);
        let (qso, sent) = work(
            qso,
            &[
                "SO5KM K",
                "R R GM UR 579 579 QTH KISTA K",
                "R R K",
                "R R K",
                "R R K",
                "R R K",
                "R R K",
                "R R K",
            ],
        );
        let asks = sent
            .iter()
            .filter(|t| {
                [
                    "NAME?",
                    "NAME AGN",
                    "UR NAME PSE",
                    "RPT NAME",
                    "RPT UR NAME",
                ]
                .iter()
                .any(|p| t.contains(p))
            })
            .count();
        assert_eq!(asks, 2, "seed {seed}: {sent:?}");
        assert_eq!(qso.next(), Next::Done, "seed {seed}: {sent:?}");
    }
}

#[test]
fn your_73_ends_it_and_the_bot_says_73_back() {
    for seed in 0..200 {
        let qso = you_and_a_bot(seed, Talk::Chatty);
        let (qso, sent) = work(qso, &["SO5KM K", "TNX FER QSO 73 SK"]);
        assert_eq!(qso.next(), Next::Done, "seed {seed}: {sent:?}");
        let last = sent.last().unwrap();
        assert!(last.contains("SK"), "seed {seed}: {last}");
    }
}

#[test]
fn a_bot_that_signs_first_waits_for_yours() {
    for seed in 0..200 {
        let qso = you_and_a_bot(seed, Talk::Terse);
        let (qso, sent) = work(qso, &["SO5KM K", GOOD_ANSWER]);
        // A terse bot has said its piece by its second over.
        if sent.last().unwrap().contains("SK") {
            assert_eq!(qso.next(), Next::YourOver, "seed {seed}: {sent:?}");
            let (qso, _) = work(qso, &["73 E E"]);
            assert_eq!(qso.next(), Next::Done, "seed {seed}");
        }
    }
}

#[test]
fn nonsense_gets_a_request_to_repeat_and_then_a_goodbye() {
    let qso = you_and_a_bot(9, Talk::Chatty);
    let (qso, sent) = work(qso, &["SO5KM K", "XQZJ", "XQZJ", "XQZJ", "XQZJ", "73"]);
    assert!(
        sent[2].contains("AGN") || sent[2].contains("RPT"),
        "{sent:?}"
    );
    assert!(sent.iter().any(|t| t.contains("SK")), "{sent:?}");
    assert_eq!(qso.next(), Next::Done, "{sent:?}");
}

#[test]
fn a_request_to_repeat_repeats_the_last_over() {
    let qso = you_and_a_bot(21, Talk::Plain);
    let (qso, sent) = work(qso, &["SO5KM K", "PSE AGN"]);
    let name = qso.station(Side::B).facts.get(Topic::Name).unwrap();
    assert!(sent[2].contains(name), "{sent:?}");
}

#[test]
fn accented_text_is_sent_in_plain_letters() {
    let station = Station::new("so5km")
        .with(Topic::Qth, "Łódź")
        .with(Topic::Name, "Åsa  Björk!");
    assert_eq!(station.call, "SO5KM");
    assert_eq!(station.facts.get(Topic::Qth), Some("LODZ"));
    assert_eq!(station.facts.get(Topic::Name), Some("ASA BJORK"));
}

#[test]
fn whatever_you_type_does_no_harm() {
    let mut rng = Rng::new(1234);
    let alphabet: Vec<char> = "ABCKNRSTE0159 ?=+/.,<>{}\n\tążźÅ日本語🙂".chars().collect();
    for seed in 0..1_500 {
        let mut qso = you_and_a_bot(seed, Talk::Chatty).with_miss((seed % 40) as u32);
        for _ in 0..200 {
            match qso.next() {
                Next::Compose => while qso.compose(8) == Step::More {},
                Next::Send { from, text } => {
                    assert!(text.chars().all(sendable), "{text}");
                    qso.sent(from);
                }
                Next::YourOver => {
                    let length = rng.below(120);
                    let typed: String =
                        (0..length).map(|_| *rng.pick(&alphabet).unwrap()).collect();
                    qso.heard(&typed);
                }
                Next::Done => break,
            }
        }
    }
}

#[test]
fn a_typed_over_is_cut_to_what_an_over_can_hold() {
    let qso = you_and_a_bot(3, Talk::Chatty);
    let long = "MY DOG IS BARKING AT THE POSTMAN ".repeat(2_000) + "K";
    let (qso, _) = work(qso, &["SO5KM DE SA0KAM K", &long]);
    let yours: Vec<&Line> = qso
        .log()
        .iter()
        .filter(|line| line.from == Side::A)
        .collect();
    let cut = &yours.last().expect("your over").text;
    assert!(cut.len() <= MAX_OVER_CHARS, "{}", cut.len());
    assert!(cut.len() > MAX_OVER_CHARS - 40);
    // From the front, and at a word.
    assert!(long.starts_with(cut.as_str()));
    assert_eq!(long.as_bytes()[cut.len()], b' ');
}

#[test]
fn calls_out_of_turn_do_nothing() {
    let (a, b) = pair(4);
    let mut qso = Qso::listen(a, b, Templates::new(), 4);
    assert_eq!(qso.next(), Next::Compose);
    qso.heard("R R");
    qso.sent(Side::A);
    assert_eq!(qso.next(), Next::Compose);
    while qso.compose(4) == Step::More {}
    let before = qso.next();
    assert!(matches!(before, Next::Send { from: Side::A, .. }));
    assert_eq!(qso.compose(4), Step::Done);
    qso.sent(Side::B);
    qso.heard("R R");
    assert_eq!(qso.next(), before);
    assert!(qso.log().is_empty());
}

/// Writes `reply` a character or so at a time.
struct Slow {
    reply: &'static str,
    left: usize,
    begun: usize,
}

impl Composer for Slow {
    fn begin(&mut self, _brief: &Brief<'_>, _seed: u64) {
        self.left = self.reply.len();
        self.begun += 1;
    }
    fn write(&mut self, chars: usize) -> Step {
        self.left = self.left.saturating_sub(chars);
        if self.left == 0 {
            Step::Done
        } else {
            Step::More
        }
    }
    fn take(&mut self) -> String {
        self.reply.to_string()
    }
}

#[test]
fn a_slow_writer_is_given_as_many_turns_as_it_takes() {
    let (a, b) = pair(6);
    let composer = Slow {
        reply: "CQ {MY_CALL} K",
        left: 0,
        begun: 0,
    };
    let mut qso = Qso::listen(a, b, composer, 6);
    assert_eq!(qso.compose(1), Step::More);
    assert_eq!(qso.next(), Next::Compose);
    while qso.compose(1) == Step::More {}
    assert!(matches!(qso.next(), Next::Send { .. }));
}

#[test]
fn a_writer_that_gets_it_wrong_is_replaced() {
    for reply in [
        "",                     // nothing
        "NAME JOHN JOHN",       // no ending, and it made a name up
        "HELLO {NOT_A_SLOT} K", // no such slot
        "HELLO {MY_NAME K",     // an open brace
        "hello there k",        // lower case has no code
        "ŁÓDŹ K",               // nor has this
    ] {
        for seed in 0..50 {
            let (a, b) = pair(seed);
            let composer = Slow {
                reply,
                left: 0,
                begun: 0,
            };
            let mut qso = Qso::listen(a, b, composer, seed);
            run_bots(&mut qso);
            assert!(qso.fallbacks() > 0, "{reply:?}");
            assert_eq!(qso.fallbacks() as usize, qso.log().len(), "{reply:?}");
            for Line { text, .. } in qso.log() {
                assert!(text.chars().all(sendable), "{text}");
                assert!(!text.contains("JOHN JOHN"), "{text}");
            }
        }
    }
}

#[test]
fn a_slot_with_nothing_copied_to_fill_it_is_a_fault() {
    let slots = Slots {
        my_call: "SO5KM".to_string(),
        ..Slots::default()
    };
    let brief = Brief {
        acts: &[],
        style: Style::default(),
        heard: "",
        slots: &slots,
    };
    assert_eq!(
        check("UR {HIS_RIG} K", &brief),
        Err(Fault::Unfilled(Slot::His(Topic::Rig)))
    );
    assert_eq!(check("DE {MY_CALL} K", &brief).as_deref(), Ok("DE SO5KM K"));
    assert_eq!(check("DE {MY_CALL}", &brief), Err(Fault::NoEnding));
    assert_eq!(check("TELL {MY_NAME K", &brief), Err(Fault::BrokenSlot));
    assert_eq!(check("hello K", &brief), Err(Fault::Unsendable('h')));
    assert_eq!(check("   ", &brief), Err(Fault::Empty));
    let long = "A ".repeat(MAX_OVER_CHARS) + "K";
    assert_eq!(check(&long, &brief), Err(Fault::TooLong));
}

#[test]
fn plain_text_cannot_claim_what_the_machine_did_not_ask_for() {
    let slots = Slots {
        my_call: "SO5KM".to_string(),
        his_call: Some("SA0KAM".to_string()),
        ..Slots::default()
    };
    let brief = |acts: &'static [Act]| Brief {
        acts,
        style: Style::default(),
        heard: "",
        slots: &slots,
    };
    let cq = brief(&[Act::Cq]);
    assert_eq!(
        check("CQ DE {MY_CALL} NAME BOB K", &cq),
        Err(Fault::Claims(Topic::Name))
    );
    assert_eq!(
        check("CQ DE {MY_CALL} UR RST 599 K", &cq),
        Err(Fault::Claims(Topic::Report))
    );
    assert_eq!(
        check("CQ DE {MY_CALL} RIG FLEX K", &cq),
        Err(Fault::Claims(Topic::Rig))
    );
    assert_eq!(
        check("CQ DE {MY_CALL} UR NAME? K", &cq),
        Err(Fault::Asks(Topic::Name))
    );
    assert_eq!(check("CQ DE {MY_CALL} 73 K", &cq), Err(Fault::Closes));
    let chat = brief(&[Act::Chat]);
    assert_eq!(check("CQ CQ K", &chat), Err(Fault::Calls));
    assert_eq!(check("HELLO K1ABC K", &chat), Err(Fault::StrayCall));
    assert_eq!(
        check("BAND IS QUIET K", &chat).as_deref(),
        Ok("BAND IS QUIET K")
    );
    assert_eq!(
        check("{HIS_CALL} DE {MY_CALL} K", &chat).as_deref(),
        Ok("SA0KAM DE SO5KM K")
    );
}

#[test]
fn a_fact_stated_wrongly_is_turned_back() {
    let mut slots = Slots {
        my_call: "SO5KM".to_string(),
        ..Slots::default()
    };
    slots.mine.set(Topic::Name, "JAN");
    let brief = Brief {
        acts: &[Act::Tell(Topic::Name)],
        style: Style::default(),
        heard: "",
        slots: &slots,
    };
    assert_eq!(
        check("{MY_NAME} NAME BOB K", &brief),
        Err(Fault::Claims(Topic::Name))
    );
    assert_eq!(
        check("NAME {MY_NAME} {MY_NAME} K", &brief).as_deref(),
        Ok("NAME JAN JAN K")
    );
}

#[test]
fn a_gap_is_always_set_off_from_the_frame() {
    for seed in 0..500 {
        for line in bots(seed, 0).log() {
            // No over of the bank's runs small talk into a value.
            assert!(!line.text.contains("  "), "{}", line.text);
        }
    }
    let mut slots = Slots {
        my_call: "SO5KM".to_string(),
        his_call: Some("SA0KAM".to_string()),
        ..Slots::default()
    };
    slots.mine.set(Topic::Weather, "RAIN 9C");
    let acts = [
        Act::Header,
        Act::Tell(Topic::Weather),
        Act::Chat,
        Act::HandOver,
    ];
    let brief = Brief {
        acts: &acts,
        style: Style {
            talk: Talk::Plain,
            breaks: false,
        },
        heard: "",
        slots: &slots,
    };
    let parts = Templates::new().parts(&brief, 3);
    assert_eq!(parts.len(), 3, "{parts:?}");
    assert!(
        matches!(parts[1], Part::Gap { act: Act::Chat, .. }),
        "{parts:?}"
    );
    let (Part::Fixed(before), Part::Fixed(after)) = (&parts[0], &parts[2]) else {
        panic!("{parts:?}");
    };
    assert!(before.ends_with(" = "), "{before}");
    assert!(after.starts_with(" = "), "{after}");
}

#[test]
fn what_a_station_knows_goes_back_into_slots() {
    let mut slots = Slots {
        my_call: "SO5KM".to_string(),
        his_call: Some("SA0KAM".to_string()),
        ..Slots::default()
    };
    slots.his.set(Topic::Qth, "NEW YORK");
    slots.his.set(Topic::Name, "JOHN");
    slots.mine.set(Topic::Report, "579");
    assert_eq!(
        delexicalise(
            "SO5KM DE SA0KAM = NAME JOHN JOHN QTH NEW YORK NEW YORK = HW? K",
            &slots
        ),
        "{MY_CALL} DE {HIS_CALL} = NAME {HIS_NAME} {HIS_NAME} QTH {HIS_QTH} {HIS_QTH} = HW? K"
    );
}

#[test]
fn every_slot_is_written_as_it_is_read() {
    for slot in Slot::all() {
        let written = slot.written();
        assert_eq!(pieces(&written), vec![Piece::Slot(slot)], "{written}");
    }
    assert_eq!(Slot::all().count(), 27);
}

#[test]
fn small_talk_turns_up_and_never_in_a_terse_operators_mouth() {
    let is_chat = |text: &str| {
        [
            "CONDX",
            "BAND IS",
            "NICE TO WORK",
            "SENDING CW ALL DAY",
            "SHACK",
            "GLAD TO HEAR",
            "CX ",
            "FIRST QSO",
            "QST",
            "STN",
            "XYL",
            "RTTY",
            "DX B4",
            "SKED",
            "TT QSB",
        ]
        .iter()
        .any(|p| text.contains(p))
    };
    let mut seen = 0;
    for seed in 0..300 {
        let (mut a, mut b) = pair(seed);
        a.style.talk = Talk::Chatty;
        b.style.talk = Talk::Chatty;
        let mut qso = Qso::listen(a, b, Templates::new(), seed);
        run_bots(&mut qso);
        seen += qso.log().iter().filter(|l| is_chat(&l.text)).count();
    }
    assert!(seen > 200, "only {seen}");
    for seed in 0..300 {
        let (mut a, mut b) = pair(seed);
        a.style.talk = Talk::Terse;
        b.style.talk = Talk::Terse;
        let mut qso = Qso::listen(a, b, Templates::new(), seed);
        run_bots(&mut qso);
        assert!(
            !qso.log().iter().any(|l| l.text.contains("CONDX VY")),
            "seed {seed}"
        );
    }
}

#[test]
fn a_writer_that_drops_a_fact_is_replaced() {
    let (a, b) = pair(8);
    // Ends as an over ends and fills what it uses, and says no call at all.
    let composer = Slow {
        reply: "R R K",
        left: 0,
        begun: 0,
    };
    let mut qso = Qso::listen(a, b, composer, 8);
    run_bots(&mut qso);
    // Its CQ held no call, and the phrase bank's did.
    assert!(qso.log()[0].text.contains(&qso.station(Side::A).call));
    assert!(qso.fallbacks() >= 1);
}

#[test]
fn terse_operators_are_brief_and_chatty_ones_are_not() {
    let length = |talk: Talk| -> usize {
        (0..300)
            .map(|seed| {
                let (mut a, mut b) = pair(seed);
                a.style = Style { talk, breaks: true };
                b.style = Style { talk, breaks: true };
                let mut qso = Qso::listen(a, b, Templates::new(), seed);
                run_bots(&mut qso);
                qso.log().len()
            })
            .sum()
    };
    assert!(length(Talk::Terse) < length(Talk::Plain));
    assert!(length(Talk::Plain) < length(Talk::Chatty));
}

#[test]
fn a_made_up_operator_was_licensed_after_learning_to_walk() {
    let mut rng = Rng::new(12);
    for _ in 0..5_000 {
        let station = Station::random(&mut rng);
        let number = |topic| station.facts.get(topic).unwrap().parse::<usize>().unwrap();
        assert!(2026 - number(Topic::Since) + 12 <= number(Topic::Age));
    }
}

#[test]
fn neighbours_greet_alike() {
    let mut rng = Rng::new(10);
    let hour_in = |prefix: &str, rng: &mut Rng| loop {
        let station = Station::random_at(8, rng);
        if station.call.starts_with(prefix) {
            return station.hour;
        }
    };
    assert_eq!(hour_in("SP", &mut rng), hour_in("DL", &mut rng));
    assert_eq!(hour_in("JA", &mut rng), 17);
}
