//! Conservative analysis of shell command lines for approval policy.
//!
//! Parsing is intentionally strict: anything this module cannot prove to be a
//! plain word sequence (substitution, variable expansion, redirection to
//! files, backgrounding, heredocs) is treated as an arbitrary command. A
//! `false` answer never means "dangerous", only "not proven safe".

/// The shell a command line will be handed to.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ShellDialect {
    /// `sh -c` semantics: backslash escapes outside single quotes.
    Posix,
    /// PowerShell: backslashes are literal path separators.
    PowerShell,
}

impl ShellDialect {
    /// The dialect the host shell tool uses on this platform.
    pub fn host() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::Posix
        }
    }
}

/// One shell word after quote removal.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
struct Word {
    text: String,
    /// The word has an unquoted `*`, `?`, or `[`, so the shell may replace
    /// it with file names.
    glob: bool,
    /// The word starts with one, so a file name decides how it begins.
    leading_glob: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
enum Token {
    Word(Word),
    /// `|`, `||`, `&&`, `;`, or a newline: separates independent segments.
    Separator,
}

/// A tokenized command line.
struct Line {
    tokens: Vec<Token>,
    /// An unescaped `$` outside single quotes: the shell replaces it with a
    /// variable's value (or, as `$'...'`, with different characters), so
    /// the words seen here are not the words the program gets.
    expands: bool,
}

/// Tokenize a command line. Returns `None` for any construct outside the
/// supported plain subset.
fn tokenize(command: &str, dialect: ShellDialect) -> Option<Line> {
    let mut tokens = Vec::new();
    let mut word = Word::default();
    let mut in_word = false;
    let mut expands = false;
    let mut chars = command.chars().peekable();

    fn flush(tokens: &mut Vec<Token>, word: &mut Word, in_word: &mut bool) {
        if *in_word {
            tokens.push(Token::Word(std::mem::take(word)));
            *in_word = false;
        }
    }

    while let Some(ch) = chars.next() {
        match ch {
            '`' => return None,
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.text.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '`' => return None,
                        '$' if matches!(chars.peek(), Some('(') | Some('{')) => return None,
                        '$' => {
                            expands = true;
                            word.text.push('$');
                        }
                        '\\' if dialect == ShellDialect::Posix => {
                            word.text.push(chars.next()?);
                        }
                        c => word.text.push(c),
                    }
                }
            }
            '\\' if dialect == ShellDialect::Posix => {
                in_word = true;
                match chars.next()? {
                    '\n' => {}
                    c => word.text.push(c),
                }
            }
            '$' if matches!(chars.peek(), Some('(') | Some('{')) => return None,
            '(' | ')' | '{' | '}' | '<' => return None,
            '>' => {
                // Only discarding output or merging stderr is accepted; any
                // other redirection may write a file.
                if in_word && (word.text == "1" || word.text == "2") {
                    word = Word::default();
                    in_word = false;
                } else {
                    flush(&mut tokens, &mut word, &mut in_word);
                }
                if chars.peek() == Some(&'&') {
                    chars.next();
                    match chars.next()? {
                        '1' | '2' => {}
                        _ => return None,
                    }
                } else {
                    while chars.peek() == Some(&' ') {
                        chars.next();
                    }
                    let target: String = std::iter::from_fn(|| {
                        chars.next_if(|c| !c.is_whitespace() && !"|&;".contains(*c))
                    })
                    .collect();
                    if !matches!(target.as_str(), "/dev/null" | "$null" | "nul" | "NUL") {
                        return None;
                    }
                }
            }
            '|' => {
                flush(&mut tokens, &mut word, &mut in_word);
                chars.next_if_eq(&'|');
                tokens.push(Token::Separator);
            }
            '&' => {
                flush(&mut tokens, &mut word, &mut in_word);
                chars.next_if_eq(&'&')?;
                tokens.push(Token::Separator);
            }
            ';' | '\n' => {
                flush(&mut tokens, &mut word, &mut in_word);
                tokens.push(Token::Separator);
            }
            c if c.is_whitespace() => flush(&mut tokens, &mut word, &mut in_word),
            c => {
                if c == '$' {
                    expands = true;
                }
                if matches!(c, '*' | '?' | '[') {
                    word.glob = true;
                    word.leading_glob |= word.text.is_empty();
                }
                in_word = true;
                word.text.push(c);
            }
        }
    }
    flush(&mut tokens, &mut word, &mut in_word);
    Some(Line { tokens, expands })
}

