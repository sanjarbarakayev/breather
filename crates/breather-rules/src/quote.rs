/// POSIX single-quote form: safe to splice into any `sh`/`zsh` command line as one word.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn quote_roundtrip() {
        let cases = [
            "it's",
            "a \"b\" $HOME `date`",
            "line1\nline2",
            "x\\y",
            "cat <<'EOF'\nhi\nEOF",
            "sleep 0 & wait",
            "printf '%s' \"$(echo a | tr a b)\"",
        ];
        for s in cases {
            let out = std::process::Command::new("/bin/zsh")
                .arg("-c")
                .arg(format!("printf %s {}", sh_quote(s)))
                .output()
                .unwrap();
            assert!(out.status.success(), "{s}");
            assert_eq!(String::from_utf8(out.stdout).unwrap(), s);
        }
    }

    #[test]
    fn quotes_single_quote() {
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
    }
}
