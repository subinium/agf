use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{AtomKind, CaseMatching, Normalization, Pattern},
};

use crate::model::Session;

/// Below this many candidates one thread scores faster than starting more.
const PARALLEL_MIN: usize = 16 * 1024;
/// Most threads one ranking uses, including the caller's.
const MAX_THREADS: usize = 8;

pub struct FuzzyMatcher {
    scorer: Scorer,
    /// Scorers for helper threads, kept between searches.
    helpers: Vec<Scorer>,
}

/// One thread's matcher and reusable buffers.
struct Scorer {
    matcher: Matcher,
    buf: Vec<char>,
    /// Reused search text, so scoring a list allocates nothing per session.
    text: String,
}

pub struct MatchResult {
    /// Index into the `indices` slice passed to `filter` (NOT into `sessions`).
    /// Callers that passed `indices = &[usize]` should resolve to the session
    /// via `sessions[indices[result.index]]`.
    pub index: usize,
    pub score: u32,
}

/// What the search text of a session contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchScope {
    pub max_summaries: usize,
    pub include_summaries: bool,
}

/// Compile `query` for [`FuzzyMatcher::rank`] and [`FuzzyMatcher::positions`]:
/// whitespace separates words that must all match, case is ignored, and no
/// character has special meaning.
pub fn compile(query: &str) -> Pattern {
    Pattern::new(
        query,
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
    )
}

/// Whether every session matching `next` also matches `previous`, so the
/// previous matches are the only candidates `next` needs to score.
///
/// Appending to a query only lengthens a word or adds one, and each word must
/// match. The exception is a trailing backslash, which escapes a space typed
/// after it and so changes the words themselves.
pub fn narrows(previous: &str, next: &str) -> bool {
    !previous.is_empty() && !previous.ends_with('\\') && next.starts_with(previous)
}

/// Write the text a session is searched by into `out`, reusing its buffer:
/// name, path, then (in scope) summaries, then the branch, space-separated.
fn write_search_text(session: &Session, scope: SearchScope, out: &mut String) {
    out.clear();
    out.push_str(&session.project_name);
    out.push(' ');
    out.push_str(&session.project_path);
    if scope.include_summaries {
        for summary in session.summaries.iter().take(scope.max_summaries) {
            out.push(' ');
            out.push_str(summary);
        }
    }
    if let Some(branch) = &session.git_branch {
        out.push(' ');
        out.push_str(branch);
    }
}

impl Scorer {
    fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT),
            buf: Vec::new(),
            text: String::new(),
        }
    }

    fn score(&mut self, session: &Session, pattern: &Pattern, scope: SearchScope) -> Option<u32> {
        write_search_text(session, scope, &mut self.text);
        let haystack = Utf32Str::new(&self.text, &mut self.buf);
        pattern.score(haystack, &mut self.matcher)
    }

    fn matches(
        &mut self,
        sessions: &[Session],
        candidates: &[usize],
        pattern: &Pattern,
        scope: SearchScope,
    ) -> Vec<(usize, u32)> {
        candidates
            .iter()
            .filter_map(|&index| Some((index, self.score(sessions.get(index)?, pattern, scope)?)))
            .collect()
    }

    fn indices(
        &mut self,
        session: &Session,
        pattern: &Pattern,
        scope: SearchScope,
        positions: &mut Vec<u32>,
    ) -> Option<u32> {
        write_search_text(session, scope, &mut self.text);
        let haystack = Utf32Str::new(&self.text, &mut self.buf);
        let score = pattern.indices(haystack, &mut self.matcher, positions)?;
        positions.sort_unstable();
        positions.dedup();
        Some(score)
    }
}

impl FuzzyMatcher {
    pub fn new() -> Self {
        Self {
            scorer: Scorer::new(),
            helpers: Vec::new(),
        }
    }

    /// Filter a subset of `sessions` (addressed by `indices`) against `query`.
    ///
    /// `indices` is a list of indices into `sessions` identifying which sessions
    /// to consider — this lets callers pre-filter (e.g. by agent) without
    /// cloning `Session`s into an intermediate `Vec`.
    ///
    /// Each `MatchResult.index` is a position into `indices`, so the matching
    /// session is `&sessions[indices[result.index]]`.
    pub fn filter(
        &mut self,
        sessions: &[Session],
        indices: &[usize],
        query: &str,
        max_summaries: usize,
        include_summaries: bool,
    ) -> Vec<MatchResult> {
        if query.is_empty() {
            return (0..indices.len())
                .map(|i| MatchResult { index: i, score: 0 })
                .collect();
        }

        let pattern = compile(query);
        let scope = SearchScope {
            max_summaries,
            include_summaries,
        };

        let mut results: Vec<MatchResult> = indices
            .iter()
            .enumerate()
            .filter_map(|(i, &session_idx)| {
                let session = sessions.get(session_idx)?;
                let score = self.scorer.score(session, &pattern, scope)?;
                Some(MatchResult { index: i, score })
            })
            .collect();

        results.sort_by_key(|r| std::cmp::Reverse(r.score));
        results
    }

