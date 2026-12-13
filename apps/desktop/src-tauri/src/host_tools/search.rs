//! `glob` and `grep`: gitignore-aware file discovery and content search.
//!
//! Inside a git repository the file set comes from `git ls-files`, so ignored
//! files stay out; elsewhere a bounded walk skips VCS, dependency, build, and
//! hidden directories. `grep` runs ripgrep when it is installed and falls back
//! to an in-process regex scan over the same file set. Both tools take
//! `include_ignored` to search everything except `.git`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use serde_json::{json, Value};

use milim_core::{Error, Result};
use milim_tools::{Tool, ToolConcurrency, ToolEffect};

use super::{
    arg_str, explain_io, host_tool_scoping, missing_path, optional_arg_str, optional_bool,
    optional_u64, path_description, read_path, root_of, HostCtx, PathDisplay,
};

/// Paths one `glob` call returns.
const MAX_GLOB_RESULTS: usize = 500;
/// Files a directory walk visits before it stops.
const MAX_WALK_FILES: usize = 200_000;
/// Directories a walk outside git never enters (hidden directories are skipped too).
const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build"];
/// Alternatives one brace expression may expand to.
const MAX_ALTERNATIVES: usize = 256;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
const RG_TIMEOUT: Duration = Duration::from_secs(60);
/// Larger files are skipped by `grep`.
const MAX_GREP_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Leading bytes inspected to skip binary files.
const SNIFF_BYTES: usize = 8192;
/// Upper bound on the text of one `grep` reply, within the model's budget.
const MAX_GREP_OUTPUT_BYTES: usize = milim_tools::MODEL_TEXT_BUDGET_BYTES;
/// Upper bound on the lines of one `grep` reply.
const MAX_GREP_OUTPUT_LINES: usize = milim_tools::MODEL_TEXT_BUDGET_LINES;
/// ripgrep output read before the search is cut short.
const MAX_RG_STDOUT: usize = 16 * 1024 * 1024;
const MAX_GIT_STDOUT: usize = 64 * 1024 * 1024;
const DEFAULT_MAX_RESULTS: u64 = 200;
const MAX_MAX_RESULTS: u64 = MAX_GREP_OUTPUT_LINES as u64;
const MAX_CONTEXT: u64 = 10;
const MAX_LINE_CHARS: usize = 2000;

/// A compiled glob supporting `*`, `**`, `?`, `[...]`, and `{a,b}`. Patterns
/// without a `/` match file names at any depth, like ripgrep's `--glob`.
pub(super) struct Glob {
    alternatives: Vec<Vec<Segment>>,
}

#[derive(Debug)]
enum Segment {
    /// `**`: zero or more path components.
    AnyDepth,
    Name(Vec<Token>),
}

#[derive(Debug)]
enum Token {
    Char(char),
    Star,
    Question,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

impl Token {
    fn accepts(&self, c: char) -> bool {
        match self {
            Token::Char(expected) => *expected == c,
            Token::Star | Token::Question => true,
            Token::Class { negated, ranges } => {
                ranges.iter().any(|(low, high)| *low <= c && c <= *high) != *negated
            }
        }
    }
}

impl Glob {
    pub(super) fn new(pattern: &str) -> Result<Self> {
        let pattern = if cfg!(windows) {
            pattern.trim().replace('\\', "/")
        } else {
            pattern.trim().to_string()
        };
        let pattern = pattern.strip_prefix("./").unwrap_or(&pattern);
        if pattern.is_empty() {
            return Err(Error::InvalidRequest(
                "glob pattern must not be empty".into(),
            ));
        }
        Ok(Self {
            alternatives: expand_braces(pattern)
                .iter()
                .map(|alternative| compile(alternative))
                .collect(),
        })
    }

    /// Whether a `/`-separated path relative to the search base matches.
    pub(super) fn matches(&self, path: &str) -> bool {
        let parts = path
            .split('/')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        self.alternatives
            .iter()
            .any(|segments| match_segments(segments, &parts))
    }
}

fn compile(pattern: &str) -> Vec<Segment> {
    let anchored = pattern.trim_start_matches('/');
    let mut segments = Vec::new();
    if !anchored.contains('/') {
        segments.push(Segment::AnyDepth);
    }
    for part in anchored.split('/').filter(|part| !part.is_empty()) {
        if part == "**" {
            if !matches!(segments.last(), Some(Segment::AnyDepth)) {
                segments.push(Segment::AnyDepth);
            }
        } else {
            segments.push(Segment::Name(tokens(part)));
        }
    }
    if anchored.ends_with('/') {
        segments.push(Segment::AnyDepth);
    }
    segments
}

fn tokens(part: &str) -> Vec<Token> {
    let chars = part.chars().collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '*' => {
                while chars.get(index + 1) == Some(&'*') {
                    index += 1;
                }
                out.push(Token::Star);
            }
            '?' => out.push(Token::Question),
            '[' => match class(&chars, index) {
                Some((token, next)) => {
                    out.push(token);
                    index = next;
                    continue;
                }
                None => out.push(Token::Char('[')),
            },
            '\\' if !cfg!(windows) && index + 1 < chars.len() => {
                index += 1;
                out.push(Token::Char(chars[index]));
            }
            c => out.push(Token::Char(c)),
        }
        index += 1;
    }
    out
}

/// Parse `[...]` starting at `open`; `None` leaves an unclosed `[` literal.
fn class(chars: &[char], open: usize) -> Option<(Token, usize)> {
    let mut index = open + 1;
    let negated = matches!(chars.get(index), Some('!' | '^'));
    if negated {
        index += 1;
    }
    let mut ranges = Vec::new();
    let mut first = true;
    while index < chars.len() {
        let c = chars[index];
        if c == ']' && !first {
            return Some((Token::Class { negated, ranges }, index + 1));
        }
        first = false;
        if index + 2 < chars.len() && chars[index + 1] == '-' && chars[index + 2] != ']' {
            ranges.push((c, chars[index + 2]));
            index += 3;
        } else {
            ranges.push((c, c));
            index += 1;
        }
    }
    None
}

fn match_segments(segments: &[Segment], parts: &[&str]) -> bool {
    match segments.split_first() {
        None => parts.is_empty(),
        Some((Segment::AnyDepth, rest)) => {
            (0..=parts.len()).any(|skip| match_segments(rest, &parts[skip..]))
        }
        Some((Segment::Name(tokens), rest)) => parts
            .split_first()
            .is_some_and(|(part, tail)| match_name(tokens, part) && match_segments(rest, tail)),
    }
}

/// Wildcard match of one path component, backtracking to the last `*`.
fn match_name(tokens: &[Token], name: &str) -> bool {
    let chars = name.chars().collect::<Vec<_>>();
    let (mut token, mut position) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while position < chars.len() {
        if let Some(current) = tokens.get(token) {
            if matches!(current, Token::Star) {
                star = Some((token, position));
                token += 1;
                continue;
            }
            if current.accepts(chars[position]) {
                token += 1;
                position += 1;
                continue;
            }
        }
        match star {
            Some((star_token, star_position)) => {
                token = star_token + 1;
                position = star_position + 1;
                star = Some((star_token, star_position + 1));
            }
            None => return false,
        }
    }
    tokens[token..]
        .iter()
        .all(|token| matches!(token, Token::Star))
}

/// Expand the first `{a,b,...}` group (recursively) into separate patterns.
fn expand_braces(pattern: &str) -> Vec<String> {
    let chars = pattern.chars().collect::<Vec<_>>();
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if !cfg!(windows) => index += 1,
            '{' => {
                if let Some((close, commas)) = matching_brace(&chars, index) {
                    if !commas.is_empty() {
                        let prefix = chars[..index].iter().collect::<String>();
                        let suffix = chars[close + 1..].iter().collect::<String>();
                        let bounds = std::iter::once(index)
                            .chain(commas)
                            .chain(std::iter::once(close))
                            .collect::<Vec<_>>();
                        let mut out = Vec::new();
                        for pair in bounds.windows(2) {
                            let alternative =
                                chars[pair[0] + 1..pair[1]].iter().collect::<String>();
                            for expanded in expand_braces(&format!("{prefix}{alternative}{suffix}"))
                            {
                                out.push(expanded);
                                if out.len() >= MAX_ALTERNATIVES {
                                    return out;
                                }
                            }
                        }
                        return out;
                    }
                }
            }
            _ => {}
        }
        index += 1;
    }
    vec![pattern.to_string()]
}

