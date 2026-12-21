pub struct SavedQuery {
    pub title: &'static str,
    pub sql: &'static str,
}

const FILES: &[&str] = &[
    include_str!("../../saved-queries/tables-in-one-schema.sql"),
    include_str!("../../saved-queries/columns-of-one-table.sql"),
    include_str!("../../saved-queries/columns-named-like.sql"),
    include_str!("../../saved-queries/tables-by-schema.sql"),
];

pub fn all() -> impl ExactSizeIterator<Item = SavedQuery> {
    FILES.iter().map(|sql| SavedQuery {
        title: sql
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("-- "))
            .unwrap_or("Saved query"),
        sql,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_saved_query_is_named() {
        for query in super::all() {
            assert_ne!(query.title, "Saved query", "{}", query.sql);
        }
    }
}