    /// Score `candidates` (indices into `sessions`) against `pattern` and
    /// return the matches as `(index, score)`, best first. Equal scores keep
    /// session order, so the result does not depend on the candidates' order.
    ///
    /// Only scores are computed; highlight positions are left to
    /// [`positions`](Self::positions) for the rows that are drawn. Large lists
    /// are split across threads.
    pub fn rank(
        &mut self,
        sessions: &[Session],
        candidates: &[usize],
        pattern: &Pattern,
        scope: SearchScope,
    ) -> Vec<(usize, u32)> {
        let threads = if candidates.len() < PARALLEL_MIN {
            1
        } else {
            std::thread::available_parallelism()
                .map_or(1, std::num::NonZeroUsize::get)
                .min(MAX_THREADS)
        };
        let mut matches = if threads > 1 {
            self.rank_parallel(sessions, candidates, pattern, scope, threads)
        } else {
            self.scorer.matches(sessions, candidates, pattern, scope)
        };
        matches.sort_unstable_by_key(|&(index, score)| (std::cmp::Reverse(score), index));
        matches
    }

    fn rank_parallel(
        &mut self,
        sessions: &[Session],
        candidates: &[usize],
        pattern: &Pattern,
        scope: SearchScope,
        threads: usize,
    ) -> Vec<(usize, u32)> {
        let chunk = candidates.len().div_ceil(threads);
        if self.helpers.len() < threads - 1 {
            self.helpers.resize_with(threads - 1, Scorer::new);
        }
        let (own, rest) = candidates.split_at(chunk.min(candidates.len()));
        let scorer = &mut self.scorer;
        std::thread::scope(|scope_| {
            let mut unstarted = Vec::new();
            let handles: Vec<_> = rest
                .chunks(chunk)
                .zip(self.helpers.iter_mut())
                .filter_map(|(part, helper)| {
                    let started = std::thread::Builder::new()
                        .name("agf-search".into())
                        .spawn_scoped(scope_, move || {
                            helper.matches(sessions, part, pattern, scope)
                        });
                    // Without a thread, score the part here instead.
                    started.map_err(|_| unstarted.push(part)).ok()
                })
                .collect();
            let mut matches = scorer.matches(sessions, own, pattern, scope);
            for part in unstarted {
                matches.extend(scorer.matches(sessions, part, pattern, scope));
            }
            for handle in handles {
                match handle.join() {
                    Ok(part) => matches.extend(part),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
            matches
        })
    }

    /// Sorted, deduplicated character positions of `pattern` in `session`'s
    /// search text; empty when it does not match.
    pub fn positions(
        &mut self,
        session: &Session,
        pattern: &Pattern,
        scope: SearchScope,
    ) -> Vec<u32> {
        let mut positions = Vec::new();
        if self
            .scorer
            .indices(session, pattern, scope, &mut positions)
            .is_none()
        {
            positions.clear();
        }
        positions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Agent;

    fn session(name: &str, path: &str, summaries: &[&str], branch: Option<&str>) -> Session {
        Session {
            agent: Agent::ClaudeCode,
            session_id: name.into(),
            project_name: name.into(),
            project_path: path.into(),
            summaries: summaries
                .iter()
                .map(|summary| summary.to_string())
                .collect(),
            timestamp: 0,
            git_branch: branch.map(Into::into),
            worktree: None,
            recap: None,
            interactive: true,
        }
    }

    fn fixtures() -> Vec<Session> {
        vec![
            session(
                "alpha",
                "/w/alpha",
                &["fix login", "add search"],
                Some("main"),
            ),
            session("beta", "/w/beta", &["search index"], None),
            session(
                "\u{d55c}\u{ae00}-app",
                "/w/\u{d55c}",
                &["e\u{301}clair"],
                Some("dev"),
            ),
            session("gamma", "/w/gamma\\ x", &["alpha beta"], None),
            session("alphabet", "/w/a", &[], Some("feature/search")),
        ]
    }

    #[test]
    fn search_text_covers_name_path_summaries_in_scope_and_branch() {
        let mut text = String::from("stale");
        let session = &fixtures()[0];
        for (max_summaries, include_summaries, expected) in [
            (5, false, "alpha /w/alpha main"),
            (0, true, "alpha /w/alpha main"),
            (1, true, "alpha /w/alpha fix login main"),
            (5, true, "alpha /w/alpha fix login add search main"),
        ] {
            let scope = SearchScope {
                max_summaries,
                include_summaries,
            };
            write_search_text(session, scope, &mut text);
            assert_eq!(text, expected);
        }
        write_search_text(
            &fixtures()[1],
            SearchScope {
                max_summaries: 5,
                include_summaries: false,
            },
            &mut text,
        );
        assert_eq!(text, "beta /w/beta");
    }

    #[test]
    fn rank_agrees_with_filter_on_matches_order_and_positions() {
        let sessions = fixtures();
        let all: Vec<usize> = (0..sessions.len()).collect();
        let mut matcher = FuzzyMatcher::new();
        for query in [
            "a", "alp", "search", "s i", "\u{d55c}", "e", "x", "zzz", " ",
        ] {
            for include_summaries in [false, true] {
                let scope = SearchScope {
                    max_summaries: 5,
                    include_summaries,
                };
                let expected = matcher.filter(&sessions, &all, query, 5, include_summaries);
                let pattern = compile(query);
                let reversed: Vec<usize> = all.iter().rev().copied().collect();
                let ranked = matcher.rank(&sessions, &reversed, &pattern, scope);
                assert_eq!(
                    ranked,
                    expected
                        .iter()
                        .map(|result| (all[result.index], result.score))
                        .collect::<Vec<_>>(),
                    "{query:?}"
                );
                for result in &expected {
                    let positions =
                        matcher.positions(&sessions[all[result.index]], &pattern, scope);
                    assert!(
                        query.trim().is_empty() || !positions.is_empty(),
                        "{query:?}"
                    );
                    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
                }
            }
        }
    }

    #[test]
    fn large_lists_rank_the_same_across_threads() {
        let sessions: Vec<Session> = (0..PARALLEL_MIN + 999)
            .map(|i| {
                let name = format!("proj-{:03}", i % 997);
                session(&name, &format!("/w/{i}"), &["s"], None)
            })
            .collect();
        let all: Vec<usize> = (0..sessions.len()).collect();
        let scope = SearchScope {
            max_summaries: 5,
            include_summaries: false,
        };
        let mut matcher = FuzzyMatcher::new();
        for query in ["p1", "proj-09", "w/12"] {
            let ranked = matcher.rank(&sessions, &all, &compile(query), scope);
            let expected: Vec<(usize, u32)> = matcher
                .filter(&sessions, &all, query, 5, false)
                .into_iter()
                .map(|result| (all[result.index], result.score))
                .collect();
            assert!(!ranked.is_empty());
            assert_eq!(ranked, expected, "{query:?}");
        }
    }

    #[test]
    fn narrowing_only_rescans_previous_matches_when_that_is_exact() {
        let sessions = fixtures();
        let scope = SearchScope {
            max_summaries: 5,
            include_summaries: true,
        };
        let mut matcher = FuzzyMatcher::new();
        let all: Vec<usize> = (0..sessions.len()).collect();
        for (previous, next) in [
            ("a", "al"),
            ("al", "alp"),
            ("a", "a b"),
            ("se", "sea "),
            ("e", "e\u{301}"),
            ("\u{d55c}", "\u{d55c}\u{ae00}"),
        ] {
            assert!(narrows(previous, next), "{previous:?} -> {next:?}");
            let earlier: Vec<usize> = matcher
                .rank(&sessions, &all, &compile(previous), scope)
                .into_iter()
                .map(|(index, _)| index)
                .collect();
            let narrowed = matcher.rank(&sessions, &earlier, &compile(next), scope);
            let full = matcher.rank(&sessions, &all, &compile(next), scope);
            assert_eq!(narrowed, full, "{previous:?} -> {next:?}");
        }
        // An escaped space turns two words into one, so `gamma\` -> `gamma\ x`
        // may match sessions `gamma\` did not.
        assert!(!narrows("gamma\\", "gamma\\ x"));
        assert!(!narrows("", "a"));
        assert!(!narrows("ab", "a"));
        assert!(!narrows("ab", "ac"));
    }
}
