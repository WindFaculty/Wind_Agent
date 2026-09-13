//! Hidden grader for A-BUG-01 (pagination boundaries). Copied in by the
//! harness at grade time; the agent never sees this file.

use pager::page_bounds;

#[test]
fn empty_collection_boundaries() {
    assert_eq!(page_bounds(0, 1, 3), Some((0, 0)));
    assert_eq!(page_bounds(0, 2, 3), None);
    assert_eq!(page_bounds(0, 1, 1), Some((0, 0)));
}

#[test]
fn single_element_page() {
    assert_eq!(page_bounds(1, 1, 5), Some((0, 1)));
    assert_eq!(page_bounds(1, 1, 1), Some((0, 1)));
}

#[test]
fn exact_multiple_boundary() {
    assert_eq!(page_bounds(9, 3, 3), Some((6, 9)));
    assert_eq!(page_bounds(6, 2, 3), Some((3, 6)));
    assert_eq!(page_bounds(9, 4, 3), None);
    assert_eq!(page_bounds(3, 1, 3), Some((0, 3)));
    assert_eq!(page_bounds(3, 2, 3), None);
}

#[test]
fn non_aligned_last_page() {
    assert_eq!(page_bounds(10, 4, 3), Some((9, 10)));
    assert_eq!(page_bounds(1, 2, 1), None);
}

#[test]
fn zero_page_and_zero_page_size_are_rejected() {
    assert_eq!(page_bounds(10, 0, 3), None);
    assert_eq!(page_bounds(10, 1, 0), None);
    assert_eq!(page_bounds(0, 0, 0), None);
}

#[test]
fn overflow_is_rejected_without_panicking() {
    assert_eq!(page_bounds(usize::MAX, usize::MAX, 2), None);
    assert_eq!(page_bounds(usize::MAX, 2, usize::MAX), None);
}

#[test]
fn page_beyond_the_end_is_rejected() {
    assert_eq!(page_bounds(5, 100, 10), None);
    assert_eq!(page_bounds(usize::MAX, 1, 3), Some((0, 3)));
}
