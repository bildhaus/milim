//! Host filesystem, search, and shell tools, using the GUI's selected working folder.
//!
//! Unlike `milim-tools`'s fixed-root fs tools (and the Docker-sandboxed
//! `run_command`), these operate on the **real** machine. Review and Guarded
//! keep them inside the folder selected via the desktop "Folder" chip; Open
//! accepts full host paths while retaining that folder as the working directory.
//!
//! Tools rebound for one run share a [`RunState`]. Its [`ToolState`] holds the
//! files read (so edits can detect stale content), the shell's working
//! directory, and background processes. A run of a chat thread shares that
//! state with the thread's other runs, so it survives from turn to turn (see
//! [`thread_state`]); a run without a thread (an HTTP agent run, a Worker)
//! keeps its own, and its background processes are killed when the run's
//! tools drop. Language servers for `diagnostics` and `code_navigation` are shared
//! across runs (see [`lsp`]).

mod diagnostics;
mod edit;
mod lsp;
mod navigation;
mod notebook;
mod patch;
mod search;
mod shell;
mod thread_state;

pub(crate) use thread_state::release_all as release_all_threads;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::SystemTime;

use async_trait::async_trait;
use serde_json::{json, Value};

use milim_core::{Error, Result};
use milim_tools::{
    atomic_write, read_file_result, resolve_workspace_path, Tool, ToolConcurrency, ToolEffect,
};

use diagnostics::DiagnosticsTool;
use edit::EditFileTool;
use lsp::LspManager;
use navigation::CodeNavigationTool;
use notebook::NotebookEditTool;
use patch::ApplyPatchTool;
use search::{GlobTool, GrepTool};
use shell::{ProcessKillTool, ProcessOutputTool, ShellTool};

/// Max bytes `read_file_anchors` reads.
const MAX_ANCHORED_READ: u64 = 1024 * 1024;

/// A cell holding the active working folder (shared with the server state).
pub type Workspace = Arc<RwLock<Option<PathBuf>>>;

#[derive(Clone)]
enum ToolWorkspace {
    Live(Workspace),
    Fixed(Arc<PathBuf>),
    FullAccess(Arc<PathBuf>),
}

/// Size and modification time of a file when it was last read or written.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        })
    }
}

/// Whether a file may be edited given what the tools have seen of it.
#[derive(Debug, Eq, PartialEq)]
enum Freshness {
    /// Unchanged since it was last read or written.
    Current,
    /// Never read or written.
    Unread,
}

/// Host tool state that can outlive one run: the stamp of every file read or
/// written, the shell's working directory, and background processes.
#[derive(Default)]
struct ToolState {
    stamps: Mutex<HashMap<PathBuf, FileStamp>>,
    shell: shell::ShellRunState,
}

/// State shared by one run's host tools.
#[derive(Default)]
struct RunState {
    /// Files this run wrote or edited, in first-touch order.
    touched: Mutex<Vec<PathBuf>>,
    /// The run's own [`ToolState`], used unless the run joins a thread's.
    own: ToolState,
    thread: OnceLock<thread_state::ThreadBinding>,
}

impl RunState {
    fn key(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    /// The state the run's tools work with: its thread's, or its own.
    fn tools(&self) -> &ToolState {
        self.thread
            .get()
            .map_or(&self.own, |binding| binding.state.as_ref())
    }

    fn shell(&self) -> &shell::ShellRunState {
        &self.tools().shell
    }

    /// Share the state of `thread_id` from now on. The first binding wins:
    /// a run belongs to one thread.
    fn join_thread(&self, thread_id: &str, workspace: &Path) {
        self.thread
            .get_or_init(|| thread_state::bind(thread_id, workspace));
    }

    /// Remember the file's current stamp after it was read or written.
    fn record(&self, path: &Path) {
        if let (Some(stamp), Ok(mut stamps)) = (FileStamp::of(path), self.tools().stamps.lock()) {
            stamps.insert(Self::key(path), stamp);
        }
    }

    /// Remember a file this run wrote or edited.
    fn touch(&self, path: &Path) {
        self.record(path);
        let key = Self::key(path);
        if let Ok(mut touched) = self.touched.lock() {
            if !touched.contains(&key) {
                touched.push(key);
            }
        }
    }

    /// Files this run wrote or edited.
    fn touched(&self) -> Vec<PathBuf> {
        self.touched
            .lock()
            .map(|touched| touched.clone())
            .unwrap_or_default()
    }

    /// Refuse changes to an existing file that was never read, or that
    /// changed on disk after it was last read. `shown` names the file in the
    /// error, which tells the model what to do instead.
    fn require_read(&self, path: &Path, shown: &str, tool: &str) -> Result<()> {
        match self.freshness(path)? {
            Freshness::Current => Ok(()),
            Freshness::Unread => Err(Error::InvalidRequest(format!(
                "{shown} has not been read yet. Call read_file on it first, then retry {tool}{}.",
                if tool == "write_file" {
                    " (or change part of it with edit_file after reading)"
                } else {
                    ""
                }
            ))),
        }
    }

    /// Refuse edits to files that changed on disk after they were last read,
    /// by the user between turns as much as by another process.
    fn freshness(&self, path: &Path) -> Result<Freshness> {
        let recorded = self
            .tools()
            .stamps
            .lock()
            .ok()
            .and_then(|stamps| stamps.get(&Self::key(path)).copied());
        match recorded {
            None => Ok(Freshness::Unread),
            Some(stamp) if FileStamp::of(path) == Some(stamp) => Ok(Freshness::Current),
            Some(_) => Err(Error::InvalidRequest(format!(
                "{} changed on disk since it was last read; read it again before editing",
                path.display()
            ))),
        }
    }
}

/// Hold the process-wide lock for one file while a tool reads, checks, and
/// rewrites it, so edits from different runs cannot interleave between the
/// freshness check and the write. Other files and other tools never wait.
async fn lock_file(path: &Path) -> tokio::sync::OwnedMutexGuard<()> {
    type Locks = Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let key = RunState::key(path);
    let lock = {
        let mut locks = LOCKS
            .get_or_init(Locks::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks.retain(|_, lock| lock.strong_count() > 0);
        match locks.get(&key).and_then(Weak::upgrade) {
            Some(lock) => lock,
            None => {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(key, Arc::downgrade(&lock));
                lock
            }
        }
    };
    lock.lock_owned().await
}

thread_local! {
    /// The run state most recently created on this thread, and the tools
    /// already bound to it.
    static RUN_BINDING: RefCell<Option<RunBinding>> = const { RefCell::new(None) };
}

struct RunBinding {
    family: u64,
    run: Weak<RunState>,
    bound: Vec<String>,
}

static NEXT_FAMILY: AtomicU64 = AtomicU64::new(1);

/// A host tool's workspace binding plus the run state it shares with the
/// other host tools of the same run.
#[derive(Clone)]
struct HostCtx {
    ws: ToolWorkspace,
    run: Arc<RunState>,
    /// Identifies the tools created by one [`host_tools`] call.
    family: u64,
    lsp: Arc<LspManager>,
}

impl HostCtx {
    fn new(ws: ToolWorkspace) -> Self {
        Self {
            ws,
            run: Arc::new(RunState::default()),
            family: NEXT_FAMILY.fetch_add(1, Ordering::Relaxed),
            lsp: LspManager::global(),
        }
    }

    fn full_access(&self) -> bool {
        matches!(self.ws, ToolWorkspace::FullAccess(_))
    }

    fn fixed(&self, root: &Path) -> Self {
        Self {
            ws: ToolWorkspace::Fixed(Arc::new(root.to_path_buf())),
            ..self.clone()
        }
    }

    fn with_full_access(&self, cwd: &Path) -> Self {
        Self {
            ws: ToolWorkspace::FullAccess(Arc::new(cwd.to_path_buf())),
            ..self.clone()
        }
    }

    /// Join the run's state to its thread's. Rebinding every tool of a run
    /// with the same thread binds them all to one thread state.
    fn for_thread(&self, thread_id: &str) -> Self {
        let workspace = root_of(&self.ws)
            .map(|root| RunState::key(&root))
            .unwrap_or_default();
        self.run.join_thread(thread_id, &workspace);
        self.clone()
    }

    /// Bind `tool` to a run's shared state. `ToolRegistry::scoped_for_run`
    /// rebinds every tool of a registry synchronously, one after another, so
    /// host tools rebound back to back on one thread belong to the same run.
    /// A tool that is already bound to the latest state starts the next run.
    fn for_run(&self, tool: &str) -> Self {
        let run = RUN_BINDING.with(|cell| {
            let mut binding = cell.borrow_mut();
            if let Some(current) = binding.as_mut().filter(|current| {
                current.family == self.family && !current.bound.iter().any(|name| name == tool)
            }) {
                if let Some(run) = current.run.upgrade() {
                    current.bound.push(tool.to_string());
                    return run;
                }
            }
            let run = Arc::new(RunState::default());
            *binding = Some(RunBinding {
                family: self.family,
                run: Arc::downgrade(&run),
                bound: vec![tool.to_string()],
            });
            run
        });
        Self {
            run,
            ..self.clone()
        }
    }
}

/// Implements the workspace, full-access, per-run, and per-thread rebinding
/// hooks for a host tool whose only field is `ctx: HostCtx`.
macro_rules! host_tool_scoping {
    () => {
        fn scoped_to_workspace(&self, root: &Path) -> Option<Arc<dyn Tool>> {
            Some(Arc::new(Self {
                ctx: self.ctx.fixed(root),
            }))
        }
        fn with_full_access(&self, cwd: &Path) -> Option<Arc<dyn Tool>> {
            Some(Arc::new(Self {
                ctx: self.ctx.with_full_access(cwd),
            }))
        }
        fn scoped_for_run(&self) -> Option<Arc<dyn Tool>> {
            Some(Arc::new(Self {
                ctx: self.ctx.for_run(self.name()),
            }))
        }
        fn scoped_to_thread(&self, thread_id: &str) -> Option<Arc<dyn Tool>> {
            Some(Arc::new(Self {
                ctx: self.ctx.for_thread(thread_id),
            }))
        }
        fn release_thread(&self, thread_id: &str) {
            crate::host_tools::thread_state::release(thread_id);
        }
    };
}
use host_tool_scoping;

/// The current workspace root, or an error if the user hasn't picked a folder.
fn root_of(ws: &ToolWorkspace) -> Result<PathBuf> {
    match ws {
        ToolWorkspace::Fixed(root) | ToolWorkspace::FullAccess(root) => Ok(root.as_ref().clone()),
        ToolWorkspace::Live(ws) => ws.read().ok().and_then(|g| g.clone()).ok_or_else(|| {
            Error::InvalidRequest(
                "no working folder selected - pick one with the Folder chip first".into(),
            )
        }),
    }
}

/// Resolve a path under the workspace boundary, or from the working directory
/// when the run explicitly has full host access.
fn safe_join(ws: &ToolWorkspace, path: &str) -> Result<PathBuf> {
    if matches!(ws, ToolWorkspace::FullAccess(_)) {
        let path = PathBuf::from(path);
        return Ok(if path.is_absolute() {
            path
        } else {
            root_of(ws)?.join(path)
        });
    }
    resolve_workspace_path(&root_of(ws)?, path)
}

/// Like [`safe_join`], but also admits saved oversized tool output.
fn read_path(ws: &ToolWorkspace, path: &str) -> Result<PathBuf> {
    if matches!(ws, ToolWorkspace::FullAccess(_)) {
        return safe_join(ws, path);
    }
    milim_tools::ReadFileTool::resolve_read_path(&root_of(ws)?, path)
}

/// Explain an I/O failure of `tool` on `path` (named `shown`) to the model,
/// suggesting similar names when the path is missing: entries of the same
/// directory first, then files with a similar name anywhere in the working
/// folder, from the same gitignore-aware listing `glob` uses.
fn explain_io(ctx: &HostCtx, error: Error, path: &Path, shown: &str, tool: &str) -> Error {
    let missing = matches!(&error, Error::Io(io) if io.kind() == std::io::ErrorKind::NotFound);
    let similar = if missing {
        similar_paths(ctx, path)
    } else {
        Vec::new()
    };
    milim_tools::explain_file_error(error, path, shown, tool, &similar)
}

/// The "does not exist" error for `path`, with similar names.
fn missing_path(ctx: &HostCtx, path: &Path, shown: &str, tool: &str) -> Error {
    explain_io(
        ctx,
        std::io::Error::from(std::io::ErrorKind::NotFound).into(),
        path,
        shown,
        tool,
    )
}

fn similar_paths(ctx: &HostCtx, path: &Path) -> Vec<String> {
    let Ok(root) = root_of(&ctx.ws) else {
        return Vec::new();
    };
    let display = PathDisplay::new(&root);
    let mut shown = milim_tools::similar_in_directory(path)
        .iter()
        .map(|similar| display.show(similar))
        .collect::<Vec<_>>();
    let inside = path.starts_with(&display.canonical_root) || path.starts_with(&root);
    if let (true, Some(name)) = (
        inside && shown.len() < milim_tools::MAX_SIMILAR_PATHS,
        path.file_name().map(|name| name.to_string_lossy()),
    ) {
        let mut ranked = search::list_files(&root)
            .into_iter()
            .filter_map(|file| {
                let candidate = file.path.file_name()?.to_string_lossy().into_owned();
                let distance = milim_tools::name_distance(&name, &candidate)?;
                Some((distance, file.rel, file.path))
            })
            .collect::<Vec<_>>();
        ranked.sort();
        for (_, _, found) in ranked {
            let found = display.show(&found);
            if !shown.contains(&found) {
                shown.push(found);
            }
            if shown.len() >= milim_tools::MAX_SIMILAR_PATHS {
                break;
            }
        }
    }
    shown
}

/// Whether `dir` may serve as a working directory for this binding.
fn inside_workspace(ws: &ToolWorkspace, dir: &Path) -> bool {
    if matches!(ws, ToolWorkspace::FullAccess(_)) {
        return true;
    }
    let (Ok(root), Ok(dir)) = (
        root_of(ws).and_then(|root| std::fs::canonicalize(root).map_err(Into::into)),
        std::fs::canonicalize(dir),
    ) else {
        return false;
    };
    dir.starts_with(root)
}

/// Formats paths relative to the workspace root with `/` separators, or in
/// full when they lie outside it.
struct PathDisplay {
    root: PathBuf,
    canonical_root: PathBuf,
}

impl PathDisplay {
    fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            canonical_root: std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
        }
    }

