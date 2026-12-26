use std::collections::HashMap;

use thiserror::Error;

use crate::events::{ApprovalMode, ToolCallRequest};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ApprovalError {
    #[error("unknown tool call ID: {0}")]
    UnknownCall(String),
    #[error("tool call {0} has already been resolved")]
    AlreadyResolved(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateDecision {
    Approved,
    NeedsApproval,
    Denied(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingState {
    Pending,
    Approved,
    Rejected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCall {
    pub request: ToolCallRequest,
    pub approved: bool,
}

struct PendingEntry {
    request: ToolCallRequest,
    state: PendingState,
}

/// Pure state machine enforcing tool approval policy.
pub struct ApprovalGate {
    mode: ApprovalMode,
    calls: HashMap<String, PendingEntry>,
}

impl ApprovalGate {
    pub fn new(mode: ApprovalMode) -> Self {
        Self {
            mode,
            calls: HashMap::new(),
        }
    }

    pub fn mode(&self) -> ApprovalMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: ApprovalMode) {
        self.mode = mode;
    }

    pub fn is_mutating(tool_name: &str) -> bool {
        matches!(tool_name, "apply_patch" | "run_command")
    }

    pub fn evaluate(&mut self, request: ToolCallRequest) -> GateDecision {
        let mutating = Self::is_mutating(&request.tool_name);
        if !mutating {
            return GateDecision::Approved;
        }

        match self.mode {
            ApprovalMode::ReadOnly => GateDecision::Denied(format!(
                "Read-Only mode forbids mutating tool '{}'",
                request.tool_name
            )),
            ApprovalMode::RequireApproval => {
                let id = request.call_id.clone();
                self.calls.insert(
                    id,
                    PendingEntry {
                        request,
                        state: PendingState::Pending,
                    },
                );
                GateDecision::NeedsApproval
            }
            ApprovalMode::AutoApprove => GateDecision::Approved,
        }
    }

    pub fn resolve(&mut self, call_id: &str, approved: bool) -> Result<ResolvedCall, ApprovalError> {
        let entry = self
            .calls
            .get_mut(call_id)
            .ok_or_else(|| ApprovalError::UnknownCall(call_id.to_string()))?;

        if entry.state != PendingState::Pending {
            return Err(ApprovalError::AlreadyResolved(call_id.to_string()));
        }

        entry.state = if approved {
            PendingState::Approved
        } else {
            PendingState::Rejected
        };

        Ok(ResolvedCall {
            request: entry.request.clone(),
            approved,
        })
    }

    pub fn state(&self, call_id: &str) -> Option<PendingState> {
        self.calls.get(call_id).map(|e| e.state.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req(id: &str, tool: &str) -> ToolCallRequest {
        ToolCallRequest {
            call_id: id.into(),
            task_id: "t1".into(),
            tool_name: tool.into(),
            arguments: json!({}),
            summary: format!("run {tool}"),
            preview_diff: None,
        }
    }

    #[test]
    fn readonly_mode_allows_reads_and_denies_mutations() {
        let mut gate = ApprovalGate::new(ApprovalMode::ReadOnly);
        assert_eq!(gate.evaluate(req("0", "list_dir")), GateDecision::Approved);
        assert_eq!(gate.evaluate(req("1", "read_file")), GateDecision::Approved);
        assert_eq!(
            gate.evaluate(req("2", "search_files")),
            GateDecision::Approved
        );
        assert!(matches!(
            gate.evaluate(req("3", "apply_patch")),
            GateDecision::Denied(_)
        ));
        assert!(matches!(
            gate.evaluate(req("4", "run_command")),
            GateDecision::Denied(_)
        ));
    }

    #[test]
    fn require_approval_transitions_and_rejects_double_resolve() {
        let mut gate = ApprovalGate::new(ApprovalMode::RequireApproval);
        assert_eq!(gate.evaluate(req("r1", "read_file")), GateDecision::Approved);
        assert_eq!(
            gate.evaluate(req("m1", "apply_patch")),
            GateDecision::NeedsApproval
        );
        assert_eq!(gate.state("m1"), Some(PendingState::Pending));

        let resolved = gate.resolve("m1", true).expect("first resolve");
        assert!(resolved.approved);
        assert_eq!(gate.state("m1"), Some(PendingState::Approved));

        assert_eq!(
            gate.resolve("m1", false),
            Err(ApprovalError::AlreadyResolved("m1".into()))
        );
        assert_eq!(
            gate.resolve("missing", true),
            Err(ApprovalError::UnknownCall("missing".into()))
        );
    }

    #[test]
    fn auto_approve_allows_mutating_tools() {
        let mut gate = ApprovalGate::new(ApprovalMode::AutoApprove);
        assert_eq!(
            gate.evaluate(req("c1", "run_command")),
            GateDecision::Approved
        );
        assert_eq!(
            gate.evaluate(req("c2", "apply_patch")),
            GateDecision::Approved
        );
    }
}
