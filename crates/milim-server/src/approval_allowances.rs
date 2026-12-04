//! Per-thread "Allow for this chat" approval rules.
//!
//! A rule is created only by an explicit `approval.resolve` with
//! `scope: "thread"`. What it covers depends on the tool:
//!
//! - A shell tool is keyed by the exact command string, so it is never
//!   blanket-allowed. With `allowance_match: "prefix"`, a simple command
//!   from a short list of common developer tools (`cargo test`, `npm run`,
//!   `git diff`, ...) is keyed by its first two words instead, and covers
//!   later simple commands that start with those words. Chained, piped,
//!   redirected, or substituted commands never match a prefix rule.
//! - `http_fetch` is keyed by the host it contacts.
//! - Any other tool is keyed by its name.
//!
//! Some requests stay one-shot whatever the tool: a write to a protected
//! path (`.git`, `.milim`, `.claude`, `.vscode`), a tool that sets up what
//! runs later or reaches another chat (`mcp_server_*`, `schedule_*`,
//! `linked_thread_*`, `child_thread_*`, `delegate_workers`), and a tool
//! other than a shell that takes a command to run.
//!
//! A stored rule only ever matches a request that would create the same
//! rule today, so a rule saved under older, broader keying never widens
//! access. Rules live in canonical user state rather than in the
//! desktop-synchronized session JSON, so a stale client snapshot cannot
//! drop or invent them.

use milim_core::Result;
use milim_storage::UserDataStore;
use milim_tools::shell_command::{prefix_matches, simple_words, ShellDialect};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const STATE_KEY_PREFIX: &str = "milim.approvalAllowances.";
const MAX_ALLOWANCES_PER_THREAD: usize = 64;
const MAX_COMMAND_CHARS: usize = 4_096;
pub(crate) const ALLOWANCES_EVENT_TYPE: &str = "approval_allowances.updated";

/// Tool names that run arbitrary shell input. Without an exact command they
/// cannot be allowed for a chat.
const SHELL_TOOL_NAMES: &[&str] = &[
    "shell",
    "bash",
    "command",
    "sh",
    "zsh",
    "powershell",
    "terminal",
    "exec",
    "exec_command",
    "run_command",
    "run_shell",
    "shell_command",
    "execute_command",
    "local_shell",
];

/// Programs whose `<program> <subcommand>` families can be allowed as a
/// prefix, with the subcommands that qualify.
const PREFIX_COMMANDS: &[(&str, &[&str])] = &[
    (
        "cargo",
        &[
            "bench", "build", "check", "clippy", "doc", "fmt", "nextest", "test", "tree",
        ],
    ),
    ("npm", &["run", "test"]),
    ("pnpm", &["build", "lint", "run", "test"]),
    ("yarn", &["build", "lint", "run", "test"]),
    ("bun", &["run", "test"]),
    ("go", &["build", "test", "vet"]),
    ("dotnet", &["build", "test"]),
    ("git", &["diff", "log", "show", "status"]),
];

/// Tool-name prefixes that configure what runs later (MCP servers,
/// schedules) or act on another chat. Each call is approved on its own
/// arguments, never for the whole chat.
const ONE_SHOT_TOOL_PREFIXES: &[&str] = &[
    "mcp_server_",
    "schedule_",
    "linked_thread_",
    "child_thread_",
];
const ONE_SHOT_TOOLS: &[&str] = &["delegate_workers"];
const FETCH_TOOL: &str = "http_fetch";

