use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use regex::Regex;
use serde::{Deserialize, Serialize};

pub const MAX_VALUE_CHARS: usize = 500;
const MAX_CONTEXT_CHARS: usize = 240;
const CONTEXT_BEFORE: usize = 60;
const CONTEXT_AFTER: usize = 90;
const MAX_SINKS_PER_LABEL: usize = 25;
const MAX_UNCLOSED_FORM_BYTES: usize = 8_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FindingKind {
    Endpoint,
    Parameter,
    Secret,
    Key,
    Form,
    FileUpload,
    SourceMap,
    RiskySink,
}

impl FindingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Endpoint => "endpoint",
            Self::Parameter => "parameter",
            Self::Secret => "secret",
            Self::Key => "key",
            Self::Form => "form",
            Self::FileUpload => "fileUpload",
            Self::SourceMap => "sourceMap",
            Self::RiskySink => "riskySink",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Endpoint => 0,
            Self::Parameter => 1,
            Self::Secret => 2,
            Self::Key => 3,
            Self::Form => 4,
            Self::FileUpload => 5,
            Self::SourceMap => 6,
            Self::RiskySink => 7,
        }
    }

    fn cap(self) -> usize {
        match self {
            Self::Endpoint => 1_500,
            Self::Parameter => 800,
            Self::Secret => 200,
            Self::Key => 200,
            Self::Form => 100,
            Self::FileUpload => 200,
            Self::SourceMap => 20,
            Self::RiskySink => 300,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanTargets {
    pub endpoints: bool,
    pub secrets: bool,
    pub keys: bool,
    pub forms: bool,
    pub file_uploads: bool,
    pub source_maps: bool,
    pub risky_sinks: bool,
}

impl Default for ScanTargets {
    fn default() -> Self {
        Self {
            endpoints: true,
            secrets: true,
            keys: true,
            forms: true,
            file_uploads: true,
            source_maps: true,
            risky_sinks: false,
        }
    }
}

impl ScanTargets {
    pub fn any(&self) -> bool {
        self.endpoints
            || self.secrets
            || self.keys
            || self.forms
            || self.file_uploads
            || self.source_maps
            || self.risky_sinks
    }

    pub fn summary(&self) -> String {
        let mut names: Vec<&str> = Vec::new();
        if self.endpoints {
            names.push("endpoints");
        }
        if self.secrets {
            names.push("secrets");
        }
        if self.keys {
            names.push("keys");
        }
        if self.forms {
            names.push("forms");
        }
        if self.file_uploads {
            names.push("fileUploads");
        }
        if self.source_maps {
            names.push("sourceMaps");
        }
        if self.risky_sinks {
            names.push("riskySinks");
        }
        names.join(",")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: FindingKind,
    pub label: String,
    pub value: String,
    pub context: String,
    pub line: u32,
    pub severity: Severity,
}

pub struct ScanInput<'a> {
    pub path: &'a str,
    pub mime_type: &'a str,
    pub response_headers: &'a str,
    pub body: &'a str,
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub findings: Vec<Finding>,
    pub truncated: bool,
}

#[derive(Clone, Copy)]
enum Check {
    None,
    Credential(f64),
    Base64Credentials,
}

impl Check {
    fn accepts(self, value: &str) -> bool {
        match self {
            Self::None => true,
            Self::Credential(min_entropy) => looks_like_credential(value, min_entropy),
            Self::Base64Credentials => base64_credentials(value),
        }
    }
}

type RuleSource = (&'static str, Severity, &'static str, usize, Check);

struct Rule {
    label: &'static str,
    severity: Severity,
    regex: Regex,
    group: usize,
    check: Check,
}

fn compile_rules(table: &[RuleSource]) -> Vec<Rule> {
    table
        .iter()
        .map(|&(label, severity, pattern, group, check)| Rule {
            label,
            severity,
            regex: Regex::new(pattern).expect("built-in JScout pattern must compile"),
            group,
            check,
        })
        .collect()
}

const SECRET_PATTERNS: &[RuleSource] = &[
    (
        "AWS access key ID",
        Severity::High,
        r"\b(?:AKIA|ASIA|AGPA|AIDA|AROA|ANPA|ANVA|AIPA)[A-Z0-9]{16}\b",
        0,
        Check::None,
    ),
    (
        "AWS secret access key",
        Severity::High,
        r#"(?i)aws[\w.\-]{0,30}?(?:secret|sk)[\w.\-]{0,20}?["'\s:=]{1,6}([A-Za-z0-9/+=]{40})["'\s;,]"#,
        1,
        Check::None,
    ),
    (
        "GitHub token",
        Severity::High,
        r"\bgh[pousr]_[A-Za-z0-9]{36,255}\b",
        0,
        Check::None,
    ),
    (
        "GitHub fine-grained token",
        Severity::High,
        r"\bgithub_pat_[A-Za-z0-9_]{22,255}\b",
        0,
        Check::None,
    ),
    (
        "GitLab token",
        Severity::High,
        r"\bglpat-[A-Za-z0-9_\-]{20}",
        0,
        Check::None,
    ),
    (
        "Slack token",
        Severity::High,
        r"\bxox[abposr]-[A-Za-z0-9\-]{10,72}",
        0,
        Check::None,
    ),
    (
        "Slack webhook",
        Severity::High,
        r"https://hooks\.slack\.com/services/T[A-Za-z0-9_]+/B[A-Za-z0-9_]+/[A-Za-z0-9_]+",
        0,
        Check::None,
    ),
    (
        "Discord webhook",
        Severity::High,
        r"https://(?:ptb\.|canary\.)?discord(?:app)?\.com/api/webhooks/[0-9]{17,20}/[A-Za-z0-9_\-]{60,}",
        0,
        Check::None,
    ),
    (
        "Stripe secret key",
        Severity::High,
        r"\b[sr]k_live_[0-9A-Za-z]{16,99}\b",
        0,
        Check::None,
    ),
    (
        "Stripe test secret key",
        Severity::Low,
        r"\b[sr]k_test_[0-9A-Za-z]{16,99}\b",
        0,
        Check::None,
    ),
    (
        "SendGrid API key",
        Severity::High,
        r"\bSG\.[A-Za-z0-9_\-]{22}\.[A-Za-z0-9_\-]{43}",
        0,
        Check::None,
    ),
    (
        "Twilio API key",
        Severity::Medium,
        r"\bSK[0-9a-fA-F]{32}\b",
        0,
        Check::None,
    ),
    (
        "Mailgun API key",
        Severity::Medium,
        r"\bkey-[0-9a-f]{32}\b",
        0,
        Check::None,
    ),
    (
        "Mapbox secret token",
        Severity::High,
        r"\bsk\.eyJ[A-Za-z0-9_\-]{20,}\.[A-Za-z0-9_\-]{10,}",
        0,
        Check::None,
    ),
    (
        "Private key block",
        Severity::High,
        r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP |ENCRYPTED )?PRIVATE KEY(?: BLOCK)?-----",
        0,
        Check::None,
    ),
    (
        "JSON Web Token",
        Severity::Medium,
        r"\beyJ[A-Za-z0-9_\-]{8,}\.eyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]*",
        0,
        Check::None,
    ),
    (
        "Azure storage connection string",
        Severity::High,
        r#"DefaultEndpointsProtocol=https?;[^"'\s]{0,120}AccountKey=[A-Za-z0-9+/=]{40,}"#,
        0,
        Check::None,
    ),
    (
        "Credentials in URL",
        Severity::High,
        r#"https?://[^\s/:@"'<>]{1,64}:[^\s/@"'<>]{1,64}@[A-Za-z0-9.\-]+"#,
        0,
        Check::None,
    ),
    (
        "Basic auth header",
        Severity::Medium,
        r"(?i)\bbasic\s+([A-Za-z0-9+/]{16,}={0,2})",
        1,
        Check::Base64Credentials,
    ),
    (
        "Bearer token",
        Severity::Medium,
        r"(?i)\bbearer\s+([A-Za-z0-9_\-.=+/]{24,})",
        1,
        Check::Credential(3.0),
    ),
    (
        "Hard-coded credential",
        Severity::Medium,
        r#"(?i)["']?([A-Za-z0-9_.\-]{0,40}(?:secret|passw(?:or)?d|passwd|pwd|private[_\-]?key|auth[_\-]?token|access[_\-]?token|refresh[_\-]?token|client[_\-]?secret|token)[A-Za-z0-9_.\-]{0,40})["']?\s*[:=]\s*["']([^"'\s\\]{8,200})["']"#,
        2,
        Check::Credential(3.0),
    ),
];

const KEY_PATTERNS: &[RuleSource] = &[
    (
        "Google API key",
        Severity::Low,
        r"\bAIza[0-9A-Za-z_\-]{35}",
        0,
        Check::None,
    ),
    (
        "Google OAuth client ID",
        Severity::Info,
        r"\b[0-9]{6,}-[a-z0-9]{20,}\.apps\.googleusercontent\.com\b",
        0,
        Check::None,
    ),
    (
        "Firebase Realtime Database",
        Severity::Medium,
        r"https://[a-z0-9\-]+(?:-default-rtdb)?\.(?:[a-z0-9\-]+\.)?firebaseio\.com",
        0,
        Check::None,
    ),
    (
        "Stripe publishable key",
        Severity::Info,
        r"\bpk_(?:live|test)_[0-9A-Za-z]{16,99}\b",
        0,
        Check::None,
    ),
    (
        "Mapbox public token",
        Severity::Info,
        r"\bpk\.eyJ[A-Za-z0-9_\-]{20,}\.[A-Za-z0-9_\-]{10,}",
        0,
        Check::None,
    ),
    (
        "Sentry DSN",
        Severity::Info,
        r"https://[0-9a-f]{32}(?::[0-9a-f]{32})?@[A-Za-z0-9.\-]+/[0-9]+",
        0,
        Check::None,
    ),
    (
        "reCAPTCHA key",
        Severity::Info,
        r#"["'=:\s(](6L[0-9A-Za-z_\-]{38})["'\s),;]"#,
        1,
        Check::None,
    ),
    (
        "AWS Cognito identity pool",
        Severity::Info,
        r"\b(?:us|eu|ap|sa|ca|me|af|il|mx)-[a-z]+-[0-9]:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b",
        0,
        Check::None,
    ),
    (
        "Configured API key",
        Severity::Info,
        r#"(?i)["']?([A-Za-z0-9_.\-]{0,30}(?:api[_\-]?key|apikey|client[_\-]?id|app[_\-]?id|site[_\-]?key|public[_\-]?key|access[_\-]?key|measurement[_\-]?id|tracking[_\-]?id)[A-Za-z0-9_.\-]{0,30})["']?\s*[:=]\s*["']([A-Za-z0-9_\-./+=]{10,120})["']"#,
        2,
        Check::Credential(2.5),
    ),
];

type SinkSource = (&'static str, Severity, &'static str);

const SINK_PATTERNS: &[SinkSource] = &[
    ("eval()", Severity::Medium, r"\beval\s*\("),
    ("new Function()", Severity::Medium, r"\bnew\s+Function\s*\("),
    (
        "innerHTML assignment",
        Severity::Low,
        r"\.innerHTML\s*\+?=[^=]",
    ),
    (
        "outerHTML assignment",
        Severity::Low,
        r"\.outerHTML\s*=[^=]",
    ),
    (
        "document.write",
        Severity::Medium,
        r"\bdocument\.write(?:ln)?\s*\(",
    ),
    (
        "insertAdjacentHTML",
        Severity::Low,
        r"\.insertAdjacentHTML\s*\(",
    ),
    (
        "jQuery .html()",
        Severity::Info,
        r"\$\([^)]{1,120}\)\.html\s*\([^)]",
    ),
    (
        "dangerouslySetInnerHTML",
        Severity::Medium,
        r"\bdangerouslySetInnerHTML\b",
    ),
    ("v-html", Severity::Low, r"\bv-html\b"),
    (
        "Angular bypassSecurityTrust",
        Severity::Medium,
        r"\bbypassSecurityTrust(?:Html|Script|Style|Url|ResourceUrl)\b",
    ),
    ("postMessage", Severity::Low, r"\.postMessage\s*\("),
    (
        "message event listener",
        Severity::Low,
        r#"addEventListener\s*\(\s*["']message["']"#,
    ),
    (
        "location assignment",
        Severity::Low,
        r"\b(?:window\.|document\.|top\.|parent\.)?location(?:\.href)?\s*=[^=]",
    ),
    (
        "setTimeout/setInterval with string",
        Severity::Medium,
        r#"\bset(?:Timeout|Interval)\s*\(\s*["'`]"#,
    ),
    (
        "token in web storage",
        Severity::Medium,
        r#"(?i)\b(?:local|session)Storage\.setItem\s*\(\s*["'`][^"'`]{0,40}(?:token|jwt|auth|session|secret|password)[^"'`]{0,40}["'`]"#,
    ),
    (
        "document.cookie assignment",
        Severity::Low,
        r"\bdocument\.cookie\s*=[^=]",
    ),
];

fn secret_rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| compile_rules(SECRET_PATTERNS))
}

