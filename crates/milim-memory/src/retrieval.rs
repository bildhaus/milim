//! Query analysis, relevance floors, and rank fusion for scoped memory search.
//!
//! Retrieval has to be able to answer "nothing relevant": every hit is
//! injected into a prompt, so a memory that merely shares one ordinary word
//! with a long message, or that an embedding model scores like every other
//! memory, must not surface.

use std::collections::{HashMap, HashSet};

use crate::{MemoryGraphHit, MemoryNode};

/// Only this much of a message is scanned for search terms.
const QUERY_SCAN_CHARS: usize = 8_000;
/// Most terms one exact-term query carries.
const QUERY_MAX_TERMS: usize = 24;
/// An identifier-like term (`MILIM-4279`, `run_command`, `WebDriver`, `PII`)
/// counts as much as this many ordinary words.
const IDENTIFIER_TERM_WEIGHT: f32 = 3.0;
/// Matched term weight at which an exact-term match is at full strength.
const LEXICAL_FULL_WEIGHT: f32 = 4.0;

/// A memory is a semantic candidate only at or above this cosine similarity.
const SEMANTIC_MIN_COSINE: f32 = 0.30;
/// With at least this many embedded memories in scope, their median
/// similarity to the query is the background a candidate must stand out from.
/// It keeps embedding models whose similarities all sit close together from
/// turning every memory into a match.
const SEMANTIC_BACKGROUND_MIN_NODES: usize = 5;
/// How far above the background a semantic candidate must score.
const SEMANTIC_MIN_MARGIN: f32 = 0.05;
/// Margin above the floor at which a semantic candidate is at full strength.
/// Strength grows from zero at the floor, so a memory that barely clears it
/// needs an exact-term match as well to reach [`MIN_FUSED_SCORE`].
const SEMANTIC_FULL_MARGIN: f32 = 0.10;

const RRF_K: f32 = 60.0;
/// Exact-term matches outweigh embedding matches: an identifier either is in
/// a memory or is not, while a similarity ranking can be weak.
const LEXICAL_WEIGHT: f32 = 1.0;
const SEMANTIC_WEIGHT: f32 = 0.7;
/// Lowest fused score a hit may have, where 1.0 is a full-strength top
/// exact-term match. One ordinary word shared with a message of four or more
/// significant words stays below it, and so does a memory that is only
/// marginally more similar to the message than the rest.
pub(crate) const MIN_FUSED_SCORE: f32 = 0.30;

/// Words too common to say which memory a message is about.
const STOPWORDS: &[&str] = &[
    "about",
    "after",
    "again",
    "all",
    "also",
    "am",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "because",
    "been",
    "before",
    "being",
    "but",
    "by",
    "can",
    "code",
    "could",
    "did",
    "do",
    "does",
    "doing",
    "done",
    "each",
    "file",
    "for",
    "from",
    "get",
    "gets",
    "getting",
    "got",
    "had",
    "has",
    "have",
    "he",
    "help",
    "her",
    "here",
    "him",
    "his",
    "how",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "just",
    "let",
    "like",
    "make",
    "may",
    "me",
    "more",
    "most",
    "much",
    "my",
    "need",
    "new",
    "no",
    "not",
    "now",
    "of",
    "off",
    "on",
    "one",
    "only",
    "or",
    "other",
    "our",
    "out",
    "over",
    "please",
    "same",
    "see",
    "she",
    "should",
    "so",
    "some",
    "something",
    "such",
    "task",
    "than",
    "thank",
    "thanks",
    "that",
    "the",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "thing",
    "this",
    "those",
    "through",
    "to",
    "too",
    "try",
    "two",
    "under",
    "up",
    "us",
    "use",
    "used",
    "using",
    "very",
    "want",
    "was",
    "way",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "who",
    "why",
    "will",
    "with",
    "work",
    "would",
    "yes",
    "you",
    "your",
];