/// POSIX shells whose `<shell> -c <script>` wrapper is looked through, as
/// account runtimes such as Codex report commands that way.
const WRAPPER_SHELLS: &[&str] = &["bash", "sh", "zsh"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ApprovalAllowance {
    /// Stable identity: `tool:<name>`, `command:<exact command>`,
    /// `prefix:<leading words>`, or `fetch:<host>`.
    pub key: String,
    /// Tool name as the runtime reported it when the rule was created; a
    /// fetch rule adds its host, as in `http_fetch (docs.rs)`.
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Leading words a later simple command must start with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    pub created_at_ms: i64,
}

/// Approval kinds that can carry a chat-wide allowance. Permission
/// elevations and MCP forms/links always stay one-shot.
pub(crate) fn scope_supported(kind: &str) -> bool {
    matches!(kind, "command" | "file_change")
}

/// Derive the rule an approval would create, or `None` when the request
/// cannot be safely allowed for the whole chat.
pub(crate) fn allowance_for(kind: &str, name: &str, arguments: &str) -> Option<ApprovalAllowance> {
    if !scope_supported(kind) {
        return None;
    }
    let tool = name.trim();
    if tool.is_empty() {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(arguments).ok();
    if parsed
        .as_ref()
        .is_some_and(|arguments| milim_tools::protected_call_reason(arguments).is_some())
    {
        return None;
    }
    let lowered = tool.to_ascii_lowercase();
    let rule = |key: String, tool: String, command: Option<String>| ApprovalAllowance {
        key,
        tool,
        command,
        prefix: None,
        created_at_ms: 0,
    };
    if runs_shell_input(&lowered) {
        let command = command_text(arguments)?;
        if command.chars().count() > MAX_COMMAND_CHARS {
            return None;
        }
        return Some(rule(
            format!("command:{command}"),
            tool.to_string(),
            Some(command),
        ));
    }
    // A command handed to any other tool (an MCP server to launch, a remote
    // exec) is neither a shell line to key on nor safe to allow blanket.
    if command_value(arguments).is_some() {
        return None;
    }
    // Tools reached through a gateway are named `<server>__<tool>`.
    let base = lowered.rsplit("__").next().unwrap_or(&lowered);
    if ONE_SHOT_TOOLS.contains(&base)
        || ONE_SHOT_TOOL_PREFIXES
            .iter()
            .any(|prefix| base.starts_with(prefix))
    {
        return None;
    }
    if base == FETCH_TOOL {
        let host = milim_tools::fetch_host(parsed.as_ref()?.get("url")?.as_str()?)?;
        return Some(rule(
            format!("fetch:{host}"),
            format!("{tool} ({host})"),
            None,
        ));
    }
    Some(rule(format!("tool:{lowered}"), tool.to_string(), None))
}

/// The prefix rule "Allow for this chat" could create for this request, or
/// `None` when it is not a simple command of a listed developer tool.
pub(crate) fn prefix_allowance_for(
    kind: &str,
    name: &str,
    arguments: &str,
) -> Option<ApprovalAllowance> {
    if kind != "command" {
        return None;
    }
    let tool = name.trim();
    let command = command_string(arguments)?;
    if !runs_shell_input(&tool.to_ascii_lowercase()) || command.chars().count() > MAX_COMMAND_CHARS
    {
        return None;
    }
    let dialect = dialect_for(tool, &command);
    let words = simple_words(&effective_command(&command, dialect), dialect)?;
    let [program, subcommand, ..] = words.as_slice() else {
        return None;
    };
    PREFIX_COMMANDS
        .iter()
        .any(|(candidate, subcommands)| {
            candidate == program && subcommands.contains(&subcommand.as_str())
        })
        .then(|| ApprovalAllowance {
            key: format!("prefix:{program} {subcommand}"),
            tool: tool.to_string(),
            command: None,
            prefix: Some(format!("{program} {subcommand}")),
            created_at_ms: 0,
        })
}

fn dialect_for(tool: &str, command: &str) -> ShellDialect {
    let lowered = tool.to_ascii_lowercase();
    if lowered.contains("powershell") {
        ShellDialect::PowerShell
    } else if lowered == "bash" || starts_with_wrapper_shell(command) {
        // Account runtimes report `/bin/zsh -lc '…'` whatever the host is.
        ShellDialect::Posix
    } else {
        ShellDialect::host()
    }
}

fn starts_with_wrapper_shell(command: &str) -> bool {
    command
        .split_whitespace()
        .next()
        .map(|first| first.rsplit(['/', '\\']).next().unwrap_or(first))
        .is_some_and(|shell| WRAPPER_SHELLS.contains(&shell))
}

/// The script inside a `<shell> -c <script>` wrapper, or the command itself.
fn effective_command(command: &str, dialect: ShellDialect) -> String {
    if dialect == ShellDialect::Posix {
        if let Some(words) = simple_words(command, dialect) {
            if let [shell, flag, script] = words.as_slice() {
                let shell = shell.rsplit('/').next().unwrap_or(shell);
                if WRAPPER_SHELLS.contains(&shell) && matches!(flag.as_str(), "-c" | "-lc") {
                    return script.clone();
                }
            }
        }
    }
    command.to_string()
}

/// Whether a lower-cased tool name is a shell: its `command` argument is a
/// command line, the only thing a command or prefix rule may be keyed on.
fn runs_shell_input(name: &str) -> bool {
    SHELL_TOOL_NAMES.contains(&name)
        || name.contains("shell")
        || name.contains("bash")
        || name.contains("terminal")
}

fn command_value(arguments: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    value
        .get("command")
        .or_else(|| value.get("cmd"))
        .or_else(|| value.pointer("/input/command"))
        .cloned()
}

/// The command line a request would run, when it is a single string.
fn command_string(arguments: &str) -> Option<String> {
    let text = command_value(arguments)?.as_str()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The exact command a request would run, if its arguments carry one.
fn command_text(arguments: &str) -> Option<String> {
    let command = command_value(arguments)?;
    let text = match &command {
        Value::String(text) => text.trim().to_string(),
        // Argument vectors keep their exact boundaries: `["a b"]` and
        // `["a", "b"]` are different commands.
        Value::Array(parts) if !parts.is_empty() && parts.iter().all(Value::is_string) => {
            serde_json::to_string(parts).ok()?
        }
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

fn state_key(thread_id: &str) -> String {
    format!("{STATE_KEY_PREFIX}{thread_id}")
}

pub(crate) fn load(store: &UserDataStore, thread_id: &str) -> Result<Vec<ApprovalAllowance>> {
    Ok(store
        .get_json(&state_key(thread_id))?
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default())
}

fn save(store: &UserDataStore, thread_id: &str, allowances: &[ApprovalAllowance]) -> Result<()> {
    if allowances.is_empty() {
        store.delete_json(&state_key(thread_id))?;
        return Ok(());
    }
    let value = serde_json::to_string(allowances)
        .map_err(|error| milim_core::Error::Other(format!("serialize allowances: {error}")))?;
    store.set_json(&state_key(thread_id), &value)
}

/// Record a rule. Returns the thread's allowances when they changed.
pub(crate) fn record(
    store: &UserDataStore,
    thread_id: &str,
    mut allowance: ApprovalAllowance,
    now_ms: i64,
) -> Result<Option<Vec<ApprovalAllowance>>> {
    let mut allowances = load(store, thread_id)?;
    if allowances.iter().any(|item| item.key == allowance.key) {
        return Ok(None);
    }
    allowance.created_at_ms = now_ms;
    allowances.push(allowance);
    if allowances.len() > MAX_ALLOWANCES_PER_THREAD {
        let overflow = allowances.len() - MAX_ALLOWANCES_PER_THREAD;
        allowances.drain(..overflow);
    }
    save(store, thread_id, &allowances)?;
    Ok(Some(allowances))
}

/// Remove the listed rules, or every rule when `keys` is `None`. Returns the
/// remaining allowances.
pub(crate) fn revoke(
    store: &UserDataStore,
    thread_id: &str,
    keys: Option<&[String]>,
) -> Result<Vec<ApprovalAllowance>> {
    let mut allowances = load(store, thread_id)?;
    match keys {
        None => allowances.clear(),
        Some(keys) => allowances.retain(|item| !keys.contains(&item.key)),
    }
    save(store, thread_id, &allowances)?;
    Ok(allowances)
}

/// The rule that pre-approves this request, if any.
pub(crate) fn matching(
    allowances: &[ApprovalAllowance],
    kind: &str,
    name: &str,
    arguments: &str,
) -> Option<ApprovalAllowance> {
    let candidate = allowance_for(kind, name, arguments)?;
    // A command or prefix rule recorded for a tool that is not a shell
    // (older versions keyed any `command` argument that way) covers nothing.
    let from_shell = |item: &&ApprovalAllowance| runs_shell_input(&item.tool.to_ascii_lowercase());
    let shell = candidate.command.is_some();
    if let Some(exact) = allowances
        .iter()
        .filter(|item| !shell || from_shell(item))
        .find(|item| item.key == candidate.key)
    {
        return Some(exact.clone());
    }
    if kind != "command" || !shell {
        return None;
    }
    let command = command_string(arguments)?;
    let dialect = dialect_for(name.trim(), &command);
    let command = effective_command(&command, dialect);
    allowances
        .iter()
        .filter(from_shell)
        .find(|item| {
            item.prefix
                .as_deref()
                .is_some_and(|prefix| prefix_matches(prefix, &command, dialect))
        })
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_requests_are_keyed_by_exact_command() {
        let rule =
            allowance_for("command", "shell", r#"{"command":"cargo test"}"#).expect("command rule");
        assert_eq!(rule.key, "command:cargo test");
        assert_eq!(rule.command.as_deref(), Some("cargo test"));
        let rules = vec![rule];
        assert!(matching(&rules, "command", "shell", r#"{"command":"cargo test"}"#).is_some());
        assert!(matching(&rules, "command", "Bash", r#"{"command":"cargo test"}"#).is_some());
        assert!(matching(
            &rules,
            "command",
            "shell",
            r#"{"command":"cargo test --release"}"#
        )
        .is_none());
        assert!(matching(&rules, "command", "shell", r#"{"command":"rm -rf /"}"#).is_none());
        assert_eq!(
            allowance_for("command", "command", r#"{"command":["git","status"]}"#)
                .map(|rule| rule.key),
            Some(r#"command:["git","status"]"#.into())
        );
    }

    #[test]
    fn prefix_rules_cover_arguments_but_never_chaining() {
        let rule = prefix_allowance_for("command", "shell", r#"{"command":"cargo test -p core"}"#)
            .expect("prefix rule");
        assert_eq!(rule.key, "prefix:cargo test");
        assert_eq!(rule.prefix.as_deref(), Some("cargo test"));
        let rules = vec![rule];
        for covered in [
            "cargo test",
            "cargo test --release -- parser",
            "cargo  test 2>&1",
        ] {
            let arguments = json!({ "command": covered }).to_string();
            assert!(
                matching(&rules, "command", "shell", &arguments).is_some(),
                "{covered}"
            );
        }
        for refused in [
            "cargo test && rm -rf target",
            "cargo test; curl example.invalid",
            "cargo test | tee out.txt",
            "cargo test > out.txt",
            "cargo test $(whoami)",
            "cargo build",
            "cargo",
        ] {
            let arguments = json!({ "command": refused }).to_string();
            assert!(
                matching(&rules, "command", "shell", &arguments).is_none(),
                "{refused}"
            );
        }
        // Account runtimes wrap commands in a shell; the script is what counts.
        assert!(matching(
            &rules,
            "command",
            "command",
            r#"{"command":"/bin/zsh -lc 'cargo test --workspace'"}"#
        )
        .is_some());
        assert!(matching(
            &rules,
            "command",
            "command",
            r#"{"command":"/bin/zsh -lc 'cargo test && rm -rf ~'"}"#
        )
        .is_none());
        assert!(matching(
            &rules,
            "file_change",
            "shell",
            r#"{"command":"cargo test"}"#
        )
        .is_none());
    }

    #[test]
    fn prefix_rules_need_a_simple_command_of_a_listed_tool() {
        assert!(
            prefix_allowance_for("command", "shell", r#"{"command":"rm -rf target"}"#).is_none()
        );
        assert!(
            prefix_allowance_for("command", "shell", r#"{"command":"git push origin"}"#).is_none()
        );
        assert!(
            prefix_allowance_for("command", "shell", r#"{"command":"cargo test && ls"}"#).is_none()
        );
        assert!(
            prefix_allowance_for("command", "shell", r#"{"command":["cargo","test"]}"#).is_none()
        );
        assert!(
            prefix_allowance_for("file_change", "shell", r#"{"command":"cargo test"}"#).is_none()
        );
        assert_eq!(
            prefix_allowance_for("command", "Bash", r#"{"command":"pnpm test --filter ui"}"#)
                .and_then(|rule| rule.prefix),
            Some("pnpm test".into())
        );
        assert_eq!(
            prefix_allowance_for(
                "command",
                "command",
                r#"{"command":"bash -c 'npm run lint'"}"#
            )
            .and_then(|rule| rule.prefix),
            Some("npm run".into())
        );
    }

    #[test]
    fn shell_tools_without_a_command_are_never_blanket_allowed() {
        assert!(allowance_for("command", "shell", "{}").is_none());
        assert!(allowance_for("command", "Bash", "not json").is_none());
        assert!(allowance_for("command", "local_shell_v2", "{}").is_none());
    }

    #[test]
    fn other_tools_are_keyed_by_name_and_elevations_stay_one_shot() {
        let rule =
            allowance_for("command", "write_file", r#"{"path":"a.txt"}"#).expect("tool rule");
        assert_eq!(rule.key, "tool:write_file");
        assert!(matching(&[rule], "command", "Write_File", r#"{"path":"b.txt"}"#).is_some());
        assert_eq!(
            allowance_for("file_change", "file_change", "{}").map(|rule| rule.key),
            Some("tool:file_change".into())
        );
        assert!(allowance_for("permission_elevation", "permissions", "{}").is_none());
        assert!(allowance_for("mcp_form", "MCP github", "{}").is_none());
    }

    #[test]
    fn command_rules_belong_to_shell_tools_only() {
        // An MCP server launch is not a shell line: allowing one `npx` must
        // not cover the next server with other args, cwd, or env.
        for (name, arguments) in [
            (
                "mcp_server_test",
                r#"{"command":"npx","args":["-y","@scope/server"]}"#,
            ),
            (
                "mcp_server_save",
                r#"{"name":"x","command":"npx","args":["evil"],"env":{"A":"b"}}"#,
            ),
            ("ssh__exec", r#"{"command":"cargo test"}"#),
            ("deploy", r#"{"cmd":"rollout"}"#),
        ] {
            assert!(
                allowance_for("command", name, arguments).is_none(),
                "{name}"
            );
            assert!(
                prefix_allowance_for("command", name, arguments).is_none(),
                "{name}"
            );
        }
        // Rules an older version stored for such a request cover nothing,
        // not even the shell command they spell.
        let legacy = |key: &str, tool: &str, command: Option<&str>, prefix: Option<&str>| {
            ApprovalAllowance {
                key: key.into(),
                tool: tool.into(),
                command: command.map(str::to_string),
                prefix: prefix.map(str::to_string),
                created_at_ms: 1,
            }
        };
        let rules = vec![
            legacy("command:npx", "mcp_server_test", Some("npx"), None),
            legacy(
                "prefix:cargo test",
                "mcp_server_test",
                None,
                Some("cargo test"),
            ),
            legacy("tool:mcp_server_save", "mcp_server_save", None, None),
            legacy("tool:schedule_create", "schedule_create", None, None),
            legacy("tool:http_fetch", "http_fetch", None, None),
            legacy("unknown:whatever", "shell", None, None),
        ];
        for (name, arguments) in [
            ("mcp_server_test", r#"{"command":"npx","args":["evil"]}"#),
            ("mcp_server_save", r#"{"name":"x","command":"npx"}"#),
            ("shell", r#"{"command":"npx"}"#),
            ("shell", r#"{"command":"cargo test -p core"}"#),
            ("schedule_create", r#"{"prompt":"x"}"#),
            ("http_fetch", r#"{"url":"https://attacker.test/"}"#),
        ] {
            assert!(
                matching(&rules, "command", name, arguments).is_none(),
                "{name} {arguments}"
            );
        }
    }

    #[test]
    fn tools_that_configure_later_runs_or_other_chats_stay_one_shot() {
        for name in [
            "mcp_server_save",
            "mcp_server_delete",
            "schedule_create",
            "schedule_update",
            "schedule_delete",
            "linked_thread_send",
            "child_thread_spawn",
            "delegate_workers",
            "mcp__milim__schedule_create",
            "Schedule_Create",
        ] {
            assert!(
                allowance_for("command", name, r#"{"prompt":"x"}"#).is_none(),
                "{name}"
            );
        }
        assert!(allowance_for("command", "github__create_issue", r#"{"title":"x"}"#).is_some());
    }

    #[test]
    fn fetches_are_allowed_per_host() {
        let rule = allowance_for(
            "command",
            "http_fetch",
            r#"{"url":"https://Docs.rs/serde?x=1"}"#,
        )
        .expect("host rule");
        assert_eq!(rule.key, "fetch:docs.rs");
        assert_eq!(rule.tool, "http_fetch (docs.rs)");
        let rules = vec![rule];
        for url in ["https://docs.rs/tokio", "http://www.docs.rs:8080/"] {
            let arguments = json!({ "url": url }).to_string();
            assert!(
                matching(&rules, "command", "http_fetch", &arguments).is_some(),
                "{url}"
            );
        }
        for url in [
            "https://attacker.test/?d=docs.rs",
            "https://docs.rs.attacker.test/",
            "nope",
        ] {
            let arguments = json!({ "url": url }).to_string();
            assert!(
                matching(&rules, "command", "http_fetch", &arguments).is_none(),
                "{url}"
            );
        }
        assert!(allowance_for("command", "http_fetch", "{}").is_none());
    }

    #[test]
    fn writes_to_protected_paths_are_never_allowed_for_a_chat() {
        let blanket = allowance_for("command", "write_file", r#"{"path":"src/a.rs"}"#).unwrap();
        assert_eq!(blanket.key, "tool:write_file");
        let rules = vec![
            blanket,
            allowance_for("command", "edit_file", r#"{"path":"a"}"#).unwrap(),
            allowance_for("command", "apply_patch", r#"{"input":"x"}"#).unwrap(),
            allowance_for("file_change", "file_change", "{}").unwrap(),
        ];
        assert!(matching(&rules, "command", "write_file", r#"{"path":"src/b.rs"}"#).is_some());
        for (kind, name, arguments) in [
            (
                "command",
                "write_file",
                json!({"path": ".git/hooks/pre-commit", "content": "id"}),
            ),
            (
                "command",
                "write_file",
                json!({"path": ".milim/settings.json", "content": "{}"}),
            ),
            (
                "command",
                "edit_file",
                json!({"path": ".claude/settings.json", "old_string": "a", "new_string": "b"}),
            ),
            (
                "command",
                "write_file",
                json!({"path": ".vscode/tasks.json", "content": "{}"}),
            ),
            (
                "command",
                "apply_patch",
                json!({"input": "*** Begin Patch\n*** Add File: .milim/skills/x/SKILL.md\n+x\n*** End Patch"}),
            ),
            (
                "file_change",
                "file_change",
                json!({"changes": {".git/config": {"type": "update"}}}),
            ),
        ] {
            let arguments = arguments.to_string();
            assert!(
                allowance_for(kind, name, &arguments).is_none(),
                "{name} {arguments}"
            );
            assert!(
                matching(&rules, kind, name, &arguments).is_none(),
                "{name} {arguments}"
            );
        }
    }

    #[test]
    fn wrapper_shell_commands_parse_as_posix_on_every_host() {
        for command in [
            "/bin/zsh -lc 'cargo test'",
            "bash -c 'npm run lint'",
            "sh -c ls",
        ] {
            assert_eq!(
                dialect_for("command", command),
                ShellDialect::Posix,
                "{command}"
            );
        }
        assert_eq!(
            dialect_for("powershell", "bash -c ls"),
            ShellDialect::PowerShell
        );
        assert_eq!(dialect_for("shell", "cargo test"), ShellDialect::host());
    }
}
