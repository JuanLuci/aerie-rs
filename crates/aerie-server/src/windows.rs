//! Windows open on a block (spec 21): which block a window stays open on.

/// A window opened on a block stays open while the block there is the
/// same base block: its interaction states count as the same.
pub fn same_block(now: &str, opened_on: &str) -> bool {
    !now.is_empty() && now == opened_on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_base_block_keeps_the_window() {
        assert!(same_block("Chest", "Chest"));
    }

    #[test]
    fn another_or_no_block_closes_it() {
        assert!(!same_block("Rock_Stone", "Chest"));
        assert!(!same_block("", "Chest"));
    }
}