/// The closing brace for `open` and the top-level comma positions inside it.
fn matching_brace(chars: &[char], open: usize) -> Option<(usize, Vec<usize>)> {
    let mut depth = 0;
    let mut commas = Vec::new();
    let mut index = open;
    while index < chars.len() {
        match chars[index] {
            '\\' if !cfg!(windows) => index += 1,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((index, commas));
                }
            }
            ',' if depth == 1 => commas.push(index),
            _ => {}
        }
        index += 1;
    }
    None
}

/// A regular file under the search base.
pub(super) struct Listed {
    /// Path relative to the base, `/`-separated.
    pub(super) rel: String,
    pub(super) path: PathBuf,
    pub(super) modified: SystemTime,
}

/// Every regular file under `base`, honoring `.gitignore` inside a git
/// repository. Symlinks are skipped so results never leave the tree.
pub(super) fn list_files(base: &Path) -> Vec<Listed> {
    listed(
        git_listing(base).unwrap_or_else(|| walk_listing(base, false)),
        base,
    )
}

/// Every regular file under `base`, ignored or not, skipping only `.git`
/// (bounded like the plain walk).
fn list_all_files(base: &Path) -> Vec<Listed> {
    listed(walk_listing(base, true), base)
}

fn listed(rels: Vec<String>, base: &Path) -> Vec<Listed> {
    rels.into_iter()
        .filter_map(|rel| {
            let path = base.join(&rel);
            let metadata = std::fs::symlink_metadata(&path).ok()?;
            metadata.is_file().then(|| Listed {
                modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
                rel,
            })
        })
        .collect()
}

/// Tracked plus untracked-but-not-ignored files, or `None` outside a repository.
fn git_listing(base: &Path) -> Option<Vec<String>> {
    let mut command = helper_command("git");
    command.arg("-C").arg(base).args([
        "ls-files",
        "--cached",
        "--others",
        "--exclude-standard",
        "-z",
    ]);
    let output = run_bounded(command, GIT_TIMEOUT, MAX_GIT_STDOUT).ok()?;
    if !output.status.is_some_and(|status| status.success()) || output.truncated {
        return None;
    }
    let mut rels = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|rel| !rel.is_empty())
        .map(|rel| String::from_utf8_lossy(rel).into_owned())
        .collect::<Vec<_>>();
    rels.sort_unstable();
    rels.dedup();
    Some(rels)
}

/// Files under `base` from a bounded walk that skips VCS, dependency, build,
/// and hidden directories, or with `everything` only `.git`.
fn walk_listing(base: &Path, everything: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut pending = vec![(base.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if kind.is_dir() {
                let skipped = if everything {
                    name == ".git"
                } else {
                    name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str())
                };
                if !skipped {
                    pending.push((entry.path(), rel));
                }
            } else if kind.is_file() {
                out.push(rel);
                if out.len() >= MAX_WALK_FILES {
                    return out;
                }
            }
        }
    }
    out
}

/// The `PATH` searched for helper binaries, resolved once per process.
pub(super) fn helper_search_path() -> &'static OsString {
    static SEARCH_PATH: OnceLock<OsString> = OnceLock::new();
    SEARCH_PATH.get_or_init(|| {
        #[cfg(not(windows))]
        {
            milim_server::cli_search_path()
        }
        #[cfg(windows)]
        {
            std::env::var_os("PATH").unwrap_or_default()
        }
    })
}

pub(super) fn find_helper(program: &str) -> Option<PathBuf> {
    let file = if cfg!(windows) {
        format!("{program}.exe")
    } else {
        program.to_string()
    };
    std::env::split_paths(helper_search_path())
        .map(|dir| dir.join(&file))
        .find(|candidate| candidate.is_file())
}

fn helper_command(program: &str) -> Command {
    let mut command = Command::new(find_helper(program).unwrap_or_else(|| program.into()));
    milim_core::proc::hide_console(&mut command);
    command
}

/// The ripgrep binary, when installed.
fn ripgrep() -> Option<&'static Path> {
    static RIPGREP: OnceLock<Option<PathBuf>> = OnceLock::new();
    RIPGREP.get_or_init(|| find_helper("rg")).as_deref()
}

struct BoundedOutput {
    /// `None` when the process was killed after its output limit.
    status: Option<ExitStatus>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    /// Stdout reached its limit and the pipe was closed early.
    truncated: bool,
}

fn read_limited(mut stream: impl Read, limit: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return (kept, false),
            Ok(count) => {
                let room = limit.saturating_sub(kept.len());
                kept.extend_from_slice(&buffer[..count.min(room)]);
                if count > room {
                    return (kept, true);
                }
            }
        }
    }
}

/// Run a helper with a deadline, keeping at most `max_stdout` bytes of output.
/// Hitting the limit closes the pipe so the helper stops early.
fn run_bounded(
    mut command: Command,
    timeout: Duration,
    max_stdout: usize,
) -> std::result::Result<BoundedOutput, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let stdout = child.stdout.take().ok_or("stdout unavailable")?;
    let stderr = child.stderr.take().ok_or("stderr unavailable")?;
    let stdout = std::thread::spawn(move || read_limited(stdout, max_stdout));
    let stderr = std::thread::spawn(move || read_limited(stderr, 64 * 1024));
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if stdout.is_finished() && Instant::now() < deadline => {
                // The reader stopped at its limit; give the helper a moment to
                // notice the closed pipe, then stop it.
                std::thread::sleep(Duration::from_millis(50));
                if let Ok(Some(status)) = child.try_wait() {
                    break Some(status);
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                timed_out = true;
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let (stdout, truncated) = stdout.join().unwrap_or_default();
    let (stderr, _) = stderr.join().unwrap_or_default();
    if timed_out {
        return Err(format!("timed out after {} seconds", timeout.as_secs()));
    }
    Ok(BoundedOutput {
        status,
        stdout,
        stderr,
        truncated,
    })
}

/// Find files by glob pattern.
pub struct GlobTool {
    pub(super) ctx: HostCtx,
}

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "glob"
    }
    fn description(&self) -> &str {
        "Find files by glob pattern (`*`, `**`, `?`, `[...]`, `{a,b}`). A pattern without `/` matches file names at any depth. Returns paths relative to the working folder, newest first, up to 500 per call; page with offset.\n\
         Use it to locate files by name or extension. Don't use it to search file contents (use grep) or to list one folder (use list_dir).\n\
         Honors .gitignore; set include_ignored to also find ignored files such as build output, dependencies, or .env files.\n\
         Example: {\"pattern\": \"src/**/*.test.ts\"}"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{
            "pattern":{"type":"string","description":"Glob pattern relative to path."},
            "path":{"type":"string","description":format!("Directory to search, default the working folder. {}", path_description(&self.ctx))},
            "offset":{"type":"integer","minimum":0,"description":"Skip this many matches (newest first) to page through long results. Default 0."},
            "include_ignored":{"type":"boolean","description":"Also match files that .gitignore excludes and dependency, build, and hidden directories (only .git is skipped). Default false."}
        },"required":["pattern"],"additionalProperties":false})
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }
    fn model_text(&self, result: &Value) -> Option<String> {
        let files = result.get("files")?.as_array()?;
        let pattern = result.get("pattern")?.as_str()?;
        let count = result["count"].as_u64().unwrap_or(0);
        if files.is_empty() && count > 0 {
            return Some(format!(
                "No more files: offset {} is past the {count} matches of {pattern}.",
                result["offset"]
            ));
        }
        if files.is_empty() {
            return Some(format!("No files matched {pattern}."));
        }
        let mut out = files
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(next) = result["next_offset"].as_u64() {
            let offset = result["offset"].as_u64().unwrap_or(0);
            let _ = write!(
                out,
                "\n(Showing matches {}-{} of {}, newest first. Continue with offset={next}, or narrow the pattern or path.)",
                offset + 1,
                offset + files.len() as u64,
                result["count"]
            );
        }
        Some(out)
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let pattern = arg_str(&args, "pattern")?.to_string();
        let rel = optional_arg_str(&args, "path")?.unwrap_or("");
        let offset = usize::try_from(optional_u64(&args, "offset", 0)?).unwrap_or(usize::MAX);
        let include_ignored = optional_bool(&args, "include_ignored")?;
        let root = root_of(&self.ctx.ws)?;
        // Resolved like read_file and grep, so a link that stays inside the
        // working folder (a pnpm package, say) can be the search directory.
        let base = read_path(&self.ctx.ws, rel)?;
        let shown = if rel.is_empty() { "." } else { rel };
        if !base.exists() {
            return Err(missing_path(&self.ctx, &base, shown, "glob"));
        }
        if !base.is_dir() {
            return Err(Error::InvalidRequest(format!(
                "{shown} is a file, not a directory; pass its directory as path, or read it with read_file"
            )));
        }
        let relative_pattern = relative_to_base(&pattern, &base)?;
        let glob = Glob::new(&relative_pattern)?;
        tokio::task::spawn_blocking(move || {
            let listing = if include_ignored {
                list_all_files(&base)
            } else {
                list_files(&base)
            };
            let mut files = listing
                .into_iter()
                .filter(|file| glob.matches(&file.rel))
                .collect::<Vec<_>>();
            files.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.rel.cmp(&b.rel)));
            let count = files.len();
            let display = PathDisplay::new(&root);
            let page = files
                .iter()
                .skip(offset)
                .take(MAX_GLOB_RESULTS)
                .map(|file| display.show(&file.path))
                .collect::<Vec<_>>();
            let next = offset.saturating_add(page.len());
            let next_offset = (next < count).then_some(next);
            json!({
                "pattern": pattern,
                "files": page,
                "count": count,
                "offset": offset,
                "next_offset": next_offset,
                "truncated": next_offset.is_some(),
            })
        })
        .await
        .map_err(|error| Error::Other(format!("glob task failed: {error}")))
    }
}

