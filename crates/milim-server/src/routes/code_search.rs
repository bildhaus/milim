//! Local structural code search. Source excerpts and identifier links live
//! only in memory, for the last searched workspace.
use super::*;
use regex::Regex;
use std::time::SystemTime;

const MAX_FILES: usize = 2_048;
const MAX_SOURCE: usize = 16 * 1024 * 1024;
const MAX_FILE: u64 = 512 * 1024;
const MAX_PATHS: usize = 32_768;

#[derive(Deserialize)]
pub(crate) struct CodeQuery {
    workspace: PathBuf,
    query: String,
    #[serde(default)]
    refresh: bool,
}

pub(crate) async fn code_search(
    State(st): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Json(request): Json<CodeQuery>,
) -> Result<Response, ApiError> {
    authorize(&st, &headers, peer_addr(peer))?;
    let root = agents::canonical_workspace(request.workspace)?;
    if workspace_snapshot(&st).as_ref() != Some(&root) {
        return Err(ApiError(Error::InvalidRequest(
            "Select this workspace before searching.".into(),
        )));
    }
    let query = request.query.trim();
    if query.is_empty() || query.chars().count() > 200 {
        return Err(ApiError(Error::InvalidRequest(
            "Enter a query of up to 200 characters.".into(),
        )));
    }
    let result = tokio::task::spawn_blocking(move || {
        let mut index = st.code_index.lock().expect("code index poisoned");
        index.search(&root, &request.query, request.refresh)
    })
    .await
    .map_err(|e| ApiError(Error::Other(e.to_string())))??;
    Ok(Json(result).into_response())
}

#[derive(Default)]
pub(crate) struct CodeIndex {
    root: PathBuf,
    files: BTreeMap<String, Source>,
}

struct Source {
    stamp: (SystemTime, u64),
    chunks: Vec<Chunk>,
}

struct Chunk {
    line: usize,
    kind: &'static str,
    symbol: String,
    text: String,
    words: Vec<String>,
}

#[derive(Serialize)]
struct Results {
    files: usize,
    limited: bool,
    hits: Vec<Hit>,
}

#[derive(Serialize)]
struct Hit {
    path: String,
    line: usize,
    kind: &'static str,
    symbol: String,
    text: String,
    via: Option<String>,
}

fn safe_path(path: &str) -> bool {
    const SKIP: &[&str] = &[
        "vendor",
        "dist",
        "build",
        "target",
        "node_modules",
        "coverage",
        "out",
        "generated",
    ];
    path.len() <= 512
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && !path.to_ascii_lowercase().split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || SKIP.contains(&part)
                || part.contains("secret")
                || part.contains("credential")
                || part.contains("private_key")
        })
}

fn eligible(path: &str) -> bool {
    const EXTENSIONS: &[&str] = &[
        "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "swift", "go", "py", "java", "kt", "rb",
        "cs", "cpp", "cc", "h", "c", "php", "vue", "svelte", "sql", "scala", "dart", "lua", "toml",
        "gradle",
    ];
    let file = FsPath::new(path);
    safe_path(path)
        && (file.file_name().is_some_and(|name| name == "package.json")
            || file
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())))
}

// Git applies repository, nested and global ignore rules. If listing fails
// inside a repository, fail closed instead of walking ignored paths.
fn sources(root: &FsPath) -> milim_core::Result<(Vec<String>, bool)> {
    let mut paths = Vec::new();
    let mut limited = false;
    if root.ancestors().any(|dir| dir.join(".git").exists()) {
        let listing = crate::workspace_context::git_bounded_output(
            root,
            &[
                "-c",
                "core.fsmonitor=false",
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
            4 * 1024 * 1024,
        )
        .ok_or_else(|| Error::Other("Git could not list searchable files.".into()))?;
        if !listing.is_empty() && !listing.ends_with('\0') {
            return Err(Error::Other(
                "Git listing was truncated. Select a smaller folder.".into(),
            ));
        }
        for name in listing.split_terminator('\0').take(MAX_PATHS) {
            if eligible(name) {
                paths.push(name.to_string());
            }
        }
        limited = listing.split_terminator('\0').nth(MAX_PATHS).is_some();
    } else {
        // Without Git we cannot safely interpret ignore rules. Skip any
        // subtree governed by them and report a partial index.
        let mut pending = vec![root.to_path_buf()];
        let mut visited = 0;
        'walk: while let Some(dir) = pending.pop() {
            if [".git", ".gitignore", ".ignore"]
                .iter()
                .any(|name| dir.join(name).exists())
            {
                limited = true;
                continue;
            }
            let Ok(entries) = dir.read_dir() else {
                continue;
            };
            for entry in entries.flatten() {
                visited += 1;
                if visited > MAX_PATHS {
                    limited = true;
                    break 'walk;
                }
                let path = entry.path();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let Ok(relative) = path.strip_prefix(root) else {
                    continue;
                };
                let Some(name) = relative.to_str() else {
                    continue;
                };
                let name = name.replace(std::path::MAIN_SEPARATOR, "/");
                if kind.is_dir() && safe_path(&name) {
                    pending.push(path);
                } else if kind.is_file() && eligible(&name) {
                    paths.push(name);
                }
            }
        }
    }
    paths.sort();
    paths.dedup();
    Ok((paths, limited))
}

