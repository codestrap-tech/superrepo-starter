"""Check the relations DuckDB actually parsed, including subqueries and CTE bodies."""

import json

import duckdb


# A retained table version cannot freeze the process clock, RNG, or a sampled input. These
# keywords read the clock without parentheses, so they parse as column references.
CLOCK = {"current_date", "current_time", "current_timestamp", "localtime", "localtimestamp"}


class Snapshot:
    def __init__(self, version, tables):
        if version < 1:
            raise ValueError("Choose a positive DuckLake snapshot version")
        self.version = version
        self.tables = {tuple(name.casefold().split(".")) for name in tables}
        self.parser = duckdb.connect(":memory:", config={"threads": "1"})
        # The same functions the server leaves out of its result cache.
        self.volatile = CLOCK | {
            name
            for (name,) in self.parser.execute(
                "SELECT function_name FROM duckdb_functions() WHERE stability IS NOT NULL "
                "GROUP BY function_name HAVING bool_and(stability <> 'CONSISTENT')"
            ).fetchall()
        }

    def render(self, sql):
        sql = sql.replace("{snapshot}", str(self.version))
        if not self.check(sql):
            raise ValueError("Benchmark SQL must read a table at the selected version")
        return sql

    def check(self, sql):
        ast = json.loads(self.parser.execute("SELECT json_serialize_sql(?)", [sql]).fetchone()[0])
        if ast.get("error") or len(ast["statements"]) != 1:
            raise ValueError("Expected one parseable SELECT")
        count = 0

        def visit(node, names):
            nonlocal count
            if isinstance(node, list):
                for item in node:
                    visit(item, names)
            if not isinstance(node, dict):
                return
            names = set(names)
            for entry in node.get("cte_map", {}).get("map", []):
                visit(entry["value"], names)
                names.add(entry["key"].casefold())
            kind = node.get("type")
            if (
                (kind == "FUNCTION" and node.get("function_name", "").casefold() in self.volatile)
                or (
                    kind == "COLUMN_REF"
                    and len(node.get("column_names", [])) == 1
                    and node["column_names"][0].casefold() in CLOCK
                )
                or node.get("sample")
            ):
                raise ValueError("Use fixed values for dates, times and samples")
            if kind == "BASE_TABLE":
                catalog, schema, name = (
                    node[k].casefold() for k in ("catalog_name", "schema_name", "table_name")
                )
                at = node.get("at_clause")
                if catalog or schema or name not in names or at:
                    literal = (at or {}).get("expr", {}).get("literal", {})
                    if (
                        catalog not in ("", "lake")
                        or (schema, name) not in self.tables
                        or (at or {}).get("unit") != "VERSION"
                        or literal.get("kind") != "INTEGER"
                        or literal.get("text") != str(self.version)
                    ):
                        raise ValueError(
                            "Use a listed schema.table AT (VERSION => N) for every lake read"
                        )
                    count += 1
            if kind == "TABLE_FUNCTION" and node["function"].get("function_name") not in (
                "range",
                "generate_series",
                "unnest",
            ):
                raise ValueError("This table function does not read a pinned benchmark relation")
            for key, child in node.items():
                if key != "cte_map":
                    visit(child, names)

        visit(ast["statements"][0]["node"], set())
        return count > 0