/// Accept absolute patterns that point inside the search base.
fn relative_to_base(pattern: &str, base: &Path) -> Result<String> {
    if !Path::new(pattern).is_absolute() {
        return Ok(pattern.to_string());
    }
    let canonical = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    [canonical.as_path(), base]
        .iter()
        .find_map(|prefix| {
            let prefix = prefix.to_string_lossy();
            pattern
                .strip_prefix(prefix.as_ref())
                .filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
                .map(|rest| rest.trim_start_matches(['/', '\\']).to_string())
        })
        .filter(|rest| !rest.is_empty())
        .ok_or_else(|| {
            Error::InvalidRequest(
                "glob patterns are relative to `path`; pass the directory as `path` instead".into(),
            )
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GrepMode {
    Content,
    FilesWithMatches,
    Count,
}

struct GrepRequest {
    pattern: String,
    target: PathBuf,
    target_is_file: bool,
    glob: Option<String>,
    /// File-name globs of the requested `type`; empty searches every type.
    types: Vec<String>,
    case_insensitive: bool,
    /// Matches may span lines.
    multiline: bool,
    /// Also search files that ignore rules exclude.
    include_ignored: bool,
    mode: GrepMode,
    before: usize,
    after: usize,
    /// Leading results (files, or matching lines in content mode) to skip.
    offset: usize,
    max_results: usize,
}

impl GrepRequest {
    fn context(&self) -> bool {
        self.before > 0 || self.after > 0
    }

    /// Whether a found file passes the `type` filter. A file named as the
    /// search target is always searched, like ripgrep does.
    fn type_matches(&self, path: &Path) -> bool {
        if self.types.is_empty() || self.target_is_file {
            return true;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        self.types
            .iter()
            .filter_map(|pattern| Glob::new(pattern).ok())
            .any(|glob| glob.matches(&name))
    }
}

/// File-name globs for a `type` filter: common ripgrep type names, or a bare
/// extension such as `rs` or `.vue`.
fn type_globs(name: &str) -> Result<Vec<String>> {
    let globs: &[&str] = match name
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "rust" | "rs" => &["*.rs"],
        "python" | "py" => &["*.py", "*.pyi"],
        "javascript" | "js" => &["*.js", "*.jsx", "*.mjs", "*.cjs"],
        "typescript" | "ts" => &["*.ts", "*.tsx", "*.mts", "*.cts"],
        "go" => &["*.go"],
        "java" => &["*.java"],
        "kotlin" | "kt" => &["*.kt", "*.kts"],
        "swift" => &["*.swift"],
        "c" => &["*.c", "*.h"],
        "cpp" | "c++" => &["*.cpp", "*.cc", "*.cxx", "*.hpp", "*.hh", "*.hxx", "*.h"],
        "csharp" | "cs" => &["*.cs"],
        "ruby" | "rb" => &["*.rb"],
        "php" => &["*.php"],
        "sh" | "shell" | "bash" => &["*.sh", "*.bash", "*.zsh"],
        "markdown" | "md" => &["*.md", "*.markdown", "*.mdx"],
        "json" => &["*.json", "*.jsonc"],
        "yaml" | "yml" => &["*.yaml", "*.yml"],
        "toml" => &["*.toml"],
        "html" => &["*.html", "*.htm"],
        "css" => &["*.css", "*.scss", "*.sass", "*.less"],
        "sql" => &["*.sql"],
        other => {
            if other.is_empty() || !other.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(Error::InvalidRequest(format!(
                    "unknown type: {name} (use a language such as rust, py, ts, or a file extension)"
                )));
            }
            return Ok(vec![format!("*.{other}")]);
        }
    };
    Ok(globs.iter().map(ToString::to_string).collect())
}

/// One output line of content mode, or the lines of one multi-line match.
#[derive(Debug)]
struct Hit {
    path: PathBuf,
    line: u64,
    text: String,
    matched: bool,
}

impl Hit {
    /// The last line this hit covers.
    fn last_line(&self) -> u64 {
        self.line + self.text.matches('\n').count() as u64
    }
}

#[derive(Debug)]
enum Findings {
    Files(Vec<PathBuf>),
    Counts(Vec<(PathBuf, u64)>),
    Content(Vec<Hit>),
}

/// Search file contents with a regular expression.
pub struct GrepTool {
    pub(super) ctx: HostCtx,
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }
    fn description(&self) -> &str {
        "Search file contents with a regular expression (ripgrep syntax). Honors .gitignore (set include_ignored to search ignored files too) and skips binary files and files over 2 MiB. output_mode: files_with_matches (default, newest first), content (path:line:text, with optional context lines), or count. Filter files with glob and/or type; page through long results with offset.\n\
         Use it to find where text, a call, or a config key appears. Don't use it to find files by name (use glob); for an identifier's definition or real references, code_navigation is more precise when available.\n\
         Patterns match within one line unless multiline is set, which lets `.` and `\\n` span lines (for example `struct Config \\{.*?\\}`).\n\
         Example: {\"pattern\": \"fn \\\\w+_handler\", \"type\": \"rust\", \"output_mode\": \"content\", \"context\": 2}"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{
            "pattern":{"type":"string","description":"Regular expression to search for."},
            "path":{"type":"string","description":format!("File or directory to search, default the working folder. {}", path_description(&self.ctx))},
            "glob":{"type":"string","description":"Only search files matching this glob, e.g. `*.rs` or `src/**/*.ts`."},
            "type":{"type":"string","description":"Only search files of this type: a language (rust, py, js, ts, go, java, c, cpp, md, json, yaml, ...) or a file extension."},
            "case_insensitive":{"type":"boolean","description":"Match case-insensitively. Default false."},
            "include_ignored":{"type":"boolean","description":"Also search files that .gitignore excludes, such as build output and dependencies (only .git is skipped). Default false."},
            "multiline":{"type":"boolean","description":"Let a match span lines: `.` also matches line breaks and the pattern may contain `\\n` (like rg -U --multiline-dotall). A multi-line match is shown as its full lines and counts as one result. Default false."},
            "output_mode":{"type":"string","enum":["content","files_with_matches","count"],"description":"Default files_with_matches."},
            "context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT,"description":"Lines of context before and after each match in content mode (like grep -C). Default 0."},
            "before_context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT,"description":"Lines of context before each match (like grep -B); overrides context."},
            "after_context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT,"description":"Lines of context after each match (like grep -A); overrides context."},
            "offset":{"type":"integer","minimum":0,"description":"Skip this many results (files, or matching lines in content mode) to page through long results. Default 0."},
            "max_results":{"type":"integer","minimum":1,"maximum":MAX_MAX_RESULTS,"description":"Maximum files (or matching lines in content mode) per call. Default 200."}
        },"required":["pattern"],"additionalProperties":false})
    }
    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }
    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }
    fn model_text(&self, result: &Value) -> Option<String> {
        let truncated = result["truncated"].as_bool().unwrap_or(false);
        let mut out = match result.get("mode")?.as_str()? {
            "content" => {
                let output = result.get("output")?.as_str()?;
                if output.is_empty() {
                    "No matches.".to_string()
                } else {
                    output.to_string()
                }
            }
            "count" => {
                let counts = result.get("counts")?.as_array()?;
                if counts.is_empty() {
                    "No matches.".to_string()
                } else {
                    let mut out = String::new();
                    for entry in counts {
                        let _ = writeln!(out, "{}:{}", entry["path"].as_str()?, entry["count"]);
                    }
                    let _ = write!(
                        out,
                        "Total: {} matching lines in {} files",
                        result["total"], result["files"]
                    );
                    out
                }
            }
            _ => {
                let files = result.get("files")?.as_array()?;
                if files.is_empty() {
                    "No matches.".to_string()
                } else {
                    files
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            }
        };
        if let Some(next) = result["next_offset"].as_u64() {
            let _ = write!(
                out,
                "\n(More results exist. Continue with offset={next}, or narrow the pattern, path, glob, or type.)"
            );
        } else if truncated {
            out.push_str("\n(Results were truncated. Narrow the pattern, path, glob, or type.)");
        }
        if result["literal"].as_bool() == Some(true) {
            out.push_str(
                "\n(The pattern is not a valid regex, so it was searched as literal text.)",
            );
        }
        if let Some(path) = result["ignored_path"].as_str() {
            let _ = write!(
                out,
                "\n({path} is ignored by .gitignore, so files in it may have been skipped. Set include_ignored: true to search ignored files.)"
            );
        }
        Some(out)
    }
    host_tool_scoping!();
    async fn invoke(&self, args: Value) -> Result<Value> {
        let pattern = arg_str(&args, "pattern")?;
        if pattern.is_empty() {
            return Err(Error::InvalidRequest("pattern must not be empty".into()));
        }
        let rel = optional_arg_str(&args, "path")?.unwrap_or("");
        let root = root_of(&self.ctx.ws)?;
        // Like read_file, grep may search saved oversized tool output.
        let target = read_path(&self.ctx.ws, rel)?;
        let shown = if rel.is_empty() { "." } else { rel };
        let target_is_file = std::fs::metadata(&target)
            .map_err(|error| explain_io(&self.ctx, error.into(), &target, shown, "grep"))?
            .is_file();
        let mode = match optional_arg_str(&args, "output_mode")?.unwrap_or("files_with_matches") {
            "content" => GrepMode::Content,
            "files_with_matches" => GrepMode::FilesWithMatches,
            "count" => GrepMode::Count,
            other => {
                return Err(Error::InvalidRequest(format!(
                    "unknown output_mode: {other} (use content, files_with_matches, or count)"
                )))
            }
        };
        let context = optional_u64(&args, "context", 0)?;
        let before = optional_u64(&args, "before_context", context)?;
        let after = optional_u64(&args, "after_context", context)?;
        if context.max(before).max(after) > MAX_CONTEXT {
            return Err(Error::InvalidRequest(format!(
                "context lines must be at most {MAX_CONTEXT}"
            )));
        }
        let max_results =
            optional_u64(&args, "max_results", DEFAULT_MAX_RESULTS)?.clamp(1, MAX_MAX_RESULTS);
        let offset = usize::try_from(optional_u64(&args, "offset", 0)?).unwrap_or(usize::MAX);
        let types = optional_arg_str(&args, "type")?
            .filter(|name| !name.trim().is_empty())
            .map(type_globs)
            .transpose()?
            .unwrap_or_default();
        let (search, literal) = search_pattern(pattern);
        let request = GrepRequest {
            pattern: search,
            target,
            target_is_file,
            glob: optional_arg_str(&args, "glob")?
                .filter(|glob| !glob.trim().is_empty())
                .map(ToString::to_string),
            types,
            case_insensitive: optional_bool(&args, "case_insensitive")?,
            multiline: optional_bool(&args, "multiline")?,
            include_ignored: optional_bool(&args, "include_ignored")?,
            mode,
            before: before as usize,
            after: after as usize,
            offset,
            max_results: max_results as usize,
        };
        let result = tokio::task::spawn_blocking(move || {
            let searched = match ripgrep() {
                Some(rg) => grep_ripgrep(rg, &request)?.map(|found| (found, "ripgrep")),
                None => None,
            };
            let (found, engine) = match searched {
                Some(searched) => searched,
                None => (grep_builtin(&request)?, "builtin"),
            };
            let display = PathDisplay::new(&root);
            let mut result = render_findings(found, &request, &display, engine);
            // An empty search of an ignored directory is easy to misread as
            // "the text is not there".
            if found_nothing(&result)
                && request.offset == 0
                && !request.include_ignored
                && !request.target_is_file
                && git_ignores(&request.target)
            {
                result["ignored_path"] = json!(display.show(&request.target));
            }
            Ok::<_, Error>(result)
        })
        .await
        .map_err(|error| Error::Other(format!("grep task failed: {error}")))??;
        Ok(mark_literal(result, literal))
    }
}

