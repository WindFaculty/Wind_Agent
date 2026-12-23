use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use similar::{DiffOp, TextDiff};

use crate::{Anchor, LineAnchor, LineRange, Located, Lost, TextQuote};

/// Approximate matches must reach this share of the quote: two times the
/// matching characters over the quote length plus the matched text length.
pub const FUZZY_THRESHOLD: f32 = 0.75;
const MIN_FUZZY_CHARS: usize = 8;
const PROBES: usize = 10;
const PROBE_CHARS: usize = 8;
const MAX_PROBE_HITS: usize = 16;
const MAX_CANDIDATES: usize = 160;

/// Finds `anchor` in `text` after the file was edited.
///
/// For a quote: an exact match with its whole prefix and suffix, else the
/// exact match whose context agrees most, else an approximate match when only
/// a few words changed. For a line anchor: the stored lines with their
/// context, else a whole-line match with the closest context, else the
/// approximate match. Equal best places give [`Lost`], except that a line
/// anchor still sitting on its recorded range keeps it.
///
/// Scans the whole text without I/O; on a large file call it from a blocking
/// thread.
pub fn locate(text: &str, anchor: &Anchor) -> Result<Located, Lost> {
    let text = normalize(text);
    match anchor {
        Anchor::Line(line) => locate_line(&text, line),
        Anchor::Quote(quote) => locate_quote(&text, quote),
    }
}