fn segments(tokens: Vec<Token>) -> Vec<Vec<Word>> {
    let mut out = Vec::new();
    let mut current = Vec::new();
    for token in tokens {
        match token {
            Token::Word(word) => current.push(word),
            Token::Separator => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Words of a single simple command, or `None` when the line chains,
/// pipes, redirects, or substitutes.
pub fn simple_words(command: &str, dialect: ShellDialect) -> Option<Vec<String>> {
    let tokens = tokenize(command, dialect)?.tokens;
    if tokens.contains(&Token::Separator) {
        return None;
    }
    let words = segments(tokens).into_iter().next()?;
    Some(words.into_iter().map(|word| word.text).collect())
}

/// Whether every segment of the command line is a known read-only
/// inspection command that stays inside the directory it runs in.
pub fn is_read_only(command: &str, dialect: ShellDialect) -> bool {
    is_read_only_within(command, dialect, &[])
}

/// [`is_read_only`], also accepting absolute paths under one of
/// `workspace_roots` (the same folder spelled in different ways, such as
/// its canonical form).
///
/// A command is read-only when each segment runs a listed program by its
/// bare name, without any flag that makes it write or run something, and no
/// argument reaches outside the working directory: no `$` expansion, no
/// absolute path outside the roots, no leading `~`, and no `..` component.
/// Symbolic links are not resolved.
pub fn is_read_only_within(command: &str, dialect: ShellDialect, workspace_roots: &[&str]) -> bool {
    let Some(line) = tokenize(command, dialect) else {
        return false;
    };
    if line.expands {
        return false;
    }
    let segments = segments(line.tokens);
    let scope = Scope {
        dialect,
        roots: workspace_roots,
    };
    !segments.is_empty()
        && segments
            .iter()
            .all(|words| segment_is_read_only(words, &scope))
}

/// Whether `command` is a single simple command whose leading words equal
/// the words of `prefix`. Both sides must parse as simple commands, so a
/// granted `cargo test` never covers `cargo test && rm -rf target`.
pub fn prefix_matches(prefix: &str, command: &str, dialect: ShellDialect) -> bool {
    let (Some(prefix), Some(command)) = (
        simple_words(prefix, dialect),
        simple_words(command, dialect),
    ) else {
        return false;
    };
    !prefix.is_empty() && command.len() >= prefix.len() && command[..prefix.len()] == prefix[..]
}

struct Scope<'a> {
    dialect: ShellDialect,
    roots: &'a [&'a str],
}

/// Which arguments of a read-only program may name files.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Paths {
    /// None: the program only handles text (`echo`, `tr`).
    None,
    /// Every argument.
    All,
    /// Every argument but the first positional one, which is a search
    /// pattern or a filter.
    AfterPattern,
}

/// What is known about one read-only invocation.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
struct ReadOnly {
    paths: Paths,
    /// The program has flags it must not get, so a word that expands to
    /// file names must not be able to start with `-`.
    guarded_flags: bool,
}

impl ReadOnly {
    const TEXT: Self = Self {
        paths: Paths::None,
        guarded_flags: false,
    };
    const FILES: Self = Self {
        paths: Paths::All,
        guarded_flags: false,
    };
    const GUARDED: Self = Self {
        paths: Paths::All,
        guarded_flags: true,
    };
    const SEARCH: Self = Self {
        paths: Paths::AfterPattern,
        guarded_flags: false,
    };
}

/// Programs that read the files they are given and have no flag that writes
/// or runs anything.
const FILE_READERS: &[&str] = &[
    "ls",
    "dir",
    "cat",
    "head",
    "tail",
    "wc",
    "which",
    "stat",
    "du",
    "df",
    "diff",
    "cmp",
    "realpath",
    "readlink",
    "cut",
    "nl",
    "sha256sum",
    "sha1sum",
    "shasum",
    "md5sum",
    "md5",
    "column",
    "fold",
    "type",
];

