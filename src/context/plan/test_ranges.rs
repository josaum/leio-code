//! Test plans can use up to four whole-line excerpts. Keep setup and a
//! final example around a query-specific core. Fall back to the ordinary
//! plan when the index has no declarations or the core has no evidence.
use super::{Request, ranges::Span};
use crate::context::{source::boundary, task_tokens};
use crate::model::{SymbolKind, SymbolOccurrence};
use aho_corasick::AhoCorasick;
use std::{collections::BTreeMap, ops::Range};

const TERMS: usize = u64::BITS as usize;

/// Avoid fragmenting very small shares and bound per-line working memory
/// even on generated fixtures containing millions of empty lines.
pub(super) fn eligible(cap: usize, lines: usize) -> bool {
    cap >= 1024 && lines <= 65_536
}

/// A user-specified test location takes precedence over inferred regions.
/// Look only at exact paths identified by the reference parser.
pub(super) fn pinned(
    req: &Request<'_>,
    path: &str,
    offsets: &[usize],
    cap: usize,
) -> Option<Vec<Span>> {
    req.references.paths.get(path)?.iter().find_map(|r| {
        let raw = req
            .task
            .get(r.clone())?
            .trim_matches('`')
            .trim_end_matches(['.', ':']);
        let line = raw.rsplit_once(':')?.1.parse::<usize>().ok()?;
        if line == 0 || line >= offsets.len() || offsets[line] - offsets[line - 1] > cap {
            return None;
        }
        let (lo, hi) = super::ranges::window(offsets, line - 1, cap);
        Some(vec![Span {
            start_line: lo + 1,
            end_line: hi,
            bytes: offsets[hi] - offsets[lo],
        }])
    })
}

pub(super) struct Query {
    matcher: AhoCorasick,
    weights: [u32; TERMS],
}

impl Query {
    pub fn new(request: &Request<'_>) -> Option<Self> {
        let mut words = BTreeMap::<String, u32>::new();
        let mut add = |word: &str, weight: u32| {
            if (3..=64).contains(&word.len())
                && word.bytes().any(|c| c.is_ascii_alphabetic())
                && word.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                let word = word.to_ascii_lowercase();
                if !matches!(
                    word.as_str(),
                    "test"
                        | "tests"
                        | "file"
                        | "line"
                        | "from"
                        | "return"
                        | "def"
                        | "self"
                        | "import"
                        | "python"
                        | "print"
                        | "class"
                        | "assert"
                        | "true"
                        | "false"
                        | "none"
                ) {
                    let score = words.entry(word).or_default();
                    *score = (*score).max(weight);
                }
            }
        };
        for term in request.terms {
            add(term, 1);
        }
        for term in task_tokens(request.task.trim_start().lines().next()?) {
            add(&term, 3);
        }
        for name in &request.references.names {
            add(name, 4);
        }
        let mut words: Vec<_> = words.into_iter().collect();
        words.sort_by_key(|(w, score)| std::cmp::Reverse((*score, w.len())));
        words.truncate(TERMS);
        if words.is_empty() {
            return None;
        }
        let mut weights = [0; TERMS];
        for (i, (_, score)) in words.iter().enumerate() {
            weights[i] = *score;
        }
        let matcher = AhoCorasick::builder()
            .ascii_case_insensitive(true)
            .build(words.iter().map(|(s, _)| s))
            .ok()?;
        Some(Self { matcher, weights })
    }

    pub fn select(
        &self,
        data: &[u8],
        offsets: &[usize],
        symbols: &[SymbolOccurrence],
        cap: usize,
    ) -> Option<Vec<Span>> {
        let n = offsets.len() - 1;
        debug_assert!(eligible(cap, n) && cap < data.len());
        let mut lines = vec![Clues::default(); n];
        let mut first = n;
        for symbol in symbols {
            if matches!(
                symbol.kind,
                SymbolKind::Function | SymbolKind::Method | SymbolKind::Class
            ) && (1..=n).contains(&symbol.line)
            {
                let idx = symbol.line - 1;
                lines[idx].header = true;
                first = first.min(idx);
            }
        }
        if first == n {
            return None;
        }
        let mut counts = [0usize; TERMS];
        let mut i = first;
        let start = offsets[first];
        for m in self.matcher.find_overlapping_iter(&data[start..]) {
            let at = start + m.start();
            if !boundary(data, at) || !boundary(data, start + m.end()) {
                continue;
            }
            while offsets[i + 1] <= at {
                i += 1;
            }
            let id = m.pattern().as_usize();
            let bit = 1 << id;
            if lines[i].mask & bit == 0 {
                lines[i].mask |= bit;
                counts[id] += 1;
            }
        }
        let weights = std::array::from_fn(|i| {
            let rarity = ((n + 1) / counts[i].max(1)).ilog2().max(1);
            self.weights[i] * rarity
        });
        let page = Page {
            lines: &lines,
            offsets,
            weights,
        };
        // Keep at least half the share for the body. On small shares the
        // preamble must also have a query match. A trailing example helps
        // with additions where the new test name has no occurrences yet.
        let edge = (cap / 4).min(768);
        let preamble = edge.min(offsets[first]);
        let start = if cap >= 4096 || self.matcher.is_match(&data[..preamble]) {
            offsets.partition_point(|&x| x <= preamble) - 1
        } else {
            0
        };
        let end = offsets.partition_point(|&x| x < data.len() - edge);
        let width = cap - offsets[start] - (data.len() - offsets[end]);
        let mut portions = vec![(0, start)];
        // Only split if each body can receive 1 KiB and a second region
        // still has evidence after discounting the first one's terms.
        if width >= 2048
            && let Some(a) = page.best(start..end, width / 2, 0)
            && let Some(b) = [start..a.start, a.end..end]
                .into_iter()
                .filter_map(|r| page.best(r, width / 2, a.mask))
                .max_by_key(|w| w.score)
            && b.score * 3 >= a.score
        {
            portions.push((a.start, a.end));
            portions.push((b.start, b.end));
        } else {
            let w = page.best(start..end, width, 0)?;
            portions.push((w.start, w.end));
        }
        portions.push((end, n));
        portions.sort_unstable();
        let mut spans: Vec<Span> = Vec::new();
        for (a, b) in portions {
            if a >= b {
                continue;
            }
            if let Some(last) = spans.last_mut()
                && last.end_line == a
            {
                *last = page.span(last.start_line - 1, b);
            } else {
                spans.push(page.span(a, b));
            }
        }
        Some(spans)
    }
}