fn key_rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| compile_rules(KEY_PATTERNS))
}

fn sink_rules() -> &'static [(&'static str, Severity, Regex)] {
    static RULES: OnceLock<Vec<(&'static str, Severity, Regex)>> = OnceLock::new();
    RULES.get_or_init(|| {
        SINK_PATTERNS
            .iter()
            .map(|&(label, severity, pattern)| {
                (
                    label,
                    severity,
                    Regex::new(pattern).expect("built-in JScout pattern must compile"),
                )
            })
            .collect()
    })
}

macro_rules! cached_regex {
    ($pattern:expr) => {{
        static CELL: OnceLock<Regex> = OnceLock::new();
        CELL.get_or_init(|| Regex::new($pattern).expect("built-in JScout pattern must compile"))
    }};
}

struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        for (offset, byte) in text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(offset + 1);
            }
        }
        Self { starts }
    }

    fn line(&self, offset: usize) -> u32 {
        let line = match self.starts.binary_search(&offset) {
            Ok(index) => index + 1,
            Err(index) => index,
        };
        u32::try_from(line).unwrap_or(u32::MAX)
    }
}

struct Source<'t> {
    text: &'t str,
    lines: LineIndex,
}

impl<'t> Source<'t> {
    fn new(text: &'t str) -> Self {
        Self {
            lines: LineIndex::new(text),
            text,
        }
    }
}

struct Hit<'a> {
    kind: FindingKind,
    label: &'a str,
    value: &'a str,
    start: usize,
    end: usize,
    severity: Severity,
    per_occurrence: bool,
}

