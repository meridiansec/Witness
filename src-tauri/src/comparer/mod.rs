use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{Result, WitnessError};

pub const MAX_COMPARER_INPUT: usize = 1024 * 1024;
const MAX_TOKENS: usize = 2_000;

static WORD_RE: OnceLock<Regex> = OnceLock::new();

fn word_regex() -> &'static Regex {
    WORD_RE.get_or_init(|| Regex::new(r"\s+|\w+|[^\w\s]+").expect("static word regex is valid"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DiffKind {
    Equal,
    Insert,
    Delete,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffChunk {
    pub kind: DiffKind,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffResult {
    pub chunks: Vec<DiffChunk>,
    pub additions: usize,
    pub deletions: usize,
    pub unchanged: usize,
    #[serde(default)]
    pub truncated: bool,
}

pub fn try_compare(left: &str, right: &str, granularity: &str) -> Result<DiffResult> {
    if left.len() > MAX_COMPARER_INPUT || right.len() > MAX_COMPARER_INPUT {
        return Err(WitnessError::Other(anyhow::anyhow!(
            "comparison input exceeds 1 MiB"
        )));
    }
    match granularity {
        "line" | "word" | "character" | "char" => Ok(compare_inner(left, right, granularity)),
        other => Err(WitnessError::Other(anyhow::anyhow!(
            "unknown diff granularity: {other}"
        ))),
    }
}

pub fn compare(left: &str, right: &str, granularity: &str) -> DiffResult {
    match try_compare(left, right, granularity) {
        Ok(result) => result,
        Err(_) => {
            let left = &left[..left.len().min(MAX_COMPARER_INPUT)];
            let right = &right[..right.len().min(MAX_COMPARER_INPUT)];
            let fallback = match granularity {
                "line" | "word" => granularity,
                _ => "character",
            };
            compare_inner(left, right, fallback)
        }
    }
}

fn compare_inner(left: &str, right: &str, granularity: &str) -> DiffResult {
    let tokenize = |value: &str| -> Vec<String> {
        match granularity {
            "line" => value.split_inclusive('\n').map(str::to_string).collect(),
            "word" => word_regex()
                .find_iter(value)
                .map(|item| item.as_str().to_string())
                .collect(),
            _ => value
                .chars()
                .map(|character| character.to_string())
                .collect(),
        }
    };
    let left_tokens = tokenize(left);
    let right_tokens = tokenize(right);
    let truncated = left_tokens.len() > MAX_TOKENS || right_tokens.len() > MAX_TOKENS;
    let left = &left_tokens[..left_tokens.len().min(MAX_TOKENS)];
    let right = &right_tokens[..right_tokens.len().min(MAX_TOKENS)];
    let width = right.len() + 1;
    let mut lcs = vec![0_u16; (left.len() + 1) * width];
    for x in (0..left.len()).rev() {
        for y in (0..right.len()).rev() {
            lcs[x * width + y] = if left[x] == right[y] {
                lcs[(x + 1) * width + y + 1].saturating_add(1)
            } else {
                lcs[(x + 1) * width + y].max(lcs[x * width + y + 1])
            };
        }
    }

    let mut raw = Vec::<(DiffKind, String)>::new();
    let (mut x, mut y) = (0, 0);
    while x < left.len() || y < right.len() {
        if x < left.len() && y < right.len() && left[x] == right[y] {
            raw.push((DiffKind::Equal, left[x].clone()));
            x += 1;
            y += 1;
        } else if y < right.len()
            && (x == left.len() || lcs[x * width + y + 1] >= lcs[(x + 1) * width + y])
        {
            raw.push((DiffKind::Insert, right[y].clone()));
            y += 1;
        } else {
            raw.push((DiffKind::Delete, left[x].clone()));
            x += 1;
        }
    }
    let mut chunks = Vec::<DiffChunk>::new();
    for (kind, text) in raw {
        if let Some(previous) = chunks.last_mut().filter(|chunk| chunk.kind == kind) {
            previous.text.push_str(&text);
        } else {
            chunks.push(DiffChunk { kind, text });
        }
    }
    let additions = chunks
        .iter()
        .filter(|chunk| chunk.kind == DiffKind::Insert)
        .map(|chunk| chunk.text.chars().count())
        .sum();
    let deletions = chunks
        .iter()
        .filter(|chunk| chunk.kind == DiffKind::Delete)
        .map(|chunk| chunk.text.chars().count())
        .sum();
    let unchanged = chunks
        .iter()
        .filter(|chunk| chunk.kind == DiffKind::Equal)
        .map(|chunk| chunk.text.chars().count())
        .sum();
    DiffResult {
        chunks,
        additions,
        deletions,
        unchanged,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(result: &DiffResult, kind: DiffKind) -> String {
        result
            .chunks
            .iter()
            .filter(|chunk| chunk.kind == kind)
            .map(|chunk| chunk.text.as_str())
            .collect()
    }

    mod try_compare {
        use super::*;

        #[test]
        fn reports_identical_inputs_as_unchanged() {
            let result = try_compare("GET / HTTP/1.1", "GET / HTTP/1.1", "line").unwrap();

            assert_eq!(result.chunks.len(), 1);
            assert_eq!(result.chunks[0].kind, DiffKind::Equal);
            assert_eq!((result.additions, result.deletions), (0, 0));
        }

        #[test]
        fn returns_no_chunks_for_two_empty_inputs() {
            let result = try_compare("", "", "character").unwrap();

            assert!(result.chunks.is_empty());
            assert_eq!(
                (result.additions, result.deletions, result.unchanged),
                (0, 0, 0)
            );
        }

        #[test]
        fn line_granularity_replaces_whole_lines() {
            let left = "GET /a HTTP/1.1\nHost: example.com\n";
            let right = "GET /b HTTP/1.1\nHost: example.com\n";

            let result = try_compare(left, right, "line").unwrap();

            assert_eq!(text_of(&result, DiffKind::Delete), "GET /a HTTP/1.1\n");
            assert_eq!(text_of(&result, DiffKind::Insert), "GET /b HTTP/1.1\n");
            assert_eq!(text_of(&result, DiffKind::Equal), "Host: example.com\n");
        }

        #[test]
        fn word_granularity_keeps_punctuation_as_separate_tokens() {
            let result = try_compare("role=user", "role=admin", "word").unwrap();

            assert_eq!(text_of(&result, DiffKind::Delete), "user");
            assert_eq!(text_of(&result, DiffKind::Insert), "admin");
            assert_eq!(text_of(&result, DiffKind::Equal), "role=");
        }

        #[test]
        fn character_granularity_counts_characters_not_bytes() {
            let result = try_compare("café", "cafe", "character").unwrap();

            assert_eq!(text_of(&result, DiffKind::Delete), "é");
            assert_eq!(
                (result.additions, result.deletions, result.unchanged),
                (1, 1, 3)
            );
        }

        #[test]
        fn accepts_char_as_an_alias_for_character() {
            let alias = try_compare("ab", "ac", "char").unwrap();
            let full = try_compare("ab", "ac", "character").unwrap();

            assert_eq!(
                (alias.additions, alias.deletions, alias.unchanged),
                (full.additions, full.deletions, full.unchanged)
            );
        }

        #[test]
        fn rejects_an_unknown_granularity() {
            assert!(try_compare("a", "b", "sentence").is_err());
        }

        #[test]
        fn rejects_input_larger_than_the_limit() {
            let oversized = "a".repeat(MAX_COMPARER_INPUT + 1);

            assert!(try_compare(&oversized, "a", "line").is_err());
            assert!(try_compare("a", &oversized, "line").is_err());
        }

        #[test]
        fn marks_the_result_truncated_past_the_token_limit() {
            let long = "a".repeat(MAX_TOKENS + 1);

            let result = try_compare(&long, &long, "character").unwrap();

            assert!(result.truncated);
            assert_eq!(result.unchanged, MAX_TOKENS);
        }
    }

    mod compare {
        use super::*;

        #[test]
        fn falls_back_to_character_granularity_when_the_granularity_is_unknown() {
            let result = compare("ab", "ac", "sentence");

            assert_eq!(text_of(&result, DiffKind::Delete), "b");
            assert_eq!(text_of(&result, DiffKind::Insert), "c");
        }

        #[test]
        fn compares_the_leading_bytes_of_oversized_input_instead_of_failing() {
            let oversized = "a".repeat(MAX_COMPARER_INPUT + 1);

            let result = compare(&oversized, &oversized, "line");

            assert_eq!(text_of(&result, DiffKind::Equal).len(), MAX_COMPARER_INPUT);
            assert_eq!((result.additions, result.deletions), (0, 0));
        }
    }
}