fn normalize(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

fn locate_quote(text: &str, quote: &TextQuote) -> Result<Located, Lost> {
    if quote.exact.is_empty() {
        return Err(Lost);
    }
    let exact = normalize(&quote.exact);
    let prefix = normalize(quote.prefix.as_deref().unwrap_or(""));
    let suffix = normalize(quote.suffix.as_deref().unwrap_or(""));
    let (exact, prefix, suffix) = (exact.as_ref(), prefix.as_ref(), suffix.as_ref());

    let mut full_count = 0usize;
    let mut full_start = 0usize;
    let mut best_score = 0usize;
    let mut best_count = 0usize;
    let mut best_start = 0usize;
    for (start, _) in text.match_indices(exact) {
        let end = start + exact.len();
        let before = &text[..start];
        let after = &text[end..];
        let prefix_ok = prefix.is_empty() || before.ends_with(prefix);
        let suffix_ok = suffix.is_empty() || after.starts_with(suffix);
        if prefix_ok && suffix_ok {
            full_count += 1;
            if full_count == 1 {
                full_start = start;
            } else {
                return Err(Lost);
            }
            continue;
        }
        let score = common_suffix_chars(before, prefix) + common_prefix_chars(after, suffix);
        if best_count == 0 || score > best_score {
            best_score = score;
            best_count = 1;
            best_start = start;
        } else if score == best_score {
            best_count += 1;
        }
    }
    if full_count == 1 {
        return Ok(located(text, full_start, full_start + exact.len(), false));
    }
    if best_count > 0 {
        if best_count == 1 {
            return Ok(located(text, best_start, best_start + exact.len(), true));
        }
        return Err(Lost);
    }
    let (start, end) = fuzzy(text, exact)?;
    Ok(located(text, start, end, true))
}

fn locate_line(text: &str, anchor: &LineAnchor) -> Result<Located, Lost> {
    let count = anchor.lines.len();
    if count == 0 || anchor.range.end_line < anchor.range.start_line {
        return Err(Lost);
    }
    let lines: Vec<&str> = text.lines().collect();
    let mut full_count = 0usize;
    let mut full_only = 0usize;
    let mut full_at_original = 0usize;
    let mut full_at_original_start = 0usize;
    let mut best_score = 0usize;
    let mut best_count = 0usize;
    let mut best_start = 0usize;
    if lines.len() >= count {
        for start in 0..=lines.len() - count {
            if !lines_match(&lines, start, &anchor.lines) {
                continue;
            }
            let (before, after) = context_match(&lines, start, count, anchor);
            if before == anchor.before.len() && after == anchor.after.len() {
                full_count += 1;
                if full_count == 1 {
                    full_only = start;
                }
                if start_line(start) == anchor.range.start_line {
                    full_at_original += 1;
                    if full_at_original == 1 {
                        full_at_original_start = start;
                    }
                }
                continue;
            }
            let score = before + after;
            if best_count == 0 || score > best_score {
                best_score = score;
                best_count = 1;
                best_start = start;
            } else if score == best_score {
                best_count += 1;
            }
        }
    }
    if full_count > 0 {
        if full_count == 1 {
            return Ok(line_located(full_only, count, anchor));
        }
        if full_at_original == 1 {
            return Ok(line_located(full_at_original_start, count, anchor));
        }
        return Err(Lost);
    }
    if best_count > 0 {
        if best_count == 1 {
            return Ok(line_located(best_start, count, anchor));
        }
        return Err(Lost);
    }
    let exact = anchor.lines.join("\n");
    let (start, end) = fuzzy(text, &exact)?;
    let range = line_range(text, start, end);
    Ok(Located {
        range,
        moved: range != anchor.range,
    })
}

fn located(text: &str, start: usize, end: usize, moved: bool) -> Located {
    Located {
        range: line_range(text, start, end),
        moved,
    }
}

fn line_located(start: usize, count: usize, anchor: &LineAnchor) -> Located {
    let range = LineRange {
        start_line: start_line(start),
        end_line: start_line(start + count - 1),
    };
    Located {
        range,
        moved: range != anchor.range,
    }
}

fn start_line(start: usize) -> u64 {
    u64::try_from(start).unwrap_or(u64::MAX) + 1
}

fn lines_match(lines: &[&str], start: usize, anchored: &[String]) -> bool {
    anchored
        .iter()
        .enumerate()
        .all(|(offset, line)| lines.get(start + offset) == Some(&line.as_str()))
}

/// Moving outwards from the anchored lines, how many context lines match on
/// each side.
fn context_match(
    lines: &[&str],
    start: usize,
    count: usize,
    anchor: &LineAnchor,
) -> (usize, usize) {
    let mut before = 0;
    for offset in 0..anchor.before.len() {
        let Some(index) = start.checked_sub(offset + 1) else {
            break;
        };
        let expected = &anchor.before[anchor.before.len() - 1 - offset];
        if lines.get(index) == Some(&expected.as_str()) {
            before += 1;
        } else {
            break;
        }
    }
    let mut after = 0;
    for offset in 0..anchor.after.len() {
        let expected = &anchor.after[offset];
        if lines.get(start + count + offset) == Some(&expected.as_str()) {
            after += 1;
        } else {
            break;
        }
    }
    (before, after)
}

fn common_suffix_chars(text: &str, context: &str) -> usize {
    if context.is_empty() {
        return 0;
    }
    text.chars()
        .rev()
        .zip(context.chars().rev())
        .take_while(|(left, right)| left == right)
        .count()
}

fn common_prefix_chars(text: &str, context: &str) -> usize {
    if context.is_empty() {
        return 0;
    }
    text.chars()
        .zip(context.chars())
        .take_while(|(left, right)| left == right)
        .count()
}

/// Byte range of the best approximate match of `exact` in `text`.
fn fuzzy(text: &str, exact: &str) -> Result<(usize, usize), Lost> {
    let exact_chars = exact.chars().count();
    if exact_chars < MIN_FUZZY_CHARS {
        return Err(Lost);
    }
    let boundaries: Vec<usize> = exact
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(exact.len()))
        .collect();
    let probe_chars = (exact_chars / 2).clamp(4, PROBE_CHARS).min(exact_chars);
    let probe_count = PROBES.min(exact_chars - probe_chars + 1);
    let mut starts = Vec::new();
    let mut seen_probes = HashSet::new();
    for index in 0..probe_count {
        let at = if probe_count == 1 {
            0
        } else {
            index * (exact_chars - probe_chars) / (probe_count - 1)
        };
        let offset = boundaries[at];
        let probe = &exact[offset..boundaries[at + probe_chars]];
        if probe.trim().is_empty() || !seen_probes.insert(probe) {
            continue;
        }
        let mut hits = Vec::new();
        for (position, _) in text.match_indices(probe) {
            hits.push(position);
            if hits.len() > MAX_PROBE_HITS {
                break;
            }
        }
        if hits.is_empty() || hits.len() > MAX_PROBE_HITS {
            continue;
        }
        for hit in hits {
            starts.push(hit.saturating_sub(offset));
        }
    }
    if starts.is_empty() {
        return Err(Lost);
    }
    starts.sort_unstable();
    let mut candidates: Vec<usize> = Vec::new();
    for start in starts {
        if candidates.last().is_none_or(|last| start - *last > 2) {
            candidates.push(start);
        }
    }
    candidates.truncate(MAX_CANDIDATES);

    let counts = char_counts(exact);
    let mut best: Option<(usize, usize)> = None;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for start in candidates {
        // A window as long as the quote, starting where its probe pointed:
        // an edit inside shifts the tail, which the diff absorbs.
        let window_start = floor_boundary(text, start);
        let window_end = floor_boundary(text, start.saturating_add(exact.len()).min(text.len()));
        if window_start >= window_end {
            continue;
        }
        let window = &text[window_start..window_end];
        let overlap = overlap_chars(&counts, window);
        if overlap == 0 || !passes(overlap, exact_chars + overlap) {
            continue;
        }
        let Some((matches, new_len, first, last_end)) = align(exact, window) else {
            continue;
        };
        let sum = exact_chars + new_len;
        if !passes(matches, sum) {
            continue;
        }
        let span = (
            window_start + char_byte(window, first),
            window_start + char_byte(window, last_end),
        );
        let parts = (matches, sum);
        match best {
            None => {
                best = Some(parts);
                spans.push(span);
            }
            Some(current) => match ratio_cmp(parts, current) {
                Ordering::Less => {}
                Ordering::Equal => {
                    if !spans.iter().any(|known| overlaps(*known, span)) {
                        spans.push(span);
                    }
                }
                Ordering::Greater => {
                    best = Some(parts);
                    spans.clear();
                    spans.push(span);
                }
            },
        }
    }
    match (best, spans.as_slice()) {
        (Some(_), [span]) => Ok(*span),
        _ => Err(Lost),
    }
}

