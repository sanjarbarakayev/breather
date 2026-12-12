//! Disk upkeep for the Mac: judges git worktrees and cleans rebuildable data.
//!
//! Pure logic and read-only fact gathering; the `breather storage` command drives it.

pub mod archive;
pub mod clean;
pub mod facts;
pub mod report;
pub mod sessions;
pub mod tools;
pub mod verdict;