/// Programs whose arguments are text, never file names.
const TEXT_ONLY: &[&str] = &[
    "pwd", "echo", "printf", "whoami", "uname", "basename", "dirname", "tr", "true", "false", "id",
    "seq",
];

/// PowerShell cmdlets and aliases. They count only in PowerShell: elsewhere
/// the short names belong to unrelated programs (`sls` is the Serverless
/// Framework CLI).
const POWERSHELL_READERS: &[&str] = &[
    "get-childitem",
    "gci",
    "get-content",
    "gc",
    "get-location",
    "gl",
    "test-path",
    "resolve-path",
    "get-item",
    "gi",
    "get-command",
    "gcm",
    "measure-object",
    "measure",
    "select-object",
    "format-table",
    "ft",
    "format-list",
    "fl",
    "out-string",
    "sort-object",
    "sort",
    "where",
];

/// The program a command word names, when it is a bare name: a path such as
/// `./ls` or `tools\cat.exe` may be any executable.
fn bare_program(word: &Word) -> Option<String> {
    let text = &word.text;
    if word.glob || text.is_empty() || text.contains(['/', '\\', '=', '$', ':']) {
        return None;
    }
    let lowered = text.to_ascii_lowercase();
    Some(
        lowered
            .strip_suffix(".exe")
            .map(str::to_string)
            .unwrap_or(lowered),
    )
}

/// Whether `args` carry one of the listed options in any spelling a
/// getopt-style parser accepts: a short flag alone, clustered (`-uo file`),
/// or with its value attached (`-o/tmp/x`), and a long option in full,
/// abbreviated to a prefix (`--outp`), or with `=value`. It errs toward
/// `true`: any letter of a single-dash word counts as a short flag.
fn has_option(args: &[&str], shorts: &str, longs: &[&str]) -> bool {
    args.iter().any(|arg| {
        if let Some(long) = arg.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            !name.is_empty() && longs.iter().any(|denied| denied.starts_with(name))
        } else if let Some(cluster) = arg.strip_prefix('-') {
            cluster.chars().any(|flag| shorts.contains(flag))
        } else {
            false
        }
    })
}

/// Whether every flag is one of `allowed`, compared without any `=value`.
fn only_flags(args: &[&str], allowed: &[&str]) -> bool {
    args.iter()
        .filter(|arg| arg.starts_with('-'))
        .all(|arg| allowed.contains(&arg.split('=').next().unwrap_or(arg)))
}

fn positional<'a>(args: &[&'a str]) -> Vec<&'a str> {
    args.iter()
        .copied()
        .filter(|arg| !arg.starts_with('-'))
        .collect()
}

fn segment_is_read_only(words: &[Word], scope: &Scope) -> bool {
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    let Some(program) = bare_program(first) else {
        return false;
    };
    let args = rest
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>();
    let Some(verdict) = program_is_read_only(&program, &args, scope.dialect) else {
        return false;
    };
    // A file named `-delete` must not become a flag through `find *`.
    if rest.iter().any(|word| {
        word.glob && (word.text.starts_with('-') || verdict.guarded_flags && word.leading_glob)
    }) {
        return false;
    }
    let pattern = (verdict.paths == Paths::AfterPattern)
        .then(|| rest.iter().position(|word| !word.text.starts_with('-')))
        .flatten();
    rest.iter()
        .enumerate()
        // Text arguments name files only when the shell expands them.
        .filter(|(index, word)| match verdict.paths {
            Paths::None => word.glob,
            Paths::All | Paths::AfterPattern => Some(*index) != pattern,
        })
        .all(|(_, word)| !leaves_workspace(word, &program, scope))
}

