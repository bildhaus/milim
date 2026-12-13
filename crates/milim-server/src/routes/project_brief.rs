use super::*;
use std::io::Read;

#[derive(Deserialize)]
pub(crate) struct ProjectBriefQuery {
    workspace: PathBuf,
}

#[derive(Deserialize)]
pub(crate) struct ProjectBriefUpdate {
    workspace: PathBuf,
    project_locator: String,
    text: String,
}

fn project(workspace: PathBuf) -> milim_core::Result<(String, PathBuf)> {
    let folder = agents::canonical_workspace(workspace)?;
    let context = crate::workspace_context::resolve(Some(&folder));
    match (context.project_locator, context.root) {
        (Some(locator), Some(root)) => Ok((locator, root.into())),
        _ => Err(Error::InvalidRequest(
            "Select a project folder first.".into(),
        )),
    }
}

/// Resolve the thread's folder, independent of the global active workspace.
pub(crate) async fn project_brief_get(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Query(query): Query<ProjectBriefQuery>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let (locator, draft) = tokio::task::spawn_blocking(move || {
        project(query.workspace).map(|(locator, root)| (locator, scan(&root)))
    })
    .await
    .map_err(|e| ApiError(Error::Other(e.to_string())))??;
    let saved = memory_store(&st)?.project_brief(&locator)?;
    Ok(Json(json!({
        "project_locator": locator, "saved": saved, "draft": draft,
        "max_chars": milim_memory::MAX_PROJECT_BRIEF_CHARS,
    }))
    .into_response())
}

pub(crate) async fn project_brief_set(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(update): Json<ProjectBriefUpdate>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let (locator, _) = tokio::task::spawn_blocking(move || project(update.workspace))
        .await
        .map_err(|e| ApiError(Error::Other(e.to_string())))??;
    if locator != update.project_locator {
        return Err(ApiError(Error::InvalidRequest(
            "Project changed. Reopen the brief.".into(),
        )));
    }
    memory_store(&st)?.set_project_brief(&locator, &update.text)?;
    Ok(Json(json!({"ok": true})).into_response())
}

fn file(path: &FsPath) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

// Only known script names reach the draft. Never include the shell commands,
// arbitrary manifest strings, environment variables or instruction contents.
fn scripts(dir: &FsPath) -> Option<String> {
    let path = dir.join("package.json");
    if !file(&path) {
        return None;
    }
    let reader = std::fs::File::open(path).ok()?.take(64 * 1024);
    let package: Value = serde_json::from_reader(reader).ok()?;
    let manager = package["packageManager"]
        .as_str()
        .and_then(|s| s.split('@').next())
        .filter(|s| matches!(*s, "pnpm" | "yarn" | "bun" | "npm"))
        .or_else(|| {
            [
                ("pnpm-lock.yaml", "pnpm"),
                ("yarn.lock", "yarn"),
                ("bun.lock", "bun"),
            ]
            .into_iter()
            .find(|(lock, _)| file(&dir.join(lock)))
            .map(|(_, name)| name)
        })
        .unwrap_or("npm");
    let commands = ["verify", "test", "build", "lint", "typecheck", "dev"]
        .into_iter()
        .filter(|name| package["scripts"][*name].is_string())
        .map(|name| format!("{manager} run {name}"))
        .collect::<Vec<_>>();
    (!commands.is_empty()).then(|| commands.join(", "))
}

fn scan(root: &FsPath) -> String {
    let mut lines = Vec::new();
    let mut commands = Vec::new();
    for (manifest, command) in [
        ("Cargo.toml", "cargo test"),
        ("go.mod", "go test ./..."),
        ("Package.swift", "swift test"),
    ] {
        if file(&root.join(manifest)) {
            commands.push(command.to_string());
        }
    }
    commands.extend(scripts(root));
    let conventions = [
        "AGENTS.md",
        "CLAUDE.md",
        "CONTRIBUTING.md",
        ".editorconfig",
        "rustfmt.toml",
        ".prettierrc",
        "eslint.config.js",
        "biome.json",
        "tsconfig.json",
    ]
    .into_iter()
    .filter(|name| file(&root.join(name)))
    .collect::<Vec<_>>();
    if !conventions.is_empty() {
        lines.push(format!("Conventions: {}", conventions.join(", ")));
    }
    if !commands.is_empty() {
        lines.push(format!("Root commands: {}", commands.join(", ")));
    }
    let mut layout = Vec::new();
    for name in [
        "src", "lib", "tests", "docs", "web", "server", "api", "apps", "packages", "crates",
    ] {
        let dir = root.join(name);
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        layout.push(format!("{name}/"));
        if !matches!(name, "apps" | "packages" | "crates") {
            continue;
        }
        let Ok(entries) = dir.read_dir() else {
            continue;
        };
        let mut children = entries
            .take(128)
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|child| {
                child.len() <= 48
                    && child != "node_modules"
                    && child
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            })
            .collect::<Vec<_>>();
        children.sort();
        children.truncate(12);
        if !children.is_empty() {
            lines.push(format!("{name}/: {}", children.join(", ")));
            for child in children {
                if let Some(commands) = scripts(&dir.join(&child)) {
                    lines.push(format!("In {name}/{child}: {commands}"));
                }
            }
        }
    }
    if !layout.is_empty() {
        lines.insert(0, format!("Layout: {}", layout.join(", ")));
    }
    // Reserve space for the user's decisions and only keep full lines.
    let mut remaining = milim_memory::MAX_PROJECT_BRIEF_CHARS - 400;
    lines.retain(|line| {
        let length = line.len() + 1;
        if length > remaining {
            return false;
        }
        remaining -= length;
        true
    });
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_brief_scan_is_bounded_and_excludes_scripts_and_links() {
        let root = std::env::temp_dir().join(format!("brief-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("apps/ui")).unwrap();
        for name in ["Cargo.toml", "AGENTS.md", ".env"] {
            std::fs::write(root.join(name), "secret").unwrap();
        }
        std::fs::write(
            root.join("apps/ui/package.json"),
            r#"{"packageManager":"pnpm@9","scripts":{"verify":"secret","secret":"secret"}}"#,
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("apps/ui"), root.join("apps/linked")).unwrap();
        let draft = scan(&root);
        assert_eq!(draft, "Layout: apps/\nConventions: AGENTS.md\nRoot commands: cargo test\napps/: ui\nIn apps/ui: pnpm run verify");
        std::fs::write(
            root.join("package.json"),
            format!(
                "{}{}",
                " ".repeat(65536),
                r#"{"scripts":{"test":"secret"}}"#
            ),
        )
        .unwrap();
        assert_eq!(scan(&root), draft);
        std::fs::remove_dir_all(root).unwrap();
    }
}
