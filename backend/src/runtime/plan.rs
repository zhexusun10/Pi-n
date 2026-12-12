//! Normalize the public dispatch record once, before any workspace mutation.
//! Session history, turn input and physical workspace ownership are independent:
//! a feedback recheck may fork a session onto a completely fresh workspace.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum SessionPlan<'a> {
    New,
    Existing(&'a str),
    Fork(&'a Execution),
}

impl<'a> SessionPlan<'a> {
    pub(super) fn origin(self) -> Option<&'a str> {
        match self {
            Self::Existing(id) => Some(id),
            _ => None,
        }
    }
    pub(super) fn fork(self) -> Option<&'a Execution> {
        match self {
            Self::Fork(source) => Some(source),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InputPlan {
    Prompt,
    RecoverInitial,
    Continue,
}

pub(super) enum WorkspacePlan<'a> {
    Source,
    Compose,
    Inherit,
    Retain(&'a Execution),
}

pub(super) struct ExecutionPlan<'a> {
    pub(super) session: SessionPlan<'a>,
    pub(super) input: InputPlan,
    pub(super) workspace: WorkspacePlan<'a>,
    pub(super) environment: Option<crate::environment::Environments>,
}

impl Job {
    pub(super) fn execution_plan(
        &self,
        root: &Path,
        repository: &Path,
    ) -> Result<ExecutionPlan<'_>, String> {
        let session = match (
            self.resume_execution_id.as_deref(),
            self.session_fork.as_ref(),
        ) {
            (Some(_), Some(_)) => return Err("Cannot both resume and fork a Pi session".into()),
            (Some(id), None) => SessionPlan::Existing(id),
            (None, Some(source)) => SessionPlan::Fork(source),
            (None, None) => SessionPlan::New,
        };
        let input = match (self.continuation, self.initial_recovery) {
            (true, true) => return Err("Cannot continue an unstarted Pi turn".into()),
            (true, false) => InputPlan::Continue,
            (false, true) => InputPlan::RecoverInitial,
            _ => InputPlan::Prompt,
        };
        let path = Path::new(&self.execution.worktree);
        let workspace = if path == repository {
            if !self.source_direct && self.agent_kind != engine::AgentKind::Serial {
                return Err("Private Graph job cannot execute in the source directory".into());
            }
            if self.preserved_workspace.is_some() {
                return Err("Cannot reassign a preserved private workspace to source".into());
            }
            WorkspacePlan::Source
        } else if crate::path_identity::same_path(path, repository) {
            return Err("Graph workspace resolves to the source directory; an isolated workspace is required".into());
        } else if self.source_direct || self.agent_kind == engine::AgentKind::Serial {
            return Err("Source execution requires the bound project directory".into());
        } else if let Some(previous) = &self.preserved_workspace {
            WorkspacePlan::Retain(previous)
        } else if self.inherit_workspace && !self.history_edit {
            WorkspacePlan::Inherit
        } else {
            WorkspacePlan::Compose
        };
        let environment = self
            .config
            .environment
            .as_ref()
            .map(|policy| crate::environment::Environments::new(root, &self.run_id, policy))
            .transpose()?;
        Ok(ExecutionPlan {
            session,
            input,
            workspace,
            environment,
        })
    }
}