/// The read-only verdict for `program` run with `args`, or `None` when the
/// invocation is not known to be read-only.
fn program_is_read_only(program: &str, args: &[&str], dialect: ShellDialect) -> Option<ReadOnly> {
    let powershell = dialect == ShellDialect::PowerShell;
    if powershell && POWERSHELL_READERS.contains(&program) {
        return Some(ReadOnly::FILES);
    }
    if FILE_READERS.contains(&program) {
        return Some(ReadOnly::FILES);
    }
    if TEXT_ONLY.contains(&program) {
        return Some(ReadOnly::TEXT);
    }
    let allowed = |ok: bool, verdict: ReadOnly| ok.then_some(verdict);
    // A pattern given by flag (`-e`, `-f`, `--regexp`, `--file`, `--files`)
    // leaves every positional argument a path.
    let search = |flags: bool| {
        if flags {
            ReadOnly::FILES
        } else {
            ReadOnly::SEARCH
        }
    };
    match program {
        "grep" | "egrep" | "fgrep" => Some(search(has_option(args, "ef", &["regexp", "file"]))),
        "select-string" | "sls" if powershell => Some(ReadOnly::SEARCH),
        "rg" => allowed(
            // `--pre` and `--hostname-bin` run a program of the caller's choice.
            !has_option(args, "", &["pre", "pre-glob", "hostname-bin"]),
            ReadOnly {
                guarded_flags: true,
                ..search(has_option(args, "ef", &["regexp", "file", "files"]))
            },
        ),
        // `env` and `$ENV` read the environment, which may hold credentials.
        "jq" => allowed(
            !args
                .iter()
                .any(|arg| arg.to_ascii_lowercase().contains("env")),
            search(has_option(args, "f", &["from-file"])),
        ),
        "file" => allowed(!has_option(args, "C", &["compile"]), ReadOnly::GUARDED),
        "sort" => allowed(
            !has_option(args, "o", &["output", "compress-program"]),
            ReadOnly::GUARDED,
        ),
        // A second file name is the output file.
        "uniq" => allowed(positional(args).len() <= 1, ReadOnly::GUARDED),
        "tree" => allowed(!has_option(args, "o", &["output"]), ReadOnly::GUARDED),
        // Anything but a format or a display flag may set the clock.
        "date" => allowed(
            args.iter().all(|arg| {
                arg.starts_with('+')
                    || arg.starts_with("-I")
                    || matches!(
                        arg.split('=').next().unwrap_or(arg),
                        "-u" | "--utc"
                            | "--universal"
                            | "-R"
                            | "--rfc-email"
                            | "--rfc-2822"
                            | "--rfc-3339"
                            | "--iso-8601"
                    )
            }),
            ReadOnly::TEXT,
        ),
        "hostname" => allowed(
            args.iter()
                .all(|arg| matches!(*arg, "-s" | "-f" | "--short" | "--fqdn" | "--long")),
            ReadOnly::TEXT,
        ),
        // `find` takes its actions as whole words and never abbreviates them.
        "find" => allowed(
            !args.iter().any(|arg| {
                matches!(
                    *arg,
                    "-exec"
                        | "-execdir"
                        | "-ok"
                        | "-okdir"
                        | "-delete"
                        | "-fprint"
                        | "-fprint0"
                        | "-fprintf"
                        | "-fls"
                )
            }),
            ReadOnly::GUARDED,
        ),
        "git" => git_is_read_only(args),
        _ => None,
    }
}

/// Flags that make `git diff`, `log`, `show`, and the commands sharing their
/// options write a file or run an external diff program.
fn git_diff_writes(args: &[&str]) -> bool {
    has_option(args, "", &["output", "ext-diff"])
}

/// Flags of `git branch` and `git tag` that only list.
const GIT_LIST_FLAGS: &[&str] = &[
    "-l",
    "--list",
    "-a",
    "--all",
    "-r",
    "--remotes",
    "-v",
    "-vv",
    "--verbose",
    "--show-current",
    "--color",
    "--no-color",
    "--column",
    "--no-column",
    "-i",
    "--ignore-case",
    "--abbrev",
    "--no-abbrev",
    "--sort",
    "--format",
    "--contains",
    "--no-contains",
    "--merged",
    "--no-merged",
    "--points-at",
];