impl<'a> Hit<'a> {
    fn new(
        kind: FindingKind,
        label: &'a str,
        value: &'a str,
        start: usize,
        end: usize,
        severity: Severity,
    ) -> Self {
        Self {
            kind,
            label,
            value,
            start,
            end,
            severity,
            per_occurrence: false,
        }
    }

    fn per_occurrence(mut self) -> Self {
        self.per_occurrence = true;
        self
    }
}

#[derive(Default)]
struct Collector {
    findings: Vec<Finding>,
    seen: HashSet<String>,
    counts: [usize; 8],
    sink_labels: HashMap<String, usize>,
    truncated: bool,
}

impl Collector {
    fn add(&mut self, source: &Source<'_>, hit: Hit<'_>) {
        let value = clip(hit.value.trim(), MAX_VALUE_CHARS);
        if value.is_empty() {
            return;
        }
        let index = hit.kind.index();
        if self.counts[index] >= hit.kind.cap() {
            self.truncated = true;
            return;
        }
        if hit.kind == FindingKind::RiskySink {
            let seen = self.sink_labels.entry(hit.label.to_string()).or_insert(0);
            if *seen >= MAX_SINKS_PER_LABEL {
                self.truncated = true;
                return;
            }
        }
        let (key, early_context) = if hit.per_occurrence {
            let context = snippet(source.text, hit.start, hit.end);
            let key = format!(
                "{}\u{1f}{}\u{1f}{}\u{1f}{}",
                hit.kind.as_str(),
                hit.label,
                value,
                context
            );
            (key, Some(context))
        } else {
            (format!("{}\u{1f}{}", hit.kind.as_str(), value), None)
        };
        if !self.seen.insert(key) {
            return;
        }
        let context = early_context.unwrap_or_else(|| snippet(source.text, hit.start, hit.end));
        if hit.kind == FindingKind::RiskySink {
            *self.sink_labels.entry(hit.label.to_string()).or_insert(0) += 1;
        }
        self.counts[index] += 1;
        self.findings.push(Finding {
            kind: hit.kind,
            label: hit.label.to_string(),
            value,
            context,
            line: source.lines.line(hit.start),
            severity: hit.severity,
        });
    }
}

pub fn scan(input: &ScanInput<'_>, targets: &ScanTargets) -> ScanReport {
    let mut out = Collector::default();
    if input.body.is_empty() || !targets.any() {
        return ScanReport::default();
    }
    let source = Source::new(input.body);
    let path = path_without_query(input.path);

    if targets.secrets {
        scan_rules(&source, &mut out, secret_rules(), FindingKind::Secret);
    }
    if targets.keys {
        scan_rules(&source, &mut out, key_rules(), FindingKind::Key);
    }
    if targets.endpoints {
        scan_endpoints(&source, &mut out);
        scan_parameter_access(&source, &mut out);
    }
    if targets.source_maps {
        scan_source_maps(&source, &mut out, input, path);
    }
    if targets.forms || targets.file_uploads {
        scan_html(input.body, targets, &mut out);
    }
    if targets.file_uploads {
        scan_upload_hints(&source, &mut out);
    }
    if targets.risky_sinks {
        scan_sinks(&source, &mut out);
    }

    ScanReport {
        findings: out.findings,
        truncated: out.truncated,
    }
}

fn scan_rules(source: &Source<'_>, out: &mut Collector, rules: &[Rule], kind: FindingKind) {
    for rule in rules {
        for captures in rule.regex.captures_iter(source.text) {
            let Some(found) = captures.get(rule.group).or_else(|| captures.get(0)) else {
                continue;
            };
            if !rule.check.accepts(found.as_str()) {
                continue;
            }
            out.add(
                source,
                Hit::new(
                    kind,
                    rule.label,
                    found.as_str(),
                    found.start(),
                    found.end(),
                    rule.severity,
                ),
            );
        }
    }
}

fn shannon_entropy(value: &str) -> f64 {
    if value.is_empty() {
        return 0.0;
    }
    let mut counts = [0_usize; 256];
    for byte in value.bytes() {
        counts[usize::from(byte)] += 1;
    }
    let length = value.len() as f64;
    counts
        .iter()
        .filter(|count| **count > 0)
        .map(|count| {
            let probability = *count as f64 / length;
            -probability * probability.log2()
        })
        .sum()
}

fn looks_like_placeholder(value: &str) -> bool {
    const MARKERS: &[&str] = &[
        "example",
        "placeholder",
        "changeme",
        "change_me",
        "your_",
        "your-",
        "yourkey",
        "xxxx",
        "****",
        "<",
        "{{",
        "${",
        "undefined",
        "null",
        "redacted",
        "dummy",
        "sample",
        "password",
        "todo",
        "insert",
        "enter",
    ];
    let lower = value.to_ascii_lowercase();
    MARKERS.iter().any(|marker| lower.contains(marker))
        || value.starts_with("http")
        || value.starts_with('/')
        || value.contains('(')
}

fn looks_like_identifier(value: &str) -> bool {
    value
        .chars()
        .all(|c| c.is_ascii_alphabetic() || matches!(c, '-' | '_' | '.'))
}

fn looks_like_credential(value: &str, min_entropy: f64) -> bool {
    !looks_like_placeholder(value)
        && !looks_like_identifier(value)
        && shannon_entropy(value) >= min_entropy
}

fn base64_credentials(value: &str) -> bool {
    STANDARD
        .decode(value)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|decoded| decoded.len() >= 3 && decoded.contains(':'))
}

const STATIC_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".svg", ".ico", ".webp", ".avif", ".bmp", ".css", ".woff",
    ".woff2", ".ttf", ".eot", ".otf", ".mp3", ".mp4", ".webm", ".ogg", ".wav", ".pdf",
];

const NOISE_FRAGMENTS: &[&str] = &[
    "www.w3.org",
    "schemas.",
    "schema.org",
    "xmlns",
    "ns.adobe.com",
    "purl.org",
    "json-schema.org",
    "example.com",
    "example.org",
    "w3.org/",
];

fn path_without_query(path: &str) -> &str {
    path.split(['?', '#']).next().unwrap_or(path)
}

fn is_static_asset(value: &str) -> bool {
    let path = path_without_query(value).to_ascii_lowercase();
    STATIC_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
}

fn plausible_endpoint(value: &str) -> bool {
    if value.len() < 2 {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    const REJECT_PREFIXES: &[&str] = &[
        "data:",
        "javascript:",
        "mailto:",
        "tel:",
        "blob:",
        "about:",
        "#",
    ];
    if REJECT_PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix))
    {
        return false;
    }
    if NOISE_FRAGMENTS
        .iter()
        .any(|fragment| lower.contains(fragment))
    {
        return false;
    }
    !is_static_asset(value)
}

fn trim_url(value: &str) -> &str {
    value.trim_end_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '`' | '\\' | ')' | ']' | '}'
        )
    })
}

fn valid_param_name(name: &str) -> bool {
    let length = name.chars().count();
    if !(2..=60).contains(&length) {
        return false;
    }
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    first_ok && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '[' | ']'))
}