fn char_counts(text: &str) -> HashMap<char, usize> {
    let mut counts = HashMap::new();
    for ch in text.chars() {
        *counts.entry(ch).or_insert(0) += 1;
    }
    counts
}

/// Upper bound on the matching characters: how many characters both texts
/// have, ignoring order.
fn overlap_chars(counts: &HashMap<char, usize>, text: &str) -> usize {
    let mut other = HashMap::new();
    for ch in text.chars() {
        *other.entry(ch).or_insert(0usize) += 1;
    }
    other
        .into_iter()
        .map(|(ch, count)| count.min(counts.get(&ch).copied().unwrap_or(0)))
        .sum()
}

/// Character diff of `exact` and `window`: matching characters, the length of
/// `window` trimmed to its first and last matching characters, and where those
/// are in `window` (character indices).
fn align(exact: &str, window: &str) -> Option<(usize, usize, usize, usize)> {
    let diff = TextDiff::from_chars(exact, window);
    let mut matches = 0;
    let mut first = None;
    let mut last_end = 0;
    for op in diff.ops() {
        if let DiffOp::Equal { new_index, len, .. } = *op
            && len > 0
        {
            matches += len;
            first.get_or_insert(new_index);
            last_end = new_index + len;
        }
    }
    let first = first?;
    Some((matches, last_end - first, first, last_end))
}

fn passes(matches: usize, sum: usize) -> bool {
    sum > 0 && 2.0 * matches as f64 >= sum as f64 * f64::from(FUZZY_THRESHOLD)
}

fn ratio_cmp(
    (left_matches, left_sum): (usize, usize),
    (right_matches, right_sum): (usize, usize),
) -> Ordering {
    (u128::try_from(left_matches).unwrap_or(0) * u128::try_from(right_sum).unwrap_or(0))
        .cmp(&(u128::try_from(right_matches).unwrap_or(0) * u128::try_from(left_sum).unwrap_or(0)))
}

fn overlaps(
    (left_start, left_end): (usize, usize),
    (right_start, right_end): (usize, usize),
) -> bool {
    left_start < right_end && right_start < left_end
}

fn char_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