/// Whether `git branch` or `git tag` with `args` only lists: every flag is
/// a listing flag, and names appear only as patterns or commits of one that
/// puts the command in list mode.
fn git_lists(args: &[&str]) -> bool {
    let list_mode = args.iter().any(|arg| {
        matches!(
            arg.split('=').next().unwrap_or(arg),
            "-l" | "--list"
                | "--contains"
                | "--no-contains"
                | "--merged"
                | "--no-merged"
                | "--points-at"
        )
    });
    only_flags(args, GIT_LIST_FLAGS) && (list_mode || positional(args).is_empty())
}

fn git_is_read_only(args: &[&str]) -> Option<ReadOnly> {
    // `-C`, `-c`, `--git-dir`, `--exec-path`, and `--config-env` choose the
    // repository or its configuration, which can name programs to run.
    let mut rest = args;
    while rest.first() == Some(&"--no-pager") {
        rest = &rest[1..];
    }
    let (sub, args) = rest.split_first()?;
    let first = args.first().copied();
    let mut verdict = ReadOnly::GUARDED;
    let read_only = match *sub {
        "--version" | "version" => args.is_empty(),
        "status" | "rev-parse" | "ls-files" | "ls-tree" | "blame" | "describe"
        | "count-objects" | "merge-base" | "name-rev" | "for-each-ref" | "show-ref"
        | "rev-list" => true,
        // `--filters` and `--textconv` run the filter programs in the config.
        "cat-file" => !has_option(args, "", &["filters", "textconv"]),
        "grep" => {
            if !has_option(args, "ef", &[]) {
                verdict.paths = Paths::AfterPattern;
            }
            // `-O<cmd>` opens the matching files in a program.
            !has_option(args, "O", &["open-files-in-pager"])
        }
        "diff" | "log" | "show" | "shortlog" => !git_diff_writes(args),
        "branch" => git_lists(args),
        "tag" => {
            let count = |arg: &&str| {
                arg.strip_prefix("-n")
                    .is_some_and(|lines| lines.chars().all(|c| c.is_ascii_digit()))
            };
            let rest = args
                .iter()
                .copied()
                .filter(|arg| !count(arg))
                .collect::<Vec<_>>();
            // `-a` annotates and `-v` verifies a tag.
            git_lists(&rest)
                && !has_option(&rest, "av", &["all", "remotes", "verbose", "show-current"])
        }
        "remote" => {
            args.iter().all(|arg| matches!(*arg, "-v" | "--verbose"))
                || first == Some("get-url") && only_flags(args, &["--all", "--push"])
        }
        "config" => {
            (matches!(first, Some("get" | "list"))
                || args.iter().any(|arg| {
                    matches!(
                        *arg,
                        "--get" | "--get-all" | "--list" | "-l" | "--get-regexp" | "--get-urlmatch"
                    )
                }))
                && !has_option(
                    args,
                    "e",
                    &[
                        "add",
                        "replace-all",
                        "unset",
                        "unset-all",
                        "rename-section",
                        "remove-section",
                        "edit",
                    ],
                )
        }
        "stash" => first == Some("list") && !git_diff_writes(args),
        "worktree" => first == Some("list"),
        "reflog" => (args.is_empty() || first == Some("show")) && !git_diff_writes(args),
        "symbolic-ref" => {
            only_flags(args, &["-q", "--quiet", "--short", "--no-recurse"])
                && positional(args).len() <= 1
        }
        _ => false,
    };
    read_only.then_some(verdict)
}

/// The parts of an argument that may be a path: the argument itself, the
/// value of `--name=value` (or PowerShell's `-Name:value`), and a value
/// attached to short flags (`-f/etc/passwd`, `-I../include`).
fn path_candidates(arg: &str, dialect: ShellDialect) -> Vec<&str> {
    if !arg.starts_with('-') {
        return vec![arg];
    }
    let mut candidates = vec![arg
        .trim_start_matches('-')
        .trim_start_matches(|flag: char| flag.is_ascii_alphabetic())];
    candidates.extend(arg.split_once('=').map(|(_, value)| value));
    if dialect == ShellDialect::PowerShell {
        candidates.extend(arg.split_once(':').map(|(_, value)| value));
    }
    candidates
}

