//! What an over is to say, before anybody has worded it.

use crate::slot::Slot;
use crate::topic::Topic;

/// One thing an over does. The QSO machine decides these; a [`crate::Composer`]
/// only words them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Calling CQ.
    Cq,
    /// Somebody called and the call was not copied.
    Qrz,
    /// Answering a CQ with your call.
    AnswerCq,
    /// `HIS DE MY` at the top of an over.
    Header,
    /// All copied.
    Roger,
    /// Copied, but not all of it.
    RogerPart,
    /// A greeting, not knowing the name yet.
    Greet,
    /// A greeting by name.
    GreetName,
    /// Thanks for calling.
    ThanksCall,
    /// Thanks for the report.
    ThanksReport,
    /// Tell this topic.
    Tell(Topic),
    /// Tell it again, because they asked.
    Again(Topic),
    /// They asked and there is nothing to tell.
    Decline,
    /// A topic of theirs that was missed.
    Ask(Topic),
    /// A topic of theirs you are curious about.
    Wonder(Topic),
    /// A word on what they just told you.
    Remark(Topic),
    /// They said something that was heard but not understood as a fact.
    FreeAck,
    /// Small talk, about nothing the machine keeps track of.
    Chat,
    /// Nothing of the last over was copied.
    NilCopy,
    /// Giving the frequency back.
    HandOver,
    /// Thanks for the QSO.
    ThanksQso,
    /// Why you are going.
    Excuse,
    /// 73.
    Farewell,
    /// The last words of a closing over, ending in `SK`.
    SignOff,
    /// The dits after both have signed.
    Final,
}

impl Act {
    /// Whether the act's words are free for a model to write: a gap in the
    /// over. Everything else, facts above all, is the fixed frame.
    pub const fn is_gap(self) -> bool {
        matches!(self, Self::Remark(_) | Self::FreeAck | Self::Chat)
    }

    /// The slot the act cannot be said without: an over that leaves it out
    /// has not said the act.
    pub const fn needs(self) -> Option<Slot> {
        match self {
            Self::Cq | Self::AnswerCq | Self::Qrz => Some(Slot::MyCall),
            Self::Tell(topic) | Self::Again(topic) => Some(Slot::Mine(topic)),
            _ => None,
        }
    }
}
