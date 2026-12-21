mod strict;
pub use strict::{split, strict};

use crate::references::TableName;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lineage {
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    pub temporary: Vec<String>,
    pub views: Vec<String>,
}

fn push(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|n| n.eq_ignore_ascii_case(name)) {
        names.push(name.to_owned());
    }
}

fn qualified(name: &TableName) -> String {
    [&name.catalog, &name.schema]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .chain([name.table.as_str()])
        .collect::<Vec<_>>()
        .join(".")
}

struct Target {
    name: String,
    temporary: bool,
}

struct Effect {
    target: Option<Target>,
    probe: Option<String>,
}

impl Effect {
    fn of(statement: &Statement) -> Option<Self> {
        let mut cursor = Cursor { statement, at: 0 };
        let first = cursor.peek()?;
        cursor.next();
        let target = |name: String| {
            Some(Target {
                name,
                temporary: false,
            })
        };
        match first.as_str() {
            "with" | "select" | "from" | "values" | "(" => Some(Self {
                target: None,
                probe: Some(statement.text.clone()),
            }),
            "insert" => {
                if cursor.eat("or") {
                    cursor.next();
                }
                cursor.expect("into")?;
                let name = cursor.name()?;
                if cursor.eat("as") {
                    cursor.next();
                }
                if cursor.eat("by") {
                    cursor.next();
                }
                if cursor.peek().as_deref() == Some("(") && !cursor.query_at(cursor.at + 1) {
                    cursor.skip_group();
                }
                Some(Self {
                    target: target(name),
                    probe: cursor
                        .query_at(cursor.at)
                        .then(|| cursor.text_until(cursor.at, &["on conflict", "returning"])),
                })
            }
            "create" => {
                if cursor.eat("or") {
                    cursor.expect("replace")?;
                }
                let temporary = cursor.eat("temp") || cursor.eat("temporary");
                if !(cursor.eat("table") || cursor.eat("view")) {
                    return None;
                }
                if cursor.eat("if") {
                    cursor.expect("not")?;
                    cursor.expect("exists")?;
                }
                let name = cursor.name()?;
                let probe = cursor
                    .find_top(&["as"])
                    .filter(|_| cursor.query_at(cursor.at))
                    .map(|_| cursor.text_until(cursor.at, &[]));
                Some(Self {
                    target: Some(Target { name, temporary }),
                    probe,
                })
            }
            "delete" => {
                cursor.expect("from")?;
                let start = cursor.at;
                let name = cursor.name()?;
                if cursor.eat("as")
                    || !matches!(
                        cursor.peek().as_deref(),
                        None | Some("using" | "where" | "returning")
                    )
                {
                    cursor.name()?;
                }
                let mut probe = format!("SELECT 1 FROM {}", statement.slice(start, cursor.at));
                if cursor.eat("using") {
                    probe.push_str(", ");
                }
                probe.push(' ');
                probe.push_str(&cursor.text_until(cursor.at, &["returning"]));
                Some(Self {
                    target: target(name),
                    probe: Some(probe),
                })
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Literal,
    Punct,
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    start: usize,
    end: usize,
    depth: usize,
}

struct Statement {
    text: String,
    tokens: Vec<Token>,
}

impl Statement {
    fn word(&self, index: usize) -> Option<String> {
        let token = self.tokens.get(index)?;
        Some(self.text[token.start..token.end].to_ascii_lowercase())
    }

    fn slice(&self, from: usize, to: usize) -> String {
        let end = to.min(self.tokens.len());
        if from >= end {
            return String::new();
        }
        self.text[self.tokens[from].start..self.tokens[end - 1].end]
            .trim()
            .to_owned()
    }
}

struct Cursor<'a> {
    statement: &'a Statement,
    at: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<String> {
        self.statement.word(self.at)
    }

    fn next(&mut self) {
        self.at += 1;
    }

    fn eat(&mut self, expected: &str) -> bool {
        let found = self.peek().as_deref() == Some(expected);
        if found {
            self.next();
        }
        found
    }

    fn expect(&mut self, expected: &str) -> Option<()> {
        self.eat(expected).then_some(())
    }

    fn name(&mut self) -> Option<String> {
        let mut parts = vec![];
        loop {
            let token = self.statement.tokens.get(self.at)?;
            let text = &self.statement.text[token.start..token.end];
            parts.push(match token.kind {
                Kind::Word => text.to_owned(),
                Kind::Quoted => text[1..text.len() - 1].replace("\"\"", "\""),
                Kind::Literal | Kind::Punct => return None,
            });
            self.next();
            if self.peek().as_deref() != Some(".") {
                break;
            }
            self.next();
        }
        Some(parts.join("."))
    }

    fn query_at(&self, index: usize) -> bool {
        matches!(
            self.statement.word(index).as_deref(),
            Some("select" | "with" | "from" | "values" | "(")
        )
    }

    fn top(&self, index: usize, phrase: &str) -> bool {
        self.statement
            .tokens
            .get(index)
            .is_some_and(|t| t.depth == 0 && t.kind == Kind::Word)
            && phrase
                .split(' ')
                .enumerate()
                .all(|(i, word)| self.statement.word(index + i).as_deref() == Some(word))
    }

    fn text_until(&self, from: usize, stops: &[&str]) -> String {
        let end = (from..self.statement.tokens.len())
            .find(|&i| stops.iter().any(|stop| self.top(i, stop)))
            .unwrap_or(self.statement.tokens.len());
        self.statement.slice(from, end)
    }

    fn skip_group(&mut self) {
        let depth = self.statement.tokens[self.at].depth;
        self.next();
        while let Some(token) = self.statement.tokens.get(self.at) {
            let closes = token.depth == depth && self.peek().as_deref() == Some(")");
            self.next();
            if closes {
                break;
            }
        }
    }

    fn find_top(&mut self, words: &[&str]) -> Option<String> {
        while self.at < self.statement.tokens.len() {
            let found = words
                .iter()
                .find(|w| self.top(self.at, w))
                .map(|w| (*w).to_owned());
            self.next();
            if found.is_some() {
                return found;
            }
        }
        None
    }
}

fn statements(sql: &str) -> Vec<Statement> {
    let bytes = sql.as_bytes();
    let mut statements = vec![];
    let mut tokens: Vec<Token> = vec![];
    let mut depth = 0usize;
    let mut start = None;
    let mut i = 0;
    let mut finish = |tokens: &mut Vec<Token>, start: &mut Option<usize>, end: usize| {
        if let Some(from) = start.take() {
            let text = sql[from..end].to_owned();
            let tokens = std::mem::take(tokens)
                .into_iter()
                .map(|t| Token {
                    start: t.start - from,
                    end: t.end - from,
                    ..t
                })
                .collect();
            statements.push(Statement { text, tokens });
        }
    };
    while i < bytes.len() {
        let c = bytes[i];
        let begin = i;
        let kind = match c {
            b';' => {
                finish(&mut tokens, &mut start, i);
                depth = 0;
                i += 1;
                continue;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i = sql[i..].find('\n').map_or(bytes.len(), |n| i + n);
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = sql[i + 2..].find("*/").map_or(bytes.len(), |n| i + n + 4);
                continue;
            }
            c if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'\'' | b'"' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == c {
                        if bytes.get(i + 1) == Some(&c) {
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                if c == b'"' {
                    Kind::Quoted
                } else {
                    Kind::Literal
                }
            }
            c if c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80 => {
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] >= 0x80)
                {
                    i += 1;
                }
                Kind::Word
            }
            _ => {
                i += sql[i..].chars().next().map_or(1, char::len_utf8);
                Kind::Punct
            }
        };
        start.get_or_insert(begin);
        if kind == Kind::Punct && &sql[begin..i] == ")" {
            depth = depth.saturating_sub(1);
        }
        tokens.push(Token {
            kind,
            start: begin,
            end: i,
            depth,
        });
        if kind == Kind::Punct && &sql[begin..i] == "(" {
            depth += 1;
        }
    }
    finish(&mut tokens, &mut start, bytes.len());
    statements
}
