//! Deferred tools: registered and callable, but left out of the model
//! request's tool list. `tool_search` finds them and returns their schemas;
//! `call_tool` runs one by name. The agent loop resolves a `call_tool` call
//! to the tool it names before approval, hooks, and execution, so the request
//! keeps one stable tool list (and its provider prompt cache) however many
//! deferred tools a run has.

use std::sync::Arc;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use milim_core::{Error, Result};

use crate::{Tool, ToolConcurrency, ToolEffect};

/// Name of the deferred-tool search tool.
pub const TOOL_SEARCH_TOOL: &str = "tool_search";
/// Name of the deferred-tool dispatch tool.
pub const CALL_TOOL_TOOL: &str = "call_tool";

const DEFAULT_MAX_RESULTS: usize = 5;
const MAX_RESULTS: usize = 20;

/// Searches one registry's deferred tools. Rebuilt whenever the registry's
/// tool set changes, so it never offers a tool the run can no longer call.
pub(crate) struct ToolSearchTool {
    pub(crate) tools: Vec<Arc<dyn Tool>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolSearchArgs {
    query: String,
    #[serde(default)]
    max_results: Option<usize>,
}

impl ToolSearchTool {
    fn find(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.tools
            .iter()
            .find(|tool| tool.name() == name)
            .or_else(|| {
                self.tools
                    .iter()
                    .find(|tool| tool.aliases().iter().any(|alias| alias == name))
            })
    }

    /// Deferred tools matching the query's keywords, best first. Keywords
    /// are compared as whole words with plurals folded ("issues" finds
    /// `create_issue`) and filler words ("a", "to") ignored. A term in a
    /// tool's name counts more than one in its description; ties keep name
    /// order so a query always returns the same tools.
    fn search(&self, query: &str, limit: usize) -> Vec<&Arc<dyn Tool>> {
        let (terms, names_only) = query_terms(query);
        let mut scored: Vec<(usize, &Arc<dyn Tool>)> = self
            .tools
            .iter()
            .filter_map(|tool| {
                let name = tool.name().to_lowercase();
                let name_words = words(&name);
                let description = tool.description().to_lowercase();
                let description_words = words(&description);
                let score: usize = terms
                    .iter()
                    .map(|term| {
                        // Substrings only count for terms long enough to
                        // mean something inside a longer word (`createIssue`,
                        // "repo" in "repository").
                        let within = |text: &str| {
                            term.len() >= MIN_SUBSTRING_TERM && text.contains(term.as_str())
                        };
                        if name_words.contains(term) {
                            3
                        } else if within(&name) {
                            2
                        } else if !names_only
                            && (description_words.contains(term) || within(&description))
                        {
                            1
                        } else {
                            0
                        }
                    })
                    .sum();
                (score > 0).then_some((score, tool))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name().cmp(b.1.name())));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, tool)| tool)
            .collect()
    }
}

/// Shortest query term matched inside a longer word.
const MIN_SUBSTRING_TERM: usize = 4;

/// Words too common to say which tool a query is after.
const STOPWORDS: &[&str] = &[
    "a", "all", "an", "and", "any", "are", "as", "at", "be", "by", "can", "could", "do", "doe",
    "for", "from", "have", "how", "i", "if", "in", "into", "is", "it", "its", "me", "my", "need",
    "of", "on", "or", "our", "please", "should", "so", "some", "that", "the", "these", "thi",
    "those", "to", "tool", "want", "we", "what", "which", "will", "with", "would", "you", "your",
];

/// Lowercased alphanumeric words with plural endings folded, so "issues",
/// "queries", and "branches" match "issue", "query", and "branch". The same
/// folding is applied to queries and to tool names and descriptions.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| singular(&word.to_lowercase()))
        .collect()
}

