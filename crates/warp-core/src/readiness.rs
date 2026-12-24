//! Versioned, read-only readiness facts consumed by Loom and Console.
//! The type deliberately carries unknown and stale states instead of inferring readiness.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadinessReason {
    Unknown,
    Stale,
    NotRegistered,
    MemberUnavailable,
    CountMissing,
    CountIncompatible,
    GenerationMismatch,
    LayoutMismatch,
    PrecisionMismatch,
    StateIncomplete,
    BudgetExceeded,
    WaitingRelease,
    ConsumptionUnobserved,
    ExecutionNotAuthorized,
    LocalFallbackOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadinessObservation {
    pub scope: String,
    pub cluster: String,
    pub domain: String,
    pub subject: String,
    pub source_revision: String,
    pub generation: u64,
    pub observed_at_ms: u64,
    pub expires_at_ms: u64,
    pub ready: bool,
    #[serde(default)]
    pub reasons: Vec<ReadinessReason>,
}

impl ReadinessObservation {
    pub fn valid_at(&self, generation: u64, now_ms: u64) -> bool {
        self.valid_for(
            &self.scope,
            &self.subject,
            &self.source_revision,
            generation,
            now_ms,
        )
    }

    pub fn valid_for(
        &self,
        scope: &str,
        subject: &str,
        source_revision: &str,
        generation: u64,
        now_ms: u64,
    ) -> bool {
        !scope.is_empty()
            && !subject.is_empty()
            && !source_revision.is_empty()
            && self.scope == scope
            && self.subject == subject
            && self.source_revision == source_revision
            && !self.cluster.is_empty()
            && !self.domain.is_empty()
            && self.generation == generation
            && self.observed_at_ms <= now_ms
            && now_ms < self.expires_at_ms
            && (self.ready || !self.reasons.is_empty())
    }

    pub fn reject(&mut self, reason: ReadinessReason) {
        self.ready = false;
        if !self.reasons.contains(&reason) {
            self.reasons.push(reason);
        }
    }
}
