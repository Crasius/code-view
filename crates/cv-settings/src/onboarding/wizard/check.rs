//! The token check: the access report and the server's own warning, kept with the token they were
//! read for, so a token replaced meanwhile shows nothing until its own check ran.

use cv_runtime::background::Task;
use cv_services::Services;
use review_core::{AccessProblem, AccessReport, Connection, ServerWarning};

/// Why a check found no report: the error, and what it means for the token where the platform
/// explained it.
pub(super) struct Failure {
    pub(super) message: String,
    pub(super) problem: Option<AccessProblem>,
}

/// A finished access check: the report and what the server itself gave to warn of.
type Checked = (AccessReport, Option<ServerWarning>);

/// The check of one token, kept with the token it was made for.
pub(super) enum Check {
    Idle,
    Running { token: String, task: Task<Result<Checked, Failure>> },
    Done { token: String, report: AccessReport, warning: Option<ServerWarning> },
    Failed { token: String, failure: Failure },
}

impl Check {
    /// Checks `token`, the token of `draft`: the access report, then the server's warning.
    pub(super) fn start(services: &Services, draft: &Connection, token: String) -> Self {
        let provider = services.providers.build_uncached(draft);
        let task = services.background.spawn(async move {
            let report = provider.inspect_access().await.map_err(|error| Failure {
                problem: provider.explain_denial(&error),
                message: error.to_string(),
            })?;
            Ok((report, provider.server_warning().await))
        });
        Check::Running { token, task }
    }

    pub(super) fn token(&self) -> Option<&str> {
        match self {
            Check::Idle => None,
            Check::Running { token, .. }
            | Check::Done { token, .. }
            | Check::Failed { token, .. } => Some(token),
        }
    }

    /// The report, when the check is done for `current`, the token the wizard holds now.
    pub(super) fn report_for(&self, current: Option<&str>) -> Option<&AccessReport> {
        match self {
            Check::Done { token, report, .. } if Some(token.as_str()) == current => Some(report),
            _ => None,
        }
    }

    /// The server's warning beside [`Check::report_for`].
    pub(super) fn warning_for(&self, current: Option<&str>) -> Option<&ServerWarning> {
        match self {
            Check::Done { token, warning, .. } if Some(token.as_str()) == current => {
                warning.as_ref()
            }
            _ => None,
        }
    }
}
