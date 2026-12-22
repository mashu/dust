//! What one operator knows, and what they say next.
//!
//! Everything here is decided from what the operator has copied. The other
//! station's real facts are never in reach.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::act::Act;
use crate::parser::Over;
use crate::rng::Rng;
use crate::slot::Slots;
use crate::station::{Station, Talk};
use crate::topic::{Facts, Topic, Topics};

/// The most overs a QSO runs to. Only a QSO going in circles gets near it.
pub(crate) const MAX_OVERS: u32 = 30;

/// The most times a station asks for one thing before it lets it go.
const ASKS_MAX: u8 = 2;

/// The most overs in a row it can copy nothing of before it gives up.
const NIL_MAX: u8 = 3;

/// Who started it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Caller,
    Answerer,
}

/// How far an operator has got through saying goodbye.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ending {
    Open,
    /// Said 73 first, and is waiting for the other's.
    ClosedFirst,
    /// Said 73 back.
    ClosedSecond,
    Finished,
}

/// One operator's head.
#[derive(Clone, Debug)]
pub(crate) struct Mind {
    role: Role,
    /// The other's call, once copied.
    pub peer: Option<String>,
    /// What has been copied of them.
    pub heard: Facts,
    /// The report this station gives.
    pub report: String,
    /// The last over copied, as copied.
    pub last_over: String,
    pub ending: Ending,
    /// What they told in the last over that was new.
    fresh: Topics,
    /// What they asked for and has not been answered.
    pending: Topics,
    told: Topics,
    told_last: Topics,
    /// How many times each topic has been asked for.
    asked: [u8; Topic::ALL.len()],
    they_closed: bool,
    /// They did not get this station's call.
    asked_for_call: bool,
    answered: bool,
    qrz_sent: u8,
    content_heard: u32,
    content_sent: u32,
    rounds_done: u32,
    rounds_wanted: u32,
    agenda: Vec<Topic>,
    understood_last: bool,
    free_talk: bool,
    /// The last over held words that are neither a fact nor a question nor
    /// the frame of an over: something was said, and wants an answer.
    chatter: bool,
    nil_streak: u8,
    thanked_report: bool,
    /// Per mille: how often it asks something it was not told.
    curiosity: u32,
}

fn agenda_of(station: &Station, rng: &mut Rng) -> Vec<Topic> {
    let mut later = [Topic::Since, Topic::Age, Topic::Job, Topic::Key, Topic::Qsl];
    rng.shuffle(&mut later);
    let mut topics = vec![Topic::Rig, Topic::Antenna, Topic::Weather];
    topics.extend_from_slice(&later);
    if !station.facts.has(Topic::Rig) {
        topics.push(Topic::Power);
    }
    topics.retain(|t| station.facts.has(*t));
    topics
}

/// Per mille: how often an over past the essentials has some small talk in it.
const fn chat_odds(talk: Talk) -> u32 {
    match talk {
        Talk::Terse => 0,
        Talk::Plain => 450,
        Talk::Chatty => 800,
    }
}

const fn per_over(talk: Talk) -> usize {
    match talk {
        Talk::Terse => 1,
        Talk::Plain => 2,
        Talk::Chatty => 3,
    }
}

impl Mind {
    pub(crate) fn new(role: Role, me: &Station, partner_is_you: bool, rng: &mut Rng) -> Self {
        let talk = me.style.talk;
        let mut rounds_wanted = match talk {
            Talk::Terse => 0,
            Talk::Plain => rng.between(1, 2) as u32,
            Talk::Chatty => rng.between(2, 4) as u32,
        };
        if partner_is_you && talk != Talk::Terse {
            rounds_wanted = rounds_wanted.max(2);
        }
        let curiosity = match talk {
            Talk::Terse => 0,
            Talk::Plain => 250,
            Talk::Chatty => 500,
        };
        Self {
            role,
            peer: None,
            heard: Facts::default(),
            report: String::new(),
            last_over: String::new(),
            ending: Ending::Open,
            fresh: Topics::default(),
            pending: Topics::default(),
            told: Topics::default(),
            told_last: Topics::default(),
            asked: [0; Topic::ALL.len()],
            they_closed: false,
            asked_for_call: false,
            answered: false,
            qrz_sent: 0,
            content_heard: 0,
            content_sent: 0,
            rounds_done: 0,
            rounds_wanted,
            agenda: agenda_of(me, rng),
            understood_last: true,
            free_talk: false,
            chatter: false,
            nil_streak: 0,
            thanked_report: false,
            curiosity: if partner_is_you && talk != Talk::Terse {
                curiosity + 300
            } else {
                curiosity
            },
        }
    }

