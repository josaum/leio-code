//! Rank local clusters of discriminative terms and declarations. Return at
//! most two non-overlapping ranges of complete lines, including CR/LF bytes.
use super::ScoredFile;
use crate::context::source::boundary;
use aho_corasick::AhoCorasick;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub(super) struct Span {
    pub start_line: usize,
    pub end_line: usize,
    pub bytes: usize,
}

pub(super) fn matcher(terms: &[String]) -> Option<AhoCorasick> {
    let mut terms: Vec<_> = terms
        .iter()
        .filter(|t| {
            (3..=64).contains(&t.len())
                && t.bytes().any(|b| b.is_ascii_alphabetic())
                && !matches!(
                    t.as_str(),
                    "test" | "tests" | "file" | "line" | "from" | "return" | "def" | "self"
                )
        })
        .collect();
    terms.sort_by_key(|t| std::cmp::Reverse(t.len()));
    terms.truncate(64);
    if terms.is_empty() {
        return None;
    }
    AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .build(terms)
        .ok()
}

fn relevance(data: &[u8], offsets: &[usize], matcher: &AhoCorasick) -> Vec<u32> {
    let n = offsets.len() - 1;
    let mut mask = vec![0u64; n];
    let mut line = 0;
    let mut counts = [0usize; 64];
    for m in matcher.find_overlapping_iter(data) {
        if !boundary(data, m.start()) || !boundary(data, m.end()) {
            continue;
        }
        while offsets[line + 1] <= m.start() {
            line += 1;
        }
        let t = m.pattern().as_usize();
        if mask[line] & (1 << t) == 0 {
            counts[t] += 1;
            mask[line] |= 1 << t;
        }
    }
    let weights = counts.map(|df| ((n + 1) / df.max(1)).ilog2().pow(2));
    mask.into_iter()
        .map(|mut bits| {
            let mut sum = 0;
            while bits != 0 {
                sum += weights[bits.trailing_zeros() as usize];
                bits &= bits - 1;
            }
            sum
        })
        .collect()
}

fn centers(
    data: &[u8],
    offsets: &[usize],
    matcher: Option<&AhoCorasick>,
    file: Option<&ScoredFile>,
    cap: usize,
) -> Vec<usize> {
    let n = offsets.len() - 1;
    let mut anchors = Vec::new();
    if let Some(file) = file
        && file.reasons.contains("defines matching symbols")
    {
        for symbol in file.symbols.iter().take(3) {
            if let Some(line) = symbol["line"]
                .as_u64()
                .and_then(|l| (l as usize).checked_sub(1))
                && line < n
                && offsets[line + 1] - offsets[line] <= cap
            {
                anchors.push(line);
            }
        }
    }
    // With room for declaration bodies, keep the router's strongest
    // definitions intact. With a tighter share, prefer the local uses.
    if cap >= 4096
        && let Some(&first) = anchors.first()
    {
        if offsets[first + 1] - offsets[first] <= cap / 2
            && let Some(&second) = anchors.iter().skip(1).find(|&&i| {
                offsets[i].abs_diff(offsets[first]) >= cap / 2
                    && offsets[i + 1] - offsets[i] <= cap / 2
            })
        {
            return vec![first, second];
        }
        return vec![first];
    }
    let scores = matcher.map_or_else(|| vec![0; n], |m| relevance(data, offsets, m));
    // Reward several matching lines in the same small neighborhood.
    let mut nearby = vec![0u64; n];
    let (mut left, mut right, mut sum) = (0, 0, 0u64);
    let radius = (cap / 6).min(400);
    for i in 0..n {
        while right < n && offsets[right] <= offsets[i] + radius {
            sum += u64::from(scores[right]);
            right += 1;
        }
        while offsets[left] + radius < offsets[i] {
            sum -= u64::from(scores[left]);
            left += 1;
        }
        nearby[i] = u64::from(scores[i]) * 3 + sum;
    }
    let peak = nearby.iter().copied().max().unwrap_or(0).max(10);
    for (i, line) in anchors.into_iter().enumerate() {
        nearby[line] += peak * [10, 6, 4][i] / 10;
    }
    let best = |exclude: Option<usize>| {
        (0..n)
            .filter(|&i| {
                offsets[i + 1] - offsets[i] <= cap
                    && exclude.is_none_or(|j| {
                        i != j
                            && nearby[i] > 0
                            && offsets[i].abs_diff(offsets[j]) >= cap / 2
                            && offsets[i + 1] - offsets[i] <= cap / 2
                    })
            })
            .max_by_key(|&i| (nearby[i], std::cmp::Reverse(i)))
    };
    let Some(first) = best(None) else {
        return Vec::new();
    };
    if cap >= 1024
        && offsets[first + 1] - offsets[first] <= cap / 2
        && let Some(second) = best(Some(first))
        && nearby[second] * 4 >= nearby[first]
    {
        return vec![first, second];
    }
    vec![first]
}