/// Whether an argument may name a file outside the working directory.
fn leaves_workspace(word: &Word, program: &str, scope: &Scope) -> bool {
    path_candidates(&word.text, scope.dialect)
        .into_iter()
        .any(|path| path_leaves_workspace(path, word.glob, program, scope))
}

fn path_leaves_workspace(path: &str, glob: bool, program: &str, scope: &Scope) -> bool {
    let powershell = scope.dialect == ShellDialect::PowerShell;
    let normalized = if powershell {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    let escapes = normalized.split('/').any(|component| {
        // Before bash 5.2 `.*` also matches `..`.
        component == ".."
            || glob && component.starts_with('.') && component[1..].starts_with(['*', '?', '['])
    });
    if escapes || normalized.starts_with('~') {
        return true;
    }
    // A drive (`C:\`) or, for a cmdlet, a provider such as `Env:` or `HKLM:`.
    let qualified = powershell
        && normalized.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty()
                && scheme.chars().all(|c| c.is_ascii_alphanumeric())
                && (scheme.len() == 1 || program != "git")
        });
    if !normalized.starts_with('/') && !qualified {
        return false;
    }
    if !powershell && path == "/dev/null" {
        return false;
    }
    !scope.roots.iter().any(|root| {
        let root = if powershell {
            root.replace('\\', "/").to_ascii_lowercase()
        } else {
            root.to_string()
        };
        let root = root.trim_end_matches('/');
        let path = if powershell {
            normalized.to_ascii_lowercase()
        } else {
            normalized.clone()
        };
        !root.is_empty()
            && path
                .strip_prefix(root)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: ShellDialect = ShellDialect::Posix;

    #[test]
    fn read_only_commands_and_pipelines() {
        for command in [
            "ls -la",
            "ls -la src/",
            "ls *.md",
            "git status",
            "git --no-pager log --oneline -20",
            "git log --oneline -5",
            "git log -p --since='2 weeks ago' -- src/main.rs",
            "git diff HEAD~1",
            "git diff origin/main..HEAD --stat",
            "git show HEAD:src/main.rs",
            "git branch -a",
            "git branch --show-current",
            "git tag -l 'v*'",
            "git remote -v",
            "git remote get-url origin",
            "git config --get user.name",
            "git stash list",
            "git grep -n TODO",
            "git --version",
            "rg foo src",
            "rg -n 'fn main' crates | head -20",
            "rg 'foo$' src",
            "rg --files | wc -l",
            "cat Cargo.toml && git branch",
            "cat src/main.rs | head -20",
            "grep -r foo src 2>/dev/null",
            "grep -rn '/api/v1' src",
            "find . -name '*.rs'",
            "find src -type f -newer Cargo.toml | sort | uniq -c | sort -rn",
            "git log 2>&1 | head",
            "wc -l src/*.rs",
            "jq -r '.version' package.json",
            "sort -u -k2 names.txt",
            "tree -L 2",
            "date +%s",
            "echo \"/not/a/path\"",
            "du -sh *",
            "which cargo",
            "cat /dev/null",
        ] {
            assert!(is_read_only(command, P), "{command}");
        }
    }

    #[test]
    fn mutating_or_unprovable_commands() {
        for command in [
            "rm -rf target",
            "echo hi > out.txt",
            "cat a >> b",
            "git commit -m x",
            "git branch new-branch",
            "git -c core.pager=sh log",
            "find . -delete",
            "find . -exec rm {} ;",
            "ls $(pwd)",
            "ls `pwd`",
            "echo \"$(whoami)\"",
            "sort -o out a",
            "sleep 10 &",
            "$CMD status",
            "FOO=1 ls",
            "rg --pre ./x foo",
            "git diff --output=patch",
            "cat <<EOF",
            "sed -i s/a/b/ f",
            "ls; rm x",
            "",
        ] {
            assert!(!is_read_only(command, P), "{command}");
        }
    }

    #[test]
    fn expansion_keeps_a_command_from_being_read_only() {
        for command in [
            // bash turns `$'-exec'` into `-exec`.
            "find . $'-exec' sh -c 'id' \\;",
            "find . $IFS-delete",
            "echo \"$ANTHROPIC_API_KEY\"",
            "echo $HOME",
            "cat $FILE",
            "ls \"$HOME\"",
            "git log $'--output=x'",
        ] {
            assert!(!is_read_only(command, P), "{command}");
        }
        // Single quotes and a backslash keep `$` literal.
        assert!(is_read_only("grep -n 'total$' report.txt", P));
        assert!(is_read_only("grep -n total\\$ report.txt", P));
        let d = ShellDialect::PowerShell;
        assert!(!is_read_only("Get-Content $env:USERPROFILE\\x", d));
        assert!(is_read_only("Get-Content notes.txt 2>$null", d));
    }

    #[test]
    fn only_bare_program_names_are_read_only() {
        for command in ["./ls", "tools/cat README.md", "/bin/ls", "bin\\\\cat x"] {
            assert!(!is_read_only(command, P), "{command}");
        }
        let d = ShellDialect::PowerShell;
        assert!(!is_read_only(r".\cat.exe README.md", d));
        assert!(!is_read_only(r"C:\tools\rg.exe foo", d));
        assert!(is_read_only("cat.exe README.md", d));
    }

    #[test]
    fn flags_that_write_or_run_are_found_in_every_spelling() {
        for command in [
            "sort -o/tmp/out names.txt",
            "sort -uo out names.txt",
            "sort --output=out names.txt",
            "sort --outp=out names.txt",
            "sort --ou out names.txt",
            "sort --compress-program=sh names.txt",
            "tree -o out.txt",
            "tree -ao out.txt",
            "date -s 2020-01-01",
            "date --set=2020-01-01",
            "date 010100002030",
            "hostname evil",
            "uniq in.txt out.txt",
            "file -C -m magic",
            "find . -fprint out",
            "find . -okdir rm {} ;",
            "rg --pre=./x foo",
            "rg --pre-glob '*.pdf' --pre ./x foo",
            "rg --hostname-bin ./x foo",
            "rg --hostname-bin=./x foo",
            "git diff --outp=patch",
            "git log --output patch",
            "git show --ext-diff",
            "git stash list --output=x",
            "git reflog show --output=x",
            "git grep -O sh foo",
            "git grep -Osh foo",
            "git grep -nO foo",
            "git grep --open-files-in-pager=sh foo",
            "git grep --open-files-in-pager foo",
            "git cat-file --filters HEAD:x",
            "git symbolic-ref -d HEAD",
            "git symbolic-ref --delete HEAD",
            "git symbolic-ref HEAD refs/heads/x",
            "git branch -D old",
            "git branch --unset-upstream",
            "git branch --set-upstream-to=origin/main",
            "git branch --edit-description",
            "git tag v1",
            "git tag -d v1",
            "git tag -a",
            "git remote add x url",
            "git config user.name x",
            "git config --list --edit",
            "git config --unset user.name",
            "jq -n env",
            "jq -n '$ENV.SECRET'",
        ] {
            assert!(!is_read_only(command, P), "{command}");
        }
    }

    #[test]
    fn git_cannot_be_pointed_at_another_repository_or_config() {
        for command in [
            "git -C crates diff HEAD~1",
            "git -C vendor/evil status",
            "git -c core.fsmonitor=./x status",
            "git --config-env=core.fsmonitor=X status",
            "git --git-dir=vendor/evil status",
            "git --exec-path=. status",
            "git --no-pager -C x log",
        ] {
            assert!(!is_read_only(command, P), "{command}");
        }
    }

    #[test]
    fn file_names_cannot_become_flags_through_globs() {
        for command in [
            "find * -name x",
            "sort *",
            "uniq *",
            "git log *",
            "rg foo -g *.rs",
            "ls -*",
        ] {
            assert!(!is_read_only(command, P), "{command}");
        }
        // Programs without a dangerous flag take any file name.
        assert!(is_read_only("cat *.md", P));
        assert!(is_read_only("sort data/*.txt", P));
    }

    #[test]
    fn arguments_stay_inside_the_working_directory() {
        for command in [
            "cat ~/.ssh/id_rsa",
            "cat /etc/passwd",
            "cat ../secret",
            "ls ..",
            "ls src/../..",
            "ls ~",
            "head -n1 ~root/.profile",
            "grep -r token /home",
            "grep -f/etc/passwd x",
            "grep --file=/etc/passwd x",
            "grep -e foo /etc/passwd",
            "rg foo ../other",
            "rg --files /etc",
            "find / -name id_rsa",
            "git diff --no-index /etc/passwd x",
            "git blame --contents=/etc/passwd x",
            "wc -l --files0-from=../list",
            "diff -I../x a b",
            // Before bash 5.2 `.*` matches `..`.
            "cat .*/secret",
            "ls .*",
            "echo /etc/*",
            "echo ~/.ssh/*",
        ] {
            assert!(!is_read_only(command, P), "{command}");
        }
        assert!(is_read_only("cat .github/workflows/*.yml", P));
        assert!(is_read_only("cat .env.example", P));

        // Absolute paths are accepted under the workspace only.
        let roots = ["/work/repo"];
        for command in [
            "ls -la /work/repo/src",
            "cat /work/repo/a.txt | head",
            "ls /work/repo",
        ] {
            assert!(!is_read_only(command, P), "{command}");
            assert!(is_read_only_within(command, P, &roots), "{command}");
        }
        for command in [
            "ls /work/repository",
            "cat /work/repo/../secret",
            "cat /work/other/a.txt",
        ] {
            assert!(!is_read_only_within(command, P, &roots), "{command}");
        }
    }

    #[test]
    fn powershell_commands_use_their_own_names_and_paths() {
        let d = ShellDialect::PowerShell;
        for command in [
            "Get-ChildItem",
            "Get-ChildItem src -Recurse",
            r"Get-Content .\src\main.rs | Select-String foo",
            "Get-ChildItem | Sort-Object Name | Select-Object -First 5",
            r"Select-String -Path src\*.rs -Pattern foo",
            "git show HEAD:README.md",
        ] {
            assert!(is_read_only(command, d), "{command}");
        }
        for command in [
            r"Get-ChildItem C:\repo\src",
            r"Get-Content ..\secret.txt",
            r"Get-Content \\server\share\x",
            "Get-ChildItem Env:",
            "Get-Item Env:SECRET",
            r"Get-Item -Path:HKLM:\Software",
            "cat ~/x",
        ] {
            assert!(!is_read_only(command, d), "{command}");
        }
        assert!(is_read_only_within(
            r"Get-ChildItem C:\Repo\src",
            d,
            &[r"c:\repo"]
        ));
        assert!(!is_read_only_within(
            r"Get-ChildItem C:\repo2\src",
            d,
            &[r"C:\repo"]
        ));
        // Cmdlet aliases are other programs outside PowerShell.
        for command in ["sls deploy", "gci", "gc notes.txt", "measure x"] {
            assert!(!is_read_only(command, P), "{command}");
        }
        assert_eq!(
            simple_words(r"type C:\a\b.txt", d).unwrap(),
            vec!["type".to_string(), r"C:\a\b.txt".to_string()]
        );
    }

    #[test]
    fn prefix_matching_requires_simple_commands() {
        assert!(prefix_matches("cargo test", "cargo test -p milim-tools", P));
        assert!(prefix_matches("cargo test", "cargo   test", P));
        assert!(!prefix_matches("cargo test", "cargo testing", P));
        assert!(!prefix_matches("cargo test", "cargo test && rm -rf /", P));
        assert!(!prefix_matches("cargo test", "cargo test; ls", P));
        assert!(!prefix_matches("cargo test", "cargo", P));
        assert!(!prefix_matches("", "cargo", P));
        assert!(prefix_matches(
            "npm run 'build app'",
            "npm run \"build app\" --x",
            P
        ));
    }
}