    /// Take in an over, copied as `text`.
    pub(crate) fn absorb(&mut self, over: &Over, own_call: &str, text: &str) {
        let was_talking = self.peer.is_some();
        if self.peer.is_none() {
            let others = over.from.iter().chain(&over.calls);
            self.peer = others.into_iter().find(|c| *c != own_call).cloned();
        }
        if was_talking && !over.cq && !over.qrz {
            self.content_heard += 1;
        }
        self.asked_for_call |= was_talking && over.qrz;
        for (topic, value) in over.facts.iter() {
            if self.heard.get(topic) != Some(value) {
                self.fresh.insert(topic);
            }
            self.heard.set(topic, value);
        }
        self.pending = self.pending.union(over.asks);
        if over.again {
            self.pending = self.pending.union(self.told_last);
        }
        self.they_closed |= over.closing;
        self.understood_last = over.understood();
        self.free_talk = over.facts.is_empty() && over.asks.is_empty() && !over.roger;
        self.chatter = over.chatter;
        self.last_over = text.into();
    }

    /// What to send next; nothing when the operator has finished.
    pub(crate) fn decide(&mut self, me: &Station, overs: u32, rng: &mut Rng) -> Option<Vec<Act>> {
        match self.ending {
            Ending::Finished | Ending::ClosedSecond => return None,
            Ending::ClosedFirst => {
                self.ending = Ending::Finished;
                return rng.chance(750).then(|| vec![Act::Final]);
            }
            Ending::Open => {}
        }
        if self.peer.is_none() {
            if self.qrz_sent >= 2 {
                self.ending = Ending::Finished;
                return None;
            }
            self.qrz_sent += 1;
            return Some(vec![Act::Qrz]);
        }
        if self.role == Role::Answerer && !self.answered {
            self.answered = true;
            return Some(vec![Act::AnswerCq]);
        }
        if core::mem::take(&mut self.asked_for_call) {
            return Some(vec![Act::AnswerCq]);
        }
        if self.they_closed {
            self.ending = Ending::ClosedSecond;
            return Some(self.closing_over(me, false, rng));
        }
        if overs >= MAX_OVERS || self.nil_streak >= NIL_MAX || self.wants_to_close() {
            self.ending = Ending::ClosedFirst;
            return Some(self.closing_over(me, true, rng));
        }
        if !self.understood_last {
            self.nil_streak += 1;
            return Some(vec![Act::Header, Act::NilCopy, Act::HandOver]);
        }
        self.nil_streak = 0;
        Some(self.content_over(me, rng))
    }

    fn wants_to_close(&self) -> bool {
        let settled = Topic::ESSENTIALS.iter().all(|t| {
            self.told.contains(*t) && (self.heard.has(*t) || self.asked[t.index()] >= ASKS_MAX)
        });
        let talked_out = self.rounds_done >= self.rounds_wanted
            || self.agenda.iter().all(|t| self.told.contains(*t));
        self.pending.is_empty()
            && self.content_sent > 0
            && self.content_heard > 0
            && settled
            && talked_out
    }

    fn remember_tell(&mut self, topic: Topic) {
        self.told.insert(topic);
        self.told_last.insert(topic);
    }

    /// A word on the first thing they just told that is worth one.
    fn remark(&self, me: &Station, rng: &mut Rng) -> Option<Act> {
        let odds = match me.style.talk {
            Talk::Terse => 300,
            Talk::Plain => 600,
            Talk::Chatty => 900,
        };
        let topic = self.fresh.iter().find(|t| !Topic::ESSENTIALS.contains(t))?;
        rng.chance(odds).then_some(Act::Remark(topic))
    }