pub(super) fn offsets(data: &[u8]) -> Vec<usize> {
    let mut offsets = vec![0];
    for line in data.split_inclusive(|b| *b == b'\n') {
        offsets.push(offsets.last().unwrap() + line.len());
    }
    offsets
}

/// Whole lines around a zero-based anchor known to fit this share.
pub(super) fn window(offsets: &[usize], i: usize, width: usize) -> (usize, usize) {
    let target = offsets[i]
        .saturating_sub(width / 2)
        .min(offsets[offsets.len() - 1] - width)
        .max(offsets[i + 1].saturating_sub(width));
    let lo = offsets.partition_point(|&b| b < target);
    let hi = offsets.partition_point(|&b| b <= offsets[lo] + width) - 1;
    (lo, hi)
}

pub(super) fn choose(
    data: &[u8],
    offsets: &[usize],
    cap: usize,
    matcher: Option<&AhoCorasick>,
    file: Option<&ScoredFile>,
) -> Vec<Span> {
    if data.is_empty() || cap == 0 {
        return Vec::new();
    }
    if data.len() <= cap {
        return vec![Span {
            start_line: 1,
            end_line: offsets.len() - 1,
            bytes: data.len(),
        }];
    }
    let anchors = centers(data, offsets, matcher, file, cap);
    let width = cap / anchors.len().max(1);
    let mut windows = Vec::new();
    for i in anchors {
        windows.push(window(offsets, i, width));
    }
    windows.sort_unstable();
    if windows.len() == 2 && windows[0].1 >= windows[1].0 {
        windows[0].1 = windows[0].1.max(windows[1].1);
        windows.pop();
    }
    windows
        .into_iter()
        .map(|(lo, hi)| Span {
            start_line: lo + 1,
            end_line: hi,
            bytes: offsets[hi] - offsets[lo],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_whole_lines_under_every_budget_including_oversized_lines() {
        let text = format!(
            "{}\r\né\r\n{}{}needle\nend",
            "x".repeat(400),
            "a\n".repeat(300),
            "b\n".repeat(90)
        );
        let bytes = text.as_bytes();
        let lines: Vec<_> = bytes.split_inclusive(|b| *b == b'\n').collect();
        let terms = matcher(&["needle".to_string()]);
        for budget in [
            0, 1, 2, 3, 4, 5, 9, 13, 113, 400, 401, 402, 513, 1023, 1024, 1176, 1198, 4096,
        ] {
            let spans = choose(bytes, &offsets(bytes), budget, terms.as_ref(), None);
            assert!(spans.len() <= 2);
            let mut prev = 0;
            let mut used = 0;
            for span in spans {
                assert!(span.start_line > prev && span.end_line >= span.start_line);
                let body = lines[span.start_line - 1..span.end_line].concat();
                assert_eq!(body.len(), span.bytes);
                assert!(std::str::from_utf8(&body).is_ok());
                prev = span.end_line;
                used += body.len();
            }
            assert!(used <= budget);
            if budget >= bytes.len() {
                assert_eq!(used, bytes.len());
            }
        }
        assert!(choose(b"giant", &[0, 5], 4, None, None).is_empty());
        assert!(choose(b"", &[0], 5, None, None).is_empty());
    }

    #[test]
    fn rare_terms_on_opposite_ends_are_both_visible() {
        let text = format!("needle\n{}needle", "plain\n".repeat(600));
        let terms = matcher(&["needle".to_string()]);
        let spans = choose(
            text.as_bytes(),
            &offsets(text.as_bytes()),
            1024,
            terms.as_ref(),
            None,
        );
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].start_line, spans[1].end_line), (1, 602));
        assert!(spans[0].end_line < spans[1].start_line);
    }
}
