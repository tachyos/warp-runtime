//! Host-local process evidence, separate from activation and readiness.
//! The trusted registrar binds node, environment and deployment independently.
use super::NodeAgent;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use tachy_contract_ref::valid_identifier;

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Starting,
    Running,
    Draining,
    Stopped,
    Failed,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    /// None is the independent local nodev process.
    pub instance: Option<String>,
    pub epoch: u64,
    pub cards: Vec<u16>,
    pub state: State,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    pub environment: u64,
    pub sequence: u64,
    pub expires_ms: u64,
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reject {
    Identity,
    Conflict,
    Clock,
    Expired,
    Transition,
}

#[derive(Debug)]
pub struct Registration {
    node: String,
    environment: u64,
    generation: u64,
    now: u64,
    last: Option<(u64, Heartbeat)>,
    lost: bool,
}

impl NodeAgent {
    /// An enrollment is not clonable. Renewing a dead enrollment requires a
    /// new environment epoch approved by the registrar, and process cleanup.
    pub fn enroll(&self, generation: u64) -> Result<Registration, Reject> {
        if !valid_identifier(&self.facts.node_id)
            || self.facts.environment_epoch == 0
            || generation == 0
        {
            return Err(Reject::Identity);
        }
        Ok(Registration {
            node: self.facts.node_id.clone(),
            environment: self.facts.environment_epoch,
            generation,
            now: 0,
            last: None,
            lost: false,
        })
    }
}

impl Heartbeat {
    pub fn check(&self, observed: u64, now: u64) -> Result<(), Reject> {
        if self.environment == 0 || self.sequence == 0 || self.processes.len() > 257 {
            return Err(Reject::Identity);
        }
        if observed == 0
            || observed > now
            || self.expires_ms <= observed
            || self.expires_ms - observed > 60_000
        {
            return Err(Reject::Clock);
        }
        if now >= self.expires_ms {
            return Err(Reject::Expired);
        }
        let mut instances = BTreeSet::new();
        let mut cards = BTreeSet::new();
        for p in &self.processes {
            if p.epoch == 0
                || p.instance
                    .as_deref()
                    .is_some_and(|id| !valid_identifier(id))
                || p.instance.is_some() == p.cards.is_empty()
                || p.cards.len() > 256
            {
                return Err(Reject::Identity);
            }
            if !instances.insert(&p.instance)
                || p.cards
                    .iter()
                    .any(|&card| card >= 256 || !cards.insert(card))
            {
                return Err(Reject::Conflict);
            }
        }
        Ok(())
    }

    pub fn process(&self, instance: Option<&str>) -> Option<&Process> {
        self.processes
            .iter()
            .find(|p| p.instance.as_deref() == instance)
    }

    fn advances(&self, next: &Self) -> bool {
        if next.processes.len() != self.processes.len() {
            return false;
        }
        self.processes.iter().all(|p| {
            let Some(new) = next.process(p.instance.as_deref()) else {
                return false;
            };
            use State::*;
            new.epoch == p.epoch
                && new.cards == p.cards
                && (new.state == p.state
                    || matches!(
                        (p.state, new.state),
                        (Starting, Running | Draining | Stopped | Failed | Lost)
                            | (Running, Draining | Stopped | Failed | Lost)
                            | (Draining, Stopped | Failed | Lost)
                    ))
        })
    }
}

impl Registration {
    pub fn current(&mut self, now: u64) -> Result<Option<&Heartbeat>, Reject> {
        if now < self.now {
            return Err(Reject::Clock);
        }
        self.now = now;
        self.lost |= self.last.as_ref().is_some_and(|(_, p)| now >= p.expires_ms);
        if self.lost {
            return Err(Reject::Expired);
        }
        Ok(self.last.as_ref().map(|(_, p)| p))
    }

    pub fn observe(
        &mut self,
        node: &str,
        generation: u64,
        observed: u64,
        pulse: Heartbeat,
        now: u64,
    ) -> Result<(), Reject> {
        if node != self.node
            || generation != self.generation
            || pulse.environment != self.environment
        {
            return Err(Reject::Identity);
        }
        self.current(now)?;
        pulse.check(observed, now)?;
        if let Some((then, previous)) = &self.last {
            if *then == observed && previous == &pulse {
                return Ok(());
            }
            if *then >= observed || previous.sequence >= pulse.sequence {
                return Err(Reject::Clock);
            }
            if !previous.advances(&pulse) {
                return Err(Reject::Transition);
            }
        }
        self.last = Some((observed, pulse));
        Ok(())
    }
}
