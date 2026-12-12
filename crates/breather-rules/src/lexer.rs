use crate::LineError;

/// Splits a shell line into the raw words of each simple command, in source order.
/// Command substitutions and subshells become commands of their own.
pub(crate) fn lex(line: &str) -> Result<Vec<Vec<String>>, LineError> {
    let mut lexer = Lexer {
        chars: line.chars().collect(),
        at: 0,
        out: Vec::new(),
        heredocs: Vec::new(),
        depth: 0,
    };
    lexer.commands(None)?;
    Ok(lexer.out)
}

struct Lexer {
    chars: Vec<char>,
    at: usize,
    out: Vec<Vec<String>>,
    heredocs: Vec<Heredoc>,
    depth: usize,
}

/// Deeper nesting is refused so a hostile line cannot exhaust the stack.
const MAX_DEPTH: usize = 64;

struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
}

/// The simple command being read. Its slot in `out` is taken at its first word, so an outer
/// command stays ahead of the substitutions inside it.
#[derive(Default)]
struct Command {
    slot: Option<usize>,
    words: Vec<String>,
    word: Option<String>,
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += 1;
        Some(c)
    }

    fn word<'c>(&mut self, cmd: &'c mut Command) -> &'c mut String {
        if cmd.slot.is_none() {
            cmd.slot = Some(self.out.len());
            self.out.push(Vec::new());
        }
        cmd.word.get_or_insert_with(String::new)
    }

    fn end_word(cmd: &mut Command) {
        if let Some(word) = cmd.word.take() {
            cmd.words.push(word);
        }
    }

    fn end_command(&mut self, cmd: &mut Command) {
        Self::end_word(cmd);
        let done = std::mem::take(cmd);
        if let Some(slot) = done.slot {
            self.out[slot] = done.words;
        }
    }

    fn nested(&mut self, close: char) -> Result<(), LineError> {
        if self.depth >= MAX_DEPTH {
            return Err(LineError::TooDeep);
        }
        self.depth += 1;
        let result = self.commands(Some(close));
        self.depth -= 1;
        result
    }

    /// `$` was read and `((` follows: arithmetic, whose `<<` is a shift. Returns its text.
    fn arithmetic(&mut self) -> Result<String, LineError> {
        let start = self.at - 1;
        self.at += 2;
        let mut open = 2;
        while open > 0 {
            match self.next().ok_or(LineError::Unclosed(')'))? {
                '(' => open += 1,
                ')' => open -= 1,
                _ => {}
            }
        }
        Ok(self.chars[start..self.at].iter().collect())
    }

    /// Reads commands until `close` (or the end of the line when `close` is `None`).
    fn commands(&mut self, close: Option<char>) -> Result<(), LineError> {
        let mut cmd = Command::default();
        loop {
            let Some(c) = self.next() else {
                self.end_command(&mut cmd);
                return close.map_or(Ok(()), |c| Err(LineError::Unclosed(c)));
            };
            if Some(c) == close {
                self.end_command(&mut cmd);
                return Ok(());
            }
            match c {
                ' ' | '\t' => Self::end_word(&mut cmd),
                '\n' => {
                    self.end_command(&mut cmd);
                    self.skip_heredoc_bodies();
                }
                '>' if self.peek() == Some('&') => {
                    self.at += 1;
                    self.word(&mut cmd).push_str(">&");
                }
                '&' if self.peek() == Some('>') => {
                    self.at += 1;
                    self.word(&mut cmd).push_str("&>");
                }
                ';' | '&' | '|' | ')' => self.end_command(&mut cmd),
                '(' => {
                    self.end_command(&mut cmd);
                    self.nested(')')?;
                }
                '{' | '}' if cmd.word.is_none() => self.end_command(&mut cmd),
                '#' if cmd.word.is_none() => self.skip_comment(),
                '$' if self.chars[self.at..].starts_with(&['(', '(']) => {
                    let text = self.arithmetic()?;
                    self.word(&mut cmd).push_str(&text);
                }
                '$' if self.peek() == Some('(') => {
                    self.at += 1;
                    self.word(&mut cmd);
                    self.nested(')')?;
                }
                '`' => {
                    self.word(&mut cmd);
                    self.nested('`')?;
                }
                '\'' => self.single_quoted(&mut cmd)?,
                '"' => self.double_quoted(&mut cmd)?,
                '\\' => match self.next() {
                    None => return Err(LineError::Unclosed('\\')),
                    Some('\n') => {}
                    Some(c) => self.word(&mut cmd).push(c),
                },
                '<' if self.chars[self.at..].starts_with(&['<', '<']) => {
                    self.at += 2;
                    self.word(&mut cmd).push_str("<<<");
                }
                '<' if self.peek() == Some('<') => {
                    self.at += 1;
                    Self::end_word(&mut cmd);
                    self.heredoc()?;
                }
                c => self.word(&mut cmd).push(c),
            }
        }
    }

    fn single_quoted(&mut self, cmd: &mut Command) -> Result<(), LineError> {
        let word = self.word(cmd);
        loop {
            match self.next().ok_or(LineError::Unclosed('\''))? {
                '\'' => return Ok(()),
                c => word.push(c),
            }
        }
    }

    fn double_quoted(&mut self, cmd: &mut Command) -> Result<(), LineError> {
        let unclosed = LineError::Unclosed('"');
        loop {
            match self.next().ok_or(unclosed.clone())? {
                '"' => return Ok(()),
                '\\' => match self.next().ok_or(unclosed.clone())? {
                    c @ ('"' | '\\' | '$' | '`') => self.word(cmd).push(c),
                    '\n' => {}
                    c => self.word(cmd).extend(['\\', c]),
                },
                '$' if self.chars[self.at..].starts_with(&['(', '(']) => {
                    let text = self.arithmetic()?;
                    self.word(cmd).push_str(&text);
                }
                '$' if self.peek() == Some('(') => {
                    self.at += 1;
                    self.word(cmd);
                    self.nested(')')?;
                }
                '`' => {
                    self.word(cmd);
                    self.nested('`')?;
                }
                c => self.word(cmd).push(c),
            }
        }
    }

    fn skip_comment(&mut self) {
        while self.peek().is_some_and(|c| c != '\n') {
            self.at += 1;
        }
    }

    /// Reads the delimiter after `<<` or `<<-`; the body follows the next newline.
    fn heredoc(&mut self) -> Result<(), LineError> {
        let strip_tabs = self.peek() == Some('-');
        if strip_tabs {
            self.at += 1;
        }
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.at += 1;
        }
        let mut delimiter = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || ";&|()<>".contains(c) {
                break;
            }
            self.at += 1;
            match c {
                '\'' | '"' => loop {
                    match self.next().ok_or(LineError::Unclosed(c))? {
                        q if q == c => break,
                        q => delimiter.push(q),
                    }
                },
                '\\' => delimiter.extend(self.next()),
                c => delimiter.push(c),
            }
        }
        if !delimiter.is_empty() {
            self.heredocs.push(Heredoc {
                delimiter,
                strip_tabs,
            });
        }
        Ok(())
    }

    /// An unterminated body runs to the end of the line, as the shell reads it.
    fn skip_heredoc_bodies(&mut self) {
        for doc in std::mem::take(&mut self.heredocs) {
            while self.at < self.chars.len() {
                let end = self.chars[self.at..]
                    .iter()
                    .position(|&c| c == '\n')
                    .map_or(self.chars.len(), |n| self.at + n);
                let line: String = self.chars[self.at..end].iter().collect();
                self.at = (end + 1).min(self.chars.len());
                let line = if doc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    &line
                };
                if line == doc.delimiter {
                    break;
                }
            }
        }
    }
}