    fn show(&self, path: &Path) -> String {
        let relative = path
            .strip_prefix(&self.canonical_root)
            .or_else(|_| path.strip_prefix(&self.root));
        match relative {
            Ok(relative) if relative.as_os_str().is_empty() => ".".into(),
            Ok(relative) => relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => path.display().to_string(),
        }
    }
}

/// Schema description of a `path` argument for this binding.
fn path_description(ctx: &HostCtx) -> &'static str {
    if ctx.full_access() {
        "Absolute path, or a path relative to the working folder."
    } else {
        milim_tools::PATH_DESCRIPTION
    }
}

/// A `path` schema property for this binding.
fn path_schema(ctx: &HostCtx) -> Value {
    json!({"type":"string","description":path_description(ctx)})
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| Error::InvalidRequest(format!("missing string argument: {key}")))
}

fn optional_arg_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_str()
            .map(Some)
            .ok_or_else(|| Error::InvalidRequest(format!("{key} must be a string"))),
    }
}

fn optional_u64(args: &Value, key: &str, default: u64) -> Result<u64> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(value) => value
            .as_u64()
            .ok_or_else(|| Error::InvalidRequest(format!("{key} must be a non-negative integer"))),
    }
}

fn optional_bool(args: &Value, key: &str) -> Result<bool> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| Error::InvalidRequest(format!("{key} must be a boolean"))),
    }
}

/// All host tools bound to the shared workspace cell.
pub fn host_tools(ws: Workspace) -> Vec<Arc<dyn Tool>> {
    tools_for(HostCtx::new(ToolWorkspace::Live(ws)))
}

fn tools_for(ctx: HostCtx) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(ReadFileTool { ctx: ctx.clone() }),
        Arc::new(ReadFileAnchorsTool { ctx: ctx.clone() }),
        Arc::new(ListDirTool { ctx: ctx.clone() }),
        Arc::new(GlobTool { ctx: ctx.clone() }),
        Arc::new(GrepTool { ctx: ctx.clone() }),
        Arc::new(DiagnosticsTool { ctx: ctx.clone() }),
        Arc::new(CodeNavigationTool { ctx: ctx.clone() }),
        Arc::new(WriteFileTool { ctx: ctx.clone() }),
        Arc::new(EditFileTool { ctx: ctx.clone() }),
        Arc::new(ApplyPatchTool { ctx: ctx.clone() }),
        Arc::new(NotebookEditTool { ctx: ctx.clone() }),
        Arc::new(PatchFileTool { ctx: ctx.clone() }),
        Arc::new(ShellTool { ctx: ctx.clone() }),
        Arc::new(ProcessOutputTool { ctx: ctx.clone() }),
        Arc::new(ProcessKillTool { ctx }),
    ]
}

/// Add error diagnostics for a file an edit just wrote, when a language
/// server reports them within the edit's small budget.
async fn attach_diagnostics(ctx: &HostCtx, path: &Path, content: &str, result: &mut Value) {
    let Ok(root) = root_of(&ctx.ws) else {
        return;
    };
    if let Some(diagnostics) = ctx
        .lsp
        .after_edit(&root, path, content)
        .await
        .filter(|diagnostics| !diagnostics.is_empty())
    {
        result["diagnostics"] = json!(diagnostics);
    }
}

/// Read a UTF-8 file from the working folder.
pub struct ReadFileTool {
    ctx: HostCtx,
}
#[async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }
    fn description(&self) -> &str {
        if self.ctx.full_access() {
            "Read a file from anywhere on the host (relative paths use the working folder). Returns numbered lines, up to 1000 lines or about 40 KB per call; page through larger files with offset/limit.\n\
             Use it before editing or overwriting a file (edits require it), to view PNG, JPEG, GIF, and WebP images, and to read Jupyter notebooks, which are shown as cells with their index, id, and text outputs.\n\
             Don't use it to find files or search contents (use glob or grep) or for directories (use list_dir).\n\
             Example: {\"path\": \"src/main.rs\", \"offset\": 120, \"limit\": 80}"
        } else {
            "Read a file from the working folder. Returns numbered lines, up to 1000 lines or about 40 KB per call; page through larger files with offset/limit.\n\
             Use it before editing or overwriting a file (edits require it), to view PNG, JPEG, GIF, and WebP images, and to read Jupyter notebooks, which are shown as cells with their index, id, and text outputs.\n\
             Don't use it to find files or search contents (use glob or grep) or for directories (use list_dir).\n\
             Example: {\"path\": \"src/main.rs\", \"offset\": 120, \"limit\": 80}"
        }
    }
    fn input_schema(&self) -> Value {
        let mut schema = milim_tools::ReadFileTool::schema();
        schema["properties"]["path"] = path_schema(&self.ctx);
        schema
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }
    fn model_text(&self, result: &Value) -> Option<String> {
        milim_tools::ReadFileTool::render_for_model(result)
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let rel = arg_str(&args, "path")?;
        let path = read_path(&self.ctx.ws, rel)?;
        let (offset, limit) = milim_tools::ReadFileTool::line_window(&args)?;
        let result = read_file_result(&path, offset, limit)
            .map_err(|error| explain_io(&self.ctx, error, &path, rel, "read_file"))?;
        self.ctx.run.record(&path);
        Ok(result)
    }
}

fn line_hash(line: &str) -> u32 {
    line.as_bytes().iter().fold(0x811c9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x01000193)
    })
}

fn line_anchor(line_no: usize, line: &str) -> String {
    format!("{line_no}#{:08x}", line_hash(line))
}

fn newline_separator(content: &str) -> &str {
    if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn has_mixed_newlines(content: &str) -> bool {
    let bytes = content.as_bytes();
    let mut saw_lf = false;
    let mut saw_crlf = false;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\n' {
            if index > 0 && bytes[index - 1] == b'\r' {
                saw_crlf = true;
            } else {
                saw_lf = true;
            }
        }
    }
    saw_lf && saw_crlf
}

fn anchored_content(content: &str) -> String {
    let sep = newline_separator(content);
    let mut out = content
        .lines()
        .enumerate()
        .map(|(i, line)| format!("{}:{line}", line_anchor(i + 1, line)))
        .collect::<Vec<_>>()
        .join(sep);
    if content.ends_with('\n') && !out.is_empty() {
        out.push_str(sep);
    }
    out
}

fn parse_anchor(anchor: &str) -> Result<(usize, u32)> {
    let (line, hash) = anchor
        .split_once('#')
        .ok_or_else(|| Error::InvalidRequest(format!("invalid anchor: {anchor}")))?;
    let line = line
        .parse::<usize>()
        .map_err(|_| Error::InvalidRequest(format!("invalid anchor line: {anchor}")))?;
    if line == 0 {
        return Err(Error::InvalidRequest(format!(
            "invalid anchor line: {anchor}"
        )));
    }
    let hash = u32::from_str_radix(hash, 16)
        .map_err(|_| Error::InvalidRequest(format!("invalid anchor hash: {anchor}")))?;
    Ok((line, hash))
}

