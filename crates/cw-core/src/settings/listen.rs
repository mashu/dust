//! What the Listen screen's QSOs are of: which kinds, and how long a
//! ragchew runs. Saved by name, as the contests are.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::TrainingSettings;
use crate::rulebook::ContestKind;

/// Which QSOs the Listen screen plays, one after another
/// ([`crate::overhear`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum QsoChoice {
    /// A ragchew, then a contest, then either: whatever the band has.
    #[default]
    Mix,
    /// Ragchews alone.
    Ragchew,
    /// Contests alone, another each time.
    AnyContest,
    /// This contest alone.
    Contest(ContestKind),
}

impl QsoChoice {
    /// The name it is saved under: a contest's is its own.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mix => "mix",
            Self::Ragchew => "ragchew",
            Self::AnyContest => "anyContest",
            Self::Contest(kind) => kind.name(),
        }
    }

    /// The choice saved as `name`, if this build knows it.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Mix, Self::Ragchew, Self::AnyContest]
            .into_iter()
            .find(|choice| choice.name() == name)
            .or_else(|| ContestKind::from_name(name).map(Self::Contest))
    }

    /// Whether a ragchew may come of it, so how long one runs matters.
    pub fn has_ragchews(self) -> bool {
        matches!(self, Self::Mix | Self::Ragchew)
    }

    /// Whether it is contests alone, any of them or one.
    pub fn is_contests(self) -> bool {
        matches!(self, Self::AnyContest | Self::Contest(_))
    }
}

impl Serialize for QsoChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

impl<'de> Deserialize<'de> for QsoChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(Self::from_name(&name).unwrap_or_default())
    }
}

/// How long a ragchew the Listen screen plays runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RagchewLength {
    /// Report, name, town and 73.
    #[default]
    Short,
    /// A round or two more, of rigs, antennas and the weather.
    Medium,
    /// Stays a while, and asks after things.
    Long,
}

impl RagchewLength {
    pub const ALL: [Self; 3] = [Self::Short, Self::Medium, Self::Long];

    /// The name it is saved under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Medium => "medium",
            Self::Long => "long",
        }
    }

    /// About how many words of five letters one runs to, the pauses
    /// between its overs in it: half run longer.
    fn words(self) -> f64 {
        match self {
            Self::Short => 68.0,
            Self::Medium => 151.0,
            Self::Long => 280.0,
        }
    }

    /// About how many minutes one lasts at the speeds in `settings`: at the
    /// middle of the spacing's, which is what a send's length goes by.
    pub fn minutes(self, settings: &TrainingSettings) -> f64 {
        let p = &settings.playback;
        let middle = |min: f64, max: f64| (min + max) / 2.0;
        let chars = middle(p.char_wpm_min, p.char_wpm_max);
        let wpm = if p.link_char_to_effective {
            chars
        } else {
            middle(p.effective_wpm_min, p.effective_wpm_max).min(chars)
        };
        self.words() / wpm.max(1.0)
    }
}

impl Serialize for RagchewLength {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

/// One a later build saved reads as a short one: refused, it would have
/// taken every other setting of the save with it.
impl<'de> Deserialize<'de> for RagchewLength {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(Self::ALL
            .into_iter()
            .find(|length| length.name() == name)
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every choice reads back as itself, and one a later build saved reads
    /// as a mix.
    #[test]
    fn every_choice_reads_back_as_itself() {
        let choices = [QsoChoice::Mix, QsoChoice::Ragchew, QsoChoice::AnyContest]
            .into_iter()
            .chain(ContestKind::ALL.map(QsoChoice::Contest));
        let mut names = Vec::new();
        for choice in choices {
            let json = serde_json::to_value(choice).expect("serialize");
            assert_eq!(json, choice.name());
            assert_eq!(serde_json::from_value::<QsoChoice>(json).ok(), Some(choice));
            names.push(choice.name());
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 3 + ContestKind::ALL.len(), "each its own name");
        let later = serde_json::json!("satellite");
        assert_eq!(
            serde_json::from_value::<QsoChoice>(later).ok(),
            Some(QsoChoice::Mix)
        );
    }

    #[test]
    fn every_length_reads_back_as_itself() {
        for length in RagchewLength::ALL {
            let json = serde_json::to_value(length).expect("serialize");
            assert_eq!(json, length.name());
            assert_eq!(
                serde_json::from_value::<RagchewLength>(json).ok(),
                Some(length)
            );
        }
    }

    /// A ragchew lasts as long as its spacing makes it, not its characters.
    #[test]
    fn a_ragchews_minutes_go_by_the_spacing() {
        let mut settings = TrainingSettings::default();
        settings.playback.char_wpm_min = 20.0;
        settings.playback.char_wpm_max = 20.0;
        let tied = RagchewLength::Short.minutes(&settings);
        assert!((3.0..4.0).contains(&tied), "{tied}");
        settings.playback.link_char_to_effective = false;
        settings.playback.effective_wpm_min = 10.0;
        settings.playback.effective_wpm_max = 10.0;
        let stretched = RagchewLength::Short.minutes(&settings);
        assert!((stretched - 2.0 * tied).abs() < 1e-9, "{stretched}");
    }
}