fn singular(word: &str) -> String {
    if !word.is_ascii() || word.len() < 4 {
        return word.to_string();
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    for ending in ["sses", "shes", "ches", "xes", "zes"] {
        if word.ends_with(ending) {
            return word[..word.len() - 2].to_string();
        }
    }
    match word.strip_suffix('s') {
        Some(stem) if !stem.ends_with(['s', 'u', 'i']) => stem.to_string(),
        _ => word.to_string(),
    }
}

/// A keyword query's distinct terms without filler words, and whether they
/// may only match tool names: a query made only of filler words keeps them,
/// so it can still find a tool named that way, but never matches on
/// descriptions, where such words are everywhere.
fn query_terms(query: &str) -> (Vec<String>, bool) {
    let mut all = words(query);
    let mut seen = std::collections::HashSet::new();
    all.retain(|word| seen.insert(word.clone()));
    let significant: Vec<String> = all
        .iter()
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .cloned()
        .collect();
    if significant.is_empty() {
        (all, true)
    } else {
        (significant, false)
    }
}

fn describe(tool: &Arc<dyn Tool>) -> Value {
    json!({
        "name": tool.name(),
        "description": tool.description(),
        "input_schema": tool.input_schema(),
    })
}

#[async_trait]
impl Tool for ToolSearchTool {
    fn name(&self) -> &str {
        TOOL_SEARCH_TOOL
    }

    fn description(&self) -> &str {
        "Find deferred tools (listed by name in the system prompt) and load their descriptions and input schemas. Pass keywords as `query`, or `select:name1,name2` for exact names. Then run a tool with `call_tool`."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Keywords to match against deferred tool names and descriptions, or `select:name1,name2` to load exact tools."
                },
                "max_results": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_RESULTS,
                    "default": DEFAULT_MAX_RESULTS,
                    "description": "Most tools to return for a keyword query."
                }
            },
            "required": ["query"],
            "additionalProperties": false
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }

    async fn invoke(&self, args: Value) -> Result<Value> {
        let args: ToolSearchArgs = serde_json::from_value(args).map_err(|error| {
            Error::InvalidRequest(format!("invalid tool_search arguments: {error}"))
        })?;
        let query = args.query.trim();
        if query.is_empty() {
            return Err(Error::InvalidRequest("query is required".into()));
        }
        if let Some(names) = query.strip_prefix("select:") {
            let mut tools = Vec::new();
            let mut not_found = Vec::new();
            for name in names
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
            {
                match self.find(name) {
                    Some(tool) => tools.push(describe(tool)),
                    None => not_found.push(name.to_string()),
                }
            }
            let mut result = json!({ "tools": tools });
            if !not_found.is_empty() {
                result["not_found"] = json!(not_found);
            }
            return Ok(result);
        }
        let limit = args
            .max_results
            .unwrap_or(DEFAULT_MAX_RESULTS)
            .clamp(1, MAX_RESULTS);
        let tools: Vec<Value> = self
            .search(query, limit)
            .into_iter()
            .map(describe)
            .collect();
        let empty = tools.is_empty();
        let mut result = json!({ "tools": tools });
        if empty {
            result["hint"] = json!(
                "No deferred tool matched. Try other keywords, or `select:` a name from the system prompt's list."
            );
        }
        Ok(result)
    }
}

/// Runs a deferred tool by name. The agent loop resolves each `call_tool`
/// call to the tool it names (see `ToolRegistry::resolve_proxy_call`), so
/// approval, hooks, MCP App UI, and the transcript see the real tool; this
/// tool itself only carries the model-facing schema.
pub(crate) struct CallToolTool;

#[async_trait]
impl Tool for CallToolTool {
    fn name(&self) -> &str {
        CALL_TOOL_TOOL
    }

    fn description(&self) -> &str {
        "Run a deferred tool by name. Load its input schema with `tool_search` first; `arguments` must match that schema. Approval and results work as if you called the tool directly."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "Exact name of the deferred tool to run." },
                "arguments": {
                    "type": "object",
                    "description": "Arguments for that tool, matching its input schema.",
                    "additionalProperties": true
                }
            },
            "required": ["name"],
            "additionalProperties": false
        })
    }

    async fn invoke(&self, args: Value) -> Result<Value> {
        let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
        Err(Error::InvalidRequest(format!(
            "`{name}` is not a tool this run can call through call_tool"
        )))
    }
}

