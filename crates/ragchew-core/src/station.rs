//! A station: who is on the key, what they can tell, and how they send.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

use crate::composer::sendable;
use crate::rng::Rng;
use crate::tables;
use crate::topic::{Facts, Topic};

/// How much an operator says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Talk {
    /// Report, name, QTH and out.
    Terse,
    /// A round or two of rig, antenna and weather.
    #[default]
    Plain,
    /// Stays a while, and asks you things.
    Chatty,
}

/// An operator's habits on the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    /// How much they say.
    pub talk: Talk,
    /// Whether they break clauses with `=`.
    pub breaks: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            talk: Talk::Plain,
            breaks: true,
        }
    }
}

/// One side of a QSO.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Station {
    /// Its callsign.
    pub call: String,
    /// What it can tell. [`Topic::Report`] is left out: that is decided on
    /// the air.
    pub facts: Facts,
    /// How it sends.
    pub style: Style,
    /// Its local hour, for the greeting.
    pub hour: u32,
}

/// The letter a CW operator sends for one Morse has no plain code for.
const fn plain_letter(c: char) -> char {
    match c {
        'Å' | 'Ä' | 'Ą' | 'Á' | 'À' => 'A',
        'Ć' | 'Č' => 'C',
        'Ę' | 'É' | 'È' => 'E',
        'Ł' => 'L',
        'Ń' | 'Ñ' => 'N',
        'Ö' | 'Ó' | 'Ø' => 'O',
        'Ś' | 'Š' => 'S',
        'Ü' | 'Ú' => 'U',
        'Ż' | 'Ź' | 'Ž' => 'Z',
        other => other,
    }
}

/// What may go on the air: upper case, plain letters for accented ones,
/// nothing Morse has no code for, and single spaces.
pub(crate) fn on_air(text: &str) -> String {
    let kept: String = text
        .chars()
        .flat_map(char::to_uppercase)
        .map(|c| {
            if c.is_whitespace() {
                ' '
            } else {
                plain_letter(c)
            }
        })
        .filter(|c| sendable(*c))
        .collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Station {
    /// A station with a call and nothing else yet.
    pub fn new(call: &str) -> Self {
        Self {
            call: on_air(call),
            hour: 12,
            ..Self::default()
        }
    }

    /// With `topic` set to `value`, cleaned for the air.
    #[must_use]
    pub fn with(mut self, topic: Topic, value: &str) -> Self {
        let value = on_air(value);
        if !value.is_empty() {
            self.facts.set(topic, value);
        }
        self
    }

    /// With these habits.
    #[must_use]
    pub const fn with_style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    /// At this local hour.
    #[must_use]
    pub const fn at_hour(mut self, hour: u32) -> Self {
        self.hour = hour;
        self
    }

    /// A made-up station at a time of day of its own. See
    /// [`Self::random_at`].
    pub fn random(rng: &mut Rng) -> Self {
        let utc_hour = rng.below(24) as u32;
        Self::random_at(utc_hour, rng)
    }

    /// A made-up station, consistent with itself: its call, name and town
    /// come from one country, a QRP rig does not run a kilowatt, its
    /// licence is younger than its operator, and its greeting is of the hour
    /// there when it is `utc_hour` in Greenwich. Give two stations one
    /// `utc_hour` and neighbours greet alike.
    pub fn random_at(utc_hour: u32, rng: &mut Rng) -> Self {
        let country = rng.pick(tables::COUNTRIES).unwrap_or(&tables::FALLBACK);
        let mut station = Self::new(&random_call(country, rng));
        station.hour = (utc_hour as i32 + country.utc).rem_euclid(24) as u32;
        station.style = Style {
            talk: match rng.below(10) {
                0..=1 => Talk::Terse,
                2..=6 => Talk::Plain,
                _ => Talk::Chatty,
            },
            breaks: rng.chance(750),
        };
        let from = |rng: &mut Rng, list: &[&'static str]| -> &'static str {
            rng.pick(list).copied().unwrap_or("")
        };
        let rig = rng.pick(tables::RIGS).unwrap_or(&tables::RIGS[0]);
        // Nobody was licensed before they could walk.
        let age = rng.between(19, 88);
        let since = tables::THIS_YEAR - rng.between(1, age - 12);
        station = station
            .with(Topic::Name, from(rng, country.names))
            .with(Topic::Qth, from(rng, country.towns))
            .with(Topic::Rig, rig.name)
            .with(Topic::Power, from(rng, rig.powers))
            .with(Topic::Antenna, from(rng, tables::ANTENNAS))
            .with(Topic::Weather, from(rng, tables::WEATHER))
            .with(Topic::Age, &age.to_string())
            .with(Topic::Since, &since.to_string())
            .with(Topic::Job, from(rng, tables::JOBS))
            .with(Topic::Key, from(rng, tables::KEYS))
            .with(Topic::Qsl, from(rng, tables::QSL));
        station
    }
}

fn random_call(country: &tables::Country, rng: &mut Rng) -> String {
    let mut call = String::new();
    call.push_str(rng.pick(country.prefixes).copied().unwrap_or("DL"));
    let _ = write!(call, "{}", rng.below(10));
    for _ in 0..rng.between(2, 3) {
        call.push(char::from(b'A' + rng.below(26) as u8));
    }
    call
}
