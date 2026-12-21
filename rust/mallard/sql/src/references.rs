use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableName {
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub table: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: TableName,
    pub alias: Option<String>,
    pub location: Option<usize>,
    pub time_travel: bool,
    pub cte: bool,
}

impl Table {
    fn answers_to(&self, qualifier: &str) -> bool {
        self.alias
            .as_deref()
            .unwrap_or(&self.name.table)
            .eq_ignore_ascii_case(qualifier)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    pub left: usize,
    pub right: usize,
    pub columns: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct References {
    pub tables: Vec<Table>,
    pub joins: Vec<Join>,
    pub table_functions: Vec<String>,
}

impl References {
    pub fn of(serialized: &str) -> Option<Self> {
        let tree: Value = serde_json::from_str(serialized).ok()?;
        let node = tree.pointer("/statements/0/node")?;
        let mut references = Self::default();
        references.visit(node, &[]);
        Some(references)
    }

    fn visit(&mut self, node: &Value, outer: &[String]) {
        match node {
            Value::Object(fields) => {
                let mut scope = outer.to_vec();
                if let Some(entries) = node.pointer("/cte_map/map").and_then(Value::as_array) {
                    scope.extend(
                        entries
                            .iter()
                            .filter_map(|e| e["key"].as_str().map(str::to_ascii_lowercase)),
                    );
                }
                match node["type"].as_str() {
                    Some("BASE_TABLE") => {
                        self.table(node, &scope);
                        return;
                    }
                    Some("JOIN") => {
                        self.join(node, &scope);
                        return;
                    }
                    Some("TABLE_FUNCTION") => self.table_functions.push(
                        node.pointer("/function/function_name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                    ),
                    _ => {}
                }
                for child in fields.values() {
                    self.visit(child, &scope);
                }
            }
            Value::Array(list) => {
                for child in list {
                    self.visit(child, outer);
                }
            }
            _ => {}
        }
    }

    fn table(&mut self, node: &Value, scope: &[String]) -> usize {
        let text = |key: &str| {
            node[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let name = TableName {
            catalog: text("catalog_name"),
            schema: text("schema_name"),
            table: node["table_name"].as_str().unwrap_or("").to_owned(),
        };
        let cte = name.catalog.is_none()
            && name.schema.is_none()
            && scope
                .iter()
                .any(|cte| cte.eq_ignore_ascii_case(&name.table));
        self.tables.push(Table {
            alias: text("alias"),
            location: node["query_location"].as_u64().map(|at| at as usize),
            time_travel: !node["at_clause"].is_null(),
            cte,
            name,
        });
        self.tables.len() - 1
    }

    fn join(&mut self, node: &Value, scope: &[String]) -> Vec<usize> {
        let left = self.side(&node["left"], scope);
        let right = self.side(&node["right"], scope);
        if let Some(fields) = node.as_object() {
            for (key, child) in fields {
                if key != "left" && key != "right" {
                    self.visit(child, scope);
                }
            }
        }
        let find = |side: &[usize], qualifier: &str| {
            side.iter()
                .copied()
                .find(|&i| self.tables[i].answers_to(qualifier))
        };
        let mut joins: Vec<Join> = vec![];
        let mut equal = vec![];
        equalities(&node["condition"], &mut equal);
        for ((a, a_column), (b, b_column)) in equal {
            let pair = match (find(&left, a), find(&right, b)) {
                (Some(l), Some(r)) => Some((l, r, a_column, b_column)),
                _ => find(&left, b)
                    .zip(find(&right, a))
                    .map(|(l, r)| (l, r, b_column, a_column)),
            };
            let Some((l, r, l_column, r_column)) = pair else {
                continue;
            };
            let column = (l_column.to_owned(), r_column.to_owned());
            match joins.iter_mut().find(|j| j.left == l && j.right == r) {
                Some(join) => join.columns.push(column),
                None => joins.push(Join {
                    left: l,
                    right: r,
                    columns: vec![column],
                }),
            }
        }
        if let ([l], [r]) = (left.as_slice(), right.as_slice())
            && joins.is_empty()
        {
            joins.push(Join {
                left: *l,
                right: *r,
                columns: node["using_columns"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(|c| (c.to_owned(), c.to_owned()))
                    .collect(),
            });
        }
        self.joins.extend(joins);
        left.into_iter().chain(right).collect()
    }

    fn side(&mut self, node: &Value, scope: &[String]) -> Vec<usize> {
        match node["type"].as_str() {
            Some("BASE_TABLE") => vec![self.table(node, scope)],
            Some("JOIN") => self.join(node, scope),
            _ => {
                self.visit(node, scope);
                vec![]
            }
        }
    }
}

type Column<'a> = (&'a str, &'a str);

fn equalities<'a>(node: &'a Value, found: &mut Vec<(Column<'a>, Column<'a>)>) {
    match node {
        Value::Object(fields) => {
            if node["class"] == "COMPARISON"
                && node["type"] == "COMPARE_EQUAL"
                && let (Some(left), Some(right)) =
                    (qualified(&node["left"]), qualified(&node["right"]))
            {
                found.push((left, right));
            }
            fields.values().for_each(|child| equalities(child, found));
        }
        Value::Array(list) => list.iter().for_each(|child| equalities(child, found)),
        _ => {}
    }
}

fn qualified(node: &Value) -> Option<Column<'_>> {
    if node["class"] != "COLUMN_REF" {
        return None;
    }
    let names = node["column_names"].as_array()?;
    let [.., table, column] = names.as_slice() else {
        return None;
    };
    Some((table.as_str()?, column.as_str()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_pair_tables_with_the_columns_they_compare() {
        let conn = duckdb::Connection::open_in_memory().unwrap();
        let joins = |sql: &str| {
            let serialized: String = conn
                .query_row("SELECT json_serialize_sql(?)", [sql], |r| r.get(0))
                .unwrap();
            let references = References::of(&serialized).unwrap();
            let name = |i: usize| {
                let table = &references.tables[i].name;
                [&table.catalog, &table.schema, &Some(table.table.clone())]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(".")
            };
            references
                .joins
                .iter()
                .map(|j| (name(j.left), name(j.right), j.columns.clone()))
                .collect::<Vec<_>>()
        };
        let pair = |l: &str, r: &str, columns: &[(&str, &str)]| {
            (
                l.to_owned(),
                r.to_owned(),
                columns
                    .iter()
                    .map(|&(a, b)| (a.to_owned(), b.to_owned()))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            joins(
                "WITH recent AS (SELECT 1 AS id) \
                 SELECT * FROM lake.main.orders o \
                 JOIN customers c ON c.id = o.customer_id AND o.region = c.region \
                 LEFT JOIN recent ON recent.id = o.id \
                 JOIN (SELECT 1 AS id) s ON s.id = o.id"
            ),
            [
                pair(
                    "lake.main.orders",
                    "customers",
                    &[("customer_id", "id"), ("region", "region")]
                ),
                pair("lake.main.orders", "recent", &[("id", "id")]),
            ]
        );
        assert_eq!(
            joins("SELECT * FROM a JOIN b USING (id) CROSS JOIN c"),
            [pair("a", "b", &[("id", "id")])]
        );
    }
}
