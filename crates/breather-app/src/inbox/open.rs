//! The only way the Inbox leaves the app: open a PR page. It answers nothing; deciding stays
//! in Claude or on GitHub.

/// Only GitHub web pages are opened; anything else in a row is ignored.
pub fn is_pr_url(url: &str) -> bool {
    url.starts_with("https://github.com/")
}

#[cfg(test)]
mod tests {
    use super::is_pr_url;

    #[test]
    fn only_github_pages_open() {
        assert!(is_pr_url("https://github.com/me/breather/pull/7"));
        assert!(!is_pr_url("file:///etc/passwd"));
        assert!(!is_pr_url("javascript:alert(1)"));
    }
}