fn source_file(root: &FsPath, name: &str) -> Option<(SystemTime, u64)> {
    let path = root.join(name);
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE || path.canonicalize().ok()? != path {
        return None;
    }
    Some((metadata.modified().ok()?, metadata.len()))
}

impl CodeIndex {
    fn search(&mut self, root: &FsPath, query: &str, refresh: bool) -> milim_core::Result<Results> {
        let (paths, mut limited) = sources(root)?;
        if refresh || self.root != root {
            self.files.clear();
            self.root = root.to_owned();
        }
        let mut previous = std::mem::take(&mut self.files);
        let mut bytes = 0;
        let mut total_chunks = 0;
        for path in paths {
            let Some(stamp) = source_file(root, &path) else {
                continue;
            };
            bytes += stamp.1 as usize;
            if bytes > MAX_SOURCE || self.files.len() >= MAX_FILES {
                limited = true;
                break;
            }
            let source = if let Some(source) = previous.remove(&path).filter(|s| s.stamp == stamp) {
                source
            } else {
                let Ok(file) = std::fs::File::open(root.join(&path)) else {
                    continue;
                };
                let mut text = String::new();
                let mut reader = std::io::Read::take(file, MAX_FILE + 1);
                if std::io::Read::read_to_string(&mut reader, &mut text).is_err()
                    || text.contains('\0')
                    || text.len() > MAX_FILE as usize
                    || text.contains("PRIVATE KEY-----")
                {
                    continue;
                }
                let text = milim_privacy::scrub_credentials(&text);
                Source {
                    stamp,
                    chunks: chunks(&path, &text),
                }
            };
            total_chunks += source.chunks.len();
            if total_chunks > 60_000 {
                limited = true;
                break;
            }
            self.files.insert(path, source);
        }
        Ok(Results {
            files: self.files.len(),
            limited,
            hits: self.rank(query),
        })
    }
}

// Keep full identifiers for exact lookups and graph links, plus human words
// for matching phrases against camelCase and snake_case.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for token in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if !(2..=100).contains(&token.len()) {
            continue;
        }
        words.push(token.to_lowercase());
        let mut start = 0;
        let bytes = token.as_bytes();
        for (i, &b) in bytes.iter().enumerate() {
            if b == b'_'
                || (i > start
                    && b.is_ascii_uppercase()
                    && (bytes[i - 1].is_ascii_lowercase()
                        || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase)))
            {
                if i - start >= 2 {
                    words.push(token[start..i].to_lowercase());
                }
                start = i + usize::from(b == b'_');
            }
        }
        if start != 0 && token.len() - start >= 2 {
            words.push(token[start..].to_lowercase());
        }
    }
    words.sort_unstable();
    words.dedup();
    words
}

