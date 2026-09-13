use pager::page_bounds;

#[test]
fn first_page_of_a_collection() {
    assert_eq!(page_bounds(10, 1, 3), Some((0, 3)));
}

#[test]
fn middle_page_of_a_collection() {
    assert_eq!(page_bounds(10, 2, 3), Some((3, 6)));
}

#[test]
fn empty_collection_first_page_is_empty() {
    assert_eq!(page_bounds(0, 1, 3), Some((0, 0)));
}
