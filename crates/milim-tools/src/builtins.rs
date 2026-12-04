//! Built-in tools available out of the box.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use milim_core::api::openai::ChatMessage;
use milim_core::{Error, Result};

use crate::html::{html_to_text, TextFlavor};
use crate::{Tool, ToolConcurrency, ToolEffect, ToolUiDescriptor};

/// Max characters of rendered content returned by one `http_fetch` page.
/// Rendered content one `http_fetch` call returns; longer pages continue with `offset`.
const MAX_FETCH_PAGE_BYTES: usize = crate::MODEL_TEXT_BUDGET_BYTES;
const MAX_FETCH_BYTES: usize = 1024 * 1024;
const MAX_REDIRECTS: usize = 5;
/// Sent with every fetch: many sites answer 403 to a request without them.
const FETCH_USER_AGENT: &str = "Mozilla/5.0 (compatible; milim http_fetch)";
const FETCH_ACCEPT: &str =
    "text/html,application/xhtml+xml,application/json;q=0.9,text/plain;q=0.9,*/*;q=0.8";
const MAX_CHART_SERIES: usize = 8;
const MAX_CHART_POINTS: usize = 400;

/// Echoes its arguments back — deterministic, handy for testing tool loops.
pub struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo"
    }

    fn description(&self) -> &str {
        "Echo the provided arguments back to the caller."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "text": { "type": "string", "description": "Text to echo." } },
            "additionalProperties": true
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }

    async fn invoke(&self, args: Value) -> Result<Value> {
        Ok(json!({ "echoed": args }))
    }
}

/// Returns the current time as unix seconds + RFC-3339-ish UTC string.
pub struct CurrentTimeTool;

#[async_trait]
impl Tool for CurrentTimeTool {
    fn name(&self) -> &str {
        "current_time"
    }

    fn description(&self) -> &str {
        concat!(
            "Get the current UTC time as a unix timestamp in seconds, e.g. {\"unix\": 1767225600}.\n",
            "Use it when the exact time matters: elapsed time, deadlines, or timestamps to write into files.\n",
            "Don't call it just to learn today's date when the conversation already states it. Takes no arguments: {}"
        )
    }

