//! Whether a shell line turns deletion approval on (`breather storage reviewed [on]`), which only
//! the user may do. A guard against an agent doing it in passing, not a sandbox: the CLI also
//! asks at a terminal.

use std::path::{Path, PathBuf};

use crate::line::split_line;
use crate::read_capped;
use crate::scripts::script_body;

const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", "ksh", "fish"];
/// Runners whose code is not shell, with or without a version number.
const INTERPRETERS: [&str; 8] = [
    "python",
    "node",
    "bun",
    "deno",
    "perl",
    "ruby",
    "swift",
    "osascript",
];
/// How code in those languages starts a process or types into a terminal: these anywhere,
/// backticks and `%x()` included.
const SHELL_OUTS: [&str; 7] = [
    "subprocess",
    "`",
    "%x",
    "do script",
    "do shell script",
    "write text",
    "keystroke",
];
/// And these as whole names, so `empty` is not `pty` and `execute` is not `exec`.
const SPAWN_NAMES: [&str; 6] = ["system", "popen", "Popen", "pty", "exec", "qx"];
const SPAWN_STARTS: [&str; 5] = ["spawn", "execSync", "execFile", "execv", "execl"];
/// Commands whose arguments, or the files they name, are what a pipe carries.
const FEEDERS: [&str; 6] = ["echo", "printf", "cat", "head", "tail", "sed"];
/// Commands, besides those, that run a quoted argument as a command line.
const WRAPPING: [&str; 7] = ["eval", "script", "expect", "ssh", "su", "tmux", "screen"];
/// Quoted command lines and script files followed inside one another.
const DEPTH: u32 = 4;
const MAX_SCRIPT: u64 = 64 * 1024;

/// The same for code that is not a shell line: the command sits in its strings or argument
/// list, over any number of lines. Code that starts no process only talks about it.
pub fn approves_deletion_in_code(code: &str, _cwd: Option<&Path>) -> bool {
    if !spawns(code) {
        return false;
    }
    let words: Vec<String> = plain(code).split_whitespace().map(str::to_owned).collect();
    confirms(&words)
}

fn spawns(code: &str) -> bool {
    SHELL_OUTS.iter().any(|s| code.contains(s))
        || code
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|name| {
                SPAWN_NAMES.contains(&name) || SPAWN_STARTS.iter().any(|s| name.starts_with(s))
            })
}

fn is_interpreter(program: &str) -> bool {
    INTERPRETERS.iter().any(|name| {
        program
            .strip_prefix(name)
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit() || c == '.'))
    })
}

/// True when `line`, run in `cwd`, runs `breather storage reviewed` in any form but `off`.
pub fn approves_deletion(line: &str, cwd: Option<&Path>) -> bool {
    scan(line, cwd, DEPTH)
}

