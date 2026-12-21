use duckdb::Connection;
use mallard_sql::{
    parameters,
    policy::{Refusal, violations},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Bytes(usize, usize),
    Line(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub span: Span,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ok(Vec<(String, String)>),
    NotChecked(String),
    Problems(Vec<Problem>),
}

pub fn check(conn: &Connection, sql: &str) -> (Outcome, usize) {
    if sql.trim().is_empty() {
        return (Outcome::Ok(vec![]), 0);
    }
    let serialized = match serialize(conn, sql) {
        Ok(s) => s,
        Err(e) => return (problem(Span::Line(1), e.to_string()), 0),
    };
    let params = parameters::count(&serialized);
    let outcome = check_parsed(conn, sql, &serialized, &params);
    (outcome, params.unwrap_or(0))
}

fn check_parsed(
    conn: &Connection,
    sql: &str,
    tree: &str,
    params: &Result<usize, String>,
) -> Outcome {
    let found = match violations(tree) {
        Ok(found) => found,
        Err(Refusal::Syntax { message, position }) => {
            let span = position.map_or(Span::Line(1), |at| word_at(sql, at));
            return problem(span, message);
        }
        Err(refusal) => return problem(Span::Line(1), refusal.to_string()),
    };
    if !found.is_empty() {
        let mut problems: Vec<Problem> = found
            .into_iter()
            .map(|v| {
                let name = match &v.refusal {
                    Refusal::Function(name) | Refusal::Qualified(name) => name.as_str(),
                    _ => "",
                };
                let span = v
                    .location
                    .map(|at| word_at(sql, at))
                    .or_else(|| find_word(sql, name))
                    .unwrap_or(Span::Line(1));
                Problem {
                    span,
                    message: v.refusal.to_string(),
                }
            })
            .collect();
        problems.sort_by_key(|p| match p.span {
            Span::Bytes(start, _) => (0, start),
            Span::Line(line) => (1, line),
        });
        return Outcome::Problems(problems);
    }
    if let Err(named) = params {
        let span = ["$", ":"]
            .iter()
            .find_map(|prefix| find_word(sql, &format!("{prefix}{named}")))
            .unwrap_or(Span::Line(1));
        return problem(
            span,
            "the service takes numbered parameters: use $1, $2, …".into(),
        );
    }
    bind(conn, sql)
}

pub(crate) fn serialize(conn: &Connection, sql: &str) -> duckdb::Result<String> {
    conn.query_row("SELECT json_serialize_sql(?)", [sql], |r| r.get(0))
}

pub fn parameter_count(conn: &Connection, sql: &str) -> usize {
    serialize(conn, sql)
        .ok()
        .and_then(|s| parameters::count(&s).ok())
        .unwrap_or(0)
}

fn problem(span: Span, message: String) -> Outcome {
    Outcome::Problems(vec![Problem { span, message }])
}

fn word_at(sql: &str, at: usize) -> Span {
    let at = sql.floor_char_boundary(at);
    let rest = &sql[at..];
    let len = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let len = if len == 0 {
        rest.chars().next().map_or(0, char::len_utf8)
    } else {
        len
    };
    Span::Bytes(at, at + len)
}

fn find_word(sql: &str, word: &str) -> Option<Span> {
    if word.is_empty() {
        return None;
    }
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    sql.char_indices().find_map(|(start, _)| {
        let end = start + word.len();
        let candidate = sql.get(start..end)?;
        let before = sql[..start].chars().next_back();
        let after = sql[end..].chars().next();
        (candidate.eq_ignore_ascii_case(word)
            && !before.is_some_and(is_ident)
            && !after.is_some_and(is_ident))
        .then_some(Span::Bytes(start, end))
    })
}

fn bind(conn: &Connection, sql: &str) -> Outcome {
    let describe = format!(
        "SELECT column_name, column_type FROM (DESCRIBE {}\n)",
        without_final_semicolon(sql)
    );
    let result = conn.prepare(&describe).and_then(|mut stmt| {
        let nulls: Vec<Option<String>> = vec![None; stmt.parameter_count()];
        let rows = stmt.query_map(duckdb::params_from_iter(nulls), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
    });
    match result {
        Ok(columns) => Outcome::Ok(columns),
        Err(e) => {
            let message = e.to_string();
            if missing_locally(&message) {
                return Outcome::NotChecked(first_line(&message));
            }
            problem(locate(sql, &message), first_line(&message))
        }
    }
}

fn missing_locally(message: &str) -> bool {
    message.contains("Table Function with name")
        || message.contains("does not refer to a DuckLake database")
        || message.contains("does not support time travel")
}

fn without_final_semicolon(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let (mut i, mut last) = (0, None);
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i += 1;
            }
            b';' => last = Some(i),
            c if !c.is_ascii_whitespace() => last = None,
            _ => {}
        }
        i += 1;
    }
    let mut out = sql.to_owned();
    if let Some(at) = last {
        out.replace_range(at..at + 1, " ");
    }
    out
}

fn first_line(message: &str) -> String {
    message.lines().next().unwrap_or(message).to_owned()
}

fn quoted(message: &str) -> Option<&str> {
    let line = message.lines().next()?;
    let mut parts = line.split('"');
    let mut last = None;
    while let (Some(_), Some(name)) = (parts.next(), parts.next()) {
        last = Some(name);
    }
    last
}

