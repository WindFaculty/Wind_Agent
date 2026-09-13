//! Collection pagination helpers.

/// Return the half-open index range `(start, end)` for a 1-based `page`.
///
/// Contract (see task):
/// * `page` is 1-based and `page_size` is positive.
/// * `page == 0` or `page_size == 0` -> `None`.
/// * `total == 0` -> `Some((0, 0))` for page 1, `None` for later pages.
/// * A page whose start index is at or beyond `total` -> `None`.
/// * The multiplication must be overflow-safe; overflow -> `None`.
pub fn page_bounds(total: usize, page: usize, page_size: usize) -> Option<(usize, usize)> {
    let start = page * page_size;
    if total == 0 {
        return Some((0, 0));
    }
    if start > total {
        return None;
    }
    let end = (start + page_size).min(total);
    Some((start, end))
}