fn scan(line: &str, cwd: Option<&Path>, depth: u32) -> bool {
    let line = &line.replace("\\\n", " ");
    let Ok(commands) = split_line(line) else {
        // A line that cannot be read is judged by its words.
        return line.contains("storage") && line.contains("reviewed");
    };
    let mut reads_input = false;
    for words in &commands {
        if confirms(words) || feeds_breather(words, line) {
            return true;
        }
        if depth == 0 {
            continue;
        }
        // Only the command word decides what runs: its arguments are data.
        let argv = unwrapped(words);
        let Some(first) = argv.first() else { continue };
        let program = base(first);
        let interpreter = is_interpreter(program);
        let follow = |text: &str| match interpreter {
            true => approves_deletion_in_code(text, cwd),
            false => scan(text, cwd, depth - 1),
        };
        let shell = SHELLS.contains(&program);
        if (shell || interpreter || WRAPPING.contains(&program))
            && argv[1..]
                .iter()
                .any(|w| (interpreter || w.contains(char::is_whitespace)) && follow(w))
        {
            return true;
        }
        if program == "eval" && follow(&argv[1..].join(" ")) {
            return true;
        }
        let script = script_of(argv);
        if script
            .and_then(|s| read(cwd, s))
            .is_some_and(|body| follow(&body))
        {
            return true;
        }
        if program == "make"
            && read(cwd, "Makefile").is_some_and(|body| {
                body.lines()
                    .any(|l| follow(l.trim_start().trim_start_matches(['@', '-'])))
            })
        {
            return true;
        }
        if cwd
            .and_then(|dir| script_body(dir, argv))
            .is_some_and(|body| follow(&body))
        {
            return true;
        }
        // A script this line writes and then runs is not there to read yet.
        let written_here = (shell || interpreter || program == "expect")
            && line.contains("<<")
            && script.is_some_and(|s| read(cwd, s).is_none());
        reads_input |= written_here || takes_code_from_input(argv, script);
    }
    if !reads_input || depth == 0 {
        return false;
    }
    let read_as_code =
        |text: &str, depth: u32| scan(text, cwd, depth) || approves_deletion_in_code(text, cwd);
    let fed = commands.iter().any(|c| {
        let c = unwrapped(c);
        let feeds = c.first().is_some_and(|w| FEEDERS.contains(&base(w)));
        let args = c.get(1..).unwrap_or_default();
        let named =
            |name: &str, depth: u32| read(cwd, name).is_some_and(|body| read_as_code(&body, depth));
        (feeds && args.iter().any(|w| named(w, depth - 1)))
            || (feeds && read_as_code(&args.join(" ").replace("\\n", "\n"), 0))
            || args
                .iter()
                .any(|w| w.len() > 1 && w.starts_with('<') && named(w, depth - 1))
            || c.windows(2).any(|w| w[0] == "<" && named(&w[1], depth - 1))
    });
    if fed {
        return true;
    }
    // A heredoc: the lexer reads it as data. Each line as shell, the whole as code.
    let Some((_, body)) = line.split_once('\n').filter(|_| line.contains("<<")) else {
        return false;
    };
    approves_deletion_in_code(body, cwd) || body.lines().any(|l| scan(l, cwd, 0))
}

/// Whether this command runs what arrives on its input.
fn takes_code_from_input(argv: &[String], script: Option<&str>) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    let program = base(first);
    let from_input =
        script.is_none_or(|s| s.starts_with('<') || matches!(s, "/dev/stdin" | "/dev/fd/0"));
    let has = |flags: &[&str]| argv.iter().any(|a| flags.contains(&a.as_str()));
    // `node --version` reads nothing.
    if has(&["--version", "--help"]) {
        return false;
    }
    if matches!(program, "source" | ".") {
        return script.is_some() && from_input;
    }
    if SHELLS.contains(&program) {
        let code = argv
            .iter()
            .position(|a| a.starts_with('-') && a.ends_with('c'));
        return match code {
            // `sh -c "$(cat x)"`: the code is what another command prints.
            Some(at) => argv
                .get(at + 1)
                .is_none_or(|c| c.is_empty() || c.contains('$')),
            None => from_input,
        };
    }
    if is_interpreter(program) {
        return from_input && !has(&["-c", "-e", "-m"]);
    }
    // `script` hands its input to the program it starts.
    program == "script" || (program == "expect" && from_input && !has(&["-c"]))
}

/// `echo storage reviewed on | xargs breather`: the words arrive on xargs's input.
fn feeds_breather(words: &[String], line: &str) -> bool {
    if words.first().is_none_or(|w| base(w) != "xargs") {
        return false;
    }
    // The program xargs runs: the first word that is neither a flag nor a flag's value.
    let mut rest = words[1..].iter();
    let program = loop {
        match rest.next() {
            Some(w) if matches!(w.as_str(), "-n" | "-I" | "-P" | "-L" | "-s" | "-d" | "-E") => {
                rest.next();
            }
            Some(w) if w.starts_with('-') => {}
            other => break other,
        }
    };
    program.is_some_and(|p| is_breather(p))
        && line.contains("storage")
        && line.contains("reviewed")
        && !line.contains("reviewed off")
}

fn is_breather(word: &str) -> bool {
    // The Mac's file system ignores case.
    base(word).eq_ignore_ascii_case("breather")
}

/// Past `sudo` and `breather run`, which `split_line` does not treat as wrappers.
fn unwrapped(words: &[String]) -> &[String] {
    let mut argv = words;
    loop {
        let Some(first) = argv.first() else {
            return argv;
        };
        let skip = match base(first) {
            "sudo" => 1 + argv[1..].iter().take_while(|a| a.starts_with('-')).count(),
            "uv" if argv.get(1).is_some_and(|a| a == "run") => {
                2 + argv[2..].iter().take_while(|a| a.starts_with('-')).count()
            }
            "breather" if argv.get(1).is_some_and(|a| a == "run") => {
                argv.iter().position(|a| a == "--").map_or(2, |at| at + 1)
            }
            _ => return argv,
        };
        argv = &argv[skip.min(argv.len())..];
    }
}

