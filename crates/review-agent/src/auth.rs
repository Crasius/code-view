//! Whether the CLI is signed in, asked before the first question so Settings can say how to fix
//! it. Claude Code answers `claude auth status` with JSON on stdout; of it only `loggedIn` and
//! `authMethod` are read, and the output is never logged, stored or shown, since it can hold
//! account details. Only a clear "signed out" counts: every other answer is [`SignIn::Unknown`],
//! which blocks nothing. Codex is always unknown here; its session reports a missing sign-in.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::process::{self, Env};
use crate::{AgentCli, AgentKind};

/// `auth status` reads local files and answers at once. Our own limit, as for `--version`.
const STATUS_TIMEOUT: Duration = Duration::from_secs(15);

/// What the CLI says about its sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignIn {
    SignedIn,
    SignedOut,
    /// The CLI did not say clearly, could not be asked, or has no way to be asked.
    Unknown,
}

/// Asks `cli` whether it is signed in, run in `workdir` (a folder no pull request writes). The
/// exit code is not read: signed out exits 1 as documented, and the JSON says the same.
pub async fn sign_in(cli: &AgentCli, workdir: &Path) -> SignIn {
    if cli.kind != AgentKind::Claude {
        return SignIn::Unknown;
    }
    let mut command =
        process::command(&cli.program, ["auth", "status"], workdir, Env::WithoutHostTokens);
    command.stdin(std::process::Stdio::null());
    match tokio::time::timeout(STATUS_TIMEOUT, command.output()).await {
        Ok(Ok(output)) => read(&String::from_utf8_lossy(&output.stdout)),
        // A spawn failure or the time limit.
        Ok(Err(_)) | Err(_) => SignIn::Unknown,
    }
}

/// The sign-in `claude auth status` printed as `stdout`: `loggedIn: true` is signed in;
/// `loggedIn: false` with no `authMethod` or `"none"` is signed out; anything else is unknown.
fn read(stdout: &str) -> SignIn {
    let Ok(answer) = serde_json::from_str::<Value>(stdout) else {
        return SignIn::Unknown;
    };
    match (answer.get("loggedIn"), answer.get("authMethod")) {
        (Some(Value::Bool(true)), _) => SignIn::SignedIn,
        (Some(Value::Bool(false)), None) => SignIn::SignedOut,
        (Some(Value::Bool(false)), Some(Value::String(method))) if method == "none" => {
            SignIn::SignedOut
        }
        _ => SignIn::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{SignIn, read};

    fn answer(value: &serde_json::Value) -> SignIn {
        read(&value.to_string())
    }

    #[test]
    fn only_a_clear_answer_counts_as_signed_in_or_out() {
        let signed_in = json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "acme"});
        assert_eq!(answer(&signed_in), SignIn::SignedIn);
        let signed_out = json!({"loggedIn": false, "authMethod": "none", "apiProvider": "acme"});
        assert_eq!(answer(&signed_out), SignIn::SignedOut);
        assert_eq!(answer(&json!({"loggedIn": false})), SignIn::SignedOut, "no method");
    }

    #[test]
    fn every_other_answer_is_unknown() {
        let key = json!({"loggedIn": false, "authMethod": "api_key", "apiProvider": "acme"});
        assert_eq!(answer(&key), SignIn::Unknown, "a key may sign the session in");
        assert_eq!(answer(&json!({"authMethod": "none"})), SignIn::Unknown, "no loggedIn");
        assert_eq!(read("Not logged in. Run claude auth login."), SignIn::Unknown, "not JSON");
        assert_eq!(read(""), SignIn::Unknown, "empty");
    }
}