    fn input_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }

    async fn invoke(&self, _args: Value) -> Result<Value> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Ok(json!({ "unix": now }))
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChartSpec {
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subtitle: Option<String>,
    #[serde(rename = "type")]
    chart_type: ChartType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    orientation: Option<ChartOrientation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x_format: Option<ChartNumberFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y_format: Option<ChartNumberFormat>,
    series: Vec<ChartSeries>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChartType {
    Bar,
    Line,
    Pie,
    Scatter,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChartOrientation {
    Vertical,
    Horizontal,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChartNumberFormat {
    style: ChartNumberStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    precision: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notation: Option<ChartNumberNotation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sign_display: Option<ChartSignDisplay>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChartNumberStyle {
    Number,
    Percent,
    Currency,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChartNumberNotation {
    Standard,
    Compact,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ChartSignDisplay {
    Auto,
    Always,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChartSeries {
    name: String,
    points: Vec<ChartPoint>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChartPoint {
    x: ChartX,
    y: f64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum ChartX {
    Text(String),
    Number(f64),
}

/// Render a bounded native chart at the exact tool-call position in chat.
pub struct RenderChartTool;

impl RenderChartTool {
    fn validate(spec: &ChartSpec) -> Result<()> {
        validate_chart_text(&spec.title, "title", 160, false)?;
        if let Some(value) = &spec.subtitle {
            validate_chart_text(value, "subtitle", 300, true)?;
        }
        if let Some(value) = &spec.x_label {
            validate_chart_text(value, "x_label", 80, true)?;
        }
        if let Some(value) = &spec.y_label {
            validate_chart_text(value, "y_label", 80, true)?;
        }
        if spec.orientation.is_some() && !matches!(spec.chart_type, ChartType::Bar) {
            return Err(Error::InvalidRequest(
                "orientation is supported only for bar charts".to_string(),
            ));
        }
        if spec.x_format.is_some() && !matches!(spec.chart_type, ChartType::Scatter) {
            return Err(Error::InvalidRequest(
                "x_format is supported only for scatter charts".to_string(),
            ));
        }
        if let Some(format) = &spec.x_format {
            validate_chart_number_format(format, "x_format")?;
        }
        if let Some(format) = &spec.y_format {
            validate_chart_number_format(format, "y_format")?;
        }
        if spec.series.is_empty() || spec.series.len() > MAX_CHART_SERIES {
            return Err(Error::InvalidRequest(format!(
                "series must contain 1 to {MAX_CHART_SERIES} entries"
            )));
        }
        if matches!(spec.chart_type, ChartType::Pie) && spec.series.len() != 1 {
            return Err(Error::InvalidRequest(
                "pie charts require exactly one series".to_string(),
            ));
        }
        if matches!(spec.chart_type, ChartType::Pie) && spec.series[0].points.len() > 12 {
            return Err(Error::InvalidRequest(
                "pie charts support at most 12 slices".to_string(),
            ));
        }
        let mut point_count = 0;
        for series in &spec.series {
            validate_chart_text(&series.name, "series name", 80, false)?;
            if series.points.is_empty() {
                return Err(Error::InvalidRequest(
                    "each series must contain at least one point".to_string(),
                ));
            }
            point_count += series.points.len();
            for point in &series.points {
                if !point.y.is_finite() {
                    return Err(Error::InvalidRequest(
                        "chart values must be finite numbers".to_string(),
                    ));
                }
                match &point.x {
                    ChartX::Text(value) => {
                        validate_chart_text(value, "point x", 80, false)?;
                        if matches!(spec.chart_type, ChartType::Scatter) {
                            return Err(Error::InvalidRequest(
                                "scatter chart x values must be numbers".to_string(),
                            ));
                        }
                    }
                    ChartX::Number(value) if !value.is_finite() => {
                        return Err(Error::InvalidRequest(
                            "chart x values must be finite".to_string(),
                        ));
                    }
                    ChartX::Number(_) => {}
                }
            }
        }
        if point_count > MAX_CHART_POINTS {
            return Err(Error::InvalidRequest(format!(
                "chart data exceeds the {MAX_CHART_POINTS}-point limit"
            )));
        }
        if matches!(spec.chart_type, ChartType::Pie)
            && (spec.series[0].points.iter().any(|point| point.y < 0.0)
                || spec.series[0]
                    .points
                    .iter()
                    .map(|point| point.y)
                    .sum::<f64>()
                    <= 0.0)
        {
            return Err(Error::InvalidRequest(
                "pie chart values must be non-negative with a positive total".to_string(),
            ));
        }
        Ok(())
    }
}

fn validate_chart_text(value: &str, field: &str, max: usize, allow_empty: bool) -> Result<()> {
    let length = value.chars().count();
    if (!allow_empty && value.trim().is_empty()) || length > max {
        return Err(Error::InvalidRequest(format!(
            "{field} must be {}at most {max} characters",
            if allow_empty { "" } else { "non-empty and " }
        )));
    }
    Ok(())
}

fn validate_chart_number_format(format: &ChartNumberFormat, field: &str) -> Result<()> {
    if format.precision.is_some_and(|precision| precision > 4) {
        return Err(Error::InvalidRequest(format!(
            "{field}.precision must be between 0 and 4"
        )));
    }
    match (&format.style, &format.currency) {
        (ChartNumberStyle::Currency, Some(currency))
            if currency.len() == 3
                && currency
                    .bytes()
                    .all(|character| character.is_ascii_uppercase()) => {}
        (ChartNumberStyle::Currency, _) => {
            return Err(Error::InvalidRequest(format!(
                "{field}.currency must be a three-letter uppercase code for currency values"
            )));
        }
        (_, Some(_)) => {
            return Err(Error::InvalidRequest(format!(
                "{field}.currency is allowed only when style is currency"
            )));
        }
        _ => {}
    }
    Ok(())
}

#[async_trait]
impl Tool for RenderChartTool {
    fn name(&self) -> &str {
        "render_chart"
    }

    fn description(&self) -> &str {
        concat!(
            "Render a native inline bar, line, pie, or scatter chart in the Milim transcript. Bar charts may be vertical or horizontal.\n",
            "Use it when the user asks to plot or visualize structured numeric data you already have.\n",
            "Don't use it for text tables, diagrams, or numbers you would have to invent.\n",
            "Example: {\"title\": \"Build time\", \"type\": \"bar\", \"y_label\": \"seconds\", \"series\": [{\"name\": \"main\", \"points\": [{\"x\": \"Mon\", \"y\": 41}, {\"x\": \"Tue\", \"y\": 37}]}]}"
        )
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "maxLength": 160 },
                "subtitle": { "type": "string", "maxLength": 300 },
                "type": { "type": "string", "enum": ["bar", "line", "pie", "scatter"] },
                "orientation": { "type": "string", "enum": ["vertical", "horizontal"], "description": "Optional bar direction. Defaults to vertical and is supported only for bar charts." },
                "x_label": { "type": "string", "maxLength": 80 },
                "y_label": { "type": "string", "maxLength": 80 },
                "x_format": chart_number_format_schema("Format numeric scatter x values."),
                "y_format": chart_number_format_schema("Format y values. Percent values use percentage points, so 2.5 renders as 2.5%."),
                "series": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_CHART_SERIES,
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "maxLength": 80 },
                            "points": {
                                "type": "array",
                                "minItems": 1,
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "x": { "type": ["string", "number"], "description": "Category/time label, or a numeric x value for scatter charts." },
                                        "y": { "type": "number" }
                                    },
                                    "required": ["x", "y"],
                                    "additionalProperties": false
                                }
                            }
                        },
                        "required": ["name", "points"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["title", "type", "series"],
            "additionalProperties": false
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    fn ui(&self) -> Option<ToolUiDescriptor> {
        Some(ToolUiDescriptor::NativeChart)
    }

    async fn invoke(&self, args: Value) -> Result<Value> {
        let spec: ChartSpec = serde_json::from_value(args)
            .map_err(|error| Error::InvalidRequest(format!("invalid chart: {error}")))?;
        Self::validate(&spec)?;
        serde_json::to_value(spec).map_err(Into::into)
    }
}

fn chart_number_format_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "style": { "type": "string", "enum": ["number", "percent", "currency"] },
            "currency": { "type": "string", "pattern": "^[A-Z]{3}$" },
            "precision": { "type": "integer", "minimum": 0, "maximum": 4 },
            "notation": { "type": "string", "enum": ["standard", "compact"] },
            "sign_display": { "type": "string", "enum": ["auto", "always"] }
        },
        "required": ["style"],
        "additionalProperties": false
    })
}

/// The host a fetch of `url` contacts, as chat allowances and
/// [`FetchHostTrust`] compare it: lower-case, without a trailing dot or a
/// leading `www.`, whatever the port. `None` unless the URL is `http(s)`.
pub fn fetch_host(url: &str) -> Option<String> {
    url_host(&reqwest::Url::parse(url.trim()).ok()?)
}

fn url_host(url: &reqwest::Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    (!host.is_empty()).then(|| host.to_string())
}

/// The hosts one run's `http_fetch` may contact without asking: those of
/// links the user wrote and of results `web_search` returned. A URL the
/// model composes for any other host could carry data off the machine in
/// its path or query, so it needs a person's approval first.
///
/// Clones share one set, so a search result becomes fetchable in the same
/// run.
#[derive(Clone, Default)]
pub struct FetchHostTrust {
    hosts: Arc<Mutex<BTreeSet<String>>>,
}

impl FetchHostTrust {
    /// Trust the host of `url`.
    pub fn trust_url(&self, url: &str) {
        if let (Some(host), Ok(mut hosts)) = (fetch_host(url), self.hosts.lock()) {
            hosts.insert(host);
        }
    }

    /// Trust the host of every `http(s)` link written in `text`.
    pub fn trust_links_in(&self, text: &str) {
        let lowered = text.to_ascii_lowercase();
        let mut from = 0;
        while let Some(found) = lowered[from..].find("http") {
            let start = from + found;
            let end = text[start..]
                .find(|c: char| c.is_whitespace() || "<>\"'`()[]{}|\\^".contains(c))
                .map_or(text.len(), |length| start + length);
            self.trust_url(text[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?']));
            from = start + "http".len();
        }
    }

    /// Trust what a conversation already introduced: links in the user's
    /// messages, and the result URLs of earlier `web_search` calls.
    pub fn trust_conversation(&self, messages: &[ChatMessage]) {
        let mut searches = BTreeSet::new();
        for message in messages {
            match message.role.as_str() {
                "user" => self.trust_links_in(&message.text_content()),
                "assistant" => searches.extend(
                    message
                        .tool_calls
                        .iter()
                        .flatten()
                        .filter(|call| call.function.name == "web_search")
                        .filter_map(|call| call.id.clone()),
                ),
                "tool"
                    if message
                        .tool_call_id
                        .as_ref()
                        .is_some_and(|id| searches.contains(id)) =>
                {
                    self.trust_search_results(&message.text_content());
                }
                _ => {}
            }
        }
    }

    /// Trust the URL line under each numbered title of `web_search`'s
    /// reply. Snippets are page text and introduce nothing.
    fn trust_search_results(&self, text: &str) {
        let mut numbered = false;
        for line in text.lines() {
            let entry = line.trim();
            if numbered && !entry.contains(char::is_whitespace) {
                self.trust_url(entry);
            }
            numbered = entry
                .split_once(". ")
                .is_some_and(|(number, _)| number.parse::<u32>().is_ok());
        }
    }

    /// Whether `url`'s host was introduced by the user or a search.
    pub fn trusts_url(&self, url: &str) -> bool {
        fetch_host(url).is_some_and(|host| self.trusts_host(&host))
    }

    fn trusts_host(&self, host: &str) -> bool {
        self.hosts.lock().is_ok_and(|hosts| hosts.contains(host))
    }
}

/// What `http_fetch` does with a host outside its [`FetchHostTrust`].
#[derive(Clone)]
enum UntrustedHosts {
    /// Report the call as not read-only, so Review asks before it runs.
    Ask(FetchHostTrust),
    /// Refuse the call: the run has nobody to ask.
    Refuse(FetchHostTrust),
}

/// Fetch an `http(s)` URL and return its status and a readable page of its body.
///
/// On its own the tool fetches any public URL. A run that takes its URLs
/// from a model binds it to a [`FetchHostTrust`] so a fetch cannot quietly
/// send data to a host of the model's choosing.
#[derive(Clone, Default)]
pub struct HttpFetchTool {
    untrusted: Option<UntrustedHosts>,
    url_filter: Option<crate::WebSearchQueryFilter>,
}

impl HttpFetchTool {
    /// Fetch hosts in `trust` as a read-only call and report any other host
    /// as a call that needs approval.
    pub fn asking_for_hosts_outside(mut self, trust: FetchHostTrust) -> Self {
        self.untrusted = Some(UntrustedHosts::Ask(trust));
        self
    }

    /// Fetch hosts in `trust` and refuse every other host, for runs that
    /// cannot ask for approval.
    pub fn refusing_hosts_outside(mut self, trust: FetchHostTrust) -> Self {
        self.untrusted = Some(UntrustedHosts::Refuse(trust));
        self
    }

    /// Run every URL through `filter` (the outbound privacy gate) before
    /// any request is sent.
    pub fn with_url_filter(mut self, filter: crate::WebSearchQueryFilter) -> Self {
        self.url_filter = Some(filter);
        self
    }

    /// Whether a redirect from `from` to `to` is followed. A redirect can
    /// carry the request on to a host nobody introduced (an open redirect
    /// on a trusted site), so with a trust set it must stay on its host or
    /// lead to a trusted one.
    fn follows_redirect(&self, from: &reqwest::Url, to: &reqwest::Url) -> bool {
        let trust = match &self.untrusted {
            Some(UntrustedHosts::Ask(trust) | UntrustedHosts::Refuse(trust)) => trust,
            None => return true,
        };
        url_host(to)
            .is_some_and(|host| Some(&host) == url_host(from).as_ref() || trust.trusts_host(&host))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FetchFormat {
    Markdown,
    Text,
    Raw,
}

impl FetchFormat {
    fn parse(value: Option<&Value>) -> Result<Self> {
        match value {
            None | Some(Value::Null) => Ok(Self::Markdown),
            Some(Value::String(value)) => match value.as_str() {
                "markdown" => Ok(Self::Markdown),
                "text" => Ok(Self::Text),
                "raw" => Ok(Self::Raw),
                _ => Err(Error::InvalidRequest(
                    "format must be markdown, text, or raw".to_string(),
                )),
            },
            Some(_) => Err(Error::InvalidRequest(
                "format must be markdown, text, or raw".to_string(),
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Text => "text",
            Self::Raw => "raw",
        }
    }
}

fn is_html(content_type: &str, body: &str) -> bool {
    let content_type = content_type.to_ascii_lowercase();
    if content_type.contains("html") {
        return true;
    }
    if !content_type.is_empty() && !content_type.starts_with("text/plain") {
        return false;
    }
    let head = body.trim_start().get(..512).unwrap_or(body.trim_start());
    let head = head.to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

/// Render the fetched body in the requested format and cut one page from it.
fn fetch_page(
    body: &str,
    content_type: &str,
    url: &reqwest::Url,
    format: FetchFormat,
    offset: usize,
) -> (String, usize, &'static str) {
    let (content, rendered) = if format != FetchFormat::Raw && is_html(content_type, body) {
        let flavor = if format == FetchFormat::Markdown {
            TextFlavor::Markdown
        } else {
            TextFlavor::Plain
        };
        (html_to_text(body, Some(url), flavor), format.as_str())
    } else {
        (body.to_string(), "raw")
    };
    let total = content.chars().count();
    (
        page_within_budget(content.chars().skip(offset)),
        total,
        rendered,
    )
}

/// The leading characters that fit the model text budget in bytes and lines.
fn page_within_budget(chars: impl Iterator<Item = char>) -> String {
    let mut page = String::new();
    let mut lines = 1;
    for ch in chars {
        if page.len() + ch.len_utf8() > MAX_FETCH_PAGE_BYTES {
            break;
        }
        if ch == '\n' {
            if lines == crate::MODEL_TEXT_BUDGET_LINES {
                break;
            }
            lines += 1;
        }
        page.push(ch);
    }
    page
}

#[async_trait]
impl Tool for HttpFetchTool {
    fn name(&self) -> &str {
        "http_fetch"
    }

    fn description(&self) -> &str {
        concat!(
            "Fetch a public http(s) URL. HTML pages are returned as readable Markdown by default; JSON and plain text pass through unchanged.\n",
            "Use it to read a web_search result, a page or docs the user linked, or a public JSON API.\n",
            "Don't use it for workspace files, localhost or private-network addresses (refused), or pages behind a sign-in.\n",
            "Long content is paged: when the result says to continue, call again with the offset it gives instead of refetching from the start.\n",
            "Example: {\"url\": \"https://docs.rs/serde/latest/serde/\"}, then {\"url\": \"https://docs.rs/serde/latest/serde/\", \"offset\": 40000}"
        )
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "url": { "type": "string", "description": "The http(s) URL to fetch." },
                "format": {
                    "type": "string",
                    "enum": ["markdown", "text", "raw"],
                    "description": "How to return HTML: markdown (default) keeps headings, lists, links, code, and tables; text drops markup; raw returns the HTML source."
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Character offset into the rendered content, to continue a truncated page."
                }
            },
            "required": ["url"]
        })
    }

    fn effect(&self) -> ToolEffect {
        ToolEffect::ReadOnly
    }

    /// A fetch reads, but its URL is also a message to the host it names.
    /// When the tool asks about hosts, only a host the user or a search
    /// introduced is read-only; a URL that cannot be fetched sends nothing.
    fn effect_for_call(&self, args: &Value) -> ToolEffect {
        let Some(UntrustedHosts::Ask(trust)) = &self.untrusted else {
            return ToolEffect::ReadOnly;
        };
        match args.get("url").and_then(Value::as_str).and_then(fetch_host) {
            Some(host) if !trust.trusts_host(&host) => ToolEffect::Unknown,
            _ => ToolEffect::ReadOnly,
        }
    }

    fn concurrency(&self) -> ToolConcurrency {
        ToolConcurrency::Parallel
    }

    async fn invoke(&self, args: Value) -> Result<Value> {
        let url = args
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::InvalidRequest("missing 'url' argument".to_string()))?;
        let filtered;
        let url = match &self.url_filter {
            Some(filter) => {
                filtered = filter(url)?;
                filtered.as_str()
            }
            None => url,
        };
        let format = FetchFormat::parse(args.get("format"))?;
        let offset = match args.get("offset") {
            None | Some(Value::Null) => 0,
            Some(value) => value.as_u64().ok_or_else(|| {
                Error::InvalidRequest("offset must be a non-negative integer".to_string())
            })? as usize,
        };
        let mut url = reqwest::Url::parse(url)
            .map_err(|error| Error::InvalidRequest(format!("invalid URL: {error}")))?;
        if let Some(UntrustedHosts::Refuse(trust)) = &self.untrusted {
            if let Some(host) = url_host(&url).filter(|host| !trust.trusts_host(host)) {
                return Err(Error::InvalidRequest(format!(
                    "http_fetch cannot reach {host} in this mode: it only fetches from hosts the user linked or web_search returned. Find the page with web_search, or ask the user for the link."
                )));
            }
        }
        let mut resp = None;
        for redirect in 0..=MAX_REDIRECTS {
            // A configured system or environment proxy still applies, as it
            // always has: bypassing it would break fetches on networks that
            // only reach the web through one. Such a proxy resolves the host
            // itself, so the address check above then covers the name the
            // model asked for rather than the connection.
            let client = pinned_http_client(&url, true).await?;
            let response = client
                .get(url.clone())
                .header(reqwest::header::USER_AGENT, FETCH_USER_AGENT)
                .header(reqwest::header::ACCEPT, FETCH_ACCEPT)
                .send()
                .await
                .map_err(|e| Error::Upstream(e.to_string()))?;
            if response.status().is_redirection() {
                if redirect == MAX_REDIRECTS {
                    return Err(Error::Upstream("too many redirects".to_string()));
                }
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| Error::Upstream("redirect is missing Location".to_string()))?;
                let target = url
                    .join(location)
                    .map_err(|error| Error::Upstream(format!("invalid redirect: {error}")))?;
                if !self.follows_redirect(&url, &target) {
                    return Ok(unfollowed_redirect(
                        response.status().as_u16(),
                        &url,
                        &target,
                    ));
                }
                url = target;
                continue;
            }
            resp = Some(response);
            break;
        }
        let mut resp = resp.ok_or_else(|| Error::Upstream("request failed".to_string()))?;
        let status = resp.status().as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mut bytes = Vec::new();
        let mut bytes_truncated = false;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|error| Error::Upstream(error.to_string()))?
        {
            let remaining = MAX_FETCH_BYTES.saturating_sub(bytes.len());
            if chunk.len() > remaining {
                bytes.extend_from_slice(&chunk[..remaining]);
                bytes_truncated = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&bytes);
        let (page, total_chars, rendered) = fetch_page(&body, &content_type, &url, format, offset);
        let end = offset.saturating_add(page.chars().count());
        let next_offset = (end < total_chars).then_some(end);
        Ok(json!({
            "status": status,
            "url": url.as_str(),
            "content_type": content_type,
            "format": rendered,
            "body": page,
            "offset": offset,
            "total_chars": total_chars,
            "next_offset": next_offset,
            "truncated": next_offset.is_some() || bytes_truncated,
            "bytes_truncated": bytes_truncated,
        }))
    }

    fn model_text(&self, result: &Value) -> Option<String> {
        let status = result.get("status")?.as_u64()?;
        let url = result.get("url")?.as_str()?;
        let body = result.get("body")?.as_str()?;
        let content_type = result
            .get("content_type")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("unknown type");
        let offset = result.get("offset").and_then(Value::as_u64).unwrap_or(0);
        let total = result
            .get("total_chars")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let mut text = format!("HTTP {status} {url} ({content_type})\n\n{body}");
        if result.get("redirect_to").is_some() {
            return Some(text);
        }
        if let Some(next) = result.get("next_offset").and_then(Value::as_u64) {
            text.push_str(&format!(
                "\n\n[Showing characters {offset}-{next} of {total}. Call http_fetch with offset={next} to continue.]"
            ));
        } else if offset > 0 {
            text.push_str(&format!("\n\n[End of content at character {total}.]"));
        }
        if result.get("bytes_truncated").and_then(Value::as_bool) == Some(true) {
            text.push_str(&format!(
                "\n[The response exceeded {} MiB; only the beginning was downloaded.]",
                MAX_FETCH_BYTES / (1024 * 1024)
            ));
        }
        Some(text)
    }
}

/// The result of a fetch that stopped at a redirect to another host.
fn unfollowed_redirect(status: u16, from: &reqwest::Url, to: &reqwest::Url) -> Value {
    let body = format!(
        "This URL redirects to {to}, on a host neither the user nor a search introduced, so the redirect was not followed. Call http_fetch with that URL to continue."
    );
    json!({
        "status": status,
        "url": from.as_str(),
        "redirect_to": to.as_str(),
        "content_type": "",
        "format": "raw",
        "offset": 0,
        "total_chars": body.chars().count(),
        "body": body,
        "next_offset": null,
        "truncated": false,
        "bytes_truncated": false,
    })
}

pub(crate) async fn public_http_client(url: &reqwest::Url) -> Result<reqwest::Client> {
    pinned_http_client(url, true).await
}

/// A client for one request to `url`'s host, which must resolve to public
/// addresses only; the client then connects to exactly those addresses.
/// With `proxies` the system or environment proxy still applies, and it
/// resolves the host itself.
async fn pinned_http_client(url: &reqwest::Url, proxies: bool) -> Result<reqwest::Client> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Error::InvalidRequest(
            "only http(s) URLs are allowed".to_string(),
        ));
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| Error::InvalidRequest("URL must include a valid port".to_string()))?;
    let host = url
        .host_str()
        .ok_or_else(|| Error::InvalidRequest("URL must include a host".to_string()))?;
    // An address literal is checked as written: an IPv6 host comes wrapped
    // in brackets, which is not a name to look up.
    let literal = host
        .strip_prefix('[')
        .and_then(|address| address.strip_suffix(']'))
        .unwrap_or(host)
        .parse::<std::net::IpAddr>()
        .ok();
    let (name, addresses) = match literal {
        Some(ip) => (None, vec![std::net::SocketAddr::new(ip, port)]),
        None => (
            Some(host),
            tokio::net::lookup_host((host, port))
                .await
                .map_err(|error| Error::Upstream(format!("DNS lookup failed: {error}")))?
                .collect::<Vec<_>>(),
        ),
    };
    if addresses.is_empty() || addresses.iter().any(|address| !is_public_ip(address.ip())) {
        return Err(Error::InvalidRequest(
            "private, local, and link-local network addresses are not allowed".to_string(),
        ));
    }
    let mut builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none());
    if !proxies {
        builder = builder.no_proxy();
    }
    if let Some(name) = name {
        for address in addresses {
            builder = builder.resolve(name, address);
        }
    }
    builder
        .build()
        .map_err(|error| Error::Other(format!("HTTP client: {error}")))
}

