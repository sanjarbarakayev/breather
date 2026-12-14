//! Repos whose PRs the user hid from the Inbox, kept as one JSON list in the settings table.

use crate::store::Store;

pub const HIDDEN_SETTING: &str = "inbox_hidden_repos";
/// A guard against a runaway client, far above any real list.
pub const MAX_HIDDEN: usize = 200;
const MAX_OWNER: usize = 39;
const MAX_NAME: usize = 100;

/// GitHub's `owner/name` shape: one slash, owner of letters, digits and `-`, name also `.` `_`.
pub fn valid(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    let owner_ok = (1..=MAX_OWNER).contains(&owner.len())
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let name_ok = (1..=MAX_NAME).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'));
    owner_ok && name_ok
}

/// The list with `repo` hidden or shown (case-insensitive), sorted; `None` when nothing changes.
pub fn with(list: &[String], repo: &str, hidden: bool) -> Option<Vec<String>> {
    let at = list.iter().position(|r| r.eq_ignore_ascii_case(repo));
    let mut next = list.to_vec();
    match (at, hidden) {
        (None, true) => {
            next.push(repo.to_string());
            next.sort_by_key(|r| r.to_ascii_lowercase());
        }
        (Some(n), false) => {
            next.remove(n);
        }
        _ => return None,
    }
    Some(next)
}

/// Empty when unset; an unreadable or malformed value is logged and read as empty.
pub fn load(store: &Store) -> Vec<String> {
    let raw = match store.setting(HIDDEN_SETTING) {
        Ok(Some(v)) => v,
        Ok(None) => return Vec::new(),
        Err(e) => {
            eprintln!("breatherd: reading hidden inbox repos failed: {e:#}");
            return Vec::new();
        }
    };
    match serde_json::from_str::<Vec<String>>(&raw) {
        Ok(v) => v.into_iter().filter(|r| valid(r)).collect(),
        Err(e) => {
            eprintln!("breatherd: hidden inbox repos are not a JSON list: {e}");
            Vec::new()
        }
    }
}

pub fn save(store: &Store, repos: &[String]) -> anyhow::Result<()> {
    store.set_setting(HIDDEN_SETTING, &serde_json::to_string(repos)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_owner_slash_name_is_valid() {
        for ok in ["o/r", "AcmeLabs/legacy_frontend", "a-b/c.d_e", "x/.github"] {
            assert!(valid(ok), "{ok}");
        }
        let long_owner = format!("{}/r", "o".repeat(MAX_OWNER + 1));
        let long_name = format!("o/{}", "r".repeat(MAX_NAME + 1));
        for bad in [
            "",
            "o",
            "/r",
            "o/",
            "o/r/x",
            "o/..",
            "o/.",
            "o r/x",
            "o/r x",
            "o_x/r",
            "é/r",
            long_owner.as_str(),
            long_name.as_str(),
        ] {
            assert!(!valid(bad), "{bad}");
        }
    }

    #[test]
    fn list_round_trips_and_bad_values_read_empty() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("breatherd.db")).unwrap();
        assert!(load(&store).is_empty());
        save(&store, &["o/r".into(), "Acme/Shop".into()]).unwrap();
        assert_eq!(load(&store), vec!["o/r", "Acme/Shop"]);
        store.set_setting(HIDDEN_SETTING, "not json").unwrap();
        assert!(load(&store).is_empty());
        store
            .set_setting(HIDDEN_SETTING, r#"["o/r","../etc"]"#)
            .unwrap();
        assert_eq!(load(&store), vec!["o/r"]);
    }
}