fn chunks(path: &str, text: &str) -> Vec<Chunk> {
    static DECLARATION: OnceLock<Regex> = OnceLock::new();
    let definition = DECLARATION.get_or_init(|| Regex::new(
        r"^(?:(?:pub(?:\(\w+\))?|public|private|static|export|default|async|unsafe|open|final|internal|abstract)\s+)*(?:fn|func|fun|def|class|trait|interface|enum|struct|function|type|const|impl|protocol|record)\s+([\w$]+)"
    ).unwrap());
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut next_line = 1;
    for (i, line) in text.lines().enumerate() {
        if line.len() > 1200 {
            continue;
        }
        let adjacent = next_line == i + 1;
        next_line = i + 2;
        let stripped = line.trim_start();
        let declaration = definition.captures(stripped);
        let import = [
            "import ",
            "use ",
            "pub use ",
            "from ",
            "using ",
            "#include ",
            "mod ",
        ]
        .iter()
        .any(|prefix| stripped.starts_with(prefix))
            || stripped.contains("require(");
        if adjacent && !import && declaration.is_none() {
            if let Some(last) = chunks.last_mut().filter(|c| {
                (c.kind != "Import" || c.text.trim_end().ends_with(['{', ',']))
                    && i + 1 - c.line < 12
                    && c.text.len() + line.len() <= 1600
            }) {
                last.text.push('\n');
                last.text.push_str(line);
                continue;
            }
        }
        if stripped.is_empty() {
            continue;
        }
        let symbol = declaration
            .map(|capture| capture[1].to_string())
            .unwrap_or_default();
        let kind = if import {
            "Import"
        } else if !symbol.is_empty() {
            "Symbol"
        } else {
            "Code"
        };
        chunks.push(Chunk {
            line: i + 1,
            kind,
            symbol,
            text: line.into(),
            words: Vec::new(),
        });
    }
    let file = FsPath::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    for chunk in &mut chunks {
        chunk.words = words(&format!("{file} {}", chunk.text));
    }
    chunks
}

fn related(term: &str) -> &'static [&'static str] {
    const CONCEPTS: &[&[&str]] = &[
        &[
            "auth",
            "login",
            "signin",
            "authenticate",
            "authentication",
            "oauth",
        ],
        &["logout", "signout", "revoke"],
        &["persist", "save", "storage", "store", "write"],
        &["retry", "retries", "backoff", "attempts"],
        &["cancel", "abort", "interrupt", "stop"],
        &["request", "requests", "http", "fetch", "client"],
        &["database", "db", "sqlite", "sql"],
        &["cache", "memoize", "memo", "cached"],
        &["errors", "error", "failure", "failed", "exception", "catch"],
        &["dependencies", "dependency", "import", "require", "use"],
    ];
    CONCEPTS
        .iter()
        .copied()
        .find(|group| group.contains(&term))
        .unwrap_or_default()
}

impl Chunk {
    fn has(&self, word: &str) -> bool {
        self.words
            .binary_search_by(|w| w.as_str().cmp(word))
            .is_ok()
    }
}