/// 1-based inclusive lines that contain the bytes `start..end`.
fn line_range(text: &str, start: usize, end: usize) -> LineRange {
    let start = start.min(text.len());
    let end = end.min(text.len());
    let start_line = newlines(&text[..start]) + 1;
    let end_line = if end > start {
        let last_len = text[..end].chars().next_back().map_or(0, char::len_utf8);
        newlines(&text[..end - last_len]) + 1
    } else {
        start_line
    };
    LineRange {
        start_line,
        end_line,
    }
}

fn newlines(text: &str) -> u64 {
    u64::try_from(text.bytes().filter(|&byte| byte == b'\n').count()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quote(exact: &str, prefix: Option<&str>, suffix: Option<&str>) -> Anchor {
        Anchor::Quote(TextQuote {
            exact: exact.into(),
            prefix: prefix.map(str::to_owned),
            suffix: suffix.map(str::to_owned),
            selector: None,
        })
    }

    fn lines(start_line: u64, end_line: u64) -> LineRange {
        LineRange {
            start_line,
            end_line,
        }
    }

    #[test]
    fn a_quote_with_whole_context_reports_its_lines() {
        let text = "Mở đầu\nGiá trị total = price * quantity;\nKết thúc\n";
        let found = locate(
            text,
            &quote("total = price * quantity", Some("Giá trị "), Some(";")),
        )
        .unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(2, 2),
                moved: false
            }
        );

        let multi = "a\nb\nc\nd\n";
        let found = locate(multi, &quote("b\nc", Some("a\n"), Some("\nd"))).unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(2, 3),
                moved: false
            }
        );

        let mut with_selector = quote("b\nc", Some("a\n"), Some("\nd"));
        if let Anchor::Quote(quote) = &mut with_selector {
            quote.selector = Some("#box > p".into());
        }
        assert_eq!(locate(multi, &with_selector), Ok(found));
        assert_eq!(locate(multi, &quote("", None, None)), Err(Lost));
    }

    #[test]
    fn a_quote_whose_context_changed_takes_the_closest_context() {
        let text = "x1 beta gamma old\nx2 beta gamma new\n";
        let found = locate(text, &quote("beta gamma", Some("x2 "), Some(" old"))).unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(1, 1),
                moved: true
            }
        );
        let found = locate(text, &quote("beta gamma", Some("x2 "), Some(" new"))).unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(2, 2),
                moved: false
            }
        );
    }

    #[test]
    fn equal_places_are_lost() {
        let both_full = "alpha beta y\nalpha beta y\n";
        assert_eq!(
            locate(both_full, &quote("beta", Some("alpha "), Some(" y"))),
            Err(Lost)
        );
        let both_context = "gamma beta one\ngamma beta two\n";
        assert_eq!(
            locate(both_context, &quote("beta", Some("gamma "), Some(" delta"))),
            Err(Lost)
        );
        let no_context = "beta\nalpha beta\n";
        assert_eq!(locate(no_context, &quote("beta", None, None)), Err(Lost));
    }

    #[test]
    fn a_quote_with_a_few_words_changed_is_found_approximately() {
        let text = "Dòng một\nHôm nay trời đẹp quá\nDòng ba\n";
        let found = locate(text, &quote("Hôm qua trời đẹp quá", None, None)).unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(2, 2),
                moved: true
            }
        );
        let other = "Hoàn toàn khác biệt ở đây\n";
        assert_eq!(
            locate(other, &quote("Hôm qua trời đẹp quá", None, None)),
            Err(Lost)
        );

        let similar = "Hôm qua trời đẹp nhé\nHôm qua trời đẹp nha\n";
        assert_eq!(
            locate(similar, &quote("Hôm qua trời đẹp quá", None, None)),
            Err(Lost)
        );
    }

    #[test]
    fn short_quotes_are_not_guessed() {
        assert_eq!(locate("abd xyz", &quote("abc", None, None)), Err(Lost));
        let found = locate("xx abc yy", &quote("abc", None, None)).unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(1, 1),
                moved: false
            }
        );
    }

    #[test]
    fn crlf_and_vietnamese_text_match_alike() {
        let text = "Dòng một\r\nXin chào Việt Nam\r\nDòng ba\r\n";
        let found = locate(
            text,
            &quote(
                "Xin chào Việt Nam",
                Some("Dòng một\r\n"),
                Some("\r\nDòng ba"),
            ),
        )
        .unwrap();
        assert_eq!(
            found,
            Located {
                range: lines(2, 2),
                moved: false
            }
        );
        let multi = "Dòng một\r\nXin chào Việt Nam\r\n";
        assert_eq!(
            locate(multi, &quote("Dòng một\nXin chào", None, None)),
            Ok(Located {
                range: lines(1, 2),
                moved: false
            })
        );
    }

    #[test]
    fn a_line_anchor_follows_inserted_lines() {
        let original = "một\nhai\nba\nbốn\nnăm\n";
        let anchor = LineAnchor::capture(original, lines(3, 3));
        assert_eq!(anchor.lines, ["ba"]);
        assert_eq!(anchor.before, ["một", "hai"]);
        assert_eq!(anchor.after, ["bốn", "năm"]);
        let anchor = Anchor::Line(anchor);
        assert_eq!(
            locate(original, &anchor),
            Ok(Located {
                range: lines(3, 3),
                moved: false
            })
        );
        let edited = "không\nmột\nhai\nba\nbốn\nnăm\n";
        assert_eq!(
            locate(edited, &anchor),
            Ok(Located {
                range: lines(4, 4),
                moved: true
            })
        );
        let deleted = "một\nhai\nbốn\nnăm\n";
        assert_eq!(locate(deleted, &anchor), Err(Lost));

        let range_anchor = Anchor::Line(LineAnchor::capture("một\nhai\nba\nbốn\n", lines(2, 3)));
        assert_eq!(
            locate("x\nmột\nhai\nba\nbốn\n", &range_anchor),
            Ok(Located {
                range: lines(3, 4),
                moved: true
            })
        );
    }

    #[test]
    fn a_line_anchor_uses_its_context_between_equal_lines() {
        let original = "a\n}\nb\n}\nc\n}\nd\n";
        let anchor = Anchor::Line(LineAnchor::capture(original, lines(4, 4)));
        assert_eq!(
            anchor_before_after(&anchor),
            (vec!["a", "}", "b"], vec!["c", "}", "d"])
        );
        let edited = "x\ny\na\n}\nb\n}\nc\n}\nd\n";
        assert_eq!(
            locate(edited, &anchor),
            Ok(Located {
                range: lines(6, 6),
                moved: true
            })
        );
    }

    fn anchor_before_after(anchor: &Anchor) -> (Vec<&str>, Vec<&str>) {
        let Anchor::Line(line) = anchor else {
            panic!("not a line anchor");
        };
        (
            line.before.iter().map(String::as_str).collect(),
            line.after.iter().map(String::as_str).collect(),
        )
    }

    #[test]
    fn equal_line_blocks_keep_the_original_place_or_are_lost() {
        let anchor = Anchor::Line(LineAnchor {
            range: lines(1, 1),
            lines: vec!["}".into()],
            before: Vec::new(),
            after: Vec::new(),
        });
        assert_eq!(
            locate("}\n}\n", &anchor),
            Ok(Located {
                range: lines(1, 1),
                moved: false
            })
        );
        assert_eq!(locate("x\n}\n}\n", &anchor), Err(Lost));
    }

    #[test]
    fn blank_lines_and_edited_lines_are_found_for_line_anchors() {
        let anchor = Anchor::Line(LineAnchor::capture("a\n\nb\n", lines(2, 2)));
        assert_eq!(
            locate("a\n\nb\n", &anchor),
            Ok(Located {
                range: lines(2, 2),
                moved: false
            })
        );
        assert_eq!(
            locate("x\na\n\nb\n", &anchor),
            Ok(Located {
                range: lines(3, 3),
                moved: true
            })
        );

        let original = "một\nHôm qua trời đẹp lắm\nba\nbốn\n";
        let anchor = Anchor::Line(LineAnchor::capture(original, lines(2, 2)));
        let edited = "mới\nmột\nHôm nay trời đẹp lắm\nba\nbốn\n";
        assert_eq!(
            locate(edited, &anchor),
            Ok(Located {
                range: lines(3, 3),
                moved: true
            })
        );
    }
}