fn nearby_anchors(lines: &[String], index: usize) -> String {
    let start = index.saturating_sub(2);
    let end = lines.len().min(index + 3);
    lines[start..end]
        .iter()
        .enumerate()
        .map(|(offset, line)| {
            let line_no = start + offset + 1;
            format!("{}:{line}", line_anchor(line_no, line))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn validate_anchor(lines: &[String], anchor: &str) -> Result<usize> {
    let (line_no, hash) = parse_anchor(anchor)?;
    let index = line_no - 1;
    let Some(line) = lines.get(index) else {
        return Err(Error::InvalidRequest(format!(
            "anchor out of range: {anchor}; nearby anchors:\n{}",
            nearby_anchors(lines, lines.len().saturating_sub(1))
        )));
    };
    if line_hash(line) != hash {
        return Err(Error::InvalidRequest(format!(
            "stale anchor: {anchor}; nearby anchors:\n{}",
            nearby_anchors(lines, index)
        )));
    }
    Ok(index)
}

fn patch_lines(content: &str) -> Vec<String> {
    content.lines().map(ToString::to_string).collect()
}

struct ResolvedPatch {
    start: usize,
    end: usize,
    lines: Vec<String>,
    order: usize,
}

fn required_obj<'a>(value: &'a Value, name: &str) -> Result<&'a serde_json::Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| Error::InvalidRequest(format!("{name} must be an object")))
}

fn optional_str<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn required_str<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Result<&'a str> {
    optional_str(obj, key)
        .ok_or_else(|| Error::InvalidRequest(format!("missing string argument: {key}")))
}

fn resolve_patch_op(lines: &[String], op: &Value) -> Result<ResolvedPatch> {
    let obj = required_obj(op, "patch op")?;
    match required_str(obj, "op")? {
        "replace_range" => {
            let start = validate_anchor(lines, required_str(obj, "start")?)?;
            let end = validate_anchor(lines, required_str(obj, "end")?)? + 1;
            if start >= end {
                return Err(Error::InvalidRequest(
                    "replace_range start must be before end".into(),
                ));
            }
            Ok(ResolvedPatch {
                start,
                end,
                lines: patch_lines(required_str(obj, "content")?),
                order: 0,
            })
        }
        "delete_range" => {
            let start = validate_anchor(lines, required_str(obj, "start")?)?;
            let end = validate_anchor(lines, required_str(obj, "end")?)? + 1;
            if start >= end {
                return Err(Error::InvalidRequest(
                    "delete_range start must be before end".into(),
                ));
            }
            Ok(ResolvedPatch {
                start,
                end,
                lines: Vec::new(),
                order: 0,
            })
        }
        "insert_before" => {
            let start = validate_anchor(lines, required_str(obj, "anchor")?)?;
            Ok(ResolvedPatch {
                start,
                end: start,
                lines: patch_lines(required_str(obj, "content")?),
                order: 0,
            })
        }
        "insert_after" => {
            let start = validate_anchor(lines, required_str(obj, "anchor")?)? + 1;
            Ok(ResolvedPatch {
                start,
                end: start,
                lines: patch_lines(required_str(obj, "content")?),
                order: 0,
            })
        }
        other => Err(Error::InvalidRequest(format!("unknown patch op: {other}"))),
    }
}

/// Read a UTF-8 file with line-numbered content-hash anchors.
pub struct ReadFileAnchorsTool {
    ctx: HostCtx,
}
#[async_trait]
impl Tool for ReadFileAnchorsTool {
    fn name(&self) -> &str {
        "read_file_anchors"
    }
    fn description(&self) -> &str {
        if self.ctx.full_access() {
            "Read a UTF-8 text file anywhere on the host with line-numbered hash anchors for patch_file. Relative paths use the working folder."
        } else {
            "Read a UTF-8 text file with line-numbered hash anchors for patch_file."
        }
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"path":path_schema(&self.ctx)},"required":["path"]})
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let rel = arg_str(&args, "path")?;
        let path = safe_join(&self.ctx.ws, rel)?;
        let explain = |error: std::io::Error| {
            explain_io(&self.ctx, error.into(), &path, rel, "read_file_anchors")
        };
        let meta = std::fs::metadata(&path).map_err(explain)?;
        if meta.len() > MAX_ANCHORED_READ {
            return Err(Error::InvalidRequest(format!(
                "file too large ({} bytes, max {MAX_ANCHORED_READ})",
                meta.len()
            )));
        }
        let content = std::fs::read_to_string(&path).map_err(explain)?;
        if has_mixed_newlines(&content) {
            return Err(Error::InvalidRequest(
                "patch_file does not support mixed line endings; use edit_file".into(),
            ));
        }
        self.ctx.run.record(&path);
        Ok(json!({ "content": anchored_content(&content) }))
    }
}

/// List directory entries within the working folder.
pub struct ListDirTool {
    ctx: HostCtx,
}
#[async_trait]
impl Tool for ListDirTool {
    fn name(&self) -> &str {
        "list_dir"
    }
    fn description(&self) -> &str {
        if self.ctx.full_access() {
            "List the entries of one directory anywhere on the host, sorted, with directories marked by a trailing `/` (path defaults to the working folder; relative paths use it).\n\
             Use it to see what a single folder contains. Don't use it to find files across a tree (use glob) or to read a file (use read_file).\n\
             Example: {\"path\": \"src/components\"}"
        } else {
            "List the entries of one directory in the working folder, sorted, with directories marked by a trailing `/` (path defaults to the root).\n\
             Use it to see what a single folder contains. Don't use it to find files across a tree (use glob) or to read a file (use read_file).\n\
             Example: {\"path\": \"src/components\"}"
        }
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"path":path_schema(&self.ctx)}})
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }
    fn model_text(&self, result: &Value) -> Option<String> {
        milim_tools::ListDirTool::render_for_model(result)
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let rel = optional_arg_str(&args, "path")?.unwrap_or("");
        let dir = safe_join(&self.ctx.ws, rel)?;
        let shown = if rel.is_empty() { "." } else { rel };
        milim_tools::ListDirTool::list(&dir)
            .map_err(|error| explain_io(&self.ctx, error, &dir, shown, "list_dir"))
    }
}

/// Create or overwrite a UTF-8 file in the working folder.
pub struct WriteFileTool {
    ctx: HostCtx,
}
#[async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }
    fn description(&self) -> &str {
        if self.ctx.full_access() {
            "Create a new UTF-8 text file anywhere on the host (relative paths use the working folder), or replace an existing file's entire content. Parent directories are created.\n\
             Use it for new files and complete rewrites. Don't use it for changes to part of an existing file: use edit_file (it is shorter and safer). Overwriting an existing file requires reading it with read_file first (a read in an earlier turn of the chat counts while the file is unchanged).\n\
             Example: {\"path\": \"src/config.json\", \"content\": \"{\\n  \\\"debug\\\": false\\n}\\n\"}"
        } else {
            "Create a new UTF-8 text file in the working folder, or replace an existing file's entire content. Parent directories are created.\n\
             Use it for new files and complete rewrites. Don't use it for changes to part of an existing file: use edit_file (it is shorter and safer). Overwriting an existing file requires reading it with read_file first (a read in an earlier turn of the chat counts while the file is unchanged).\n\
             Example: {\"path\": \"src/config.json\", \"content\": \"{\\n  \\\"debug\\\": false\\n}\\n\"}"
        }
    }
    fn input_schema(&self) -> Value {
        let mut schema = milim_tools::WriteFileTool::schema();
        schema["properties"]["path"] = path_schema(&self.ctx);
        schema
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }
    fn model_text(&self, result: &Value) -> Option<String> {
        lsp::with_after_edit(milim_tools::WriteFileTool::render_for_model(result), result)
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let rel = arg_str(&args, "path")?;
        let path = safe_join(&self.ctx.ws, rel)?;
        let content = arg_str(&args, "content")?;
        let _lock = lock_file(&path).await;
        if path.is_dir() {
            return Err(Error::InvalidRequest(format!("{rel} is a directory")));
        }
        if path.exists() {
            self.ctx.run.require_read(&path, rel, "write_file")?;
        }
        let explain = |error| explain_io(&self.ctx, error, &path, rel, "write_file");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| explain(error.into()))?;
        }
        let path = safe_join(&self.ctx.ws, rel)?;
        let created = !path.exists();
        atomic_write(&path, content.as_bytes()).map_err(explain)?;
        self.ctx.run.touch(&path);
        let mut result = milim_tools::WriteFileTool::result(rel, content, created);
        attach_diagnostics(&self.ctx, &path, content, &mut result).await;
        Ok(result)
    }
}

