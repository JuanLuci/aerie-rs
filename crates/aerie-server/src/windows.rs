//! Windows open on a block (spec 21): which block a window stays open on.

/// A window opened on a block stays open while the block there has the
/// same item as the block it was opened on: the interaction states of a
/// block share its item. A block without an item never counts.
pub fn same_block(now: Option<&str>, opened_on: Option<&str>) -> bool {
    now.is_some() && now == opened_on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_base_block_keeps_the_window() {
        assert!(same_block(Some("Chest"), Some("Chest")));
    }

    #[test]
    fn another_or_no_block_closes_it() {
        assert!(!same_block(Some("Rock_Stone"), Some("Chest")));
        assert!(!same_block(None, Some("Chest")));
        assert!(!same_block(None, None));
    }
}
