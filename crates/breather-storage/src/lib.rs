//! Disk upkeep for the Mac: judges git worktrees and cleans rebuildable data.
//!
//! Pure logic and read-only fact gathering; the `breather storage` command drives it.

pub mod archive;
pub mod clean;
pub mod facts;
mod pool;
pub mod report;
pub mod sessions;
pub mod spawn;
pub mod tools;
pub mod trace;
pub mod verdict;