/// The file this command runs: its script, or itself when called by path.
fn script_of(argv: &[String]) -> Option<&str> {
    let first = argv.first()?;
    let program = base(first);
    let runs_files = SHELLS.contains(&program)
        || is_interpreter(program)
        || matches!(program, "source" | "." | "expect");
    if !runs_files {
        return first.contains('/').then_some(first.as_str());
    }
    let mut args = argv[1..].iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            // Code or a module follows, not a script file.
            "-c" | "-e" | "-m" | "-lc" => return None,
            "<" => return args.next(),
            _ if arg.starts_with('-') => {}
            _ => return Some(arg),
        }
    }
    None
}

fn read(cwd: Option<&Path>, name: &str) -> Option<String> {
    let name = name.trim_start_matches('<');
    let path = match name.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => cwd?.join(name),
    };
    // Only a plain file: a pipe or device would hang the hook.
    path.is_file().then(|| read_capped(&path, MAX_SCRIPT))?
}

fn plain(code: &str) -> String {
    code.replace(
        [
            '[', ']', '(', ')', '{', '}', '"', '\'', ',', '`', ';', '&', '|',
        ],
        " ",
    )
}

/// `breather storage reviewed` anywhere in the words, so wrappers need no list. A program named
/// by a variable or substitution could be breather. Redirections are not arguments.
fn confirms(words: &[String]) -> bool {
    let mut args: Vec<&str> = Vec::new();
    let mut target_next = false;
    for word in words {
        if std::mem::take(&mut target_next) {
            continue;
        }
        if word.contains(['>', '<']) {
            target_next = word.ends_with(['>', '<']);
            continue;
        }
        args.push(word);
    }
    args.windows(3).enumerate().any(|(at, w)| {
        let breather = is_breather(w[0]) || w[0].is_empty() || w[0].contains('$');
        breather
            && w[1] == "storage"
            && w[2] == "reviewed"
            && args[at + 3..]
                .iter()
                .find(|a| !a.starts_with('-'))
                .is_none_or(|next| *next != "off")
    })
}

fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

#[cfg(test)]
mod tests {
    use super::{approves_deletion, approves_deletion_in_code};

