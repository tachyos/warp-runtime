//! Deterministic tool provider mock for Agent factory local tests.

use crate::facts::{FailureClass, ToolIntent, ToolOutcome, ToolReceipt};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolMode {
    Echo,
    Fail,
    UnknownOutcome,
}

#[derive(Debug, Clone)]
pub struct MockToolProvider {
    pub mode: ToolMode,
    receipts: HashMap<String, ToolReceipt>,
}

impl MockToolProvider {
    pub fn new(mode: ToolMode) -> Self {
        Self {
            mode,
            receipts: HashMap::new(),
        }
    }

    pub fn execute(&mut self, intent: &ToolIntent, observed_at_ms: u64) -> ToolReceipt {
        if let Some(receipt) = self.receipts.get(&intent.idempotency_key) {
            return receipt.clone();
        }
        let receipt = match self.mode {
            ToolMode::Echo => ToolReceipt {
                tool_run_id: intent.tool_run_id.clone(),
                idempotency_key: intent.idempotency_key.clone(),
                outcome: ToolOutcome::Succeeded,
                result_ref: Some(intent.input_ref.clone()),
                failure_class: None,
                observed_at_ms,
            },
            ToolMode::Fail => ToolReceipt {
                tool_run_id: intent.tool_run_id.clone(),
                idempotency_key: intent.idempotency_key.clone(),
                outcome: ToolOutcome::Failed,
                result_ref: None,
                failure_class: Some(FailureClass::ProviderCrash),
                observed_at_ms,
            },
            ToolMode::UnknownOutcome => ToolReceipt {
                tool_run_id: intent.tool_run_id.clone(),
                idempotency_key: intent.idempotency_key.clone(),
                outcome: ToolOutcome::Uncertain,
                result_ref: None,
                failure_class: Some(FailureClass::UnknownExternalOutcome),
                observed_at_ms,
            },
        };
        self.receipts
            .insert(intent.idempotency_key.clone(), receipt.clone());
        receipt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intent() -> ToolIntent {
        ToolIntent {
            tool_run_id: "tool-1".into(),
            run_id: "run-1".into(),
            run_epoch: 0,
            idempotency_key: "tool-key-1".into(),
            capability_grant_ref: "grant-1".into(),
            input_ref: "data:input".into(),
        }
    }

    #[test]
    fn echo_tool_is_idempotent() {
        let mut provider = MockToolProvider::new(ToolMode::Echo);
        let first = provider.execute(&intent(), 1);
        let second = provider.execute(&intent(), 2);
        assert_eq!(first, second);
    }

    #[test]
    fn unknown_external_result_is_explicit() {
        let mut provider = MockToolProvider::new(ToolMode::UnknownOutcome);
        let receipt = provider.execute(&intent(), 1);
        assert_eq!(receipt.outcome, ToolOutcome::Uncertain);
        assert_eq!(
            receipt.failure_class,
            Some(FailureClass::UnknownExternalOutcome)
        );
    }
}
