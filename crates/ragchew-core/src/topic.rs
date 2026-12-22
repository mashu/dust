//! What operators tell each other, and what one has copied of the other.

use alloc::string::String;

/// One thing an operator can tell or ask. [`Topic::Report`] is the only one
/// with a direction: the report a station gives is of the other's signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Topic {
    /// RST.
    Report,
    /// The operator's name.
    Name,
    /// Where the station is.
    Qth,
    /// The transceiver.
    Rig,
    /// Transmit power.
    Power,
    /// The antenna.
    Antenna,
    /// The weather, with a temperature if there is one.
    Weather,
    /// The operator's age.
    Age,
    /// The year they were licensed.
    Since,
    /// What they do for a living.
    Job,
    /// Paddle, bug or straight key.
    Key,
    /// How to QSL.
    Qsl,
}

const COUNT: usize = 12;

impl Topic {
    /// Every topic, in a fixed order.
    pub const ALL: [Self; COUNT] = [
        Self::Report,
        Self::Name,
        Self::Qth,
        Self::Rig,
        Self::Power,
        Self::Antenna,
        Self::Weather,
        Self::Age,
        Self::Since,
        Self::Job,
        Self::Key,
        Self::Qsl,
    ];

    /// What every QSO exchanges before anything else.
    pub const ESSENTIALS: [Self; 3] = [Self::Report, Self::Name, Self::Qth];

    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    /// How the topic is written in a slot: `RIG` in `{MY_RIG}`.
    pub(crate) const fn slot_name(self) -> &'static str {
        match self {
            Self::Report => "REPORT",
            Self::Name => "NAME",
            Self::Qth => "QTH",
            Self::Rig => "RIG",
            Self::Power => "POWER",
            Self::Antenna => "ANT",
            Self::Weather => "WX",
            Self::Age => "AGE",
            Self::Since => "SINCE",
            Self::Job => "JOB",
            Self::Key => "KEY",
            Self::Qsl => "QSL",
        }
    }

    pub(crate) fn from_slot_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.slot_name() == name)
    }
}

/// A set of topics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Topics(u16);

impl Topics {
    /// Whether `topic` is in the set.
    pub const fn contains(self, topic: Topic) -> bool {
        self.0 & (1 << topic.index()) != 0
    }

    /// Add `topic`.
    pub fn insert(&mut self, topic: Topic) {
        self.0 |= 1 << topic.index();
    }

    /// Take `topic` out.
    pub fn remove(&mut self, topic: Topic) {
        self.0 &= !(1 << topic.index());
    }

    /// Whether the set holds nothing.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Everything in `self` or in `other`.
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The topics in the set, in [`Topic::ALL`]'s order.
    pub fn iter(self) -> impl Iterator<Item = Topic> {
        Topic::ALL.into_iter().filter(move |t| self.contains(*t))
    }
}

/// A value for each topic that has one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts([Option<String>; COUNT]);

impl Facts {
    /// The value of `topic`, if there is one.
    pub fn get(&self, topic: Topic) -> Option<&str> {
        self.0[topic.index()].as_deref()
    }

    /// Whether `topic` has a value.
    pub fn has(&self, topic: Topic) -> bool {
        self.get(topic).is_some()
    }

    /// Set the value of `topic`.
    pub fn set(&mut self, topic: Topic, value: impl Into<String>) {
        self.0[topic.index()] = Some(value.into());
    }

    /// Whether no topic has a value.
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    /// Each topic that has a value, with it.
    pub fn iter(&self) -> impl Iterator<Item = (Topic, &str)> {
        Topic::ALL
            .into_iter()
            .filter_map(move |t| self.get(t).map(|v| (t, v)))
    }
}