/// The regex to search for, and whether `pattern` was escaped. Models often
/// pass code verbatim (`return { status:`); ripgrep's default engine shares
/// this regex syntax, so a pattern that does not parse is searched as literal
/// text instead of failing the call.
fn search_pattern(pattern: &str) -> (String, bool) {
    match regex::Regex::new(pattern) {
        Ok(_) => (pattern.to_string(), false),
        Err(_) => (regex::escape(pattern), true),
    }
}

/// Whether a rendered `grep` result has no match at all.
fn found_nothing(result: &Value) -> bool {
    ["files", "counts"]
        .iter()
        .any(|key| result[key].as_array().is_some_and(Vec::is_empty))
        || result["output"].as_str() == Some("")
}

/// Whether git ignores the directory `dir` or one above it. `false` outside
/// a repository and when git is unavailable. The question is asked from
/// inside `dir`, so the root of a repository nested in an ignored folder of
/// another one (a git worktree, say) does not count as ignored.
fn git_ignores(dir: &Path) -> bool {
    let mut command = helper_command("git");
    command
        .arg("-C")
        .arg(dir)
        .args(["check-ignore", "--quiet", "--", "."]);
    run_bounded(command, GIT_TIMEOUT, 1024)
        .is_ok_and(|output| output.status.is_some_and(|status| status.code() == Some(0)))
}

fn mark_literal(mut result: Value, literal: bool) -> Value {
    if literal {
        result["literal"] = Value::Bool(true);
    }
    result
}