impl CodeIndex {
    fn rank(&self, query: &str) -> Vec<Hit> {
        let include_tests = query.to_lowercase().contains("test");
        let exact = query.trim().replace('_', "").to_lowercase();
        let mut terms = words(query);
        const STOP: &[&str] = &[
            "where", "how", "the", "for", "does", "and", "are", "this", "that", "find", "what",
            "is", "of", "to", "in", "we", "code",
        ];
        terms.retain(|term| !STOP.contains(&term.as_str()));
        terms.truncate(12);
        let chunks = self
            .files
            .iter()
            .flat_map(|(path, source)| source.chunks.iter().map(move |c| (path, c)))
            .collect::<Vec<_>>();
        let mut scores = vec![(0usize, None); chunks.len()];
        for term in terms {
            let synonyms = related(&term);
            let matches = chunks
                .iter()
                .enumerate()
                .filter_map(|(i, (_, c))| {
                    let strength = if c.has(&term) {
                        if c.symbol.to_lowercase().contains(&term) {
                            8
                        } else if c.kind == "Import" {
                            6
                        } else {
                            5
                        }
                    } else if synonyms.iter().any(|word| c.has(word)) {
                        2
                    } else {
                        return None;
                    };
                    Some((i, strength))
                })
                .collect::<Vec<_>>();
            // Rare terms distinguish implementations from generic helpers.
            let weight = 1 + (chunks.len().max(1) / matches.len().max(1)).ilog2() as usize;
            for (i, strength) in matches {
                let chunk = chunks[i].1;
                scores[i].0 += strength * weight + usize::from(!chunk.symbol.is_empty()) * 3;
            }
        }
        for (i, (path, chunk)) in chunks.iter().enumerate() {
            if !chunk.symbol.is_empty()
                && chunk.symbol.replace('_', "").eq_ignore_ascii_case(&exact)
            {
                scores[i].0 += 200;
            } else if scores[i].0 != 0
                && !include_tests
                && (path.contains("/tests/") || path.contains(".test.") || path.contains(".spec."))
            {
                scores[i].0 /= 2;
            }
        }
        let mut order = (0..chunks.len()).collect::<Vec<_>>();
        order.sort_by_key(|&i| std::cmp::Reverse(scores[i].0));
        // Follow one hop in both directions, from a matching definition to
        // references and from matching call sites or imports to definitions.
        let seeds = order
            .iter()
            .take(8)
            .map(|&i| (chunks[i].1, scores[i].0))
            .collect::<Vec<_>>();
        for (seed, score) in seeds {
            if score == 0 {
                break;
            }
            let name = seed.symbol.to_lowercase();
            for (i, (_, candidate)) in chunks.iter().enumerate() {
                if scores[i].0 >= score / 2 {
                    continue;
                }
                let link = if name.len() >= 4 && candidate.has(&name) {
                    &seed.symbol
                } else if candidate.symbol.len() >= 4 && seed.has(&candidate.symbol.to_lowercase())
                {
                    &candidate.symbol
                } else {
                    continue;
                };
                scores[i] = (score / 2, Some(link.clone()));
            }
        }
        order.sort_by_key(|&i| std::cmp::Reverse(scores[i].0));
        let mut per_file = HashMap::new();
        order
            .into_iter()
            .take_while(|&i| scores[i].0 != 0)
            .filter_map(|i| {
                let (path, chunk) = chunks[i];
                let count = per_file.entry(path).or_insert(0);
                *count += 1;
                if *count > 3 {
                    return None;
                }
                Some(Hit {
                    path: path.clone(),
                    line: chunk.line,
                    kind: chunk.kind,
                    symbol: chunk.symbol.clone(),
                    text: chunk.text.clone(),
                    via: scores[i].1.clone(),
                })
            })
            .take(20)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn code_search_isolates_workspaces_and_scrubs_credentials() {
        let root = std::env::temp_dir().join(format!("search-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("other")).unwrap();
        let root = root.canonicalize().unwrap();
        let token = format!("sk-{}", "x7".repeat(12));
        fs::write(
            root.join("client.ts"),
            format!("function buildClient() {{ return '{token}'; }}"),
        )
        .unwrap();
        let mut index = CodeIndex::default();
        let result = index.search(&root, "buildClient", false).unwrap();
        assert_eq!(result.files, 1);
        assert!(!result.hits[0].text.contains(&token));
        assert!(index
            .search(&root.join("other"), "buildClient", false)
            .unwrap()
            .hits
            .is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn code_search_ranks_concepts_follows_symbols_and_refreshes_safely() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("milim-search-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(dir.join("src")).unwrap();
        let root = dir.canonicalize().unwrap();
        assert!(Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(&root)
            .status()
            .unwrap()
            .success());
        fs::write(root.join(".gitignore"), "ignored.ts\n").unwrap();
        fs::write(
            root.join("src/actions.ts"),
            "export async function beginSession() {\n  return authenticate();\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("src/main.ts"),
            "import { beginSession } from './actions';\nfunction initPage() { beginSession(); }",
        )
        .unwrap();
        fs::write(
            root.join("src/http.rs"),
            "fn retry_request() { backoff(); }",
        )
        .unwrap();
        for name in ["ignored.ts", ".env.ts", "secrets.ts", "credentials.ts"] {
            fs::write(
                root.join(name),
                "function beginSession() { private_marker(); }",
            )
            .unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("src/actions.ts"), root.join("linked.ts")).unwrap();
        let mut index = CodeIndex::default();
        let search = index.search(&root, "how does login work", false).unwrap();
        assert_eq!(search.files, 3);
        assert_eq!(search.hits[0].symbol, "beginSession");
        assert!(search
            .hits
            .iter()
            .any(|hit| hit.kind == "Import" && hit.via.as_deref() == Some("beginSession")));
        assert!(search
            .hits
            .iter()
            .any(|hit| hit.symbol == "initPage" && hit.via.is_some()));
        let retry = index.search(&root, "retryRequest", false).unwrap();
        assert_eq!(retry.hits[0].symbol, "retry_request");
        let exact = index.search(&root, "beginSession", false).unwrap();
        assert_eq!(exact.hits[0].symbol, "beginSession");
        fs::write(root.join("src/actions.ts"), "const checkToken = 'abc';").unwrap();
        assert!(index
            .search(&root, "authenticate", false)
            .unwrap()
            .hits
            .is_empty());
        fs::write(root.join(".gitignore"), "ignored.ts\nsrc/actions.ts\n").unwrap();
        assert!(index
            .search(&root, "checkToken", true)
            .unwrap()
            .hits
            .is_empty());
        fs::remove_dir_all(&root).unwrap();
    }
}