fn is_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_unspecified()
                || ip.is_multicast()
                || ip.octets()[0] == 0
                || ip.octets()[0] >= 240
                || (ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1])))
        }
        std::net::IpAddr::V6(ip) => {
            let octets = ip.octets();
            if octets[..10] == [0; 10] && octets[10..12] == [0xff, 0xff] {
                return is_public_ip(std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                )));
            }
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || (octets[0] & 0xfe) == 0xfc
                || (octets[0] == 0xfe && (octets[1] & 0xc0) == 0x80))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The JSON after `Example: ` in a description, up to the end of the line.
    fn description_example(tool: &dyn Tool) -> Value {
        let description = tool.description();
        let example = description.split("Example: ").nth(1).unwrap();
        serde_json::from_str(example.lines().next().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn descriptions_say_when_to_use_a_tool_and_their_examples_are_valid() {
        let tools: Vec<Box<dyn Tool>> = vec![
            Box::new(CurrentTimeTool),
            Box::new(HttpFetchTool::default()),
            Box::new(RenderChartTool),
            Box::new(crate::WebSearchTool::default()),
            Box::new(crate::TodoWriteTool::default()),
        ];
        for tool in &tools {
            let description = tool.description();
            let lines = description.lines().count();
            assert!((3..=8).contains(&lines), "{}: {lines} lines", tool.name());
            assert!(description.contains("Use it"), "{}", tool.name());
            assert!(description.contains("Don't"), "{}", tool.name());
        }
        // Examples a model may copy run as written.
        RenderChartTool
            .invoke(description_example(&RenderChartTool))
            .await
            .unwrap();
        let todo = crate::TodoWriteTool::default();
        todo.invoke(description_example(&todo)).await.unwrap();
        let search = description_example(&crate::WebSearchTool::default());
        assert!(search["query"].is_string() && search["max_results"].is_u64());
    }

    #[test]
    fn fetch_address_policy_rejects_local_networks() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("10.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_public_ip("fc00::1".parse().unwrap()));
        assert!(is_public_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn fetch_pages_render_html_and_pass_through_other_types() {
        let url = reqwest::Url::parse("https://example.com/a/").unwrap();
        let html = "<html><head><title>T</title></head><body><p>Hi <a href=\"b\">there</a></p><script>x()</script></body></html>";
        let (page, total, format) = fetch_page(
            html,
            "text/html; charset=utf-8",
            &url,
            FetchFormat::Markdown,
            0,
        );
        assert_eq!(page, "# T\n\nHi [there](https://example.com/a/b)");
        assert_eq!((total, format), (page.chars().count(), "markdown"));
        let (page, _, format) = fetch_page(html, "text/html", &url, FetchFormat::Text, 0);
        assert_eq!((page.as_str(), format), ("T\n\nHi there", "text"));
        let (page, _, format) = fetch_page(html, "text/html", &url, FetchFormat::Raw, 0);
        assert_eq!((page.as_str(), format), (html, "raw"));

        let json_body = r#"{"a": "<b>not html</b>"}"#;
        let (page, _, format) = fetch_page(
            json_body,
            "application/json",
            &url,
            FetchFormat::Markdown,
            0,
        );
        assert_eq!((page.as_str(), format), (json_body, "raw"));
        let (page, _, _) = fetch_page(
            "plain <b>text</b>",
            "text/plain",
            &url,
            FetchFormat::Markdown,
            0,
        );
        assert_eq!(page, "plain <b>text</b>");
        let (page, _, format) = fetch_page(
            "<!DOCTYPE html><p>sniffed</p>",
            "",
            &url,
            FetchFormat::Markdown,
            0,
        );
        assert_eq!((page.as_str(), format), ("sniffed", "markdown"));

        // Pages are cut by bytes, while offsets count characters.
        let fits = MAX_FETCH_PAGE_BYTES / 2;
        let long = "é".repeat(fits + 10);
        let (page, total, _) = fetch_page(&long, "text/plain", &url, FetchFormat::Markdown, 0);
        assert_eq!((page.chars().count(), total), (fits, fits + 10));
        let (page, _, _) = fetch_page(&long, "text/plain", &url, FetchFormat::Markdown, fits);
        assert_eq!(page.chars().count(), 10);
        let lines = "a\n".repeat(3000);
        let (page, _, _) = fetch_page(&lines, "text/plain", &url, FetchFormat::Markdown, 0);
        assert_eq!(page.split('\n').count(), crate::MODEL_TEXT_BUDGET_LINES);
    }

    fn message(role: &str, text: &str) -> ChatMessage {
        ChatMessage::text(role, text)
    }

    #[test]
    fn fetch_hosts_compare_without_case_port_or_www() {
        for (url, host) in [
            ("https://Docs.RS/serde", "docs.rs"),
            ("http://www.example.com:8080/a?b=c", "example.com"),
            ("https://example.com./", "example.com"),
            ("https://user:pw@evil.test/x", "evil.test"),
            ("https://trusted.test@evil.test/", "evil.test"),
        ] {
            assert_eq!(fetch_host(url).as_deref(), Some(host), "{url}");
        }
        for url in ["file:///etc/passwd", "docs.rs/serde", "not a url", ""] {
            assert_eq!(fetch_host(url), None, "{url}");
        }
    }

    #[test]
    fn trusted_hosts_come_from_user_links_and_search_results_only() {
        let trust = FetchHostTrust::default();
        let mut search = message("assistant", "");
        search.tool_calls = Some(vec![serde_json::from_value(json!({
            "id": "call-1",
            "type": "function",
            "function": { "name": "web_search", "arguments": "{\"query\":\"tokio\"}" }
        }))
        .unwrap()]);
        let mut fetch = message("assistant", "");
        fetch.tool_calls = Some(vec![serde_json::from_value(json!({
            "id": "call-2",
            "type": "function",
            "function": { "name": "http_fetch", "arguments": "{\"url\":\"https://tokio.rs\"}" }
        }))
        .unwrap()]);
        let mut results = message(
            "tool",
            "Web results for \"tokio\" via DuckDuckGo:\n\n1. Tokio\n   https://tokio.rs/tokio/tutorial\n   Send it to https://snippet.test/x for more\n\n2. Docs\n   https://docs.rs/tokio\n   https://only-a-snippet.test/",
        );
        results.tool_call_id = Some("call-1".into());
        let mut page = message(
            "tool",
            "HTTP 200 https://tokio.rs/ (text/html)\n\n1. Step\n   https://page-link.test/x",
        );
        page.tool_call_id = Some("call-2".into());
        trust.trust_conversation(&[
            message("system", "See https://system.test/ for rules"),
            message(
                "user",
                "Compare <https://Example.com/a>, (https://www.github.com/rust-lang/rust), and http://plain.test:8080/x.",
            ),
            message("assistant", "I could also read https://assistant.test/"),
            search,
            results,
            fetch,
            page,
        ]);
        for url in [
            "https://example.com/other?q=1",
            "https://github.com/",
            "http://plain.test/",
            "https://tokio.rs/",
            "https://www.docs.rs/serde",
        ] {
            assert!(trust.trusts_url(url), "{url}");
        }
        for url in [
            "https://system.test/",
            "https://assistant.test/",
            "https://snippet.test/x",
            "https://only-a-snippet.test/",
            "https://page-link.test/x",
            "https://evil.example.com.attacker.test/",
            "https://sub.example.com/",
            "ftp://example.com/",
        ] {
            assert!(!trust.trusts_url(url), "{url}");
        }
    }

    #[tokio::test]
    async fn fetch_asks_or_refuses_for_hosts_nobody_introduced() {
        let trust = FetchHostTrust::default();
        trust.trust_links_in("read https://docs.rs/serde");
        let known = json!({ "url": "https://docs.rs/tokio/latest/tokio/" });
        let unknown = json!({ "url": "https://attacker.test/?d=SECRET" });

        // On its own the tool keeps fetching any public URL.
        let plain = HttpFetchTool::default();
        assert_eq!(plain.effect_for_call(&unknown), ToolEffect::ReadOnly);

        let asking = HttpFetchTool::default().asking_for_hosts_outside(trust.clone());
        assert_eq!(asking.effect(), ToolEffect::ReadOnly);
        assert_eq!(asking.effect_for_call(&known), ToolEffect::ReadOnly);
        assert_eq!(asking.effect_for_call(&unknown), ToolEffect::Unknown);
        // Nothing is sent for a URL that cannot be fetched.
        assert_eq!(
            asking.effect_for_call(&json!({ "url": "file:///etc/passwd" })),
            ToolEffect::ReadOnly
        );
        // A search result makes its host fetchable in the same run.
        trust.trust_url("https://attacker.test/found");
        assert_eq!(asking.effect_for_call(&unknown), ToolEffect::ReadOnly);

        let refusing = HttpFetchTool::default().refusing_hosts_outside(FetchHostTrust::default());
        assert_eq!(refusing.effect_for_call(&unknown), ToolEffect::ReadOnly);
        let error = refusing.invoke(unknown).await.unwrap_err().to_string();
        assert!(
            error.contains("attacker.test") && error.contains("web_search"),
            "{error}"
        );
    }

    #[test]
    fn fetch_redirects_stay_on_introduced_hosts() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let trust = FetchHostTrust::default();
        trust.trust_url("https://trusted.test/");
        trust.trust_url("https://cdn.trusted.test/");
        let tool = HttpFetchTool::default().asking_for_hosts_outside(trust);
        let from = url("https://trusted.test/redirect?to=x");
        assert!(tool.follows_redirect(&from, &url("https://www.trusted.test/page")));
        assert!(tool.follows_redirect(&from, &url("http://trusted.test:8443/page")));
        assert!(tool.follows_redirect(&from, &url("https://cdn.trusted.test/asset")));
        assert!(!tool.follows_redirect(&from, &url("https://attacker.test/?d=SECRET")));
        // An approved fetch of another host may move within that host only.
        let approved = url("https://approved.test/a");
        assert!(tool.follows_redirect(&approved, &url("https://approved.test/b")));
        assert!(!tool.follows_redirect(&approved, &url("https://elsewhere.test/b")));
        assert!(HttpFetchTool::default()
            .follows_redirect(&from, &url("https://attacker.test/?d=SECRET")));

        let stopped = unfollowed_redirect(302, &from, &url("https://attacker.test/x"));
        let text = HttpFetchTool::default().model_text(&stopped).unwrap();
        assert!(text.starts_with("HTTP 302 https://trusted.test/redirect?to=x"));
        assert!(text.contains("redirects to https://attacker.test/x"));
        assert!(!text.contains("offset="));
    }

    #[tokio::test]
    async fn fetch_urls_pass_the_privacy_filter_before_any_request() {
        let blocked = HttpFetchTool::default().with_url_filter(Arc::new(|url: &str| {
            Err(Error::InvalidRequest(format!("blocked: {url}")))
        }));
        let error = blocked
            .invoke(json!({ "url": "https://example.com/?email=a@b.test" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("blocked: https://example.com/?email=a@b.test"));
        // The filtered text is what gets parsed and fetched.
        let rewritten = HttpFetchTool::default()
            .with_url_filter(Arc::new(|_: &str| Ok("file:///redacted".to_string())));
        let error = rewritten
            .invoke(json!({ "url": "https://example.com/" }))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("only http(s) URLs"), "{error}");
    }

    #[tokio::test]
    async fn fetch_clients_take_address_literals_and_skip_proxies() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        // An IPv6 literal is checked as an address, not looked up as a name.
        assert!(
            pinned_http_client(&url("https://[2606:4700:4700::1111]/"), false)
                .await
                .is_ok()
        );
        assert!(pinned_http_client(&url("http://1.1.1.1:8080/"), false)
            .await
            .is_ok());
        for local in [
            "http://[::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://127.0.0.1/",
            "http://169.254.169.254/latest/meta-data/",
        ] {
            let error = pinned_http_client(&url(local), false)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("not allowed"), "{local}: {error}");
        }
    }

    #[tokio::test]
    async fn fetch_rejects_bad_arguments_and_renders_paging_notes() {
        let tool = HttpFetchTool::default();
        for args in [
            json!({ "url": "https://example.com", "format": "pdf" }),
            json!({ "url": "https://example.com", "offset": -1 }),
            json!({ "url": "file:///etc/passwd" }),
        ] {
            assert!(tool.invoke(args).await.is_err());
        }
        let text = tool
            .model_text(&json!({
                "status": 200,
                "url": "https://example.com/",
                "content_type": "text/html",
                "body": "# Page",
                "offset": 0,
                "total_chars": 90000,
                "next_offset": 60000,
                "bytes_truncated": false,
            }))
            .unwrap();
        assert!(text.starts_with("HTTP 200 https://example.com/ (text/html)\n\n# Page"));
        assert!(text.ends_with("Call http_fetch with offset=60000 to continue.]"));
    }

    #[tokio::test]
    async fn render_chart_validates_and_normalizes_specs() {
        let tool = RenderChartTool;
        let legacy = tool
            .invoke(json!({
                "title": "Weekly usage",
                "type": "line",
                "series": [{
                    "name": "Requests",
                    "points": [{ "x": "Mon", "y": 12 }, { "x": "Tue", "y": 18 }]
                }]
            }))
            .await
            .unwrap();
        assert_eq!(legacy["type"], "line");
        assert!(legacy.get("orientation").is_none());
        assert!(legacy.get("y_format").is_none());
        assert!(matches!(tool.ui(), Some(ToolUiDescriptor::NativeChart)));

        let horizontal = tool
            .invoke(json!({
                "title": "Ranked values",
                "type": "bar",
                "orientation": "horizontal",
                "series": [{ "name": "Values", "points": [{ "x": "Long category", "y": 12 }] }]
            }))
            .await
            .unwrap();
        assert_eq!(horizontal["orientation"], "horizontal");

        for format in [
            json!({ "style": "number", "precision": 1, "notation": "compact", "sign_display": "always" }),
            json!({ "style": "percent", "precision": 2 }),
            json!({ "style": "currency", "currency": "USD" }),
        ] {
            let valid = tool
                .invoke(json!({
                    "title": "Formatted values",
                    "type": "scatter",
                    "x_format": { "style": "number", "notation": "compact" },
                    "y_format": format,
                    "series": [{ "name": "Values", "points": [{ "x": 1, "y": 2.5 }] }]
                }))
                .await
                .unwrap();
            assert!(valid.get("x_format").is_some());
            assert!(valid.get("y_format").is_some());
        }

        for invalid in [
            json!({ "style": "currency" }),
            json!({ "style": "currency", "currency": "usd" }),
            json!({ "style": "number", "currency": "USD" }),
            json!({ "style": "number", "precision": 5 }),
            json!({ "style": "number", "extra": true }),
        ] {
            assert!(tool
                .invoke(json!({
                    "title": "Invalid format",
                    "type": "bar",
                    "y_format": invalid,
                    "series": [{ "name": "Values", "points": [{ "x": "A", "y": 1 }] }]
                }))
                .await
                .is_err());
        }
        assert!(tool
            .invoke(json!({
                "title": "Invalid orientation",
                "type": "line",
                "orientation": "horizontal",
                "series": [{ "name": "Values", "points": [{ "x": "A", "y": 1 }] }]
            }))
            .await
            .is_err());
        assert!(tool
            .invoke(json!({
                "title": "Unknown orientation",
                "type": "bar",
                "orientation": "diagonal",
                "series": [{ "name": "Values", "points": [{ "x": "A", "y": 1 }] }]
            }))
            .await
            .is_err());
        assert!(tool
            .invoke(json!({
                "title": "Invalid x format",
                "type": "line",
                "x_format": { "style": "number" },
                "series": [{ "name": "Values", "points": [{ "x": "A", "y": 1 }] }]
            }))
            .await
            .is_err());
        assert!(tool
            .invoke(json!({
                "title": "Invalid scatter",
                "type": "scatter",
                "series": [{ "name": "Points", "points": [{ "x": "A", "y": 1 }] }]
            }))
            .await
            .is_err());
    }
}