/// One search term: a word, or a hyphenated or underscored compound that
/// matches as a phrase.
#[derive(Debug, Clone, PartialEq)]
struct QueryTerm {
    /// Lowercased alphanumeric words, in order.
    words: Vec<String>,
    weight: f32,
}

/// The exact-term side of a search: the distinctive terms of a message.
#[derive(Debug, Clone, Default)]
pub(crate) struct LexicalQuery {
    terms: Vec<QueryTerm>,
}

impl LexicalQuery {
    /// Pick the distinctive terms of `query`: stopwords and one-letter
    /// tokens are dropped, repeats are folded, and when a long message has
    /// more terms than a query carries, identifier-like and longer terms win.
    pub(crate) fn parse(query: &str) -> Self {
        let mut terms: Vec<(QueryTerm, usize)> = Vec::new();
        let mut seen = HashSet::new();
        let mut token = String::new();
        let scanned = query
            .chars()
            .take(QUERY_SCAN_CHARS)
            .chain(std::iter::once(' '));
        for ch in scanned {
            if ch.is_alphanumeric() || ch == '_' || ch == '-' {
                token.push(ch);
                continue;
            }
            let raw = std::mem::take(&mut token);
            let Some(term) = query_term(&raw) else {
                continue;
            };
            if seen.insert(term.words.join(" ")) {
                let length = term.words.iter().map(|word| word.chars().count()).sum();
                terms.push((term, length));
            }
        }
        if terms.len() > QUERY_MAX_TERMS {
            // A stable sort keeps message order among equally distinctive terms.
            terms.sort_by(|(a, a_len), (b, b_len)| {
                b.weight
                    .partial_cmp(&a.weight)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b_len.cmp(a_len))
            });
            terms.truncate(QUERY_MAX_TERMS);
        }
        Self {
            terms: terms.into_iter().map(|(term, _)| term).collect(),
        }
    }

    /// The FTS5 expression matching any term, or `None` without terms.
    pub(crate) fn fts_expression(&self) -> Option<String> {
        (!self.terms.is_empty()).then(|| {
            self.terms
                .iter()
                .map(|term| format!("\"{}\"", term.words.join(" ")))
                .collect::<Vec<_>>()
                .join(" OR ")
        })
    }

    /// How strongly a memory the index matched answers this query, in
    /// `0.0..=1.0`: the weight of the terms it contains against the weight
    /// of the query, saturating at [`LEXICAL_FULL_WEIGHT`].
    pub(crate) fn strength(&self, title: &str, body: &str) -> f32 {
        let total: f32 = self.terms.iter().map(|term| term.weight).sum();
        if total <= 0.0 {
            return 0.0;
        }
        let fields = [text_words(title), text_words(body)];
        let matched: f32 = self
            .terms
            .iter()
            .filter(|term| {
                fields
                    .iter()
                    .any(|field| contains_phrase(field, &term.words))
            })
            .map(|term| term.weight)
            .sum();
        // The index folds case and diacritics more thoroughly than this
        // check; a match it found counts as at least one ordinary word.
        (matched.max(1.0) / total.min(LEXICAL_FULL_WEIGHT)).min(1.0)
    }
}

fn query_term(raw: &str) -> Option<QueryTerm> {
    let words = text_words(raw);
    let significant = match words.as_slice() {
        [] => false,
        [word] => word.chars().count() >= 2 && !STOPWORDS.contains(&word.as_str()),
        _ => true,
    };
    significant.then(|| QueryTerm {
        weight: if identifier_like(raw) {
            IDENTIFIER_TERM_WEIGHT
        } else {
            1.0
        },
        words,
    })
}