/// Search with ripgrep. `Ok(None)` means ripgrep could not start.
fn grep_ripgrep(rg: &Path, request: &GrepRequest) -> Result<Option<(Findings, bool)>> {
    let mut command = Command::new(rg);
    milim_core::proc::hide_console(&mut command);
    command
        .env_remove("RIPGREP_CONFIG_PATH")
        .args([
            "--no-config",
            "--no-messages",
            "--color",
            "never",
            "--hidden",
            "--max-filesize",
            "2M",
        ])
        .arg(if request.case_insensitive {
            "--ignore-case"
        } else {
            "--case-sensitive"
        });
    if request.multiline {
        command.args(["--multiline", "--multiline-dotall"]);
    }
    if request.include_ignored {
        command.arg("--no-ignore");
    }
    if let Some(dir) = request.target.parent().filter(|_| request.target_is_file) {
        command.current_dir(dir);
    } else {
        command.current_dir(&request.target);
    }
    if let Some(glob) = &request.glob {
        command.arg("--glob").arg(glob);
    } else {
        // With a glob as well, the type is applied to the results instead:
        // ripgrep would accept a file matching either.
        for pattern in &request.types {
            command.arg("--glob").arg(pattern);
        }
    }
    // Later globs take precedence, so this exclusion stays last.
    command.args(["--glob", "!.git"]);
    match request.mode {
        GrepMode::FilesWithMatches => {
            command.args(["--files-with-matches", "--null"]);
        }
        GrepMode::Count => {
            command.args(["--count", "--null", "--sort", "path"]);
        }
        GrepMode::Content => {
            command.args(["--json", "--sort", "path"]);
            if request.before > 0 {
                command
                    .arg("--before-context")
                    .arg(request.before.to_string());
            }
            if request.after > 0 {
                command
                    .arg("--after-context")
                    .arg(request.after.to_string());
            }
        }
    }
    command
        .arg("--regexp")
        .arg(&request.pattern)
        .arg("--")
        .arg(&request.target);
    let output = match run_bounded(command, RG_TIMEOUT, MAX_RG_STDOUT) {
        Ok(output) => output,
        Err(error) if error.starts_with("timed out") => {
            return Err(Error::Other(format!("grep {error}")));
        }
        Err(_) => return Ok(None),
    };
    let failed = match output.status {
        Some(status) => !matches!(status.code(), Some(0 | 1)),
        None => !output.truncated,
    };
    if failed && output.stdout.is_empty() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(Error::InvalidRequest(format!(
            "grep failed: {}",
            message.trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let findings = match request.mode {
        GrepMode::FilesWithMatches => Findings::Files(
            stdout
                .split('\0')
                .map(|path| path.trim_matches('\n'))
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .filter(|path| request.type_matches(path))
                .collect(),
        ),
        GrepMode::Count => Findings::Counts(
            stdout
                .lines()
                .filter_map(|line| {
                    let (path, count) = line.split_once('\0')?;
                    Some((PathBuf::from(path), count.trim().parse().ok()?))
                })
                .filter(|(path, _)| request.type_matches(path))
                .collect(),
        ),
        GrepMode::Content => {
            let events = stdout
                .lines()
                .filter_map(|line| {
                    let event: Value = serde_json::from_str(line).ok()?;
                    let matched = match event["type"].as_str()? {
                        "match" => true,
                        "context" => false,
                        _ => return None,
                    };
                    let data = &event["data"];
                    let text = data["lines"]["text"].as_str()?;
                    Some(Hit {
                        path: PathBuf::from(data["path"]["text"].as_str()?),
                        line: data["line_number"].as_u64()?,
                        text: text.trim_end_matches(['\n', '\r']).to_string(),
                        matched,
                    })
                })
                .filter(|hit| request.type_matches(&hit.path));
            // Some ripgrep versions emit adjacent matches separately. Match
            // multiline_ranges so both engines paginate the same blocks.
            let mut hits: Vec<Hit> = Vec::new();
            let mut next_line = 0;
            for hit in events {
                if request.multiline && hit.matched {
                    let touching = hit.line == next_line;
                    next_line = hit.last_line() + 1;
                    if let Some(last) = hits
                        .last_mut()
                        .filter(|last| touching && last.matched && last.path == hit.path)
                    {
                        last.text.push('\n');
                        last.text.push_str(&hit.text);
                        continue;
                    }
                }
                hits.push(hit);
            }
            Findings::Content(hits)
        }
    };
    Ok(Some((findings, output.truncated)))
}

/// Search in-process over the `glob` file set.
fn grep_builtin(request: &GrepRequest) -> Result<(Findings, bool)> {
    let regex = regex::RegexBuilder::new(&request.pattern)
        .case_insensitive(request.case_insensitive)
        .multi_line(request.multiline)
        .dot_matches_new_line(request.multiline)
        .build()
        .map_err(|error| Error::InvalidRequest(format!("invalid regex: {error}")))?;
    let filter = request.glob.as_deref().map(Glob::new).transpose()?;
    let mut files = if request.target_is_file {
        vec![request.target.clone()]
    } else {
        let listing = if request.include_ignored {
            list_all_files(&request.target)
        } else {
            list_files(&request.target)
        };
        let mut listed = listing
            .into_iter()
            .filter(|file| filter.as_ref().is_none_or(|glob| glob.matches(&file.rel)))
            .filter(|file| request.type_matches(&file.path))
            .collect::<Vec<_>>();
        listed.sort_by(|a, b| a.rel.cmp(&b.rel));
        listed.into_iter().map(|file| file.path).collect()
    };
    files.retain(|path| {
        std::fs::metadata(path).is_ok_and(|metadata| metadata.len() <= MAX_GREP_FILE_BYTES)
    });

    let mut matched_files = Vec::new();
    let mut counts = Vec::new();
    let mut hits = Vec::new();
    let mut matched_lines = 0;
    for path in files {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let body = text.strip_suffix('\n').unwrap_or(&text);
        let lines = body
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect::<Vec<_>>();
        // The first and last line of each match. A multi-line search matches
        // the whole file, merging matches whose lines touch, as ripgrep does.
        let ranges = if request.multiline {
            multiline_ranges(&regex, body)
        } else {
            lines
                .iter()
                .enumerate()
                .filter(|(_, line)| regex.is_match(line))
                .map(|(index, _)| (index, index))
                .collect()
        };
        match request.mode {
            GrepMode::FilesWithMatches => {
                if !ranges.is_empty() {
                    matched_files.push(path);
                }
            }
            GrepMode::Count => {
                let count = if request.multiline {
                    multiline_count(&regex, body)
                } else {
                    ranges.len()
                };
                if count > 0 {
                    counts.push((path, count as u64));
                }
            }
            GrepMode::Content => {
                let mut next = 0;
                for (position, (first, last)) in ranges.iter().copied().enumerate() {
                    let start = first.saturating_sub(request.before).max(next);
                    let end = (last + request.after + 1).min(lines.len());
                    let end = ranges
                        .get(position + 1)
                        .map(|(following, _)| end.min(*following))
                        .unwrap_or(end);
                    let context = |line: usize| Hit {
                        path: path.clone(),
                        line: line as u64 + 1,
                        text: lines[line].to_string(),
                        matched: false,
                    };
                    hits.extend((start..first).map(context));
                    hits.push(Hit {
                        path: path.clone(),
                        line: first as u64 + 1,
                        text: lines[first..=last].join("\n"),
                        matched: true,
                    });
                    hits.extend((last + 1..end).map(context));
                    next = end;
                    matched_lines += 1;
                }
                if matched_lines > request.offset.saturating_add(request.max_results) {
                    return Ok((Findings::Content(hits), false));
                }
            }
        }
    }
    Ok((
        match request.mode {
            GrepMode::FilesWithMatches => Findings::Files(matched_files),
            GrepMode::Count => Findings::Counts(counts),
            GrepMode::Content => Findings::Content(hits),
        },
        false,
    ))
}

/// The 0-based line of each byte where a line starts in `body`.
fn line_starts(body: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(body.match_indices('\n').map(|(index, _)| index + 1))
        .collect()
}

/// The first and last line of every match of `regex` in `body`, merged when
/// one match starts on or right after the line another ends on.
fn multiline_ranges(regex: &regex::Regex, body: &str) -> Vec<(usize, usize)> {
    let starts = line_starts(body);
    let line_of = |byte: usize| starts.partition_point(|start| *start <= byte) - 1;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for found in regex.find_iter(body) {
        let first = line_of(found.start());
        let last = line_of(found.end().saturating_sub(1).max(found.start()));
        match ranges.last_mut() {
            Some(range) if first <= range.1 + 1 => range.1 = range.1.max(last),
            _ => ranges.push((first, last)),
        }
    }
    ranges
}

/// ripgrep's `--count` for a multi-line search: the lines a match starts on.
fn multiline_count(regex: &regex::Regex, body: &str) -> usize {
    let starts = line_starts(body);
    let mut lines = regex
        .find_iter(body)
        .map(|found| starts.partition_point(|start| *start <= found.start()))
        .collect::<Vec<_>>();
    lines.dedup();
    lines.len()
}

fn cut_line(text: &str) -> String {
    match text.char_indices().nth(MAX_LINE_CHARS) {
        Some((cut, _)) => format!("{}... [line cut]", &text[..cut]),
        None => text.to_string(),
    }
}

/// The entries of one page: up to `limit` after skipping `offset`, stopping
/// early at the reply's byte budget. Returns the page and the next offset
/// when more entries remain.
fn page<T>(
    entries: Vec<T>,
    offset: usize,
    limit: usize,
    size: impl Fn(&T) -> usize,
) -> (Vec<T>, Option<usize>) {
    let total = entries.len();
    let mut bytes = 0;
    let page = entries
        .into_iter()
        .skip(offset)
        .take(limit)
        .take_while(|entry| {
            bytes += size(entry) + 1;
            bytes <= MAX_GREP_OUTPUT_BYTES
        })
        .collect::<Vec<_>>();
    let next = offset.saturating_add(page.len());
    (page, (next < total).then_some(next))
}

fn render_findings(
    (findings, cut_short): (Findings, bool),
    request: &GrepRequest,
    display: &PathDisplay,
    engine: &str,
) -> Value {
    let (offset, limit) = (request.offset, request.max_results);
    match findings {
        Findings::Files(files) => {
            let mut files = files
                .into_iter()
                .map(|path| {
                    let modified = std::fs::metadata(&path)
                        .and_then(|metadata| metadata.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    (modified, display.show(&path))
                })
                .collect::<Vec<_>>();
            files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let count = files.len();
            let (files, next_offset) = page(files, offset, limit, |(_, path)| path.len());
            json!({
                "mode": "files_with_matches",
                "files": files.into_iter().map(|(_, path)| path).collect::<Vec<_>>(),
                "count": count,
                "offset": offset,
                "next_offset": next_offset,
                "truncated": cut_short || next_offset.is_some(),
                "engine": engine,
            })
        }
        Findings::Counts(counts) => {
            let total: u64 = counts.iter().map(|(_, count)| count).sum();
            let files = counts.len();
            let counts = counts
                .iter()
                .map(|(path, count)| (display.show(path), *count))
                .collect::<Vec<_>>();
            let (counts, next_offset) = page(counts, offset, limit, |(path, _)| path.len() + 8);
            json!({
                "mode": "count",
                "counts": counts
                    .iter()
                    .map(|(path, count)| json!({"path": path, "count": count}))
                    .collect::<Vec<_>>(),
                "total": total,
                "files": files,
                "offset": offset,
                "next_offset": next_offset,
                "truncated": cut_short || next_offset.is_some(),
                "engine": engine,
            })
        }
        Findings::Content(hits) => {
            // Skip `offset` matching lines, keeping the leading context of
            // the first match shown.
            let first = hits
                .iter()
                .enumerate()
                .filter(|(_, hit)| hit.matched)
                .nth(offset)
                .map(|(index, _)| index);
            let mut start = first.unwrap_or(hits.len());
            if let Some(first) = first {
                while start > 0 && first - start < request.before {
                    let (previous, current) = (&hits[start - 1], &hits[start]);
                    if previous.matched
                        || previous.path != current.path
                        || previous.last_line() + 1 != current.line
                    {
                        break;
                    }
                    start -= 1;
                }
            }
            let mut output = String::new();
            let mut lines = 0;
            let mut shown = 0;
            let mut stopped_at = None;
            let mut previous: Option<(&Path, u64)> = None;
            let mut last_match: Option<(&Path, u64)> = None;
            let mut shown_path = (PathBuf::new(), String::new());
            for (index, hit) in hits.iter().enumerate().skip(start) {
                // A full page still takes the trailing context of its last match.
                let trailing = last_match.is_some_and(|(path, line)| {
                    path == hit.path && hit.line <= line + request.after as u64
                });
                if shown == limit && (hit.matched || !trailing) {
                    stopped_at = Some(index);
                    break;
                }
                if shown_path.0 != hit.path {
                    shown_path = (hit.path.clone(), display.show(&hit.path));
                }
                let separator = if hit.matched { ':' } else { '-' };
                // A multi-line match shows each of its lines as a match line.
                let mut line = String::new();
                for (offset, text) in hit.text.split('\n').enumerate() {
                    let _ = writeln!(
                        line,
                        "{}{separator}{}{separator}{}",
                        shown_path.1,
                        hit.line + offset as u64,
                        cut_line(text.strip_suffix('\r').unwrap_or(text))
                    );
                }
                let height = hit.text.matches('\n').count() + 1;
                let contiguous =
                    previous.is_some_and(|(path, line)| path == hit.path && line + 1 == hit.line);
                let divider = request.context() && previous.is_some() && !contiguous;
                if shown > 0
                    && (output.len() + line.len() + 3 > MAX_GREP_OUTPUT_BYTES
                        || lines + height + 1 > MAX_GREP_OUTPUT_LINES)
                {
                    stopped_at = Some(index);
                    break;
                }
                if divider {
                    output.push_str("--\n");
                    lines += 1;
                }
                output.push_str(&line);
                lines += height;
                shown += usize::from(hit.matched);
                previous = Some((&hit.path, hit.last_line()));
                if hit.matched {
                    last_match = previous;
                }
            }
            let next_offset = stopped_at
                .is_some_and(|index| hits[index..].iter().any(|hit| hit.matched))
                .then_some(offset + shown);
            json!({
                "mode": "content",
                "output": output.trim_end(),
                "matches": shown,
                "offset": offset,
                "next_offset": next_offset,
                "truncated": cut_short || next_offset.is_some(),
                "engine": engine,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!(
            "milim-host-search-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::canonicalize(root).unwrap()
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn git_available() -> bool {
        helper_command("git")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    fn request(target: &Path, pattern: &str, mode: GrepMode) -> GrepRequest {
        GrepRequest {
            pattern: pattern.into(),
            target: target.to_path_buf(),
            target_is_file: false,
            glob: None,
            types: Vec::new(),
            case_insensitive: false,
            multiline: false,
            include_ignored: false,
            mode,
            before: 0,
            after: 0,
            offset: 0,
            max_results: 200,
        }
    }

    #[test]
    fn multiline_grep_spans_lines_merges_touching_matches_and_counts_start_lines() {
        let root = temp_dir();
        write(
            &root,
            "a.rs",
            "fn a() {\n  x\n}\nfn b() {}\nlet q = 1; let r = 2;\nfn c() {\n}\n",
        );
        let pattern = r"fn \w+\(\) \{.*?\}";
        let mut content = request(&root, pattern, GrepMode::Content);
        content.multiline = true;
        (content.before, content.after) = (0, 1);
        let found = grep_builtin(&content).unwrap();
        let rendered = render_findings(found, &content, &PathDisplay::new(&root), "builtin");
        assert_eq!(
            rendered["output"],
            "a.rs:1:fn a() {\na.rs:2:  x\na.rs:3:}\na.rs:4:fn b() {}\na.rs-5-let q = 1; let r = 2;\na.rs:6:fn c() {\na.rs:7:}"
        );
        assert_eq!(rendered["matches"], 2, "touching matches merge into one");

        let mut count = request(&root, pattern, GrepMode::Count);
        count.multiline = true;
        let Findings::Counts(counts) = grep_builtin(&count).unwrap().0 else {
            panic!("expected counts")
        };
        assert_eq!(counts, [(root.join("a.rs"), 3)]);
        let mut same_line = request(&root, "let", GrepMode::Count);
        same_line.multiline = true;
        let Findings::Counts(counts) = grep_builtin(&same_line).unwrap().0 else {
            panic!("expected counts")
        };
        assert_eq!(counts, [(root.join("a.rs"), 1)]);

        // Without multiline the pattern cannot cross a line break.
        let mut single = request(&root, r"\}\nfn", GrepMode::FilesWithMatches);
        let Findings::Files(files) = grep_builtin(&single).unwrap().0 else {
            panic!("expected files")
        };
        assert!(files.is_empty());
        single.multiline = true;
        let Findings::Files(files) = grep_builtin(&single).unwrap().0 else {
            panic!("expected files")
        };
        assert_eq!(files, [root.join("a.rs")]);

        let mut paged = request(&root, pattern, GrepMode::Content);
        paged.multiline = true;
        paged.max_results = 1;
        let found = grep_builtin(&paged).unwrap();
        let first = render_findings(found, &paged, &PathDisplay::new(&root), "builtin");
        assert_eq!(first["next_offset"], 1);
        paged.offset = 1;
        let found = grep_builtin(&paged).unwrap();
        let second = render_findings(found, &paged, &PathDisplay::new(&root), "builtin");
        assert_eq!(second["output"], "a.rs:6:fn c() {\na.rs:7:}");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn glob_matching_covers_wildcards_classes_and_braces() {
        let cases = [
            ("*.rs", "main.rs", true),
            ("*.rs", "src/deep/lib.rs", true),
            ("*.rs", "src/lib.rsx", false),
            ("src/*.rs", "src/lib.rs", true),
            ("src/*.rs", "src/nested/lib.rs", false),
            ("src/**/*.rs", "src/lib.rs", true),
            ("src/**/*.rs", "src/a/b/lib.rs", true),
            ("src/**", "src/a/b/c.txt", true),
            ("**/test_?.py", "pkg/test_a.py", true),
            ("**/test_?.py", "pkg/test_ab.py", false),
            ("file[0-9].txt", "file7.txt", true),
            ("file[!0-9].txt", "file7.txt", false),
            ("file[!0-9].txt", "filex.txt", true),
            ("*.{ts,tsx}", "app/view.tsx", true),
            ("*.{ts,tsx}", "app/view.js", false),
            ("{src,lib}/**/*.{c,h}", "lib/x/y.h", true),
            ("{src,lib}/**/*.{c,h}", "docs/y.h", false),
            ("a*b*c", "axxbyyc", true),
            ("a*b*c", "axxbyy", false),
            ("**", "anything/at/all", true),
            ("./src/*.rs", "src/main.rs", true),
            ("src/", "src/main.rs", true),
        ];
        for (pattern, path, expected) in cases {
            assert_eq!(
                Glob::new(pattern).unwrap().matches(path),
                expected,
                "{pattern} vs {path}"
            );
        }
        assert!(Glob::new("  ").is_err());
    }

    #[test]
    fn listing_honors_gitignore_inside_a_repository() {
        if !git_available() {
            return;
        }
        let root = temp_dir();
        write(&root, ".gitignore", "ignored/\n*.log\n");
        write(&root, "src/main.rs", "fn main() {}\n");
        write(&root, "notes.txt", "notes\n");
        write(&root, "debug.log", "noise\n");
        write(&root, "ignored/skip.rs", "skip\n");
        let init = helper_command("git")
            .arg("-C")
            .arg(&root)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success());
        let mut rels = list_files(&root)
            .into_iter()
            .map(|file| file.rel)
            .collect::<Vec<_>>();
        rels.sort();
        assert_eq!(rels, [".gitignore", "notes.txt", "src/main.rs"]);
        let _ = std::fs::remove_dir_all(root);
    }

    /// A repository whose only matches for `needle` outside `src` are in
    /// ignored files.
    fn ignoring_repository() -> Option<PathBuf> {
        if !git_available() {
            return None;
        }
        let root = temp_dir();
        write(&root, ".gitignore", "ignored/\n*.log\n");
        write(&root, "src/main.rs", "needle\n");
        write(&root, "debug.log", "needle\n");
        write(&root, "ignored/deep/skip.rs", "needle\n");
        write(&root, ".git/needle.txt", "needle\n");
        let init = helper_command("git")
            .arg("-C")
            .arg(&root)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success());
        Some(root)
    }

    fn sorted_files(findings: Findings, root: &Path) -> Vec<String> {
        let Findings::Files(files) = findings else {
            panic!("expected files")
        };
        let display = PathDisplay::new(root);
        let mut files = files
            .iter()
            .map(|path| display.show(&root.join(path)))
            .collect::<Vec<_>>();
        files.sort();
        files
    }

    #[test]
    fn grep_include_ignored_searches_ignored_files_with_both_engines() {
        let Some(root) = ignoring_repository() else {
            return;
        };
        let mut request = request(&root, "needle", GrepMode::FilesWithMatches);
        let everything = ["debug.log", "ignored/deep/skip.rs", "src/main.rs"];

        assert_eq!(
            sorted_files(grep_builtin(&request).unwrap().0, &root),
            ["src/main.rs"]
        );
        request.include_ignored = true;
        assert_eq!(
            sorted_files(grep_builtin(&request).unwrap().0, &root),
            everything,
            ".git stays skipped"
        );

        if let Some(rg) = ripgrep() {
            request.include_ignored = false;
            let (found, _) = grep_ripgrep(rg, &request).unwrap().unwrap();
            assert_eq!(sorted_files(found, &root), ["src/main.rs"]);
            request.include_ignored = true;
            let (found, _) = grep_ripgrep(rg, &request).unwrap().unwrap();
            assert_eq!(sorted_files(found, &root), everything);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_empty_grep_of_an_ignored_directory_says_so() {
        let Some(root) = ignoring_repository() else {
            return;
        };
        assert!(git_ignores(&root.join("ignored")));
        assert!(
            git_ignores(&root.join("ignored/deep")),
            "under an ignored directory"
        );
        assert!(!git_ignores(&root.join("src")));
        assert!(!git_ignores(&root));
        // A repository of its own inside an ignored folder is not ignored.
        let nested = root.join("ignored/nested");
        write(&nested, "lib.rs", "");
        let init = helper_command("git")
            .arg("-C")
            .arg(&nested)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(init.success());
        assert!(!git_ignores(&nested));
        std::fs::remove_dir_all(&nested).unwrap();

        let tool = GrepTool {
            ctx: HostCtx::new(super::super::ToolWorkspace::Fixed(Arc::new(root.clone()))),
        };
        let run = |args: Value| {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(tool.invoke(args))
                .unwrap();
            let text = tool.model_text(&result).unwrap();
            (result, text)
        };
        let hint = "is ignored by .gitignore, so files in it may have been skipped. Set include_ignored: true to search ignored files.)";

        for mode in ["files_with_matches", "content", "count"] {
            let (result, text) =
                run(json!({"pattern": "absent", "path": "ignored/deep", "output_mode": mode}));
            assert_eq!(result["ignored_path"], "ignored/deep", "{mode}");
            assert_eq!(text, format!("No matches.\n(ignored/deep {hint}"), "{mode}");
        }
        // A directory that is not ignored, and a search that already
        // includes ignored files, get the plain answer.
        let (result, text) = run(json!({"pattern": "absent", "path": "src"}));
        assert!(result.get("ignored_path").is_none());
        assert_eq!(text, "No matches.");
        let (result, text) =
            run(json!({"pattern": "absent", "path": "ignored", "include_ignored": true}));
        assert!(result.get("ignored_path").is_none());
        assert_eq!(text, "No matches.");

        let (_, text) =
            run(json!({"pattern": "needle", "path": "ignored", "include_ignored": true}));
        assert_eq!(text, "ignored/deep/skip.rs");
        let (_, text) = run(json!({"pattern": "needle", "include_ignored": true}));
        let mut found = text.lines().collect::<Vec<_>>();
        found.sort_unstable();
        assert_eq!(found, ["debug.log", "ignored/deep/skip.rs", "src/main.rs"]);
        let (_, text) = run(json!({"pattern": "needle"}));
        assert_eq!(text, "src/main.rs");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn glob_searches_a_linked_directory_that_stays_in_the_workspace() {
        let root = temp_dir();
        let outside = temp_dir();
        write(&root, "packages/lib/src/index.ts", "");
        write(&outside, "secret.ts", "");
        std::fs::create_dir_all(root.join("node_modules")).unwrap();
        std::os::unix::fs::symlink("../packages/lib", root.join("node_modules/lib")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("node_modules/escape")).unwrap();
        let tool = GlobTool {
            ctx: HostCtx::new(super::super::ToolWorkspace::Fixed(Arc::new(root.clone()))),
        };
        let run = |path: &str| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(tool.invoke(json!({"pattern": "**/*.ts", "path": path})))
        };
        assert_eq!(
            run("node_modules/lib").unwrap()["files"],
            json!(["packages/lib/src/index.ts"])
        );
        let error = run("node_modules/escape").unwrap_err().to_string();
        assert!(error.contains("outside the workspace"), "{error}");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(outside);
    }

    #[test]
    fn walk_skips_dependency_build_and_hidden_directories() {
        let root = temp_dir();
        write(&root, "src/lib.rs", "");
        write(&root, "node_modules/pkg/index.js", "");
        write(&root, "target/debug/out", "");
        write(&root, ".cache/entry", "");
        write(&root, ".env", "");
        let mut rels = walk_listing(&root, false);
        rels.sort();
        assert_eq!(rels, [".env", "src/lib.rs"]);
        let mut all = walk_listing(&root, true);
        all.sort();
        assert_eq!(
            all,
            [
                ".cache/entry",
                ".env",
                "node_modules/pkg/index.js",
                "src/lib.rs",
                "target/debug/out"
            ]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn invalid_regex_is_searched_as_literal_text() {
        let root = temp_dir();
        write(&root, "src/usage.js", "  return { status: 429 };\n");
        assert_eq!(search_pattern("fn \\w+"), ("fn \\w+".to_string(), false));
        let (pattern, literal) = search_pattern("return { status:");
        assert!(literal);
        let found = grep_builtin(&request(&root, &pattern, GrepMode::Content)).unwrap();
        let rendered = mark_literal(
            render_findings(
                found,
                &request(&root, &pattern, GrepMode::Content),
                &PathDisplay::new(&root),
                "builtin",
            ),
            literal,
        );
        assert!(rendered["output"]
            .as_str()
            .unwrap()
            .contains("src/usage.js:1:"));
        assert_eq!(rendered["literal"], true);
    }

    #[test]
    fn builtin_grep_supports_every_mode_and_skips_binary_files() {
        let root = temp_dir();
        write(&root, "a.rs", "fn alpha() {}\nlet x = 1;\nfn beta() {}\n");
        write(&root, "b.txt", "nothing here\nFN GAMMA\n");
        std::fs::write(root.join("blob.bin"), b"fn \0binary").unwrap();

        let (files, _) =
            grep_builtin(&request(&root, r"fn \w+", GrepMode::FilesWithMatches)).unwrap();
        let Findings::Files(files) = files else {
            panic!("expected files")
        };
        assert_eq!(files, [root.join("a.rs")]);

        let mut insensitive = request(&root, "fn gamma", GrepMode::Count);
        insensitive.case_insensitive = true;
        let (counts, _) = grep_builtin(&insensitive).unwrap();
        let Findings::Counts(counts) = counts else {
            panic!("expected counts")
        };
        assert_eq!(counts, [(root.join("b.txt"), 1)]);

        let mut content = request(&root, "beta", GrepMode::Content);
        (content.before, content.after) = (1, 1);
        content.glob = Some("*.rs".into());
        let found = grep_builtin(&content).unwrap();
        let rendered = render_findings(found, &content, &PathDisplay::new(&root), "builtin");
        assert_eq!(rendered["output"], "a.rs-2-let x = 1;\na.rs:3:fn beta() {}");
        assert_eq!(rendered["matches"], 1);

        let mut limited = request(&root, "fn", GrepMode::Content);
        limited.max_results = 1;
        let found = grep_builtin(&limited).unwrap();
        let rendered = render_findings(found, &limited, &PathDisplay::new(&root), "builtin");
        assert_eq!(rendered["output"], "a.rs:1:fn alpha() {}");
        assert_eq!(rendered["truncated"], true);

        assert!(grep_builtin(&request(&root, "(", GrepMode::Count)).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn builtin_grep_separates_non_adjacent_context_groups() {
        let root = temp_dir();
        write(&root, "a.txt", "hit\n2\n3\n4\n5\nhit\n");
        let mut content = request(&root, "hit", GrepMode::Content);
        (content.before, content.after) = (1, 1);
        let found = grep_builtin(&content).unwrap();
        let rendered = render_findings(found, &content, &PathDisplay::new(&root), "builtin");
        assert_eq!(
            rendered["output"],
            "a.txt:1:hit\na.txt-2-2\n--\na.txt-5-5\na.txt:6:hit"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn content_pages_continue_from_their_offset_with_asymmetric_context() {
        let root = temp_dir();
        write(&root, "a.txt", "x\nhit 1\ny\nz\nhit 2\nw\nhit 3\n");
        let mut content = request(&root, "hit", GrepMode::Content);
        (content.before, content.after) = (1, 0);
        content.max_results = 2;
        let found = grep_builtin(&content).unwrap();
        let first = render_findings(found, &content, &PathDisplay::new(&root), "builtin");
        assert_eq!(
            first["output"],
            "a.txt-1-x\na.txt:2:hit 1\n--\na.txt-4-z\na.txt:5:hit 2"
        );
        assert_eq!(first["next_offset"], 2);
        content.offset = 2;
        let found = grep_builtin(&content).unwrap();
        let second = render_findings(found, &content, &PathDisplay::new(&root), "builtin");
        assert_eq!(second["output"], "a.txt-6-w\na.txt:7:hit 3");
        assert_eq!(second["next_offset"], Value::Null);
        assert_eq!(second["truncated"], false);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn file_pages_and_type_filters() {
        let root = temp_dir();
        write(&root, "a.rs", "needle\n");
        write(&root, "b.py", "needle\n");
        write(&root, "c.pyi", "needle\n");
        let mut files = request(&root, "needle", GrepMode::FilesWithMatches);
        files.types = type_globs("python").unwrap();
        let found = grep_builtin(&files).unwrap();
        let mut listed = render_findings(found, &files, &PathDisplay::new(&root), "builtin")
            ["files"]
            .as_array()
            .unwrap()
            .clone();
        listed.sort_by_key(|path| path.as_str().unwrap().to_string());
        assert_eq!(listed, [json!("b.py"), json!("c.pyi")]);
        assert_eq!(type_globs(".vue").unwrap(), ["*.vue"]);
        assert!(type_globs("no such type").is_err());

        files.types = Vec::new();
        files.max_results = 2;
        let found = grep_builtin(&files).unwrap();
        let rendered = render_findings(found, &files, &PathDisplay::new(&root), "builtin");
        assert_eq!(rendered["files"].as_array().unwrap().len(), 2);
        assert_eq!(rendered["next_offset"], 2);
        files.offset = 2;
        let found = grep_builtin(&files).unwrap();
        let rendered = render_findings(found, &files, &PathDisplay::new(&root), "builtin");
        assert_eq!(rendered["files"].as_array().unwrap().len(), 1);
        assert_eq!(rendered["next_offset"], Value::Null);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn content_output_stays_within_the_model_budget() {
        let root = temp_dir();
        let body = (0..3000)
            .map(|index| format!("match {index} {}", "x".repeat(60)))
            .collect::<Vec<_>>()
            .join("\n");
        write(&root, "big.txt", &body);
        let mut content = request(&root, "match", GrepMode::Content);
        content.max_results = MAX_MAX_RESULTS as usize;
        let found = grep_builtin(&content).unwrap();
        let rendered = render_findings(found, &content, &PathDisplay::new(&root), "builtin");
        let output = rendered["output"].as_str().unwrap();
        assert!(output.len() <= MAX_GREP_OUTPUT_BYTES, "{}", output.len());
        let shown = rendered["matches"].as_u64().unwrap();
        assert_eq!(rendered["next_offset"], shown);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn ripgrep_and_builtin_agree_when_ripgrep_is_installed() {
        let Some(rg) = ripgrep() else {
            return;
        };
        let root = temp_dir();
        write(&root, "a.rs", "fn alpha() {}\nlet x = 1;\nfn beta() {}\n");
        write(&root, "b.txt", "nothing here\n");
        for mode in [
            GrepMode::FilesWithMatches,
            GrepMode::Count,
            GrepMode::Content,
        ] {
            let mut search = request(&root, "fn|let", mode);
            (search.before, search.after) = (1, 2);
            let display = PathDisplay::new(&root);
            let ripgrep = render_findings(
                grep_ripgrep(rg, &search).unwrap().unwrap(),
                &search,
                &display,
                "",
            );
            let builtin = render_findings(grep_builtin(&search).unwrap(), &search, &display, "");
            assert_eq!(ripgrep, builtin, "{mode:?}");
            search.types = type_globs("rust").unwrap();
            search.offset = 1;
            let ripgrep = render_findings(
                grep_ripgrep(rg, &search).unwrap().unwrap(),
                &search,
                &display,
                "",
            );
            let builtin = render_findings(grep_builtin(&search).unwrap(), &search, &display, "");
            assert_eq!(ripgrep, builtin, "{mode:?} with type and offset");

            let mut multiline = request(&root, r"fn \w+\(\) \{.*?\}|let", mode);
            multiline.multiline = true;
            (multiline.before, multiline.after) = (1, 1);
            let ripgrep = render_findings(
                grep_ripgrep(rg, &multiline).unwrap().unwrap(),
                &multiline,
                &display,
                "",
            );
            let builtin =
                render_findings(grep_builtin(&multiline).unwrap(), &multiline, &display, "");
            assert_eq!(ripgrep, builtin, "{mode:?} multiline");
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