#[derive(Clone, Copy, Default)]
struct Clues {
    mask: u64,
    header: bool,
}

struct Window {
    start: usize,
    end: usize,
    mask: u64,
    score: u32,
}

struct Page<'a> {
    lines: &'a [Clues],
    offsets: &'a [usize],
    weights: [u32; TERMS],
}

impl Page<'_> {
    fn span(&self, start: usize, end: usize) -> Span {
        Span {
            start_line: start + 1,
            end_line: end,
            bytes: self.offsets[end] - self.offsets[start],
        }
    }

    /// Sliding byte window with per-term saturation. Each line enters and
    /// exits once. Overlong lines cannot enter, so skip their removal too.
    fn best(&self, domain: Range<usize>, cap: usize, discount: u64) -> Option<Window> {
        let mut counts = [0u32; TERMS];
        let mut score = 0;
        let mut mask = 0;
        let mut best = None;
        let mut hi = domain.start;
        let mut peak = 0;
        for lo in domain.clone() {
            hi = hi.max(lo);
            let mut update = |clues: Clues, add: bool| {
                let mut bits = clues.mask;
                while bits != 0 {
                    let i = bits.trailing_zeros() as usize;
                    let bit = 1 << i;
                    bits &= bits - 1;
                    let weight = self.weights[i] * if discount & bit == 0 { 4 } else { 1 };
                    let delta = if clues.header { 4 } else { 1 };
                    let value = |n: u32| if n == 0 { 0 } else { (2 + n.min(5)) * weight };
                    score -= value(counts[i]);
                    if add {
                        counts[i] += delta;
                    } else {
                        counts[i] -= delta;
                    }
                    score += value(counts[i]);
                    if counts[i] == 0 {
                        mask &= !bit;
                    } else {
                        mask |= bit;
                    }
                }
            };
            if lo > domain.start && self.offsets[lo] - self.offsets[lo - 1] <= cap {
                update(self.lines[lo - 1], false);
            }
            while hi < domain.end && self.offsets[hi + 1] - self.offsets[lo] <= cap {
                update(self.lines[hi], true);
                hi += 1;
            }
            if score > peak {
                peak = score;
                best = Some(Window {
                    start: lo,
                    end: hi,
                    mask,
                    score,
                });
            }
        }
        let mut best = best?;
        // A left-to-right sweep otherwise puts a lone hit on the last
        // visible line. Center the evidence, then expand to whole lines.
        let visible = &self.lines[best.start..best.end];
        let mut first = best.start + visible.iter().position(|l| l.mask != 0)?;
        let mut last = best.start + visible.iter().rposition(|l| l.mask != 0)? + 1;
        // Include the enclosing test when it fits, without sacrificing
        // any of the matches that won this window.
        if let Some(head) = (domain.start..=first).rev().find(|&i| self.lines[i].header)
            && self.offsets[last] - self.offsets[head] <= cap
        {
            first = head;
            let end = (last..domain.end)
                .find(|&i| self.lines[i].header)
                .unwrap_or(domain.end);
            if self.offsets[end] - self.offsets[first] <= cap {
                last = end;
            }
        }
        let target = ((self.offsets[first] + self.offsets[last]) / 2)
            .saturating_sub(cap / 2)
            .min(self.offsets[domain.end].saturating_sub(cap))
            .max(self.offsets[last].saturating_sub(cap));
        best.start = self
            .offsets
            .partition_point(|&x| x < target)
            .max(domain.start);
        best.end = (self
            .offsets
            .partition_point(|&x| x <= self.offsets[best.start] + cap)
            - 1)
        .min(domain.end);
        Some(best)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        context::{ExplicitReferences, plan::ranges::offsets},
        model::SourceLanguage,
    };

    fn request<'a>(task: &'a str, references: &'a ExplicitReferences) -> Request<'a> {
        Request {
            task,
            references,
            terms: &[],
            limit: 1,
            budget: 2048,
            slots: 0,
            project: true,
            equal: false,
        }
    }

    #[test]
    fn cited_path_uses_first_valid_line_that_fits() {
        let data = "é\r\n0123456789\nend\r\nlast";
        let lines = offsets(data.as_bytes());
        let task =
            "tests/b.rs:1 tests/a.rs:0 tests/a.rs:9 tests/a.rs:2 `./tests/a.rs:3` tests/a.rs:1";
        let refs = ExplicitReferences::from_task(task);
        let req = request(task, &refs);
        let spans = pinned(&req, "tests/a.rs", &lines, 5).unwrap();
        let s = &spans[0];
        assert_eq!((s.start_line, s.end_line, s.bytes), (3, 3, 5));
        assert!(pinned(&req, "a.rs", &lines, 5).is_none());
        assert!(pinned(&req, "tests/a.rs", &lines, 2).is_none());
    }

    #[test]
    fn selection_stays_inside_the_original_share_even_with_oversized_lines() {
        let text = format!(
            "import rainfall\r\n{}def test_rainfall():\r\n    assert drizzle()\r\n{}{}def test_water():\n    assert rainfall()\n{}end",
            "# ä\n".repeat(300),
            "x".repeat(2500),
            "\r\n".repeat(5),
            "# 雲\n".repeat(400)
        );
        let o = offsets(text.as_bytes());
        let symbols: Vec<_> = [0, 302, 309, usize::MAX]
            .into_iter()
            .map(|line| SymbolOccurrence {
                name: "rain".into(),
                kind: SymbolKind::Function,
                path: "test.py".into(),
                line,
                language: SourceLanguage::Python,
                qual_name: None,
            })
            .collect();
        let query =
            Query::new(&request("rainfall drizzle", &ExplicitReferences::default())).unwrap();
        assert!(!eligible(1023, 10));
        assert!(!eligible(4096, 65_537));
        assert!(query.select(text.as_bytes(), &o, &[], 2048).is_none());
        for cap in (1024..text.len()).step_by(37) {
            let spans = query.select(text.as_bytes(), &o, &symbols, cap).unwrap();
            assert!((1..=4).contains(&spans.len()));
            let mut prev = 0;
            for span in &spans {
                let lo = span.start_line;
                let hi = span.end_line;
                assert!(prev < lo && lo <= hi && hi < o.len());
                assert_eq!(span.bytes, o[hi] - o[lo - 1]);
                prev = hi + 1;
            }
            assert!(spans.iter().map(|s| s.bytes).sum::<usize>() <= cap);
            assert!(
                spans
                    .iter()
                    .any(|s| s.start_line <= 302 && s.end_line >= 303)
            );
        }
    }
}
