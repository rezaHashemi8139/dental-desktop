//! Pages of the app's lists, with as many rows as the user picked (src/lib/page-size.ts).

const DEFAULT_PAGE_SIZE: u32 = 20;
const MAX_PAGE_SIZE: u32 = 100;

/// The LIMIT and OFFSET of page `page` (from 1; 0 means 1) with `page_size` rows (0 for the default, at most 100).
pub fn limits(page: u32, page_size: u32) -> (i64, i64) {
    let size = if page_size == 0 { DEFAULT_PAGE_SIZE } else { page_size.min(MAX_PAGE_SIZE) };
    (size.into(), (i64::from(page.max(1)) - 1) * i64::from(size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_start_at_1_and_never_pass_the_largest_size() {
        assert_eq!(limits(0, 0), (20, 0));
        assert_eq!(limits(1, 5), (5, 0));
        assert_eq!(limits(3, 50), (50, 100));
        assert_eq!(limits(2, u32::MAX), (100, 100));
    }
}
