pub fn page_bounds(total: usize, page: usize, page_size: usize) -> Option<(usize, usize)> {
    if page == 0 || page_size == 0 {
        return None;
    }
    let start = (page - 1).checked_mul(page_size)?;
    if total == 0 {
        return if page == 1 { Some((0, 0)) } else { None };
    }
    if start >= total {
        return None;
    }
    let end = start.checked_add(page_size).unwrap_or(usize::MAX).min(total);
    Some((start, end))
}
