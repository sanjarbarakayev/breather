//! When a category entry was last touched, read again right before a bulk removal.

use std::path::Path;

use super::Env;
use super::caches::shallow_newest;
use crate::facts::main_activity_ms;
use crate::report::CategoryKind;
use crate::sessions::{Probe, SessionIndex, pid_alive};

/// The scan's `touched_ms`: a build folder was touched when its repo was, the other
/// categories by their own newest mtime. `None` when unknown.
pub(super) fn touched_ms(env: &Env, kind: CategoryKind, path: &Path) -> Option<i64> {
    if kind != CategoryKind::BuildOutput {
        return shallow_newest(path);
    }
    let main = path.parent()?;
    let probe = Probe {
        now_ms: env.now(),
        pid_alive: &pid_alive,
    };
    let index = SessionIndex::load_fresh_for(&env.sessions, &probe, &env.desktop_memo, main);
    main_activity_ms(main, &index, &env.tools)
}