fn emit_params(source: &Source<'_>, out: &mut Collector, endpoint: &str, start: usize, end: usize) {
    let without_fragment = endpoint.split('#').next().unwrap_or(endpoint);
    let (path, query) = match without_fragment.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (without_fragment, None),
    };
    if let Some(query) = query {
        for pair in query.split('&') {
            let name = pair.split('=').next().unwrap_or("").trim();
            if valid_param_name(name) {
                out.add(
                    source,
                    Hit::new(
                        FindingKind::Parameter,
                        "query",
                        name,
                        start,
                        end,
                        Severity::Info,
                    ),
                );
            }
        }
    }
    let path_params =
        cached_regex!(r"\{([A-Za-z_][A-Za-z0-9_]{1,40})\}|/:([A-Za-z_][A-Za-z0-9_]{1,40})");
    for captures in path_params.captures_iter(path) {
        if let Some(name) = captures.get(1).or_else(|| captures.get(2)) {
            out.add(
                source,
                Hit::new(
                    FindingKind::Parameter,
                    "path",
                    name.as_str(),
                    start,
                    end,
                    Severity::Info,
                ),
            );
        }
    }
}

fn add_endpoint(
    source: &Source<'_>,
    out: &mut Collector,
    label: &str,
    value: &str,
    range: (usize, usize),
    severity: Severity,
) {
    if !plausible_endpoint(value) {
        return;
    }
    out.add(
        source,
        Hit::new(
            FindingKind::Endpoint,
            label,
            value,
            range.0,
            range.1,
            severity,
        ),
    );
    emit_params(source, out, value, range.0, range.1);
}