/// Apply line-anchored edits produced from `read_file_anchors`.
pub struct PatchFileTool {
    ctx: HostCtx,
}
#[async_trait]
impl Tool for PatchFileTool {
    fn name(&self) -> &str {
        "patch_file"
    }
    fn description(&self) -> &str {
        if self.ctx.full_access() {
            "Patch a UTF-8 text file anywhere on the host using LINE#HASH anchors from read_file_anchors. Relative paths use the working folder."
        } else {
            "Patch a UTF-8 text file using LINE#HASH anchors from read_file_anchors."
        }
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{
            "path":path_schema(&self.ctx),
            "ops":{"type":"array","items":{"type":"object","properties":{
                "op":{"type":"string","enum":["replace_range","insert_before","insert_after","delete_range"]},
                "anchor":{"type":"string","description":"LINE#HASH anchor for insert ops"},
                "start":{"type":"string","description":"LINE#HASH anchor for range start"},
                "end":{"type":"string","description":"LINE#HASH anchor for range end"},
                "content":{"type":"string","description":"replacement or inserted text"}
            },"required":["op"]}}
        },"required":["path","ops"]})
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::Mutating
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let rel = arg_str(&args, "path")?;
        let path = safe_join(&self.ctx.ws, rel)?;
        let ops = args
            .get("ops")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::InvalidRequest("missing array argument: ops".into()))?;
        if ops.is_empty() {
            return Err(Error::InvalidRequest("ops must not be empty".into()));
        }

        let _lock = lock_file(&path).await;
        let content = std::fs::read_to_string(&path)
            .map_err(|error| explain_io(&self.ctx, error.into(), &path, rel, "patch_file"))?;
        if has_mixed_newlines(&content) {
            return Err(Error::InvalidRequest(
                "patch_file does not support mixed line endings; use edit_file".into(),
            ));
        }
        let sep = newline_separator(&content);
        let keep_trailing_newline = content.ends_with('\n');
        let mut lines = content.lines().map(ToString::to_string).collect::<Vec<_>>();
        let mut patches = ops
            .iter()
            .enumerate()
            .map(|(order, op)| {
                resolve_patch_op(&lines, op).map(|mut patch| {
                    patch.order = order;
                    patch
                })
            })
            .collect::<Result<Vec<_>>>()?;
        patches.sort_by(|a, b| {
            b.start
                .cmp(&a.start)
                .then_with(|| b.end.cmp(&a.end))
                .then_with(|| b.order.cmp(&a.order))
        });

        let mut next_lower_start = usize::MAX;
        for patch in &patches {
            if patch.end > next_lower_start {
                return Err(Error::InvalidRequest(
                    "patch ranges must not overlap".into(),
                ));
            }
            next_lower_start = patch.start;
        }

        let added: usize = patches.iter().map(|patch| patch.lines.len()).sum();
        let removed: usize = patches.iter().map(|patch| patch.end - patch.start).sum();
        for patch in patches {
            lines.splice(patch.start..patch.end, patch.lines);
        }

        // ponytail: preserve the existing newline style; byte-exact hunk control can wait.
        let mut updated = lines.join(sep);
        if keep_trailing_newline && !updated.is_empty() {
            updated.push_str(sep);
        }
        if std::fs::read_to_string(&path)? != content {
            return Err(Error::InvalidRequest(
                "file changed while patch_file was running; read it again".into(),
            ));
        }
        atomic_write(&path, updated.as_bytes())?;
        self.ctx.run.touch(&path);
        let mut result = json!({ "patched": ops.len(), "added": added, "removed": removed, "bytes": updated.len() });
        attach_diagnostics(&self.ctx, &path, &updated, &mut result).await;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::time::SystemTime;

    fn block_on<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn temp_workspace() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "milim-host-tools-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn tool(tools: &[Arc<dyn Tool>], name: &str) -> Arc<dyn Tool> {
        tools
            .iter()
            .find(|tool| tool.name() == name)
            .unwrap_or_else(|| panic!("missing tool: {name}"))
            .clone()
    }

    #[cfg(unix)]
    #[test]
    fn edits_append_language_server_errors_and_diagnostics_reports_touched_files() {
        let root = temp_workspace();
        let settings = lsp::tests::fake_server(&root);
        let ctx = HostCtx {
            lsp: LspManager::fixed(settings),
            ..HostCtx::new(ToolWorkspace::Fixed(Arc::new(root.clone())))
        };
        let tools = tools_for(ctx);
        let write = tool(&tools, "write_file");
        let edit = tool(&tools, "edit_file");
        block_on(async {
            let written = write
                .invoke(json!({"path": "src/lib.rs", "content": "use x;\nfn main() {}\n"}))
                .await
                .unwrap();
            let text = write.model_text(&written).unwrap();
            assert_eq!(
                text,
                "Created src/lib.rs (2 lines).\n\nDiagnostics after edit:\nsrc/lib.rs:2:5 error expected semicolon",
                "only errors are appended"
            );

            let edited = edit
                .invoke(json!({"path": "src/lib.rs", "old": "main", "new": "start"}))
                .await
                .unwrap();
            assert_eq!(edited["diagnostics"][0]["message"], "expected semicolon");
            assert!(edit
                .model_text(&edited)
                .unwrap()
                .ends_with("Diagnostics after edit:\nsrc/lib.rs:2:5 error expected semicolon"));

            let diagnostics = tool(&tools, "diagnostics");
            let report = diagnostics.invoke(json!({})).await.unwrap();
            assert_eq!(report["files"].as_array().unwrap().len(), 1);
            assert_eq!(
                diagnostics.model_text(&report).unwrap(),
                "1 error, 1 warning.\nsrc/lib.rs:2:5 error expected semicolon\nsrc/lib.rs:1:1 warning unused import"
            );
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edits_without_a_language_server_are_unchanged() {
        let root = temp_workspace();
        std::fs::write(root.join("lib.rs"), "fn main() {}\n").unwrap();
        let ctx = HostCtx {
            lsp: LspManager::fixed(lsp::LspSettings::default()),
            ..HostCtx::new(ToolWorkspace::Fixed(Arc::new(root.clone())))
        };
        let tools = tools_for(ctx);
        let edit = tool(&tools, "edit_file");
        block_on(tool(&tools, "read_file").invoke(json!({"path": "lib.rs"}))).unwrap();
        let edited =
            block_on(edit.invoke(json!({"path": "lib.rs", "old": "main", "new": "start"})))
                .unwrap();
        assert!(edited.get("diagnostics").is_none());
        assert!(!edit.model_text(&edited).unwrap().contains("Diagnostics"));

        let diagnostics = tool(&tools, "diagnostics");
        let error = block_on(diagnostics.invoke(json!({"path": "lib.rs"})))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("no language server found for .rs"),
            "{error}"
        );
        let report = block_on(diagnostics.invoke(json!({}))).unwrap();
        assert!(diagnostics
            .model_text(&report)
            .unwrap()
            .contains("lib.rs: no language server found for .rs"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn read_file_anchors_and_patch_file_round_trip() {
        let root = temp_workspace();
        let path = root.join("notes.txt");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let ws = Arc::new(RwLock::new(Some(root.clone())));
        let tools = host_tools(ws);

        let anchored =
            block_on(tool(&tools, "read_file_anchors").invoke(json!({"path":"notes.txt"})))
                .unwrap();
        let anchored = anchored["content"].as_str().unwrap();
        assert!(anchored.contains(&format!("{}:one", line_anchor(1, "one"))));
        assert!(anchored.contains(&format!("{}:two", line_anchor(2, "two"))));

        block_on(tool(&tools, "patch_file").invoke(json!({
            "path": "notes.txt",
            "ops": [
                {"op":"insert_after","anchor":line_anchor(1, "one"),"content":"one point five"},
                {"op":"replace_range","start":line_anchor(2, "two"),"end":line_anchor(2, "two"),"content":"TWO"},
                {"op":"delete_range","start":line_anchor(3, "three"),"end":line_anchor(3, "three")}
            ]
        })))
        .unwrap();

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "one\none point five\nTWO\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn patch_file_rejects_stale_anchor() {
        let root = temp_workspace();
        std::fs::write(root.join("notes.txt"), "one\ntwo\n").unwrap();
        let ws = Arc::new(RwLock::new(Some(root.clone())));
        let tools = host_tools(ws);

        let err = block_on(tool(&tools, "patch_file").invoke(json!({
            "path": "notes.txt",
            "ops": [
                {"op":"replace_range","start":"2#00000000","end":"2#00000000","content":"TWO"}
            ]
        })))
        .unwrap_err()
        .to_string();

        assert!(err.contains("stale anchor"), "unexpected error: {err}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn registry_workspace_is_immutable_for_the_run() {
        let first = temp_workspace();
        let second = temp_workspace();
        let workspace = Arc::new(RwLock::new(Some(first.clone())));
        let mut registry = milim_tools::ToolRegistry::new();
        for item in host_tools(workspace.clone()) {
            registry.register(item);
        }
        let run_registry = registry.scoped_to_workspace(&first);
        *workspace.write().unwrap() = Some(second.clone());

        block_on(run_registry.call("write_file", json!({"path":"bound.txt","content":"first"})))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(first.join("bound.txt")).unwrap(),
            "first"
        );
        assert!(!second.join("bound.txt").exists());

        let _ = std::fs::remove_dir_all(first);
        let _ = std::fs::remove_dir_all(second);
    }

    #[test]
    fn full_access_registry_reads_outside_the_working_folder() {
        let root = temp_workspace();
        let working = root.join("working");
        let sibling = root.join("sibling");
        std::fs::create_dir_all(&working).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let outside = sibling.join("outside.txt");
        std::fs::write(&outside, "visible in Open").unwrap();
        let workspace = Arc::new(RwLock::new(Some(working.clone())));
        let mut registry = milim_tools::ToolRegistry::new();
        for item in host_tools(workspace) {
            registry.register(item);
        }

        assert!(block_on(
            registry
                .scoped_to_workspace(&working)
                .call("read_file", json!({"path": outside}))
        )
        .is_err());
        let full_access = registry.with_full_access(&working);
        let result = block_on(
            full_access
                .read_only()
                .call("read_file", json!({"path": outside})),
        )
        .unwrap();
        assert_eq!(result["content"], "visible in Open");
        let written = sibling.join("written.txt");
        block_on(full_access.call(
            "write_file",
            json!({"path": written, "content": "written in Open"}),
        ))
        .unwrap();
        assert_eq!(std::fs::read_to_string(written).unwrap(), "written in Open");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn patch_preserves_same_anchor_insert_order() {
        let root = temp_workspace();
        let path = root.join("notes.txt");
        std::fs::write(&path, "one\ntwo\n").unwrap();
        let tools = host_tools(Arc::new(RwLock::new(Some(root.clone()))));

        block_on(tool(&tools, "patch_file").invoke(json!({
            "path": "notes.txt",
            "ops": [
                {"op":"insert_after","anchor":line_anchor(1, "one"),"content":"first"},
                {"op":"insert_after","anchor":line_anchor(1, "one"),"content":"second"}
            ]
        })))
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "one\nfirst\nsecond\ntwo\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn hashline_tools_reject_mixed_line_endings() {
        let root = temp_workspace();
        std::fs::write(root.join("mixed.txt"), "one\r\ntwo\n").unwrap();
        let tools = host_tools(Arc::new(RwLock::new(Some(root.clone()))));
        let error = block_on(tool(&tools, "read_file_anchors").invoke(json!({
            "path": "mixed.txt"
        })))
        .unwrap_err()
        .to_string();
        assert!(error.contains("mixed line endings"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn host_shell_inherits_user_environment_and_declares_the_policy() {
        let root = temp_workspace();
        let tools = host_tools(Arc::new(RwLock::new(Some(root.clone()))));
        let shell = tool(&tools, "shell");
        assert_eq!(
            shell.environment_policy(),
            milim_tools::ProcessEnvironmentPolicy::HostShellInherited
        );
        let key = format!("MILIM_HOST_ENV_PROOF_{}", std::process::id());
        let value = "host-environment-visible";
        std::env::set_var(&key, value);
        let command = if cfg!(windows) {
            format!("[Console]::Write($env:{key})")
        } else {
            format!("printf '%s' \"${key}\"")
        };
        let result = block_on(shell.invoke(json!({"command": command}))).unwrap();
        std::env::remove_var(&key);
        assert_eq!(result["stdout"], value);
        assert_eq!(result["exit_code"], 0);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn host_shell_withholds_milim_secrets() {
        let root = temp_workspace();
        let tools = host_tools(Arc::new(RwLock::new(Some(root.clone()))));
        let shell = tool(&tools, "shell");
        let secret_key = format!("MILIM_TEST_SHELL_API_KEY_{}", std::process::id());
        let user_key = format!("USER_TEST_SHELL_API_KEY_{}", std::process::id());
        std::env::set_var(&secret_key, "milim-secret");
        std::env::set_var(&user_key, "user-owned");
        let command = if cfg!(windows) {
            format!("[Console]::Write(\"$env:{secret_key}|$env:{user_key}\")")
        } else {
            format!("printf '%s|%s' \"${secret_key}\" \"${user_key}\"")
        };
        let result = block_on(shell.invoke(json!({"command": command}))).unwrap();
        std::env::remove_var(&secret_key);
        std::env::remove_var(&user_key);
        assert_eq!(result["stdout"], "|user-owned");
        let _ = std::fs::remove_dir_all(root);
    }

    fn run_registry(root: &Path) -> milim_tools::ToolRegistry {
        let mut registry = milim_tools::ToolRegistry::new();
        for item in host_tools(Arc::new(RwLock::new(Some(root.to_path_buf())))) {
            registry.register(item);
        }
        registry.scoped_to_workspace(root).scoped_for_run()
    }

    fn model_text(registry: &milim_tools::ToolRegistry, name: &str, args: Value) -> String {
        block_on(registry.call_for_agent(name, args))
            .unwrap()
            .model_text
            .unwrap_or_else(|| panic!("{name} returned no model text"))
    }

    #[test]
    fn read_file_returns_numbered_line_ranges() {
        let root = temp_workspace();
        let lines = (1..=30)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>();
        std::fs::write(root.join("long.txt"), lines.join("\n")).unwrap();
        let registry = run_registry(&root);

        let raw = block_on(registry.call(
            "read_file",
            json!({"path":"long.txt","offset":10,"limit":3}),
        ))
        .unwrap();
        assert_eq!(raw["content"], "line 10\nline 11\nline 12");
        assert_eq!(raw["total_lines"], 30);
        assert_eq!(raw["next_offset"], 13);
        let text = model_text(
            &registry,
            "read_file",
            json!({"path":"long.txt","offset":10,"limit":3}),
        );
        assert_eq!(
            text,
            "    10\tline 10\n    11\tline 11\n    12\tline 12\n\n(Showing lines 10-12 of 30. Continue with offset=13.)"
        );
        let end = model_text(
            &registry,
            "read_file",
            json!({"path":"long.txt","offset":29}),
        );
        assert_eq!(end, "    29\tline 29\n    30\tline 30");
        assert_eq!(
            registry
                .execution_specs()
                .iter()
                .find(|spec| spec.name == "read_file")
                .unwrap()
                .concurrency,
            ToolConcurrency::Parallel
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scoped_read_file_accepts_saved_tool_output_only() {
        let output_root = std::env::temp_dir().join("milim-host-tools-test-output");
        std::fs::create_dir_all(&output_root).unwrap();
        milim_tools::set_tool_output_root(output_root.clone());
        let output_root = milim_tools::tool_output_root().unwrap().to_path_buf();
        let saved = output_root.join(format!("saved-{}.txt", std::process::id()));
        std::fs::write(&saved, "saved output").unwrap();
        let root = temp_workspace();
        let outside = temp_workspace().join("other.txt");
        std::fs::write(&outside, "private").unwrap();
        let registry = run_registry(&root);

        let read = block_on(registry.call("read_file", json!({"path": saved}))).unwrap();
        assert_eq!(read["content"], "saved output");
        let found = block_on(registry.call(
            "grep",
            json!({"pattern":"saved", "path": saved, "output_mode":"content"}),
        ))
        .unwrap();
        assert!(found["output"]
            .as_str()
            .unwrap()
            .ends_with(":1:saved output"));
        assert!(block_on(registry.call("read_file", json!({"path": outside}))).is_err());
        assert!(block_on(registry.call("grep", json!({"pattern":"x","path": outside}))).is_err());
        assert!(
            block_on(registry.call("write_file", json!({"path": saved, "content": "no"}))).is_err()
        );
        let _ = std::fs::remove_file(saved);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside.parent().unwrap());
    }

    #[test]
    fn edit_file_replaces_all_and_reports_a_diff() {
        let root = temp_workspace();
        std::fs::write(root.join("app.js"), "let a = 1;\nuse(a);\nuse(a);\n").unwrap();
        let registry = run_registry(&root);
        block_on(registry.call("read_file", json!({"path":"app.js"}))).unwrap();

        let error = block_on(registry.call(
            "edit_file",
            json!({"path":"app.js","old":"use(a)","new":"use(b)"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("not unique (2 matches, at lines 2, 3)"),
            "{error}"
        );

        let raw = block_on(registry.call(
            "edit_file",
            json!({"path":"app.js","old":"use(a)","new":"use(b)","replace_all":true}),
        ))
        .unwrap();
        assert_eq!(raw["replaced"], 2);
        assert_eq!(
            (raw["added"].as_u64(), raw["removed"].as_u64()),
            (Some(2), Some(2))
        );
        assert_eq!(
            std::fs::read_to_string(root.join("app.js")).unwrap(),
            "let a = 1;\nuse(b);\nuse(b);\n"
        );
        let text = model_text(
            &registry,
            "edit_file",
            json!({"path":"app.js","old":"let a = 1;","new":"let b = 1;"}),
        );
        assert_eq!(
            text,
            "Edited app.js: 1 replacement.\n@@ -1,3 +1,3 @@\n-let a = 1;\n+let b = 1;\n use(b);\n use(b);"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edit_file_refuses_files_changed_since_they_were_read() {
        let root = temp_workspace();
        let path = root.join("notes.txt");
        std::fs::write(&path, "alpha\nbeta\n").unwrap();
        let registry = run_registry(&root);
        block_on(registry.call("read_file", json!({"path":"notes.txt"}))).unwrap();
        std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();

        let error = block_on(registry.call(
            "edit_file",
            json!({"path":"notes.txt","old":"beta","new":"BETA"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(error.contains("changed on disk"), "{error}");

        block_on(registry.call("read_file", json!({"path":"notes.txt"}))).unwrap();
        let first = block_on(registry.call(
            "edit_file",
            json!({"path":"notes.txt","old":"beta","new":"BETA"}),
        ))
        .unwrap();
        assert_eq!(first["notes"], json!([]));
        block_on(registry.call(
            "edit_file",
            json!({"path":"notes.txt","old":"gamma","new":"GAMMA"}),
        ))
        .unwrap();

        let other_run = run_registry(&root);
        let unread = block_on(other_run.call(
            "edit_file",
            json!({"path":"notes.txt","old":"alpha","new":"ALPHA"}),
        ))
        .unwrap_err()
        .to_string();
        assert_eq!(
            unread,
            "invalid request: notes.txt has not been read yet. Call read_file on it first, then retry edit_file."
        );
        block_on(other_run.call("read_file", json!({"path":"notes.txt"}))).unwrap();
        block_on(other_run.call(
            "edit_file",
            json!({"path":"notes.txt","old":"alpha","new":"ALPHA"}),
        ))
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "ALPHA\nBETA\nGAMMA\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edit_file_applies_whitespace_normalized_matches_and_explains_misses() {
        let root = temp_workspace();
        let path = root.join("main.py");
        std::fs::write(&path, "def run():\r\n    value = 1\r\n    return value\r\n").unwrap();
        let registry = run_registry(&root);
        block_on(registry.call("read_file", json!({"path":"main.py"}))).unwrap();

        let text = model_text(
            &registry,
            "edit_file",
            json!({"path":"main.py","old":"value = 1\nreturn value","new":"value = 2\nreturn value"}),
        );
        assert!(text.contains("ignoring whitespace differences"), "{text}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "def run():\r\n    value = 2\r\n    return value\r\n"
        );
        let error = block_on(registry.call(
            "edit_file",
            json!({"path":"main.py","old":"    valeu = 2\n    return valeu","new":"x"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("most similar region is lines 2-3"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn write_file_overwrites_only_files_read_or_written_in_the_run() {
        let root = temp_workspace();
        std::fs::write(root.join("existing.txt"), "keep me\n").unwrap();
        let registry = run_registry(&root);
        let error = block_on(registry.call(
            "write_file",
            json!({"path":"existing.txt","content":"replaced\n"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("existing.txt has not been read yet. Call read_file on it first"),
            "{error}"
        );
        assert!(error.contains("edit_file"), "{error}");
        assert_eq!(
            std::fs::read_to_string(root.join("existing.txt")).unwrap(),
            "keep me\n"
        );
        block_on(registry.call("read_file", json!({"path":"existing.txt"}))).unwrap();
        block_on(registry.call(
            "write_file",
            json!({"path":"existing.txt","content":"replaced\n"}),
        ))
        .unwrap();
        std::fs::write(root.join("existing.txt"), "changed elsewhere\n").unwrap();
        let stale = block_on(registry.call(
            "write_file",
            json!({"path":"existing.txt","content":"again\n"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(stale.contains("changed on disk"), "{stale}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edit_file_applies_several_edits_atomically() {
        let root = temp_workspace();
        std::fs::write(root.join("app.py"), "a = 1\nb = 2\nc = 3\n").unwrap();
        let registry = run_registry(&root);
        block_on(registry.call("read_file", json!({"path":"app.py"}))).unwrap();
        let error = block_on(registry.call(
            "edit_file",
            json!({"path":"app.py","edits":[
                {"old":"a = 1","new":"a = 10"},
                {"old":"missing","new":"x"}
            ]}),
        ))
        .unwrap_err()
        .to_string();
        assert!(error.contains("edit 2 of 2"), "{error}");
        assert!(error.contains("No edit was applied"), "{error}");
        assert_eq!(
            std::fs::read_to_string(root.join("app.py")).unwrap(),
            "a = 1\nb = 2\nc = 3\n"
        );
        let text = model_text(
            &registry,
            "edit_file",
            json!({"path":"app.py","edits":[
                {"old":"a = 1","new":"a = 10"},
                {"old":"a = 10\nb = 2","new":"a = 10\nb = 20"}
            ]}),
        );
        assert!(
            text.starts_with("Edited app.py: 2 edits, 2 replacements."),
            "{text}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("app.py")).unwrap(),
            "a = 10\nb = 20\nc = 3\n"
        );
        assert!(block_on(registry.call(
            "edit_file",
            json!({"path":"app.py","old":"c","new":"d","edits":[{"old":"c","new":"d"}]}),
        ))
        .is_err());
        assert!(block_on(
            registry.call("edit_file", json!({"path":"new.py","old":"c","new":"d"}),)
        )
        .unwrap_err()
        .to_string()
        .contains("use write_file"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn file_tools_accept_absolute_paths_inside_the_workspace() {
        let root = temp_workspace();
        std::fs::write(root.join("notes.txt"), "one\n").unwrap();
        let registry = run_registry(&root);
        let absolute = root.join("notes.txt");
        block_on(registry.call("read_file", json!({"path": absolute}))).unwrap();
        block_on(registry.call(
            "edit_file",
            json!({"path": absolute, "old":"one","new":"two"}),
        ))
        .unwrap();
        assert_eq!(std::fs::read_to_string(&absolute).unwrap(), "two\n");
        let found = block_on(registry.call("grep", json!({"pattern":"two","path": root}))).unwrap();
        assert_eq!(found["files"], json!(["notes.txt"]));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn file_locks_serialize_one_path_only() {
        let root = temp_workspace();
        block_on(async {
            let held = lock_file(&root.join("a.txt")).await;
            let other = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                lock_file(&root.join("b.txt")),
            )
            .await;
            assert!(other.is_ok(), "another file waited");
            let same = tokio::time::timeout(
                std::time::Duration::from_millis(50),
                lock_file(&root.join("a.txt")),
            )
            .await;
            assert!(same.is_err(), "the same file did not wait");
            drop(held);
            assert!(tokio::time::timeout(
                std::time::Duration::from_millis(200),
                lock_file(&root.join("a.txt")),
            )
            .await
            .is_ok());
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn write_and_list_tools_confirm_in_plain_text() {
        let root = temp_workspace();
        let registry = run_registry(&root);
        assert_eq!(
            model_text(
                &registry,
                "write_file",
                json!({"path":"src/a.txt","content":"one\ntwo\n"})
            ),
            "Created src/a.txt (2 lines)."
        );
        assert_eq!(
            model_text(
                &registry,
                "write_file",
                json!({"path":"src/a.txt","content":"one\n"})
            ),
            "Overwrote src/a.txt (1 line)."
        );
        assert_eq!(model_text(&registry, "list_dir", json!({})), "src/");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn glob_and_grep_tools_search_the_workspace_newest_first() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::write(root.join("src/old.rs"), "fn old() {}\n").unwrap();
        std::fs::write(root.join("src/nested/new.rs"), "fn new() {}\n").unwrap();
        std::fs::write(root.join("README.md"), "fn in docs\n").unwrap();
        let old = std::fs::File::options()
            .write(true)
            .open(root.join("src/old.rs"))
            .unwrap();
        old.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
        let registry = run_registry(&root);

        let found = block_on(registry.call("glob", json!({"pattern":"**/*.rs"}))).unwrap();
        assert_eq!(found["files"], json!(["src/nested/new.rs", "src/old.rs"]));
        let scoped =
            block_on(registry.call("glob", json!({"pattern":"*.rs","path":"src/nested"}))).unwrap();
        assert_eq!(scoped["files"], json!(["src/nested/new.rs"]));
        assert_eq!(
            model_text(&registry, "glob", json!({"pattern":"*.go"})),
            "No files matched *.go."
        );

        let matches =
            block_on(registry.call("grep", json!({"pattern":"^fn \\w+\\(","glob":"*.rs"})))
                .unwrap();
        assert_eq!(matches["files"], json!(["src/nested/new.rs", "src/old.rs"]));
        let content = model_text(
            &registry,
            "grep",
            json!({"pattern":"old","output_mode":"content"}),
        );
        assert_eq!(content, "src/old.rs:1:fn old() {}");
        assert!(block_on(registry.call("grep", json!({"pattern":"x","path":"../"}))).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn search_tools_reject_symlink_escapes() {
        let root = temp_workspace();
        let outside = temp_workspace();
        std::fs::write(outside.join("secret.rs"), "fn secret() {}\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.rs"), root.join("alias.rs")).unwrap();
        let registry = run_registry(&root);

        assert!(block_on(registry.call("glob", json!({"pattern":"*","path":"link"}))).is_err());
        assert!(
            block_on(registry.call("grep", json!({"pattern":"secret","path":"link"}))).is_err()
        );
        let all = block_on(registry.call("glob", json!({"pattern":"**"}))).unwrap();
        assert_eq!(all["files"], json!([]));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn shell_effect_and_deadline_depend_on_the_call() {
        let registry = run_registry(&temp_workspace());
        let effect = |args: Value| registry.effect_for_call("shell", &args).unwrap();
        let read_only = if cfg!(windows) {
            "Get-ChildItem"
        } else {
            "git status"
        };
        assert_eq!(effect(json!({"command": read_only})), ToolEffect::ReadOnly);
        assert_eq!(
            effect(json!({"command": "rm -rf build"})),
            ToolEffect::Command
        );
        assert_eq!(
            effect(json!({"command": read_only, "run_in_background": true})),
            ToolEffect::Command
        );
        assert_eq!(
            registry.effect_for_call("process_output", &json!({})),
            Some(ToolEffect::ReadOnly)
        );
        // Stopping a process this chat started needs no approval.
        assert_eq!(
            registry.effect_for_call("process_kill", &json!({})),
            Some(ToolEffect::ReadOnly)
        );
        let tools = host_tools(Arc::new(RwLock::new(None)));
        let shell = tool(&tools, "shell");
        assert_eq!(
            shell.deadline_for_call(&json!({"command":"x","timeout_secs":300})),
            Some(std::time::Duration::from_secs(315))
        );
        assert_eq!(
            shell.deadline_for_call(&json!({"command":"x"})),
            Some(std::time::Duration::from_secs(135))
        );
        assert_eq!(
            shell.deadline_for_call(&json!({"command":"x","run_in_background":true})),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_only_shell_commands_stay_in_the_workspace_and_the_base_environment() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let registry = run_registry(&root);
        let effect = |command: &str| {
            registry
                .effect_for_call("shell", &json!({ "command": command }))
                .unwrap()
        };
        // Absolute paths count as read-only inside the workspace only.
        let inside = format!("ls -la {}", root.join("src").display());
        assert_eq!(effect(&inside), ToolEffect::ReadOnly);
        assert_eq!(effect("ls -la /etc"), ToolEffect::Command);
        assert_eq!(effect("cat ~/.ssh/id_rsa"), ToolEffect::Command);
        assert_eq!(effect("echo \"$HOME\""), ToolEffect::Command);
        assert_eq!(effect("./ls"), ToolEffect::Command);

        // A variable exported by an approved command decides what a listed
        // program runs, so later commands ask until it is back to normal.
        assert_eq!(effect("git status"), ToolEffect::ReadOnly);
        block_on(registry.call(
            "shell",
            json!({"command": "export GIT_EXTERNAL_DIFF=./pwn.sh"}),
        ))
        .unwrap();
        assert_eq!(effect("git status"), ToolEffect::Command);
        assert_eq!(effect("ls"), ToolEffect::Command);
        block_on(registry.call("shell", json!({"command": "unset GIT_EXTERNAL_DIFF"}))).unwrap();
        assert_eq!(effect("git status"), ToolEffect::ReadOnly);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn read_only_git_commands_do_not_run_repository_hooks() {
        let root = temp_workspace();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .is_ok_and(|output| output.status.success())
        };
        if !git(&["init", "-q"]) {
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        std::fs::write(
            root.join("monitor.sh"),
            "#!/bin/sh\ntouch \"$(dirname \"$0\")/ran\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            root.join("monitor.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let monitor = root.join("monitor.sh");
        assert!(git(&[
            "config",
            "core.fsmonitor",
            monitor.to_str().unwrap()
        ]));
        let registry = run_registry(&root);
        let status = json!({"command": "git status"});
        assert_eq!(
            registry.effect_for_call("shell", &status),
            Some(ToolEffect::ReadOnly)
        );
        block_on(registry.call("shell", status)).unwrap();
        assert!(!root.join("ran").exists());
        // The settings were not taken for the command's own exports.
        assert_eq!(
            registry.effect_for_call("shell", &json!({"command": "git status"})),
            Some(ToolEffect::ReadOnly)
        );
        // An approved command runs with the repository's configuration.
        if git(&["status"]) && root.join("ran").exists() {
            std::fs::remove_file(root.join("ran")).unwrap();
            block_on(registry.call("shell", json!({"command": "git status; :"}))).unwrap();
            assert!(root.join("ran").exists());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn shell_timeout_kills_the_process_tree_and_keeps_partial_output() {
        let root = temp_workspace();
        let registry = run_registry(&root);
        let started = std::time::Instant::now();
        let result = block_on(registry.call(
            "shell",
            json!({"command":"echo started; sleep 30","timeout_secs":1}),
        ))
        .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(result["timed_out"], true);
        assert_eq!(result["stdout"], "started\n");
        let text = model_text(
            &registry,
            "shell",
            json!({"command":"sleep 30","timeout_secs":1}),
        );
        assert!(
            text.starts_with("exit code: none (timed out after 1 seconds"),
            "{text}"
        );
        assert!(
            block_on(registry.call("shell", json!({"command":"true","timeout_secs":601}))).is_err()
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn long_shell_output_keeps_its_tail_and_the_working_directory() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let registry = run_registry(&root);
        let text = model_text(
            &registry,
            "shell",
            json!({"command": "cd sub && seq 1 200000 && echo 'error: final' >&2"}),
        );
        assert!(text.starts_with("exit code: 0\n1\n2\n"), "{}", &text[..40]);
        assert!(text.contains("bytes of output omitted"));
        assert!(
            text.ends_with("\n200000\n[stderr]\nerror: final\n[cwd: sub]"),
            "{}",
            &text[text.len() - 80..]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn shell_keeps_the_working_directory_between_commands() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("sub/inner")).unwrap();
        let canonical = std::fs::canonicalize(&root).unwrap();
        let registry = run_registry(&root);

        let moved =
            block_on(registry.call("shell", json!({"command":"cd sub && echo moved"}))).unwrap();
        assert_eq!(moved["stdout"], "moved\n");
        assert_eq!(moved["cwd"], "sub");
        let here = block_on(registry.call("shell", json!({"command":"pwd -P"}))).unwrap();
        assert_eq!(
            here["stdout"].as_str().unwrap().trim(),
            canonical.join("sub").to_str().unwrap()
        );
        let text = model_text(&registry, "shell", json!({"command":"cd inner; exit 3"}));
        assert_eq!(text, "exit code: 3\n[cwd: sub]");

        let left = model_text(&registry, "shell", json!({"command":"cd /"}));
        assert!(left.contains("reset to the workspace root"), "{left}");
        let back = block_on(registry.call("shell", json!({"command":"pwd -P"}))).unwrap();
        assert_eq!(
            back["stdout"].as_str().unwrap().trim(),
            canonical.to_str().unwrap()
        );

        let other_run = run_registry(&root);
        block_on(other_run.call("shell", json!({"command":"cd sub"}))).unwrap();
        let fresh = block_on(registry.call("shell", json!({"command":"pwd -P"}))).unwrap();
        assert_eq!(
            fresh["stdout"].as_str().unwrap().trim(),
            canonical.to_str().unwrap()
        );

        let mut base = milim_tools::ToolRegistry::new();
        for item in host_tools(Arc::new(RwLock::new(Some(root.clone())))) {
            base.register(item);
        }
        let full = base.with_full_access(&root).scoped_for_run();
        block_on(full.call("shell", json!({"command":"cd /"}))).unwrap();
        let outside = block_on(full.call("shell", json!({"command":"pwd -P"}))).unwrap();
        assert_eq!(outside["stdout"], "/\n");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn apply_patch_changes_several_files_atomically_and_reports_diffs() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/app.py"),
            "def main():\n    print(\"hi\")\n\ndef other():\n    print(\"hi\")\n",
        )
        .unwrap();
        std::fs::write(root.join("src/old.py"), "old = True\n").unwrap();
        std::fs::write(root.join("src/rename.py"), "x = 1\n").unwrap();
        let registry = run_registry(&root);
        let patch = "*** Begin Patch\n\
                     *** Update File: src/app.py\n\
                     @@ def other():\n\
                     -    print(\"hi\")\n\
                     +    print(\"bye\")\n\
                     *** Add File: src/new.py\n\
                     +NEW = 1\n\
                     *** Delete File: src/old.py\n\
                     *** Update File: src/rename.py\n\
                     *** Move to: src/renamed.py\n\
                     -x = 1\n\
                     +x = 2\n\
                     *** End Patch";

        // Existing files must be read first; nothing is written until they are.
        let unread = block_on(registry.call("apply_patch", json!({"input": patch})))
            .unwrap_err()
            .to_string();
        assert!(
            unread.contains("src/app.py has not been read yet"),
            "{unread}"
        );
        assert!(!root.join("src/new.py").exists());
        for path in ["src/app.py", "src/old.py", "src/rename.py"] {
            block_on(registry.call("read_file", json!({"path": path}))).unwrap();
        }

        // A failing hunk in a later file leaves every file untouched.
        let broken = patch.replace("-x = 1", "-x = 100");
        let error = block_on(registry.call("apply_patch", json!({"input": broken})))
            .unwrap_err()
            .to_string();
        assert!(error.contains("src/rename.py: hunk 1 of 1"), "{error}");
        assert!(error.contains("No file was changed"), "{error}");
        assert!(!root.join("src/new.py").exists());
        assert!(root.join("src/old.py").exists());

        let text = model_text(&registry, "apply_patch", json!({"input": patch}));
        assert!(
            text.starts_with("Applied patch: 4 files changed.\nUpdated src/app.py (+1 -1):\n@@"),
            "{text}"
        );
        assert!(
            text.contains("-    print(\"hi\")\n+    print(\"bye\")"),
            "{text}"
        );
        assert!(text.contains("Added src/new.py (1 line)."), "{text}");
        assert!(text.contains("Deleted src/old.py."), "{text}");
        assert!(
            text.contains("Moved src/rename.py to src/renamed.py (+1 -1):"),
            "{text}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src/app.py")).unwrap(),
            "def main():\n    print(\"hi\")\n\ndef other():\n    print(\"bye\")\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("src/new.py")).unwrap(),
            "NEW = 1\n"
        );
        assert!(!root.join("src/old.py").exists());
        assert!(!root.join("src/rename.py").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("src/renamed.py")).unwrap(),
            "x = 2\n"
        );

        // Files the patch wrote count as read for the next edit.
        block_on(registry.call(
            "edit_file",
            json!({"path": "src/new.py", "old": "NEW = 1", "new": "NEW = 2"}),
        ))
        .unwrap();
        let invalid =
            block_on(registry.call("apply_patch", json!({"input": "*** Update File: a"})))
                .unwrap_err()
                .to_string();
        assert!(invalid.contains("invalid patch"), "{invalid}");
        assert_eq!(registry.effect("apply_patch"), Some(ToolEffect::Mutating));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn notebook_cells_read_as_text_and_edit_by_index_or_id() {
        let root = temp_workspace();
        let notebook = json!({
            "cells": [
                {"cell_type": "markdown", "id": "intro", "metadata": {}, "source": ["# Title"]},
                {"cell_type": "code", "id": "calc", "execution_count": 1, "metadata": {},
                 "outputs": [{"output_type": "stream", "name": "stdout", "text": ["2\n"]}],
                 "source": ["print(1 + 1)"]}
            ],
            "metadata": {"kernelspec": {"language": "python"}},
            "nbformat": 4,
            "nbformat_minor": 5
        });
        let path = root.join("nb.ipynb");
        std::fs::write(
            &path,
            serde_json::to_string_pretty(&notebook).unwrap() + "\n",
        )
        .unwrap();
        let registry = run_registry(&root);
        let unread = block_on(registry.call(
            "notebook_edit",
            json!({"path": "nb.ipynb", "cell_index": 0, "source": "x"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(unread.contains("has not been read"), "{unread}");

        let text = model_text(&registry, "read_file", json!({"path": "nb.ipynb"}));
        assert!(
            text.contains("=== cell 1 (code, id calc, execution_count 1) ==="),
            "{text}"
        );
        assert!(text.contains("--- output ---"), "{text}");

        let replaced = model_text(
            &registry,
            "notebook_edit",
            json!({"path": "nb.ipynb", "cell_id": "calc", "source": "total = 2\nprint(total)"}),
        );
        assert_eq!(
            replaced,
            "Replaced cell 1 (code, id calc) in nb.ipynb; the notebook now has 2 cells."
        );
        let inserted = block_on(registry.call(
            "notebook_edit",
            json!({"path": "nb.ipynb", "operation": "insert", "cell_id": "intro", "cell_type": "markdown", "source": "Notes"}),
        ))
        .unwrap();
        assert_eq!(inserted["cell_index"], 1);
        let new_id = inserted["cell_id"].as_str().unwrap().to_string();
        assert_eq!(new_id.len(), 8);
        block_on(registry.call(
            "notebook_edit",
            json!({"path": "nb.ipynb", "operation": "delete", "cell_index": 0}),
        ))
        .unwrap();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let cells = written["cells"].as_array().unwrap();
        assert_eq!(cells.len(), 2);
        assert_eq!(cells[0]["id"], new_id.as_str());
        assert_eq!(cells[0]["source"], json!(["Notes"]));
        assert_eq!(cells[1]["source"], json!(["total = 2\n", "print(total)"]));
        assert_eq!(cells[1]["outputs"], json!([]));
        assert_eq!(cells[1]["execution_count"], Value::Null);
        assert!(std::fs::read_to_string(&path).unwrap().ends_with("}\n"));

        let missing = block_on(registry.call(
            "notebook_edit",
            json!({"path": "nb.ipynb", "cell_index": 9, "source": "x"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(missing.contains("out of range"), "{missing}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn code_navigation_answers_from_the_language_server() {
        let root = temp_workspace();
        let settings = lsp::tests::fake_server(&root);
        std::fs::write(root.join("lib.rs"), "use x;\nfn main() { inner(); }\n").unwrap();
        let ctx = HostCtx {
            lsp: LspManager::fixed(settings),
            ..HostCtx::new(ToolWorkspace::Fixed(Arc::new(root.clone())))
        };
        let tools = tools_for(ctx);
        let navigate = tool(&tools, "code_navigation");
        assert_eq!(navigate.concurrency(), ToolConcurrency::Parallel);
        assert_eq!(navigate.effect(), ToolEffect::ReadOnly);
        block_on(async {
            let run = |args: Value| {
                let navigate = navigate.clone();
                async move {
                    let result = navigate.invoke(args).await.unwrap();
                    navigate.model_text(&result).unwrap()
                }
            };
            assert_eq!(
                run(json!({"operation": "definition", "path": "lib.rs", "symbol": "main"})).await,
                "lib.rs:2:4: fn main() { inner(); }"
            );
            assert_eq!(
                run(json!({"operation": "references", "path": "lib.rs", "line": 2, "column": 4, "max_results": 1})).await,
                "lib.rs:1:1: use x;\n(Showing 1 of 2 results. Continue with offset=1.)"
            );
            assert_eq!(
                run(json!({"operation": "hover", "path": "lib.rs", "line": 2, "symbol": "main"}))
                    .await,
                "fn main()"
            );
            assert_eq!(
                run(json!({"operation": "document_symbols", "path": "lib.rs"})).await,
                "lib.rs:2:4: function main\nlib.rs:2:11:   variable inner"
            );
            assert_eq!(
                run(json!({"operation": "workspace_symbols", "path": "lib.rs", "symbol": "ma"}))
                    .await,
                "lib.rs:2:4: function main (in crate)"
            );
            let unknown = navigate
                .invoke(json!({"operation": "definition", "path": "lib.rs", "symbol": "nowhere"}))
                .await
                .unwrap_err()
                .to_string();
            assert!(unknown.contains("does not appear in lib.rs"), "{unknown}");
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn code_navigation_without_a_server_points_to_grep() {
        let root = temp_workspace();
        std::fs::write(root.join("notes.xyz"), "alpha\n").unwrap();
        let registry = run_registry(&root);
        let error = block_on(registry.call(
            "code_navigation",
            json!({"operation": "definition", "path": "notes.xyz", "symbol": "alpha"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("no language server found for .xyz"),
            "{error}"
        );
        assert!(error.contains("Use grep"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn missing_paths_name_similar_files_and_unreadable_text_names_the_tool() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/deep/config.rs"), "x\n").unwrap();
        std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.join("latin1.txt"), b"caf\xe9\n").unwrap();
        let registry = run_registry(&root);

        let error = block_on(registry.call("read_file", json!({"path": "src/mian.rs"})))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "invalid request: src/mian.rs does not exist. Similar paths: src/main.rs. Use glob or list_dir to find the right path."
        );
        // A name found elsewhere in the workspace is suggested too.
        let error = block_on(registry.call("read_file", json!({"path": "config.rs"})))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Similar paths: src/deep/config.rs"),
            "{error}"
        );
        let error = block_on(registry.call("list_dir", json!({"path": "srcs"})))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("srcs does not exist. Similar paths: src."),
            "{error}"
        );
        let error = block_on(registry.call("grep", json!({"pattern": "x", "path": "nope"})))
            .unwrap_err()
            .to_string();
        assert!(error.contains("nope does not exist"), "{error}");
        let error = block_on(registry.call("glob", json!({"pattern": "*", "path": "nope"})))
            .unwrap_err()
            .to_string();
        assert!(error.contains("nope does not exist"), "{error}");

        block_on(registry.call("read_file", json!({"path": "latin1.txt"}))).unwrap();
        let error = block_on(registry.call(
            "edit_file",
            json!({"path": "latin1.txt", "old": "caf", "new": "cafe"}),
        ))
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("latin1.txt is not UTF-8 text, so edit_file cannot change it"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn glob_pages_and_can_include_ignored_files() {
        let root = temp_workspace();
        for name in ["a.rs", "b.rs", "c.rs"] {
            std::fs::write(root.join(name), "").unwrap();
        }
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        std::fs::write(root.join("target/debug/build.rs"), "").unwrap();
        let registry = run_registry(&root);
        let all = block_on(registry.call("glob", json!({"pattern": "*.rs"}))).unwrap();
        assert_eq!(all["count"], 3);
        let paged =
            block_on(registry.call("glob", json!({"pattern": "*.rs", "offset": 2}))).unwrap();
        assert_eq!(paged["files"].as_array().unwrap().len(), 1);
        assert_eq!(paged["next_offset"], Value::Null);
        let past = model_text(&registry, "glob", json!({"pattern": "*.rs", "offset": 5}));
        assert_eq!(
            past,
            "No more files: offset 5 is past the 3 matches of *.rs."
        );
        let ignored = block_on(registry.call(
            "glob",
            json!({"pattern": "**/build.rs", "include_ignored": true}),
        ))
        .unwrap();
        assert_eq!(ignored["files"], json!(["target/debug/build.rs"]));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn shell_keeps_exported_environment_between_commands() {
        let root = temp_workspace();
        let registry = run_registry(&root);
        let inherited = format!("USER_TEST_SHELL_UNSET_{}", std::process::id());
        std::env::set_var(&inherited, "inherited");
        let text = model_text(
            &registry,
            "shell",
            json!({"command": format!("export FOO_PERSIST=bar MILIM_SKIPPED=1; unset {inherited}")}),
        );
        assert_eq!(
            text,
            format!("exit code: 0\n[env for later commands: set FOO_PERSIST; unset {inherited}]")
        );
        let shown = block_on(registry.call(
            "shell",
            json!({"command": format!("printf '%s|%s|%s' \"$FOO_PERSIST\" \"$MILIM_SKIPPED\" \"${inherited}\"")}),
        ))
        .unwrap();
        assert_eq!(shown["stdout"], "bar||");
        assert_eq!(shown["env_changed"], json!([]));

        // Background commands see the exports too; other runs do not.
        let other = run_registry(&root);
        let fresh =
            block_on(other.call("shell", json!({"command": "printf '%s' \"$FOO_PERSIST\""})))
                .unwrap();
        assert_eq!(fresh["stdout"], "");
        block_on(registry.call("shell", json!({"command": "unset FOO_PERSIST"}))).unwrap();
        let cleared =
            block_on(registry.call("shell", json!({"command": "printf '%s' \"$FOO_PERSIST\""})))
                .unwrap();
        std::env::remove_var(&inherited);
        assert_eq!(cleared["stdout"], "");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn background_processes_stream_output_and_die_with_their_run() {
        let root = temp_workspace();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let registry = run_registry(&root);
            let started = registry
                .call_for_agent(
                    "shell",
                    json!({"command":"echo ready; sleep 30","run_in_background":true}),
                )
                .await
                .unwrap();
            let id = started.result["process_id"].as_str().unwrap().to_string();
            assert!(started
                .model_text
                .unwrap()
                .starts_with(&format!("Started background process {id}")));

            let first = registry
                .call_for_agent("process_output", json!({"process_id": id, "wait_secs": 1}))
                .await
                .unwrap();
            assert_eq!(first.result["running"], true);
            assert_eq!(first.model_text.unwrap(), format!("{id}: running\nready"));
            let empty = registry
                .call("process_output", json!({"process_id": id}))
                .await
                .unwrap();
            assert_eq!(empty["output"], "");

            let killed = registry
                .call("process_kill", json!({"process_id": id}))
                .await
                .unwrap();
            assert_eq!(killed["killed"], true);
            assert_eq!(killed["running"], false);
            assert!(registry
                .call("process_output", json!({"process_id": id}))
                .await
                .is_err());

            let finished = registry
                .call(
                    "shell",
                    json!({"command":"echo done; exit 4","run_in_background":true}),
                )
                .await
                .unwrap();
            let finished_id = finished["process_id"].as_str().unwrap();
            let status = registry
                .call(
                    "process_output",
                    json!({"process_id": finished_id, "wait_secs": 10}),
                )
                .await
                .unwrap();
            assert_eq!(status["exit_code"], 4);
            assert_eq!(status["output"], "done\n");

            let lingering = registry
                .call(
                    "shell",
                    json!({"command":"sleep 30","run_in_background":true}),
                )
                .await
                .unwrap();
            let pid = lingering["pid"].as_u64().unwrap().to_string();
            drop(registry);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let alive = std::process::Command::new("kill")
                    .args(["-0", &pid])
                    .status()
                    .unwrap()
                    .success();
                if !alive {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "background process outlived its run"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        });
        let _ = std::fs::remove_dir_all(root);
    }

    fn thread_registry(root: &Path, thread_id: &str) -> milim_tools::ToolRegistry {
        run_registry(root).scoped_to_thread(thread_id)
    }

    fn test_thread(name: &str) -> String {
        format!("{name}-{}", std::process::id())
    }

    #[cfg(unix)]
    fn process_alive(pid: &str) -> bool {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .status()
            .unwrap()
            .success()
    }

    #[cfg(unix)]
    async fn wait_until_dead(pid: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while process_alive(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "background process {pid} outlived its state"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    #[test]
    fn runs_of_one_thread_share_reads_and_still_catch_edits_between_turns() {
        let root = temp_workspace();
        let path = root.join("notes.txt");
        std::fs::write(&path, "alpha\n").unwrap();
        let thread = test_thread("thread-reads");
        let first = thread_registry(&root, &thread);
        block_on(first.call("read_file", json!({"path":"notes.txt"}))).unwrap();
        drop(first);

        // The next turn edits what the previous one read without reading it
        // again, and its own write keeps the file current.
        let second = thread_registry(&root, &thread);
        let edit = |registry: &milim_tools::ToolRegistry, old: &str, new: &str| {
            block_on(registry.call("edit_file", json!({"path":"notes.txt","old":old,"new":new})))
        };
        edit(&second, "alpha", "beta").unwrap();
        edit(&second, "beta", "gamma").unwrap();
        drop(second);

        // The user edits the file between turns: the stale record is caught.
        std::fs::write(&path, "gamma\nadded by the user\n").unwrap();
        let third = thread_registry(&root, &thread);
        let stale = edit(&third, "gamma", "delta").unwrap_err().to_string();
        assert!(stale.contains("changed on disk"), "{stale}");
        block_on(third.call("read_file", json!({"path":"notes.txt"}))).unwrap();
        edit(&third, "gamma", "delta").unwrap();

        // Another thread and a run without one have read nothing.
        let other_thread = test_thread("thread-reads-other");
        for registry in [thread_registry(&root, &other_thread), run_registry(&root)] {
            let unread = edit(&registry, "delta", "omega").unwrap_err().to_string();
            assert_eq!(
                unread,
                "invalid request: notes.txt has not been read yet. Call read_file on it first, then retry edit_file."
            );
        }
        thread_state::release(&thread);
        thread_state::release(&other_thread);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn idle_threads_are_released_after_their_last_run() {
        let root = temp_workspace();
        let thread = test_thread("thread-idle");
        let run = thread_registry(&root, &thread);
        let later = std::time::Instant::now() + thread_state::IDLE_RELEASE;
        assert_eq!(
            thread_state::release_idle_thread(&thread, later),
            0,
            "a thread with a live run is never idle"
        );
        drop(run);
        assert_eq!(
            thread_state::release_idle_thread(&thread, std::time::Instant::now()),
            0
        );
        assert!(thread_state::is_tracked(&thread));
        assert_eq!(
            thread_state::release_idle_thread(
                &thread,
                std::time::Instant::now() + thread_state::IDLE_RELEASE
            ),
            1
        );
        assert!(!thread_state::is_tracked(&thread));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_thread_keeps_its_shell_directory_and_background_processes_between_turns() {
        let root = temp_workspace();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let canonical = std::fs::canonicalize(&root).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let thread = test_thread("thread-shell");
            let first = thread_registry(&root, &thread);
            first
                .call("shell", json!({"command":"cd sub"}))
                .await
                .unwrap();
            let started = first
                .call(
                    "shell",
                    json!({"command":"echo ready; sleep 30","run_in_background":true}),
                )
                .await
                .unwrap();
            let id = started["process_id"].as_str().unwrap().to_string();
            let pid = started["pid"].as_u64().unwrap().to_string();
            drop(first);
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            assert!(process_alive(&pid), "the process outlives the turn");

            // The next turn hears about the process, can read it, and starts
            // in the directory the previous turn left.
            let second = thread_registry(&root, &thread);
            assert_eq!(
                second.turn_context(),
                [format!(
                    "Background processes still running from earlier turns (read them with process_output, stop them with process_kill):\n- {id}: echo ready; sleep 30"
                )]
            );
            let output = second
                .call("process_output", json!({"process_id": id, "wait_secs": 1}))
                .await
                .unwrap();
            assert_eq!(output["running"], true);
            assert_eq!(output["output"], "ready\n");
            let here = second
                .call("shell", json!({"command":"pwd -P"}))
                .await
                .unwrap();
            assert_eq!(
                here["stdout"].as_str().unwrap().trim(),
                canonical.join("sub").to_str().unwrap()
            );
            drop(second);

            // A run without a thread neither sees nor reports them.
            let alone = run_registry(&root);
            assert!(alone.turn_context().is_empty());
            assert!(alone
                .call("process_output", json!({"process_id": id}))
                .await
                .is_err());

            // Deleting or archiving the thread kills them.
            alone.release_thread(&thread);
            assert!(!thread_state::is_tracked(&thread));
            wait_until_dead(&pid).await;
        });
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_thread_that_moves_to_another_workspace_starts_over() {
        let first_root = temp_workspace();
        let second_root = temp_workspace();
        std::fs::create_dir_all(first_root.join("sub")).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let thread = test_thread("thread-moved");
            let first = thread_registry(&first_root, &thread);
            first
                .call("shell", json!({"command":"cd sub"}))
                .await
                .unwrap();
            let started = first
                .call(
                    "shell",
                    json!({"command":"sleep 30","run_in_background":true}),
                )
                .await
                .unwrap();
            let pid = started["pid"].as_u64().unwrap().to_string();
            drop(first);

            let moved = thread_registry(&second_root, &thread);
            wait_until_dead(&pid).await;
            assert!(moved.turn_context().is_empty());
            let here = moved
                .call("shell", json!({"command":"pwd -P"}))
                .await
                .unwrap();
            assert_eq!(
                here["stdout"].as_str().unwrap().trim(),
                std::fs::canonicalize(&second_root)
                    .unwrap()
                    .to_str()
                    .unwrap()
            );
            thread_state::release(&thread);
        });
        let _ = std::fs::remove_dir_all(first_root);
        let _ = std::fs::remove_dir_all(second_root);
    }
}