/// The tool a `call_tool` call runs and its encoded arguments, or `None`
/// when `arguments` do not name one (the call then fails `call_tool`'s own
/// schema). `arguments` may be an object, a JSON-encoded object, or absent.
pub(crate) fn proxy_target(arguments: &str) -> Option<(String, String)> {
    let args: Value = serde_json::from_str(arguments).ok()?;
    let name = args.get("name")?.as_str()?.trim();
    if name.is_empty() || name == CALL_TOOL_TOOL {
        return None;
    }
    let arguments = match args.get("arguments") {
        None | Some(Value::Null) => "{}".to_string(),
        Some(Value::String(encoded)) => encoded.clone(),
        Some(value) => value.to_string(),
    };
    Some((name.to_string(), arguments))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Described(&'static str, &'static str);

    #[async_trait]
    impl Tool for Described {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            self.1
        }
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }
        async fn invoke(&self, _args: Value) -> Result<Value> {
            Ok(Value::Null)
        }
    }

    fn catalog() -> ToolSearchTool {
        let tools: [(&'static str, &'static str); 6] = [
            ("github__create_issue", "Open a new issue in a repository."),
            ("github__listBranches", "List the branches of a repository."),
            (
                "linear__search",
                "Search a team's tickets to find matching work.",
            ),
            ("notion__query_database", "Run a query against a database."),
            ("schedule_list", "List scheduled automations."),
            ("slack__post_message", "Send a message to a channel."),
        ];
        ToolSearchTool {
            tools: tools
                .into_iter()
                .map(|(name, description)| Arc::new(Described(name, description)) as Arc<dyn Tool>)
                .collect(),
        }
    }

    fn search(query: &str) -> Vec<String> {
        catalog()
            .search(query, MAX_RESULTS)
            .into_iter()
            .map(|tool| tool.name().to_string())
            .collect()
    }

    #[test]
    fn plurals_match_singular_tool_names_and_descriptions() {
        assert_eq!(search("issues"), ["github__create_issue"]);
        assert_eq!(search("queries"), ["notion__query_database"]);
        assert_eq!(search("databases"), ["notion__query_database"]);
        assert_eq!(search("messages"), ["slack__post_message"]);
        // A plural inside a camelCase name, and one only in a description.
        assert_eq!(search("branch"), ["github__listBranches"]);
        assert_eq!(search("ticket"), ["linear__search"]);
        assert_eq!(search("automation"), ["schedule_list"]);
    }

    #[test]
    fn filler_words_do_not_match_every_description() {
        // "a" and "to" used to hit almost every description as substrings.
        assert_eq!(
            search("send a message to a channel"),
            ["slack__post_message"]
        );
        assert_eq!(search("how do I open an issue"), ["github__create_issue"]);
        assert!(search("to a the of").is_empty());
        // Short terms match whole words only: "is" is not found in "list".
        assert!(search("is").is_empty());
        assert_eq!(
            query_terms("List the Issues, list issues!"),
            (vec!["list".to_string(), "issue".to_string()], false)
        );
        // Only filler words: they can still name a tool, nothing more.
        let named = ToolSearchTool {
            tools: vec![
                Arc::new(Described("do_all", "Run everything.")) as Arc<dyn Tool>,
                Arc::new(Described("other", "Do all of it.")) as Arc<dyn Tool>,
            ],
        };
        let found = named.search("do it all", MAX_RESULTS);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name(), "do_all");
    }

    #[test]
    fn name_hits_outrank_description_hits_and_ties_keep_name_order() {
        assert_eq!(
            search("search repository"),
            [
                "linear__search",
                "github__create_issue",
                "github__listBranches"
            ]
        );
        assert_eq!(search("list"), ["schedule_list", "github__listBranches"]);
        // Longer terms still match inside words; "repo" finds "repository".
        assert_eq!(
            search("repo"),
            ["github__create_issue", "github__listBranches"]
        );
    }
}