fn scan_endpoints(source: &Source<'_>, out: &mut Collector) {
    let text = source.text;

    let calls = cached_regex!(
        r#"(?:\bfetch|\baxios(?:\.(get|post|put|patch|delete|head|options|request))?|\$\.(get|post|getJSON|ajax)|\b(?:http|api|client|request)\.(get|post|put|patch|delete)|\.open)\s*\(\s*(?:["'`]([A-Za-z]{3,7})["'`]\s*,\s*)?["'`]([^"'`\s]{1,400})["'`]"#
    );
    for captures in calls.captures_iter(text) {
        let (Some(whole), Some(url)) = (captures.get(0), captures.get(5)) else {
            continue;
        };
        let method = (1..=4)
            .filter_map(|group| captures.get(group))
            .map(|found| found.as_str().to_ascii_lowercase())
            .next();
        let label = match method.as_deref() {
            Some("getjson") | Some("get") => "GET".to_string(),
            Some("ajax") | Some("request") | None => "CALL".to_string(),
            Some(other) => other.to_ascii_uppercase(),
        };
        add_endpoint(
            source,
            out,
            &label,
            url.as_str(),
            (whole.start(), whole.end()),
            Severity::Info,
        );
    }

    let urls = cached_regex!(r#"https?://[^\s"'`<>\\)\]}|^]{3,400}"#);
    for found in urls.find_iter(text) {
        add_endpoint(
            source,
            out,
            "URL",
            trim_url(found.as_str()),
            (found.start(), found.end()),
            Severity::Info,
        );
    }

    let protocol_relative =
        cached_regex!(r#"["'`](//[A-Za-z0-9.\-]+\.[A-Za-z]{2,}/[^"'`\s<>]{0,300})["'`]"#);
    for captures in protocol_relative.captures_iter(text) {
        if let Some(found) = captures.get(1) {
            add_endpoint(
                source,
                out,
                "URL",
                found.as_str(),
                (found.start(), found.end()),
                Severity::Info,
            );
        }
    }

    let quoted_paths = cached_regex!(
        r#"["'`](/[A-Za-z0-9_\-./{}:$%~@+=,]{2,300}(?:\?[^"'`\s<>\\]{0,300})?)["'`]"#
    );
    for captures in quoted_paths.captures_iter(text) {
        let Some(found) = captures.get(1) else {
            continue;
        };
        let value = found.as_str();
        if value.starts_with("//")
            || value.contains("**")
            || !value.chars().any(|c| c.is_ascii_alphabetic())
        {
            continue;
        }
        add_endpoint(
            source,
            out,
            "path",
            value,
            (found.start(), found.end()),
            Severity::Info,
        );
    }

    let relative_api = cached_regex!(
        r#"["'`]((?:api|apis|v[0-9]{1,2}|rest|graphql|ajax|services?|auth|oauth2?|admin|internal)/[A-Za-z0-9_\-./{}:$%~@+=,]{1,300}(?:\?[^"'`\s<>\\]{0,300})?)["'`]"#
    );
    for captures in relative_api.captures_iter(text) {
        if let Some(found) = captures.get(1) {
            add_endpoint(
                source,
                out,
                "relative path",
                found.as_str(),
                (found.start(), found.end()),
                Severity::Info,
            );
        }
    }

    let attributes = cached_regex!(
        r#"(?i)\b(?:href|src|action|formaction|data-url|data-src|data-href)\s*=\s*\\?["']([^"'#\s>\\]{2,400})"#
    );
    for captures in attributes.captures_iter(text) {
        if let Some(found) = captures.get(1) {
            add_endpoint(
                source,
                out,
                "link",
                found.as_str(),
                (found.start(), found.end()),
                Severity::Info,
            );
        }
    }

    let buckets: [(&str, &Regex); 4] = [
        (
            "S3 bucket",
            cached_regex!(
                r"\b[a-z0-9][a-z0-9.\-]{2,62}\.s3(?:[.\-][a-z0-9\-]+)?\.amazonaws\.com\b"
            ),
        ),
        (
            "Azure blob storage",
            cached_regex!(r"\b[a-z0-9\-]{3,63}\.blob\.core\.windows\.net\b"),
        ),
        (
            "Google Cloud Storage",
            cached_regex!(r"\bstorage\.googleapis\.com/[a-z0-9._\-]{3,63}"),
        ),
        (
            "DigitalOcean Spaces",
            cached_regex!(r"\b[a-z0-9\-]{3,63}\.[a-z0-9]{2,8}\.digitaloceanspaces\.com\b"),
        ),
    ];
    for (label, regex) in buckets {
        for found in regex.find_iter(text) {
            out.add(
                source,
                Hit::new(
                    FindingKind::Endpoint,
                    label,
                    found.as_str(),
                    found.start(),
                    found.end(),
                    Severity::Low,
                ),
            );
        }
    }
}

fn scan_parameter_access(source: &Source<'_>, out: &mut Collector) {
    let accessors = cached_regex!(
        r#"\b(?:searchParams|urlParams|queryParams|params|query)\.(?:get|has|getAll|append|set)\(\s*["'`]([A-Za-z_][\w\-.\[\]]{1,59})["'`]"#
    );
    for captures in accessors.captures_iter(source.text) {
        if let (Some(whole), Some(name)) = (captures.get(0), captures.get(1)) {
            out.add(
                source,
                Hit::new(
                    FindingKind::Parameter,
                    "param access",
                    name.as_str(),
                    whole.start(),
                    whole.end(),
                    Severity::Info,
                ),
            );
        }
    }
    let node_request = cached_regex!(r"\breq\.(?:query|params|body)\.([A-Za-z_]\w{1,59})");
    for captures in node_request.captures_iter(source.text) {
        if let (Some(whole), Some(name)) = (captures.get(0), captures.get(1)) {
            out.add(
                source,
                Hit::new(
                    FindingKind::Parameter,
                    "request field",
                    name.as_str(),
                    whole.start(),
                    whole.end(),
                    Severity::Info,
                ),
            );
        }
    }
}

fn scan_source_maps(source: &Source<'_>, out: &mut Collector, input: &ScanInput<'_>, path: &str) {
    let comments = cached_regex!(r#"(?m)(?://|/\*)[#@]\s*sourceMappingURL=([^\s'\x22*]+)"#);
    for captures in comments.captures_iter(source.text) {
        let (Some(whole), Some(url)) = (captures.get(0), captures.get(1)) else {
            continue;
        };
        if url.as_str().starts_with("data:") {
            let label = "inline source map";
            let value = format!("inline data URI ({} chars)", url.as_str().len());
            out.add(
                source,
                Hit::new(
                    FindingKind::SourceMap,
                    label,
                    &value,
                    whole.start(),
                    whole.start() + whole.len().min(24),
                    Severity::Medium,
                ),
            );
        } else {
            out.add(
                source,
                Hit::new(
                    FindingKind::SourceMap,
                    "source map",
                    url.as_str(),
                    whole.start(),
                    whole.end(),
                    Severity::Low,
                ),
            );
        }
    }

    let header = cached_regex!(r"(?im)^(?:x-)?sourcemap:[ \t]*(\S+)");
    for captures in header.captures_iter(input.response_headers) {
        if let Some(url) = captures.get(1) {
            let header_source = Source::new(input.response_headers);
            out.add(
                &header_source,
                Hit::new(
                    FindingKind::SourceMap,
                    "source map header",
                    url.as_str(),
                    url.start(),
                    url.end(),
                    Severity::Low,
                ),
            );
        }
    }

    if path.to_ascii_lowercase().ends_with(".map") {
        let has_sources = input.body.contains("\"sourcesContent\"");
        let (label, severity) = if has_sources {
            ("source map file (embeds sources)", Severity::Medium)
        } else {
            ("source map file", Severity::Low)
        };
        let end = floor_boundary(source.text, path.len().min(input.body.len()));
        out.add(
            source,
            Hit::new(FindingKind::SourceMap, label, path, 0, end, severity),
        );
    }
}

fn attributes(tag_attributes: &str) -> Vec<(String, String)> {
    let pair =
        cached_regex!(r#"(?i)([a-z][a-z0-9_:\-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+))"#);
    pair.captures_iter(tag_attributes)
        .filter_map(|captures| {
            let name = captures.get(1)?.as_str().to_ascii_lowercase();
            let value = captures
                .get(2)
                .or_else(|| captures.get(3))
                .or_else(|| captures.get(4))
                .map(|found| found.as_str().to_string())
                .unwrap_or_default();
            Some((name, value))
        })
        .collect()
}

fn attribute<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, value)| value.as_str())
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn scan_html(body: &str, targets: &ScanTargets, out: &mut Collector) {
    let lower = body.to_ascii_lowercase();
    if !lower.contains("<form") && !lower.contains("<input") {
        return;
    }
    let view: Cow<'_, str> = if body.contains("\\\"") || body.contains("\\'") {
        Cow::Owned(body.replace("\\\"", "\"").replace("\\'", "'"))
    } else {
        Cow::Borrowed(body)
    };
    let source = Source::new(&view);
    let text = source.text;

    let form_open = cached_regex!(r"(?is)<form\b([^>]*)>");
    let form_close = cached_regex!(r"(?i)</form");
    let input_tag = cached_regex!(r"(?is)<(input|textarea|select|button)\b([^>]*)>");
    for open in form_open.captures_iter(text) {
        let (Some(whole), Some(form_attributes)) = (open.get(0), open.get(1)) else {
            continue;
        };
        let body_start = whole.end();
        let body_end = form_close
            .find(&text[body_start..])
            .map(|close| body_start + close.start())
            .unwrap_or_else(|| floor_boundary(text, body_start + MAX_UNCLOSED_FORM_BYTES));
        let inner = &text[body_start..body_end.max(body_start)];

        let pairs = attributes(form_attributes.as_str());
        let method = attribute(&pairs, "method")
            .unwrap_or("get")
            .to_ascii_uppercase();
        let action = attribute(&pairs, "action").unwrap_or("").trim().to_string();
        let enctype = attribute(&pairs, "enctype")
            .unwrap_or("")
            .to_ascii_lowercase();

        let mut fields: Vec<String> = Vec::new();
        let mut has_password = false;
        let mut has_file = false;
        for field in input_tag.captures_iter(inner) {
            let tag = field
                .get(1)
                .map(|m| m.as_str().to_ascii_lowercase())
                .unwrap_or_default();
            let field_pairs = attributes(field.get(2).map_or("", |m| m.as_str()));
            let kind = attribute(&field_pairs, "type")
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| {
                    if tag == "input" {
                        "text".into()
                    } else {
                        tag.clone()
                    }
                });
            if kind == "password" {
                has_password = true;
            }
            if kind == "file" {
                has_file = true;
            }
            if kind == "submit" || kind == "button" || kind == "reset" {
                continue;
            }
            let name = attribute(&field_pairs, "name")
                .or_else(|| attribute(&field_pairs, "id"))
                .unwrap_or("?");
            if fields.len() < 40 {
                fields.push(format!("{name}({kind})"));
            }
        }

        let multipart = enctype.contains("multipart");
        let insecure = action.to_ascii_lowercase().starts_with("http://");
        let severity = if has_password && (method == "GET" || insecure) {
            Severity::Medium
        } else if has_password {
            Severity::Low
        } else {
            Severity::Info
        };
        let display_action = if action.is_empty() {
            "(this page)"
        } else {
            action.as_str()
        };
        let value = format!("{method} {display_action}");
        let context = format!(
            "fields: {}{}",
            if fields.is_empty() {
                "none".to_string()
            } else {
                fields.join(", ")
            },
            if multipart {
                " | enctype=multipart/form-data"
            } else {
                ""
            }
        );

        if targets.forms {
            let hit = Hit::new(
                FindingKind::Form,
                &method,
                &value,
                whole.start(),
                whole.end(),
                severity,
            )
            .per_occurrence();
            add_form_hit(&source, out, hit, &context);
        }
        if targets.file_uploads && (multipart || has_file) {
            let upload_value = format!("{method} {display_action}");
            let upload_context = format!("form with file upload | {context}");
            let hit = Hit::new(
                FindingKind::FileUpload,
                "upload form",
                &upload_value,
                whole.start(),
                whole.end(),
                Severity::Low,
            )
            .per_occurrence();
            add_form_hit(&source, out, hit, &upload_context);
        }
    }

    if targets.file_uploads {
        let file_input = cached_regex!(r#"(?is)<input\b[^>]*?\btype\s*=\s*["']?file\b[^>]*>"#);
        for found in file_input.find_iter(text) {
            let pairs = attributes(found.as_str());
            let name = attribute(&pairs, "name")
                .or_else(|| attribute(&pairs, "id"))
                .unwrap_or("file input");
            out.add(
                &source,
                Hit::new(
                    FindingKind::FileUpload,
                    "file input",
                    name,
                    found.start(),
                    found.end(),
                    Severity::Low,
                )
                .per_occurrence(),
            );
        }
    }
}

fn add_form_hit(source: &Source<'_>, out: &mut Collector, hit: Hit<'_>, context: &str) {
    let before = out.findings.len();
    out.add(source, hit);
    if out.findings.len() > before {
        if let Some(last) = out.findings.last_mut() {
            last.context = clip(context, MAX_CONTEXT_CHARS);
        }
    }
}

fn scan_upload_hints(source: &Source<'_>, out: &mut Collector) {
    let text = source.text;

    let form_data = cached_regex!(
        r#"(?i)\.append\(\s*["'`]([A-Za-z0-9_\-\[\].]{1,60})["'`]\s*,\s*[^)]{0,80}?(?:file|blob|upload|attachment|image|photo|avatar)"#
    );
    for captures in form_data.captures_iter(text) {
        if let (Some(whole), Some(name)) = (captures.get(0), captures.get(1)) {
            out.add(
                source,
                Hit::new(
                    FindingKind::FileUpload,
                    "FormData file field",
                    name.as_str(),
                    whole.start(),
                    whole.end(),
                    Severity::Low,
                ),
            );
        }
    }

    let literals: [(&str, Severity, &Regex, Option<&str>); 4] = [
        (
            "multipart header",
            Severity::Info,
            cached_regex!(r"(?i)multipart/form-data"),
            Some("multipart/form-data"),
        ),
        (
            "dynamic file input",
            Severity::Low,
            cached_regex!(
                r#"(?i)(?:\.type\s*=|\btype\s*:|setAttribute\(\s*["']type["']\s*,)\s*\\?["']file\\?["']"#
            ),
            Some("input type=file created by script"),
        ),
        (
            "File API",
            Severity::Info,
            cached_regex!(r"\bnew\s+FileReader\s*\(|\.files\s*\[\s*0\s*\]"),
            Some("File API usage"),
        ),
        (
            "upload library",
            Severity::Info,
            cached_regex!(
                r"(?i)\b(?:dropzone|fineuploader|filepond|plupload|uppy|resumable\.js|webuploader|react-dropzone|ng2-file-upload|ngx-file-drop|blueimp-file-upload|jquery\.fileupload|vue-upload-component)\b"
            ),
            None,
        ),
    ];
    for (label, severity, regex, fixed_value) in literals {
        for found in regex.find_iter(text) {
            let value =
                fixed_value.map_or_else(|| found.as_str().to_ascii_lowercase(), str::to_string);
            out.add(
                source,
                Hit::new(
                    FindingKind::FileUpload,
                    label,
                    &value,
                    found.start(),
                    found.end(),
                    severity,
                ),
            );
        }
    }

    let upload_endpoints = cached_regex!(
        r#"["'`]((?:https?:)?/[^"'`\s<>]{0,200}(?:upload|attachment|import-file|file-import|avatar|dropzone|presign)[^"'`\s<>]{0,200})["'`]"#
    );
    for captures in upload_endpoints.captures_iter(text) {
        if let Some(found) = captures.get(1) {
            if is_static_asset(found.as_str()) {
                continue;
            }
            out.add(
                source,
                Hit::new(
                    FindingKind::FileUpload,
                    "upload endpoint",
                    found.as_str(),
                    found.start(),
                    found.end(),
                    Severity::Low,
                ),
            );
        }
    }
}

fn scan_sinks(source: &Source<'_>, out: &mut Collector) {
    for (label, severity, regex) in sink_rules() {
        for found in regex.find_iter(source.text) {
            out.add(
                source,
                Hit::new(
                    FindingKind::RiskySink,
                    label,
                    found.as_str(),
                    found.start(),
                    found.end(),
                    *severity,
                )
                .per_occurrence(),
            );
        }
    }
}

fn clip(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut clipped: String = value.chars().take(max_chars).collect();
    clipped.push('…');
    clipped
}

fn snippet(text: &str, start: usize, end: usize) -> String {
    let start = floor_boundary(text, start);
    let end = floor_boundary(text, end.max(start));
    let from = floor_boundary(text, start.saturating_sub(CONTEXT_BEFORE));
    let mut to = end.saturating_add(CONTEXT_AFTER).min(text.len());
    while to > end && !text.is_char_boundary(to) {
        to -= 1;
    }
    let joined = text[from..to]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    clip(&joined, MAX_CONTEXT_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: ScanTargets = ScanTargets {
        endpoints: false,
        secrets: false,
        keys: false,
        forms: false,
        file_uploads: false,
        source_maps: false,
        risky_sinks: false,
    };

    fn scan_script(body: &str, targets: ScanTargets) -> ScanReport {
        scan(
            &ScanInput {
                path: "/assets/app.js",
                mime_type: "application/javascript",
                response_headers: "",
                body,
            },
            &targets,
        )
    }

    fn of_kind(report: &ScanReport, kind: FindingKind) -> Vec<&Finding> {
        report
            .findings
            .iter()
            .filter(|finding| finding.kind == kind)
            .collect()
    }

    fn labelled(report: &ScanReport, kind: FindingKind) -> Vec<(&str, &str)> {
        of_kind(report, kind)
            .into_iter()
            .map(|finding| (finding.label.as_str(), finding.value.as_str()))
            .collect()
    }

    fn values(report: &ScanReport, kind: FindingKind) -> Vec<&str> {
        of_kind(report, kind)
            .into_iter()
            .map(|finding| finding.value.as_str())
            .collect()
    }

    // The scanner discards example.com and example.org as documentation noise, so
    // endpoint tests use the equally reserved example.net.
    mod endpoints {
        use super::*;

        const ENDPOINTS: ScanTargets = ScanTargets {
            endpoints: true,
            ..NOTHING
        };

        #[test]
        fn reports_request_urls_with_their_http_method() {
            let script = r#"
                fetch("/api/v2/orders");
                axios.post("/api/v2/orders/checkout", cart);
                $.getJSON("/api/v2/profile");
            "#;

            let report = scan_script(script, ENDPOINTS);

            assert_eq!(
                labelled(&report, FindingKind::Endpoint),
                [
                    ("CALL", "/api/v2/orders"),
                    ("POST", "/api/v2/orders/checkout"),
                    ("GET", "/api/v2/profile"),
                ]
            );
        }

        #[test]
        fn reports_absolute_and_relative_urls_in_string_literals() {
            let script = r#"const base = "https://api.example.net/v1/orders"; const report = "api/orders/export";"#;

            let report = scan_script(script, ENDPOINTS);

            assert_eq!(
                values(&report, FindingKind::Endpoint),
                ["https://api.example.net/v1/orders", "api/orders/export"]
            );
        }

        #[test]
        fn reports_query_and_path_parameters_of_endpoints() {
            let script = r#"
                fetch("/api/v2/users/{userId}/orders?status=open&page=2");
                const store = "/api/v2/stores/:storeId";
            "#;

            let report = scan_script(script, ENDPOINTS);

            let mut parameters = labelled(&report, FindingKind::Parameter);
            parameters.sort();
            assert_eq!(
                parameters,
                [
                    ("path", "storeId"),
                    ("path", "userId"),
                    ("query", "page"),
                    ("query", "status"),
                ]
            );
        }

        #[test]
        fn reports_parameters_the_code_reads_from_a_request() {
            let script = r#"
                const target = new URLSearchParams(location.search);
                const next = params.get("redirect");
                const back = req.query.returnTo;
            "#;

            let report = scan_script(script, ENDPOINTS);

            assert_eq!(
                values(&report, FindingKind::Parameter),
                ["redirect", "returnTo"]
            );
        }

        #[test]
        fn ignores_static_assets_and_links_that_are_not_endpoints() {
            let script = r#"
                const logo = "/images/logo.png";
                const font = "/fonts/inter.woff2?v=3";
                link.href = "mailto:security@example.net";
                const svg = "http://www.w3.org/2000/svg";
                image.src = "data:image/png;base64,iVBORw0KGgo";
            "#;

            let report = scan_script(script, ENDPOINTS);

            assert_eq!(values(&report, FindingKind::Endpoint), Vec::<&str>::new());
        }

        #[test]
        fn reports_cloud_storage_buckets() {
            let script = r#"const uploads = "https://customer-uploads.s3.amazonaws.com/";"#;

            let report = scan_script(script, ENDPOINTS);

            assert!(labelled(&report, FindingKind::Endpoint)
                .contains(&("S3 bucket", "customer-uploads.s3.amazonaws.com")));
        }
    }

    // Sample credentials are the providers' published documentation examples, split
    // with concat! so that secret scanners do not flag this file.
    mod secrets {
        use super::*;

        const SECRETS: ScanTargets = ScanTargets {
            secrets: true,
            ..NOTHING
        };

        #[test]
        fn detects_tokens_with_a_provider_specific_format() {
            let cases = [
                ("AWS access key ID", concat!("AKIA", "IOSFODNN7EXAMPLE")),
                (
                    "GitHub token",
                    concat!("ghp_", "1cae2J2F29r4w512E7710c838347Ae1724sg"),
                ),
                (
                    "Stripe test secret key",
                    concat!("sk_test_", "H3js8Hqge4F6arjtT1zdvn34"),
                ),
                (
                    "Slack webhook",
                    concat!(
                        "https://hooks.slack.com/services/",
                        "T00000000/B00000000/XXXXXXXXXXXXXXXXXXXXXXXX"
                    ),
                ),
                ("Private key block", "-----BEGIN RSA PRIVATE KEY-----"),
            ];

            for (label, token) in cases {
                let report = scan_script(&format!(r#"const config = "{token}";"#), SECRETS);

                assert!(
                    labelled(&report, FindingKind::Secret).contains(&(label, token)),
                    "{label}: {:?}",
                    report.findings
                );
            }
        }

        #[test]
        fn detects_a_credential_assigned_to_a_secret_name() {
            let report = scan_script(r#"const clientSecret = "q8Fz2LmT9vXa4RkP";"#, SECRETS);

            assert_eq!(
                labelled(&report, FindingKind::Secret),
                [("Hard-coded credential", "q8Fz2LmT9vXa4RkP")]
            );
        }

        #[test]
        fn ignores_credential_assignments_that_do_not_hold_a_real_value() {
            let cases = [
                ("a placeholder", r#"password: "changeme123""#),
                ("a template expression", r#"apiToken: "${API_TOKEN}""#),
                ("an identifier", r#"authToken: "refresh_token""#),
                ("a low-entropy value", r#"secret: "111111111111""#),
                ("a path", r#"token: "/api/session/refresh""#),
            ];

            for (name, script) in cases {
                let report = scan_script(script, SECRETS);

                assert_eq!(
                    of_kind(&report, FindingKind::Secret),
                    Vec::<&Finding>::new(),
                    "{name}"
                );
            }
        }

        #[test]
        fn reports_basic_credentials_only_when_they_decode_to_a_user_and_password() {
            let credentials = STANDARD.encode("reports-bot:Rotated-Key-91");
            let not_credentials = STANDARD.encode("documentation-only");

            let with = scan_script(&format!("Authorization: Basic {credentials}"), SECRETS);
            let without = scan_script(&format!("Authorization: Basic {not_credentials}"), SECRETS);

            assert_eq!(values(&with, FindingKind::Secret), [credentials.as_str()]);
            assert_eq!(values(&without, FindingKind::Secret), Vec::<&str>::new());
        }
    }

    mod keys {
        use super::*;

        #[test]
        fn reports_public_client_keys_as_keys_rather_than_secrets() {
            let key = concat!("AIza", "UBm76soP6ZAblbmWewxX8Gpx6LuX7w3QA3o");
            let targets = ScanTargets {
                secrets: true,
                keys: true,
                ..NOTHING
            };

            let report = scan_script(&format!(r#"const mapsKey = "{key}";"#), targets);

            assert_eq!(
                labelled(&report, FindingKind::Key),
                [("Google API key", key)]
            );
            assert_eq!(
                of_kind(&report, FindingKind::Secret),
                Vec::<&Finding>::new()
            );
        }
    }

    mod source_maps {
        use super::*;

        const SOURCE_MAPS: ScanTargets = ScanTargets {
            source_maps: true,
            ..NOTHING
        };

        fn scan_file(path: &str, response_headers: &str, body: &str) -> ScanReport {
            scan(
                &ScanInput {
                    path,
                    mime_type: "application/javascript",
                    response_headers,
                    body,
                },
                &SOURCE_MAPS,
            )
        }

        #[test]
        fn reports_a_source_mapping_url_comment() {
            let report = scan_script(
                "main();\n//# sourceMappingURL=app.min.js.map\n",
                SOURCE_MAPS,
            );

            assert_eq!(values(&report, FindingKind::SourceMap), ["app.min.js.map"]);
        }

        #[test]
        fn summarises_an_inline_source_map_instead_of_copying_it() {
            let inline = "data:application/json;base64,eyJ2ZXJzaW9uIjozfQ==";

            let report = scan_script(&format!("//# sourceMappingURL={inline}"), SOURCE_MAPS);

            let summary = format!("inline data URI ({} chars)", inline.len());
            assert_eq!(
                labelled(&report, FindingKind::SourceMap),
                [("inline source map", summary.as_str())]
            );
        }

        #[test]
        fn reports_a_source_map_response_header() {
            let headers = "HTTP/1.1 200 OK\r\nSourceMap: /assets/app.js.map\r\n";

            let report = scan_file("/assets/app.js", headers, "main();");

            assert_eq!(
                values(&report, FindingKind::SourceMap),
                ["/assets/app.js.map"]
            );
        }

        #[test]
        fn rates_a_map_file_higher_when_it_embeds_the_original_sources() {
            let cases = [
                (
                    r#"{"version":3,"sources":["src/app.ts"],"sourcesContent":["export {}"]}"#,
                    Severity::Medium,
                ),
                (r#"{"version":3,"sources":["src/app.ts"]}"#, Severity::Low),
            ];

            for (body, severity) in cases {
                let report = scan_file("/assets/app.js.map", "", body);

                let found: Vec<Severity> = of_kind(&report, FindingKind::SourceMap)
                    .iter()
                    .map(|finding| finding.severity)
                    .collect();
                assert_eq!(found, [severity], "{body}");
            }
        }
    }

    mod forms {
        use super::*;

        const FORMS: ScanTargets = ScanTargets {
            forms: true,
            ..NOTHING
        };

        #[test]
        fn reports_a_form_with_its_method_action_and_fields() {
            let html = r#"<form method="post" action="/account/login">
                <input type="email" name="email">
                <input type="password" name="password">
                <button type="submit">Sign in</button>
            </form>"#;

            let report = scan_script(html, FORMS);

            let forms: Vec<(&str, &str)> = of_kind(&report, FindingKind::Form)
                .iter()
                .map(|form| (form.value.as_str(), form.context.as_str()))
                .collect();
            assert_eq!(
                forms,
                [(
                    "POST /account/login",
                    "fields: email(email), password(password)"
                )]
            );
        }

        #[test]
        fn rates_password_forms_by_how_they_submit() {
            let cases = [
                (
                    "a password sent in the URL",
                    r#"<form method="get" action="/login"><input type="password" name="pin"></form>"#,
                    Severity::Medium,
                ),
                (
                    "a password sent over plain HTTP",
                    r#"<form method="post" action="http://api.example.net/login"><input type="password" name="pin"></form>"#,
                    Severity::Medium,
                ),
                (
                    "a password posted to the same origin",
                    r#"<form method="post" action="/login"><input type="password" name="pin"></form>"#,
                    Severity::Low,
                ),
                (
                    "no password field",
                    r#"<form method="get" action="/search"><input name="q"></form>"#,
                    Severity::Info,
                ),
            ];

            for (name, html, severity) in cases {
                let report = scan_script(html, FORMS);

                let found: Vec<Severity> = of_kind(&report, FindingKind::Form)
                    .iter()
                    .map(|form| form.severity)
                    .collect();
                assert_eq!(found, [severity], "{name}");
            }
        }

        #[test]
        fn reads_forms_inside_javascript_string_literals() {
            let script = r#"panel.innerHTML = "<form method=\"post\" action=\"/newsletter\"><input name=\"email\"></form>";"#;

            let report = scan_script(script, FORMS);

            assert_eq!(values(&report, FindingKind::Form), ["POST /newsletter"]);
        }

        #[test]
        fn collects_fields_of_an_unclosed_form_only_near_its_opening_tag() {
            let html = format!(
                r#"<form action="/search"><input name="q">{}<input name="debug">"#,
                " ".repeat(MAX_UNCLOSED_FORM_BYTES)
            );

            let report = scan_script(&html, FORMS);

            let contexts: Vec<&str> = of_kind(&report, FindingKind::Form)
                .iter()
                .map(|form| form.context.as_str())
                .collect();
            assert_eq!(contexts, ["fields: q(text)"]);
        }
    }

    mod file_uploads {
        use super::*;

        const FILE_UPLOADS: ScanTargets = ScanTargets {
            file_uploads: true,
            ..NOTHING
        };

        #[test]
        fn reports_a_form_that_accepts_files() {
            let html = r#"<form method="post" enctype="multipart/form-data" action="/account/avatar">
                <input type="file" name="avatar">
            </form>"#;

            let report = scan_script(html, FILE_UPLOADS);

            let found = labelled(&report, FindingKind::FileUpload);
            assert!(
                found.contains(&("upload form", "POST /account/avatar")),
                "{found:?}"
            );
            assert!(found.contains(&("file input", "avatar")), "{found:?}");
        }

        #[test]
        fn reports_upload_fields_and_endpoints_used_by_scripts() {
            let script = r#"
                const data = new FormData();
                data.append("attachment", file);
                fetch("/api/v2/attachments/upload", { method: "POST", body: data });
            "#;

            let report = scan_script(script, FILE_UPLOADS);

            let found = labelled(&report, FindingKind::FileUpload);
            assert!(
                found.contains(&("FormData file field", "attachment")),
                "{found:?}"
            );
            assert!(
                found.contains(&("upload endpoint", "/api/v2/attachments/upload")),
                "{found:?}"
            );
        }
    }

    mod risky_sinks {
        use super::*;

        const RISKY_SINKS: ScanTargets = ScanTargets {
            risky_sinks: true,
            ..NOTHING
        };

        #[test]
        fn reports_risky_sinks_only_when_selected() {
            let script = "preview.innerHTML = comment.body;";

            let by_default = scan_script(script, ScanTargets::default());
            let selected = scan_script(script, RISKY_SINKS);

            assert_eq!(
                of_kind(&by_default, FindingKind::RiskySink),
                Vec::<&Finding>::new()
            );
            let labels: Vec<&str> = of_kind(&selected, FindingKind::RiskySink)
                .iter()
                .map(|finding| finding.label.as_str())
                .collect();
            assert_eq!(labels, ["innerHTML assignment"]);
        }

        #[test]
        fn reports_the_same_sink_once_for_each_place_it_is_used() {
            // Occurrences are told apart by their surrounding code, so the two calls
            // need to be further apart than the context window.
            let unrelated = "const retries = 3;\n".repeat(10);
            let script = format!(
                "const total = eval(expression);\n{unrelated}const rule = eval(filterRule);"
            );

            let report = scan_script(&script, RISKY_SINKS);

            let lines: Vec<u32> = of_kind(&report, FindingKind::RiskySink)
                .iter()
                .map(|finding| finding.line)
                .collect();
            assert_eq!(lines, [1, 12]);
        }

        #[test]
        fn caps_the_occurrences_reported_for_one_sink() {
            let script: String = (0..=MAX_SINKS_PER_LABEL)
                .map(|step| format!("eval(step{step});\n"))
                .collect();

            let report = scan_script(&script, RISKY_SINKS);

            assert_eq!(
                of_kind(&report, FindingKind::RiskySink).len(),
                MAX_SINKS_PER_LABEL
            );
            assert!(report.truncated);
        }
    }

    mod findings {
        use super::*;

        #[test]
        fn reports_nothing_when_no_target_is_selected() {
            let script =
                r#"fetch("/api/v2/orders"); eval(payload); //# sourceMappingURL=app.js.map"#;

            let report = scan_script(script, NOTHING);

            assert!(report.findings.is_empty());
        }

        #[test]
        fn reports_a_repeated_value_once() {
            let script = "fetch(\"/api/v2/orders\");\nfetch(\"/api/v2/orders\");";

            let report = scan_script(script, ScanTargets::default());

            assert_eq!(values(&report, FindingKind::Endpoint), ["/api/v2/orders"]);
        }

        #[test]
        fn reports_the_line_of_each_finding() {
            let script = "import { api } from \"./api\";\n\nfetch(\"/api/v2/orders\");";

            let report = scan_script(script, ScanTargets::default());

            let lines: Vec<u32> = of_kind(&report, FindingKind::Endpoint)
                .iter()
                .map(|finding| finding.line)
                .collect();
            assert_eq!(lines, [3]);
        }

        #[test]
        fn caps_findings_per_kind_and_marks_the_report_truncated() {
            let cap = FindingKind::SourceMap.cap();
            let script: String = (0..=cap)
                .map(|chunk| format!("//# sourceMappingURL=chunk-{chunk}.js.map\n"))
                .collect();

            let report = scan_script(&script, ScanTargets::default());

            assert_eq!(of_kind(&report, FindingKind::SourceMap).len(), cap);
            assert!(report.truncated);
        }

        #[test]
        fn clips_values_longer_than_the_maximum() {
            let name = format!("{}.js.map", "chunk".repeat(MAX_VALUE_CHARS / 5));

            let report = scan_script(
                &format!("//# sourceMappingURL={name}"),
                ScanTargets::default(),
            );

            let expected = format!("{}…", &name[..MAX_VALUE_CHARS]);
            assert_eq!(values(&report, FindingKind::SourceMap), [expected.as_str()]);
        }

        #[test]
        fn finds_matches_surrounded_by_multibyte_text() {
            // A one-byte prefix puts every two-byte character on an odd offset, so the
            // fixed-size context window starts and ends inside a character.
            const TWO_BYTE_CHARACTER: &str = "é";
            let padding = TWO_BYTE_CHARACTER.repeat(CONTEXT_AFTER);
            let script = format!("x{padding}fetch(\"/api/v2/orders\");{padding}");

            let report = scan_script(&script, ScanTargets::default());

            assert_eq!(values(&report, FindingKind::Endpoint), ["/api/v2/orders"]);
        }
    }
}