    fn content_over(&mut self, me: &Station, rng: &mut Rng) -> Vec<Act> {
        let first = self.content_sent == 0;
        let essentials_out = Topic::ESSENTIALS.iter().all(|t| self.told.contains(*t));
        let missing: Vec<Topic> = if self.content_heard > 0 {
            Topic::ESSENTIALS
                .into_iter()
                .filter(|t| !self.heard.has(*t) && self.asked[t.index()] < ASKS_MAX)
                .collect()
        } else {
            Vec::new()
        };
        self.told_last = Topics::default();

        let mut acts = vec![Act::Header];
        if self.content_heard > 0 {
            let ack = if !missing.is_empty() {
                Act::RogerPart
            } else if self.free_talk {
                Act::FreeAck
            } else {
                Act::Roger
            };
            acts.push(ack);
            // A word on what they said beyond the facts, from anyone who
            // says more than the least.
            if self.chatter && ack != Act::FreeAck && me.style.talk != Talk::Terse {
                acts.push(Act::FreeAck);
            }
        }
        if first {
            acts.push(if self.heard.has(Topic::Name) {
                Act::GreetName
            } else {
                Act::Greet
            });
            if self.role == Role::Caller {
                acts.push(Act::ThanksCall);
            }
        }
        if self.fresh.contains(Topic::Report) && !self.thanked_report {
            self.thanked_report = true;
            acts.push(Act::ThanksReport);
        }
        acts.extend(self.remark(me, rng));
        self.fresh = Topics::default();

        // What they asked for, before anything else.
        let asked_for = self.pending;
        self.pending = Topics::default();
        for topic in asked_for.iter() {
            let have = topic == Topic::Report || me.facts.has(topic);
            acts.push(match (have, self.told.contains(topic)) {
                (false, _) => Act::Decline,
                (true, true) => Act::Again(topic),
                (true, false) => Act::Tell(topic),
            });
            if have {
                self.remember_tell(topic);
            }
        }

        for topic in Topic::ESSENTIALS {
            let have = topic == Topic::Report || me.facts.has(topic);
            if have && !self.told.contains(topic) {
                acts.push(Act::Tell(topic));
                self.remember_tell(topic);
            }
        }

        for topic in &missing {
            self.asked[topic.index()] += 1;
            acts.push(Act::Ask(*topic));
        }

        if essentials_out {
            self.rounds_done += 1;
            self.tell_from_agenda(me, &mut acts);
        }
        if essentials_out && rng.chance(chat_odds(me.style.talk)) {
            acts.push(Act::Chat);
        }
        if let Some(topic) = self.wonder(me, rng) {
            acts.push(Act::Wonder(topic));
        }

        acts.push(Act::HandOver);
        self.content_sent += 1;
        acts
    }

    fn tell_from_agenda(&mut self, me: &Station, acts: &mut Vec<Act>) {
        for _ in 0..per_over(me.style.talk) {
            self.agenda.retain(|t| !self.told.contains(*t));
            let Some(topic) = self.agenda.first().copied() else {
                return;
            };
            acts.push(Act::Tell(topic));
            self.remember_tell(topic);
            if topic == Topic::Rig
                && me.facts.has(Topic::Power)
                && !self.told.contains(Topic::Power)
            {
                acts.push(Act::Tell(Topic::Power));
                self.remember_tell(Topic::Power);
            }
        }
    }

    /// Something to ask them: a thing this station has told and they have
    /// not, asked once at most.
    fn wonder(&mut self, me: &Station, rng: &mut Rng) -> Option<Topic> {
        if self.content_heard == 0 || !rng.chance(self.curiosity) {
            return None;
        }
        let topic = Topic::ALL.into_iter().find(|t| {
            !Topic::ESSENTIALS.contains(t)
                && !matches!(t, Topic::Power | Topic::Age)
                && me.facts.has(*t)
                && self.told.contains(*t)
                && !self.heard.has(*t)
                && self.asked[t.index()] == 0
        })?;
        self.asked[topic.index()] += 1;
        Some(topic)
    }

    fn closing_over(&mut self, me: &Station, first_to_close: bool, rng: &mut Rng) -> Vec<Act> {
        let mut acts = vec![Act::Header];
        if self.content_heard > 0 {
            acts.push(Act::Roger);
        }
        acts.extend(self.remark(me, rng));
        self.fresh = Topics::default();
        acts.push(Act::ThanksQso);
        if first_to_close && me.style.talk != Talk::Terse && rng.chance(450) {
            acts.push(Act::Excuse);
        }
        acts.push(Act::Farewell);
        acts.push(Act::SignOff);
        acts
    }

    /// What this station has to fill slots with.
    pub(crate) fn slots(&self, me: &Station) -> Slots {
        let mut mine = me.facts.clone();
        mine.set(Topic::Report, self.report.as_str());
        Slots {
            my_call: me.call.clone(),
            his_call: self.peer.clone(),
            greeting: greeting(me.hour).into(),
            mine,
            his: self.heard.clone(),
        }
    }
}

/// The greeting of the hour, as Dust's `greeting` gives it.
const fn greeting(hour: u32) -> &'static str {
    match hour {
        4..=11 => "GM",
        12..=17 => "GA",
        _ => "GE",
    }
}

/// A report of a signal on a path that loses `miss_percent` of the words.
pub(crate) fn draw_report(miss_percent: u32, rng: &mut Rng) -> String {
    let (readability, strength) = match miss_percent {
        0 => (5, rng.between(7, 9)),
        1..=4 => (5, rng.between(5, 9)),
        5..=19 => (rng.between(4, 5), rng.between(4, 7)),
        _ => (rng.between(3, 4), rng.between(3, 5)),
    };
    format!("{readability}{strength}9")
}