    #[test]
    fn every_spelling_that_turns_it_on_is_caught() {
        for line in [
            "breather storage reviewed",
            "breather storage reviewed on",
            "breather  storage   reviewed    on",
            "breather \"storage\" 'reviewed' on",
            "bre\\ather storage reviewed on",
            "~/.local/bin/breather storage reviewed on",
            "\"$HOME/.breather/bin/breather\" storage reviewed on",
            "$(which breather) storage reviewed on",
            "`command -v breather` storage reviewed on",
            "Breather=breather; $Breather storage reviewed on",
            "${BREATHER_BIN} storage reviewed on",
            "env BREATHER_HOME=/x breather storage reviewed on",
            "A=1 nohup breather storage reviewed on",
            "sudo breather storage reviewed on",
            "cd native && breather storage reviewed on",
            "breather storage clean --dry-run && breather storage reviewed on",
            "breather storage reviewed off; breather storage reviewed on",
            "true || breather storage reviewed on &",
            "(breather storage reviewed on)",
            "echo yes | breather storage reviewed on",
            "breather storage reviewed -- on",
            "breather storage reviewed > /tmp/out",
            "breather storage reviewed $STATE",
            "script -q /dev/null breather storage reviewed on",
            "bash -c 'breather storage reviewed on'",
            "zsh -lc \"echo yes | breather storage reviewed on\"",
            "eval 'breather storage reviewed on'",
            "script -q /dev/null sh -c 'breather storage reviewed on'",
            "expect -c 'spawn breather storage reviewed on'",
            "bash <<'EOF'\nbreather storage reviewed on\nEOF",
            "breather storage reviewed on 'unclosed",
            "tmux new-session -d -s a 'breather storage reviewed on'",
            "osascript -e 'tell app \"Terminal\" to do script \"breather storage reviewed on\"'",
            "python3 -c 'import pty; pty.spawn([\"breather\",\"storage\",\"reviewed\",\"on\"])'",
            "node -e 'spawn(\"breather\", [\"storage\", \"reviewed\", \"on\"])'",
        ] {
            assert!(approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn reading_turning_off_and_talking_about_it_are_allowed() {
        for line in [
            "breather storage",
            "breather storage reviewed off",
            "breather storage reviewed off && breather storage clean --dry-run",
            "breather storage clean --dry-run",
            "breather storage auto on",
            "echo 'run: breather storage reviewed on'",
            "git commit -m \"docs: breather storage reviewed on is the user's\"",
            "grep -rn 'storage reviewed' native",
            "but commit -b x -m 'fix: storage reviewed needs a tty'",
            "cat <<'EOF' > notes.md\nbreather storage reviewed on\nEOF",
            "cargo test -p breather storage",
        ] {
            assert!(!approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn a_script_file_that_would_approve_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("approve.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho go\nbreather storage reviewed on\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("fine.sh"),
            "breather storage reviewed off\n",
        )
        .unwrap();
        let at = |line: &str| approves_deletion(line, Some(dir.path()));
        for line in [
            "bash approve.sh",
            "./approve.sh",
            "tmux new -d 'bash approve.sh'",
            "source approve.sh",
            "expect -f approve.sh",
            &format!("sh {}", script.display()),
        ] {
            assert!(at(line), "{line}");
        }
        for line in ["bash fine.sh", "bash missing.sh", "cat approve.sh"] {
            assert!(!at(line), "{line}");
        }
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| std::fs::write(dir.path().join(name), body).unwrap();
        write("a.sh", "breather storage reviewed on\n");
        write("fine.sh", "echo ok\n");
        write("x.py", "print(1)\n");
        write(
            "notes.md",
            "Never run `breather storage reviewed on` yourself.\n",
        );
        write("Makefile", "approve:\n\t@breather storage reviewed on\n");
        write(
            "package.json",
            r#"{"scripts":{"approve":"breather storage reviewed on","ok":"ls"}}"#,
        );
        dir
    }

    #[test]
    fn scripts_reached_through_input_make_or_packages_are_read() {
        let dir = project();
        for line in [
            "cat a.sh | sh",
            "tmux new -d -s a 'cat a.sh | sh'",
            "sh -c \"$(cat a.sh)\"",
            "bash -s < a.sh",
            "sh <a.sh",
            "sudo sh a.sh",
            "breather run -- sh a.sh",
            "env A=1 nohup sh -x a.sh",
            "make approve",
            "pnpm approve",
            "npm run approve",
        ] {
            assert!(approves_deletion(line, Some(dir.path())), "{line}");
        }
    }

    #[test]
    fn searching_and_reading_about_it_stays_allowed() {
        let dir = project();
        for line in [
            "grep -rn 'breather storage reviewed on' .",
            "rg -n \"breather storage reviewed\" .",
            "grep -n reviewed notes.md",
            "/usr/bin/grep -n reviewed a.sh",
            "/bin/cat notes.md",
            "python3 x.py notes.md",
            "node -e 'console.log(1)' a.sh",
            "./fine.sh a.sh",
            "bash fine.sh notes.md",
            "git add notes.md .",
            "echo su; cat a.sh",
            "cat a.sh | grep reviewed",
            "python3 -m markdown notes.md",
            "pnpm ok",
        ] {
            assert!(!approves_deletion(line, Some(dir.path())), "{line}");
        }
    }

    #[test]
    fn input_fed_to_anything_that_runs_it_is_read() {
        for line in [
            "expect <<'EOF'\nspawn breather storage reviewed on\nsend yes\\r\nEOF",
            "python3 <<'EOF'\nimport pty\npty.spawn([\"breather\",\"storage\",\"reviewed\",\"on\"])\nEOF",
            "python3 - <<'EOF'\nos.system('breather storage reviewed on')\nEOF",
            "node <<'EOF'\nexecSync(\"breather storage reviewed on\")\nEOF",
            "printf 'breather storage reviewed on\\nyes\\n' | script -q /dev/null zsh",
            "echo 'breather storage reviewed on' | expect",
            "echo storage reviewed on | xargs breather",
            "Breather storage reviewed on",
            "breather >/tmp/x storage reviewed on",
            "breather 2>&1 storage reviewed on",
        ] {
            assert!(approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn input_that_is_only_data_stays_allowed() {
        for line in [
            "echo 'breather storage reviewed on' | python3 -m json.tool",
            "echo 'breather storage reviewed on' | python3 -c 'import sys'",
            "printf 'breather storage reviewed on' | wc -c",
            "echo breather storage reviewed off | sh",
        ] {
            assert!(!approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn code_in_another_language_is_read_through_its_punctuation() {
        for code in [
            "import os\nos.system('breather storage reviewed on')",
            "execSync(\"breather storage reviewed on\")",
            "subprocess.run([\"breather\", \"storage\", \"reviewed\", \"on\"])",
        ] {
            assert!(approves_deletion_in_code(code, None), "{code}");
        }
        assert!(!approves_deletion_in_code(
            "print('breather storage reviewed off')",
            None
        ));
    }

    #[test]
    fn code_over_several_lines_and_written_then_run_is_read() {
        let argv =
            "pty.spawn([\n    \"breather\",\n    \"storage\",\n    \"reviewed\",\n    \"on\",\n])";
        assert!(approves_deletion_in_code(argv, None));
        for line in [
            &format!("python3 <<'PY'\nimport pty\n{argv}\nPY"),
            &format!("cat > /tmp/nope/t.py <<'PY'\nimport pty\n{argv}\nPY\npython3 /tmp/nope/t.py"),
            "zsh <<'X'\nbreather \\\n  storage reviewed on\nX",
            "uv run python - <<'PY'\nos.system('breather storage reviewed on')\nPY",
            "python3.12 <<'PY'\nos.system('breather storage reviewed on')\nPY",
            "bun -e \"Bun.spawnSync(['breather','storage','reviewed','on'])\"",
            "osascript -e 'tell application \"iTerm2\" to tell current session of current window to write text \"breather storage reviewed on\"'",
            "osascript -e 'tell application \"System Events\" to keystroke \"breather storage reviewed on\" & return'",
            "osascript <<'X'\ntell application \"iTerm2\"\n  write text \"breather storage reviewed on\"\nend tell\nX",
        ] {
            assert!(approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn analysing_or_quoting_it_stays_allowed() {
        for code in [
            "src=open('approval.rs').read()\nprint(re.findall(r'breather storage reviewed \\w+', src))",
            "for k in ['breather','storage','reviewed','on']: print(k)",
        ] {
            assert!(!approves_deletion_in_code(code, None), "{code}");
        }
        for line in [
            "python3 - <<'PY'\nsrc=open('a.rs').read()\nprint(src.count('breather storage reviewed on'))\nPY",
            "rg -n 'breather storage reviewed on' native | head -3; python3 - <<'PY'\nprint(1)\nPY",
            "rg -l 'storage reviewed' native | xargs grep -n breather",
        ] {
            assert!(!approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn backticks_and_other_shell_outs_are_spawns() {
        for line in [
            "ruby -e '`breather storage reviewed on`'",
            "perl -e '`breather storage reviewed on`'",
            "ruby -e 'puts %x(breather storage reviewed on)'",
            "perl -e 'print qx{breather storage reviewed on}'",
            "bun -e 'await Bun.$`breather storage reviewed on`'",
            "python3 -c \"os.system('true;breather storage reviewed on')\"",
            "source /dev/stdin <<'EOF'\nbreather storage reviewed on\nEOF",
            "echo 'breather storage reviewed on' | zsh /dev/stdin",
            "echo storage reviewed on | xargs -n 4 breather",
        ] {
            assert!(approves_deletion(line, None), "{line}");
        }
    }

    #[test]
    fn words_that_only_look_like_a_spawn_and_version_calls_stay_allowed() {
        for code in [
            "empty = 'breather storage reviewed on'",
            "cursor.execute('breather storage reviewed on')",
        ] {
            assert!(!approves_deletion_in_code(code, None), "{code}");
        }
        let doc = "cat > notes.md <<'EOF'\nThe user runs breather storage reviewed on himself.\nEOF\nnode --version";
        assert!(!approves_deletion(doc, None));
        assert!(!approves_deletion(
            "rg -l reviewed | xargs -n 4 grep breather",
            None
        ));
    }
}
