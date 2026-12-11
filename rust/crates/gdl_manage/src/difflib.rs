//! Minimal port of the `difflib` pieces used by
//! `account_site_error`: `SequenceMatcher.ratio` and `get_close_matches`.
//!
//! Only short extractor/site names are compared, so `autojunk` never applies
//! (it starts at 200 elements) and the junk heuristic is omitted. Matching
//! blocks follow CPython's algorithm exactly, including its tie-breaking.

use std::collections::HashMap;

fn find_longest_match(
    a: &[char],
    b: &[char],
    b2j: &HashMap<char, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let mut besti = alo;
    let mut bestj = blo;
    let mut bestsize = 0usize;
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, element) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut newj2len: HashMap<usize, usize> = HashMap::new();
        if let Some(indices) = b2j.get(element) {
            for &j in indices {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j2len.get(&j.wrapping_sub(1)).copied().unwrap_or(0) + 1;
                newj2len.insert(j, k);
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
        }
        j2len = newj2len;
    }
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && a[besti + bestsize] == b[bestj + bestsize]
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

fn matching_blocks(a: &[char], b: &[char]) -> Vec<(usize, usize, usize)> {
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (index, element) in b.iter().enumerate() {
        b2j.entry(*element).or_default().push(index);
    }
    let mut queue = vec![(0usize, a.len(), 0usize, b.len())];
    let mut blocks: Vec<(usize, usize, usize)> = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = find_longest_match(a, b, &b2j, alo, ahi, blo, bhi);
        if k > 0 {
            blocks.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    blocks.sort_unstable();
    let (mut i1, mut j1, mut k1) = (0usize, 0usize, 0usize);
    let mut merged: Vec<(usize, usize, usize)> = Vec::new();
    for (i2, j2, k2) in blocks {
        if i1 + k1 == i2 && j1 + k1 == j2 {
            k1 += k2;
        } else {
            if k1 > 0 {
                merged.push((i1, j1, k1));
            }
            i1 = i2;
            j1 = j2;
            k1 = k2;
        }
    }
    if k1 > 0 {
        merged.push((i1, j1, k1));
    }
    merged.push((a.len(), b.len(), 0));
    merged
}

/// `difflib.SequenceMatcher(a, b).ratio()`.
pub fn sequence_ratio(a: &str, b: &str) -> f64 {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let matches: usize = matching_blocks(&a_chars, &b_chars)
        .iter()
        .map(|(_, _, size)| *size)
        .sum();
    let total = a_chars.len() + b_chars.len();
    if total == 0 {
        1.0
    } else {
        2.0 * matches as f64 / total as f64
    }
}

/// `difflib.get_close_matches(word, possibilities, n, cutoff)`.
pub fn get_close_matches(
    word: &str,
    possibilities: &[String],
    n: usize,
    cutoff: f64,
) -> Vec<String> {
    if n == 0 {
        return Vec::new();
    }
    let mut scored: Vec<(f64, String)> = possibilities
        .iter()
        .filter_map(|candidate| {
            let ratio = sequence_ratio(candidate, word);
            (ratio >= cutoff).then(|| (ratio, candidate.clone()))
        })
        .collect();
    // `heapq.nlargest` orders tuples descending, so equal scores keep the
    // lexicographically larger candidate first.
    scored.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| right.1.cmp(&left.1))
    });
    scored
        .into_iter()
        .take(n)
        .map(|(_, candidate)| candidate)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_and_empty_sequences_score_one() {
        assert_eq!(sequence_ratio("pixiv", "pixiv"), 1.0);
        assert_eq!(sequence_ratio("", ""), 1.0);
    }

    #[test]
    fn ratio_matches_known_python_values() {
        // difflib.SequenceMatcher(None, "pixvi", "pixiv").ratio() == 0.8
        assert!((sequence_ratio("pixvi", "pixiv") - 0.8).abs() < 1e-12);
        assert_eq!(sequence_ratio("abc", "xyz"), 0.0);
    }

    #[test]
    fn close_matches_respect_cutoff_and_limit() {
        let possibilities: Vec<String> = ["danbooru", "pixiv", "twitter", "pixiviz"]
            .iter()
            .map(|item| (*item).to_owned())
            .collect();
        let matches = get_close_matches("pixvi", &possibilities, 3, 0.55);
        assert!(matches.contains(&"pixiv".to_owned()), "{matches:?}");
        assert!(matches.len() <= 3);
        assert!(get_close_matches("pixvi", &possibilities, 0, 0.55).is_empty());
        assert!(get_close_matches("zzzzzz", &possibilities, 3, 0.55).is_empty());
    }
}