/// Whether a token reads as an identifier rather than a word: it mixes
/// letters with digits, contains an underscore, is an acronym, or has an
/// uppercase letter after its first character.
fn identifier_like(token: &str) -> bool {
    let token = token.trim_matches(|c| c == '-' || c == '_');
    let letters = token.chars().filter(|c| c.is_alphabetic()).count();
    let digits = token.chars().filter(|c| c.is_numeric()).count();
    let upper = token.chars().filter(|c| c.is_uppercase()).count();
    let inner_upper = token.chars().skip(1).any(char::is_uppercase);
    (letters > 0 && digits > 0)
        || token.contains('_')
        || (letters >= 2 && upper == letters)
        || (inner_upper && upper < letters)
}

/// Lowercased alphanumeric words of `text`, the way the FTS index splits it.
fn text_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn contains_phrase(words: &[String], phrase: &[String]) -> bool {
    match phrase {
        [] => false,
        [word] => words.contains(word),
        _ => words.windows(phrase.len()).any(|window| window == phrase),
    }
}

/// A memory in one ranking, with how strongly it matched in `0.0..=1.0`.
pub(crate) struct Ranked {
    pub(crate) node: MemoryNode,
    pub(crate) strength: f32,
}

/// The memories similar enough to the query to count as semantic matches,
/// best first. `scored` holds every embedded memory in scope with its cosine
/// similarity to the query.
pub(crate) fn semantic_ranking(mut scored: Vec<(MemoryNode, f32)>, limit: usize) -> Vec<Ranked> {
    let floor = semantic_floor(scored.iter().map(|(_, score)| *score).collect());
    scored.retain(|(_, score)| *score >= floor);
    scored.sort_by(|(a_node, a_score), (b_node, b_score)| {
        b_score
            .partial_cmp(a_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b_node.updated_at.cmp(&a_node.updated_at))
            .then_with(|| a_node.id.cmp(&b_node.id))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(node, score)| Ranked {
            node,
            strength: ((score - floor) / SEMANTIC_FULL_MARGIN).clamp(0.0, 1.0),
        })
        .collect()
}

/// The similarity a memory must reach to be a semantic candidate.
fn semantic_floor(mut scores: Vec<f32>) -> f32 {
    if scores.len() < SEMANTIC_BACKGROUND_MIN_NODES {
        return SEMANTIC_MIN_COSINE;
    }
    scores.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // The two middle scores; the same one twice for an odd count.
    let median = (scores[(scores.len() - 1) / 2] + scores[scores.len() / 2]) / 2.0;
    SEMANTIC_MIN_COSINE.max(median + SEMANTIC_MIN_MARGIN)
}

/// Fuse the exact-term and semantic rankings with strength-weighted
/// reciprocal rank fusion. A hit's score is relative to a full-strength top
/// exact-term match (1.0); hits below [`MIN_FUSED_SCORE`] are dropped, so a
/// search can come back empty.
pub(crate) fn fuse_rankings(
    lexical: Vec<Ranked>,
    semantic: Vec<Ranked>,
    top_k: usize,
) -> Vec<MemoryGraphHit> {
    let mut fused: HashMap<String, MemoryGraphHit> = HashMap::new();
    for (ranking, weight) in [(lexical, LEXICAL_WEIGHT), (semantic, SEMANTIC_WEIGHT)] {
        for (index, ranked) in ranking.into_iter().enumerate() {
            let contribution =
                weight * ranked.strength.clamp(0.0, 1.0) / (RRF_K + index as f32 + 1.0);
            fused
                .entry(ranked.node.id.clone())
                .and_modify(|hit| hit.score += contribution)
                .or_insert(MemoryGraphHit {
                    node: ranked.node,
                    score: contribution,
                });
        }
    }

    let full = LEXICAL_WEIGHT / (RRF_K + 1.0);
    let mut hits = fused
        .into_values()
        .filter(|hit| hit.score / full >= MIN_FUSED_SCORE)
        .collect::<Vec<_>>();
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.node.updated_at.cmp(&a.node.updated_at))
            .then_with(|| a.node.id.cmp(&b.node.id))
    });
    hits.truncate(top_k);
    for hit in &mut hits {
        hit.score = (hit.score / full).clamp(0.0, 1.0);
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, updated_at: &str) -> MemoryNode {
        MemoryNode {
            id: id.into(),
            scope_id: "scope".into(),
            scope_kind: "project".into(),
            scope_label: "Project".into(),
            kind: "fact".into(),
            title: id.into(),
            body: String::new(),
            confidence: 1.0,
            source: "test".into(),
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
            archived_at: None,
            reviewed_at: None,
        }
    }

    fn ranked(id: &str, strength: f32) -> Ranked {
        Ranked {
            node: node(id, "2025-01-01 00:00:00"),
            strength,
        }
    }

    fn ids(hits: &[MemoryGraphHit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.node.id.as_str()).collect()
    }

    #[test]
    fn query_terms_drop_stopwords_and_keep_identifiers_as_phrases() {
        let query = LexicalQuery::parse("How do I use the MILIM-4279 token with run_command?");
        assert_eq!(
            query.fts_expression().as_deref(),
            Some("\"milim 4279\" OR \"token\" OR \"run command\"")
        );
        assert!(LexicalQuery::parse("what is it that you would do?")
            .fts_expression()
            .is_none());
        assert!(LexicalQuery::parse("\" OR * ( ) !!!")
            .fts_expression()
            .is_none());
    }

    #[test]
    fn long_messages_keep_their_most_distinctive_terms() {
        let filler = (0..40)
            .map(|index| format!("word{}", "x".repeat(index % 3)))
            .collect::<Vec<_>>()
            .join(" ");
        let message = format!(
            "{filler} {} and finally ticket PREVIEW-4173 in applyMigration",
            (0..40)
                .map(|index| format!("plain{}", ["a", "b", "c", "d"][index % 4].repeat(index + 1)))
                .collect::<Vec<_>>()
                .join(" ")
        );
        let query = LexicalQuery::parse(&message);
        assert_eq!(query.terms.len(), QUERY_MAX_TERMS);
        let expression = query.fts_expression().unwrap();
        // The identifiers come last in the message; the first-N-tokens rule
        // this replaces never reached them.
        assert!(expression.contains("\"preview 4173\""), "{expression}");
        assert!(expression.contains("\"applymigration\""), "{expression}");
    }

    #[test]
    fn identifier_like_tokens_are_recognized() {
        for token in [
            "MILIM-4279",
            "run_command",
            "WebDriver",
            "PII",
            "v2",
            "SQLite",
        ] {
            assert!(identifier_like(token), "{token}");
        }
        for token in ["billing", "Kubernetes", "end-to-end", "2024", "I"] {
            assert!(!identifier_like(token), "{token}");
        }
    }

    #[test]
    fn lexical_strength_grows_with_matched_terms_and_identifiers() {
        let query = LexicalQuery::parse("fix the failing billing invoice export test");
        // One ordinary word out of five.
        let weak = query.strength("Billing on-call", "The pager goes to the payments lead.");
        // Three of five.
        let strong = query.strength("Billing tests", "A failing invoice test blocks deploys.");
        assert!((weak - 0.25).abs() < 1e-6, "{weak}");
        assert!((strong - 1.0).abs() < 1e-6, "{strong}");

        let query =
            LexicalQuery::parse("what did we decide about the PREVIEW-4173 launch metadata");
        let exact = query.strength("Preview manifest", "Use the exact token PREVIEW-4173.");
        assert!(exact >= 0.75, "{exact}");
        // A hyphenated identifier matches as a phrase, not as loose words.
        let loose = query.strength("Preview", "Ticket 4173 was a preview.");
        assert!(loose < exact, "{loose}");
    }

    #[test]
    fn semantic_floor_is_absolute_for_small_scopes_and_relative_for_large_ones() {
        assert_eq!(semantic_floor(vec![0.9, 0.2]), SEMANTIC_MIN_COSINE);
        assert_eq!(semantic_floor(Vec::new()), SEMANTIC_MIN_COSINE);
        // Low background: the absolute floor still applies.
        assert_eq!(
            semantic_floor(vec![0.1, 0.1, 0.1, 0.1, 0.6]),
            SEMANTIC_MIN_COSINE
        );
        // A model whose similarities cluster high: only stand-outs pass.
        let floor = semantic_floor(vec![0.90, 0.91, 0.92, 0.93, 0.94, 0.95]);
        assert!((floor - 0.975).abs() < 1e-6, "{floor}");
    }

    #[test]
    fn semantic_ranking_drops_memories_below_the_floor() {
        let scored = |scores: &[f32]| {
            scores
                .iter()
                .enumerate()
                .map(|(index, score)| (node(&format!("n{index}"), "2025-01-01 00:00:00"), *score))
                .collect::<Vec<_>>()
        };
        // Unrelated turn with a spread-out model: nothing is similar enough.
        assert!(semantic_ranking(scored(&[0.05, 0.1, 0.12, 0.2, 0.22, 0.29]), 20).is_empty());
        // Unrelated turn with a model whose scores cluster: nothing stands out.
        assert!(semantic_ranking(scored(&[0.71, 0.72, 0.73, 0.74, 0.75, 0.76]), 20).is_empty());
        // A related memory stands out in both.
        let hits = semantic_ranking(scored(&[0.05, 0.1, 0.12, 0.2, 0.22, 0.55]), 20);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].node.id, "n5");
        assert!((hits[0].strength - 1.0).abs() < 1e-6);
        let hits = semantic_ranking(scored(&[0.71, 0.72, 0.73, 0.74, 0.75, 0.88]), 20);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].node.id, "n5");
        // One that barely clears the floor is too weak to be a hit alone.
        let hits = semantic_ranking(scored(&[0.71, 0.72, 0.73, 0.74, 0.75, 0.80]), 20);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].strength < 0.2, "{}", hits[0].strength);
        assert!(fuse_rankings(Vec::new(), hits, 5).is_empty());
    }

    #[test]
    fn fusion_rewards_agreement_and_bounds_scores() {
        let hits = fuse_rankings(
            vec![ranked("a", 1.0), ranked("b", 1.0)],
            vec![ranked("b", 1.0), ranked("c", 1.0)],
            3,
        );
        assert_eq!(ids(&hits), ["b", "a", "c"]);
        assert!(hits.iter().all(|hit| (0.0..=1.0).contains(&hit.score)));
    }

    #[test]
    fn fusion_ranks_a_strong_exact_match_above_semantic_only_neighbours() {
        // Equal-weight fusion tied the top exact-term match with the top
        // semantic one and let recency decide.
        let semantic = ["s1", "s2", "s3", "s4", "s5"]
            .into_iter()
            .map(|id| Ranked {
                node: node(id, "2025-06-01 00:00:00"),
                strength: 1.0,
            })
            .collect();
        let hits = fuse_rankings(vec![ranked("exact", 1.0)], semantic, 5);
        assert_eq!(ids(&hits), ["exact", "s1", "s2", "s3", "s4"]);
    }

    #[test]
    fn fusion_drops_hits_below_the_minimum_score() {
        // A single ordinary word shared with a long message is not a match.
        assert!(fuse_rankings(vec![ranked("weak", 0.25)], Vec::new(), 5).is_empty());
        // The same weak match is kept when the embedding agrees.
        let hits = fuse_rankings(vec![ranked("weak", 0.25)], vec![ranked("weak", 0.6)], 5);
        assert_eq!(ids(&hits), ["weak"]);
        assert!(hits[0].score >= MIN_FUSED_SCORE);
        assert!(fuse_rankings(Vec::new(), Vec::new(), 5).is_empty());
    }
}
