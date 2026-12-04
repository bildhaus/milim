//! Workspace paths whose content runs code or steers the agent.
//!
//! A write to one of them is approved by a person every time: a chat
//! allowance or a hook that approves ordinary edits does not cover it. The
//! check reads a call's arguments only, so it applies to any tool and
//! runtime that names the file it changes.

use serde_json::Value;

/// Directories that hold hooks, settings, skills, commands, or tasks. A file
/// anywhere under one of them is protected, at any depth of the workspace
/// (a nested repository's `.git` counts too).
const PROTECTED_DIRS: &[(&str, &str)] = &[
    (
        ".git",
        "Git runs the hooks and configured programs stored there",
    ),
    (
        ".milim",
        "it holds milim's hooks, settings, skills, and commands",
    ),
    (
        ".claude",
        "it holds agent hooks, settings, skills, and commands",
    ),
    (
        ".vscode",
        "it holds editor tasks and settings that run commands",
    ),
];

/// Argument names tools use for the file they change.
const PATH_KEYS: &[&str] = &[
    "path",
    "file_path",
    "filepath",
    "filename",
    "notebook_path",
    "target_file",
    "destination",
    "new_path",
    "old_path",
];

/// Argument names that carry a patch whose headers name files.
const PATCH_KEYS: &[&str] = &["input", "patch", "diff"];

/// Headers that name a file in `*** Begin Patch` and unified-diff patches.
const PATCH_HEADERS: &[&str] = &[
    "*** Add File: ",
    "*** Update File: ",
    "*** Delete File: ",
    "*** Move to: ",
    "+++ ",
    "--- ",
];

/// How deep nested arguments are searched.
const MAX_DEPTH: usize = 6;

/// Why a write to `path` always needs a person's approval, or `None` for an
/// ordinary path. The check is lexical and case-insensitive.
pub fn protected_path_reason(path: &str) -> Option<String> {
    path.split(['/', '\\']).find_map(|component| {
        let component = component.trim().to_ascii_lowercase();
        // `git~1` is the 8.3 short name Windows gives `.git`.
        let name = if component == "git~1" {
            ".git"
        } else {
            component.trim_end_matches(['.', ' '])
        };
        PROTECTED_DIRS
            .iter()
            .find(|(dir, _)| *dir == name)
            .map(|(dir, why)| {
                format!(
                    "{path} is inside {dir}, and {why}. Changes there are approved one at a time."
                )
            })
    })
}

/// Why this tool call always needs a person's approval: the reason for the
/// first protected path its arguments name. `None` for ordinary calls and
/// for arguments that name no file.
pub fn protected_call_reason(arguments: &Value) -> Option<String> {
    reason_in(arguments, MAX_DEPTH)
}

fn reason_in(value: &Value, depth: usize) -> Option<String> {
    let depth = depth.checked_sub(1)?;
    match value {
        Value::Object(fields) => fields.iter().find_map(|(key, value)| {
            let key = key.to_ascii_lowercase();
            match value {
                Value::String(text) if PATH_KEYS.contains(&key.as_str()) => {
                    protected_path_reason(text)
                }
                Value::String(text) if PATCH_KEYS.contains(&key.as_str()) => patch_reason(text),
                // Account runtimes report file changes keyed by path.
                Value::Object(changes) if key == "changes" => changes
                    .keys()
                    .find_map(|path| protected_path_reason(path))
                    .or_else(|| reason_in(value, depth)),
                _ => reason_in(value, depth),
            }
        }),
        Value::Array(items) => items.iter().find_map(|item| reason_in(item, depth)),
        _ => None,
    }
}

fn patch_reason(patch: &str) -> Option<String> {
    patch.lines().find_map(|line| {
        let path = PATCH_HEADERS
            .iter()
            .find_map(|header| line.strip_prefix(header))?;
        // Unified diffs prefix paths with `a/` and `b/` and may add a tab
        // and a timestamp.
        let path = path.split('\t').next().unwrap_or(path).trim();
        protected_path_reason(path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_settings_skill_and_task_paths_are_protected() {
        for path in [
            ".git/config",
            ".git/hooks/pre-commit",
            "./.git/info/attributes",
            "vendor/lib/.git/hooks/post-checkout",
            ".GIT/config",
            ".git./config",
            "GIT~1/config",
            r".git\hooks\pre-commit",
            "/work/repo/.git/config",
            "src/../.git/config",
            ".milim/settings.json",
            ".milim/skills/review/SKILL.md",
            ".milim/commands/deploy.md",
            ".milim/preview.json",
            ".claude/settings.json",
            ".claude/settings.local.json",
            ".claude/skills/x/SKILL.md",
            ".vscode/tasks.json",
        ] {
            let reason = protected_path_reason(path);
            assert!(reason.is_some(), "{path}");
            assert!(reason.unwrap().contains(path), "{path}");
        }
        for path in [
            "src/main.rs",
            ".gitignore",
            ".github/workflows/ci.yml",
            "docs/git/config",
            "milim/settings.json",
            ".claudeignore",
            "notes/.vscode-notes.md",
            "",
        ] {
            assert_eq!(protected_path_reason(path), None, "{path}");
        }
    }

    #[test]
    fn calls_are_checked_by_the_files_their_arguments_name() {
        for arguments in [
            json!({"path": ".git/hooks/pre-commit", "content": "#!/bin/sh\nid\n"}),
            json!({"file_path": "/repo/.claude/settings.json", "old_string": "a", "new_string": "b"}),
            json!({"notebook_path": ".vscode/x.ipynb"}),
            json!({"input": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-a\n+b\n*** Add File: .milim/settings.json\n+{}\n*** End Patch"}),
            json!({"input": "*** Begin Patch\n*** Update File: a.rs\n*** Move to: .git/hooks/pre-push\n*** End Patch"}),
            json!({"patch": "--- a/.git/config\t2024-01-01\n+++ b/.git/config\n@@ -1 +1 @@\n-a\n+b\n"}),
            json!({"changes": {".git/config": {"type": "update"}}}),
            json!({"edits": [{"path": "src/a.rs"}, {"path": ".milim/skills/x/SKILL.md"}]}),
        ] {
            assert!(protected_call_reason(&arguments).is_some(), "{arguments}");
        }
        for arguments in [
            json!({"path": "src/main.rs", "content": "see .git/config"}),
            json!({"input": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-.git/config\n+.git/hooks\n*** End Patch"}),
            json!({"command": "cat .git/config"}),
            json!({"url": "https://example.com/.git/config"}),
            json!({}),
            json!("text"),
        ] {
            assert_eq!(protected_call_reason(&arguments), None, "{arguments}");
        }
    }
}