fn locate(sql: &str, message: &str) -> Span {
    let line = message
        .lines()
        .find_map(|l| {
            l.strip_prefix("LINE ")?
                .split(':')
                .next()?
                .trim()
                .parse::<usize>()
                .ok()
        })
        .unwrap_or(1)
        .max(1);
    let Some(name) = quoted(message) else {
        return Span::Line(line);
    };
    let line_start: usize = sql.split_inclusive('\n').take(line - 1).map(str::len).sum();
    let line_text = sql.split_inclusive('\n').nth(line - 1).unwrap_or("");
    match find_word(line_text, name) {
        Some(Span::Bytes(s, e)) => Span::Bytes(line_start + s, line_start + e),
        _ => find_word(sql, name).unwrap_or(Span::Line(line)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::catalog::Catalog;

    fn local() -> Connection {
        Catalog::from_columns(vec![
            ("main", "invoices", "id", "VARCHAR"),
            ("main", "invoices", "channel", "VARCHAR"),
            ("main", "invoices", "cost", "DOUBLE"),
            ("main", "invoices", "issued_at", "TIMESTAMP WITH TIME ZONE"),
            ("finance", "usage", "n", "BIGINT"),
        ])
        .local_copy()
        .unwrap()
    }

    fn problems(sql: &str) -> Vec<(String, String)> {
        let (Outcome::Problems(found), _) = check(&local(), sql) else {
            panic!("no problems in {sql}")
        };
        found
            .into_iter()
            .map(|p| match p.span {
                Span::Bytes(s, e) => (sql[s..e].to_owned(), p.message),
                Span::Line(n) => (format!("line {n}"), p.message),
            })
            .collect()
    }

    #[test]
    fn binds_and_types_the_result() {
        let conn = local();
        assert_eq!(
            check(
                &conn,
                "SELECT channel, sum(cost) AS c FROM invoices GROUP BY 1;"
            ),
            (
                Outcome::Ok(vec![
                    ("channel".into(), "VARCHAR".into()),
                    ("c".into(), "DOUBLE".into())
                ]),
                0
            )
        );
        let out = check(&conn, "SELECT n FROM finance.usage WHERE n > $1 -- the cap");
        assert!(matches!(out, (Outcome::Ok(_), 1)), "{out:?}");
    }

    #[test]
    fn binds_time_zone_arithmetic() {
        assert_eq!(
            check(
                &local(),
                "SELECT date_trunc('day', issued_at) AS d, now() - issued_at AS age FROM invoices"
            ),
            (
                Outcome::Ok(vec![
                    ("d".into(), "TIMESTAMP WITH TIME ZONE".into()),
                    ("age".into(), "INTERVAL".into())
                ]),
                0
            )
        );
    }

    #[test]
    fn locates_problems_after_multibyte_text() {
        assert_eq!(
            problems("SELECT 'héllo ✓' AS s\nFROM invoices\nWHER cost > 1")[0].0,
            "cost"
        );
        assert_eq!(
            problems("SELECT 'é✓', getenv('HOME') FROM invoices"),
            [("getenv".into(), "getenv can't be called here".into())]
        );
        assert_eq!(
            problems("SELECT 'é✓',\n  chanel\nFROM invoices")[0].0,
            "chanel"
        );
        assert_eq!(problems("SELECT g.ch\nFROM invoices g")[0].0, "ch");
    }

    #[test]
    fn reports_every_refused_function() {
        assert_eq!(
            problems("SELECT getenv('A'), sleep_ms(1) FROM read_text('/etc/passwd')"),
            [
                ("getenv".into(), "getenv can't be called here".into()),
                ("sleep_ms".into(), "sleep_ms can't be called here".into()),
                ("read_text".into(), "read_text can't be called here".into()),
            ]
        );
        assert_eq!(
            problems("DETACH lake"),
            [(
                "line 1".into(),
                "only a single SELECT statement can run".into()
            )]
        );
    }

    #[test]
    fn what_only_the_service_has_is_not_checked_rather_than_wrong() {
        for sql in [
            "SELECT * FROM ducklake_snapshots('lake')",
            "SELECT * FROM invoices AT (VERSION => 3)",
        ] {
            let (out, _) = check(&local(), sql);
            assert!(matches!(out, Outcome::NotChecked(_)), "{sql}: {out:?}");
        }
        assert_eq!(
            problems("SELECT ducklake_typo FROM invoices")[0].0,
            "ducklake_typo"
        );
    }

    #[test]
    fn a_final_semicolon_and_comments_bind() {
        for sql in [
            "SELECT 1 AS one; -- done",
            "SELECT 1 AS one; /* done */",
            "SELECT 1 AS one -- ; not this\n;",
            "SELECT ';' AS one;",
        ] {
            let (out, _) = check(&local(), sql);
            assert!(
                matches!(&out, Outcome::Ok(c) if c[0].0 == "one"),
                "{sql}: {out:?}"
            );
        }
    }

    #[test]
    fn counts_numbered_parameters_and_refuses_named_ones() {
        let conn = local();
        assert_eq!(parameter_count(&conn, "SELECT $2, $1"), 2);
        assert_eq!(parameter_count(&conn, "SELECT ?, ?"), 2);
        assert_eq!(parameter_count(&conn, "SELECT 1"), 0);
        assert_eq!(
            problems("SELECT $channel FROM invoices"),
            [(
                "$channel".into(),
                "the service takes numbered parameters: use $1, $2, …".into()
            )]
        );
        assert_eq!(
            problems("SELECT limit_n FROM invoices LIMIT $limit_n")[0].0,
            "$limit_n"
        );
    }
}
