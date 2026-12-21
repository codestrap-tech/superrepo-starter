import java.sql.*;
import java.util.Properties;

// Browse and query Mallard's synthetic bench fixture with the Apache Arrow Flight SQL JDBC driver.
class JdbcSmoke {
    public static void main(String[] args) throws Exception {
        var options = new Properties();
        options.setProperty("tlsRootCerts", args[1]);
        try (var db = DriverManager.getConnection(args[0], options)) {
            var md = db.getMetaData();
            try (var rs = md.getCatalogs()) {
                if (!rs.next() || !"lake".equals(rs.getString("TABLE_CAT"))) throw new AssertionError("catalog");
            }
            try (var rs = md.getSchemas("lake", "main")) {
                if (!rs.next() || !"main".equals(rs.getString("TABLE_SCHEM"))) throw new AssertionError("schema");
            }
            try (var rs = md.getTables("lake", "main", "depots", new String[]{"TABLE"})) {
                if (!rs.next() || !"depots".equals(rs.getString("TABLE_NAME"))) throw new AssertionError("table");
            }
            try (var rs = md.getColumns("lake", "main", "depots", "%")) {
                if (!rs.next() || !"id".equals(rs.getString("COLUMN_NAME"))) throw new AssertionError("column");
            }
            try (var rs = md.getTableTypes()) {
                if (!rs.next() || !"TABLE".equals(rs.getString("TABLE_TYPE"))) throw new AssertionError("table type");
            }
            try (var primary = md.getPrimaryKeys("lake", "main", "depots");
                 var imported = md.getImportedKeys("lake", "main", "depots");
                 var exported = md.getExportedKeys("lake", "main", "depots");
                 var cross = md.getCrossReference("lake", "main", "depots", "lake", "main", "tickets")) {
                if (primary.next() || imported.next() || exported.next() || cross.next()) throw new AssertionError("DuckLake keys");
            }
            if (!md.isReadOnly()) throw new AssertionError("SQL info");
            try (var stmt = db.createStatement(); var rs = stmt.executeQuery("SELECT id, name FROM depots ORDER BY id LIMIT 2")) {
                while (rs.next()) System.out.println(rs.getLong(1) + " | " + rs.getString(2));
            }
            try (var stmt = db.prepareStatement("SELECT name FROM depots WHERE id = CAST(? AS BIGINT)")) {
                for (long id : new long[]{2, 4}) {
                    stmt.setLong(1, id);
                    try (var rs = stmt.executeQuery()) {
                        if (!rs.next() || !("Depot " + id).equals(rs.getString(1))) throw new AssertionError("bound value");
                    }
                }
            }
            try (var stmt = db.prepareStatement("SELECT ? AS label")) {
                stmt.setString(1, "parcel");
                try (var rs = stmt.executeQuery()) {
                    if (!rs.next() || !"parcel".equals(rs.getString(1))) throw new AssertionError("untyped parameter");
                }
            }
            System.out.println("JDBC: catalog, schema, table with columns, table type, key metadata, SQL info, rows, and parameter rebinding passed");
        }
    }
}
