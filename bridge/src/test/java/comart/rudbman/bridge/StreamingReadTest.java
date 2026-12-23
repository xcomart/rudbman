package comart.rudbman.bridge;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import comart.rudbman.bridge.support.H2;
import org.junit.jupiter.api.Timeout;
import org.junit.jupiter.api.io.TempDir;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;

import java.nio.file.Path;
import java.sql.Connection;
import java.sql.DriverManager;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.TimeUnit;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

/**
 * A job reads a table several times the size of the heap without holding it.
 *
 * <p>Every driver has a way of its own to hand over a result as it is read
 * rather than whole ({@code Vendor.streaming}), and none says so when it does
 * not: the job simply works until a table is large enough. So this one is, for
 * the {@code streamingReads} task, which runs it on a heap of 128 MB: the
 * {@value #ROWS} rows of a kilobyte end in an {@code OutOfMemoryError} wherever
 * a driver reads them whole.
 *
 * <p>Opt-in like {@link BackupRoundTripTest}, with the same
 * {@code RUDBMAN_TEST_*_URL} variables: a product with no URL is skipped.
 *
 * <pre>
 * docker compose -f docker/compose.yml up -d
 * export RUDBMAN_TEST_PG_URL=jdbc:postgresql://127.0.0.1:55432/rudbman   # and the others
 * cd bridge &amp;&amp; ./gradlew streamingReads
 * </pre>
 *
 * <p>The test drops and recreates what it works in: the schemas {@code bigread}
 * and {@code bigread_first} on PostgreSQL, the database {@code bigread} on MySQL
 * and MariaDB.
 */
@Timeout(value = 10, unit = TimeUnit.MINUTES)
class StreamingReadTest {

    private static final int ROWS = 300_000;

    /** How long a cancel may take: nothing beside what is left to read. */
    private static final long CANCEL_MS = 10_000;

    /** The products whose table is filled already. */
    private static final Map<String, Server> READY = new HashMap<>();

    @TempDir
    Path tmp;

    // --------------------------------------------------------------- reading

    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aBackupHoldsNoWholeTable(String product) throws Exception {
        Server server = server(product);
        server.sql("delete from copied", "delete from mark");
        long session = server.open(true);
        JsonObject spec = new JsonObject();
        spec.addProperty("kind", "backup");
        spec.add("scope", server.table(null));
        spec.add("output", output(tmp.resolve("backup.sql.gz")));
        spec.addProperty("compress", "gzip");
        JsonObject data = new JsonObject();
        data.addProperty("include", true);
        spec.add("data", data);

        JsonObject end = finish(start(session, spec));
        assertEquals("done", end.get("state").getAsString(), end.toString());
        assertEquals(ROWS, end.get("rows_done").getAsLong());
        server.assertAutoCommits(session);
        H2.close(session);
    }

    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void anExtractHoldsNoWholeTable(String product) throws Exception {
        Server server = server(product);
        long session = server.open(true);

        JsonObject end = finish(start(session, extract(server, "insert", null)));
        assertEquals("done", end.get("state").getAsString(), end.toString());
        assertEquals(ROWS, end.get("rows_done").getAsLong());
        server.assertAutoCommits(session);
        H2.close(session);
    }

    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aTransferToAnotherConnectionHoldsNoWholeTable(String product) throws Exception {
        Server server = server(product);
        long source = server.open(true);
        long target = server.open(true);

        server.sql("delete from copied");
        JsonObject end = finish(start(source, transfer(server, target, "select id, pad from big")));
        assertEquals("done", end.get("state").getAsString(), end.toString());
        assertEquals(ROWS, server.number("select count(*) from copied"));
        server.assertAutoCommits(source);
        server.assertAutoCommits(target);
        H2.close(source);
        H2.close(target);
    }

    /** Whose own commits, every ten thousand rows, would close the cursor it reads from. */
    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aTransferIntoItsOwnConnectionHoldsNoWholeTable(String product) throws Exception {
        Server server = server(product);
        for (boolean autoCommit : new boolean[]{true, false}) {
            long session = server.open(autoCommit);
            server.sql("delete from copied");
            JsonObject end = finish(start(session,
                    transfer(server, session, "select id, pad from big")));
            assertEquals("done", end.get("state").getAsString(), end.toString());
            assertEquals(ROWS, server.number("select count(*) from copied"));
            if (autoCommit) {
                server.assertAutoCommits(session);
            }
            H2.close(session);
        }
    }

    /** Over a second connection, which has to take a query as the session would. */
    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aTransferIntoItsOwnConnectionReadsAsTheSessionDoes(String product) throws Exception {
        Server server = server(product);
        long session = server.open(true);
        server.sql("delete from copied");
        String as;
        if (product.equals("PG")) {
            server.sql("grant usage on schema bigread to pg_monitor",
                    "grant all on copied to pg_monitor");
            H2.exec(session, "set timezone to 'Asia/Seoul'");
            H2.exec(session, "set role pg_monitor");
            as = "concat_ws(' ', current_setting('search_path'), current_setting('TimeZone'),"
                    + " current_user)";
        } else {
            H2.exec(session, "set session time_zone = '+09:00'");
            H2.exec(session, "set session sql_mode = 'ANSI_QUOTES'");
            as = "concat_ws(' ', database(), @@session.time_zone, @@session.sql_mode)";
        }
        H2.exec(session, "insert into copied select 1, " + as);
        JsonObject end = finish(start(session, transfer(server, session, "select 2 id, " + as
                + " pad")));
        assertEquals("done", end.get("state").getAsString(), end.toString());
        assertEquals(1, server.number("select count(distinct pad) from copied"),
                "read under other settings");
        assertEquals(2, server.number("select count(*) from copied"));
        H2.close(session);
    }

    /** Which no second connection sees, so the session reads it whole. */
    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aTransferIntoItsOwnConnectionStillReadsATemporaryTable(String product) throws Exception {
        Server server = server(product);
        long session = server.open(true);
        server.sql("delete from copied");
        H2.exec(session, "create temporary table scratch as"
                + " select id, pad from big where id <= 2500");
        JsonObject spec = transfer(server, session, "select id, pad from scratch");
        spec.addProperty("commit_every", 500);
        JsonObject end = finish(start(session, spec));
        assertEquals("done", end.get("state").getAsString(), end.toString());
        assertEquals(2500, server.number("select count(*) from copied"));
        server.assertAutoCommits(session);
        H2.close(session);
    }

    // -------------------------------------------------------------- canceling

    /**
     * Rows that come at fifty a second, rows that never come, and rows that
     * stop coming once {@code executeQuery} has returned, which is when
     * {@code Statement.cancel} stops working on PostgreSQL and MySQL. Reading
     * what is left of the result, as Connector/J does to close one, would take
     * an hour and a half.
     */
    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aCanceledReadEndsAtOnce(String product) throws Exception {
        Server server = server(product);
        String nap = product.equals("PG") ? "pg_sleep(0.02)" : "sleep(0.02)";
        String never = product.equals("PG") ? " is null" : " = 1";
        for (String query : new String[]{"select id, pad, " + nap + " from big",
                "select id, pad from big where " + nap + never,
                fewThenNone(product)}) {
            for (boolean itself : new boolean[]{false, true}) {
                long source = server.open(true);
                long target = itself ? source : server.open(true);
                server.sql("delete from copied");
                JsonObject spec = transfer(server, target, query);
                spec.addProperty("batch_size", 10);
                JsonArray map = new JsonArray();
                for (String column : new String[]{"id", "pad"}) {
                    JsonObject entry = new JsonObject();
                    entry.addProperty("from", column);
                    entry.addProperty("to", column);
                    map.add(entry);
                }
                spec.add("column_map", map);

                long job = start(source, spec);
                Thread.sleep(2_000);
                long pressed = System.nanoTime();
                H2.call(Ops.JOB_CANCEL, job, 0, null).assertOk();
                JsonObject end = finish(job);
                long took = (System.nanoTime() - pressed) / 1_000_000;
                String what = query + (itself ? ", into itself: " : ": ");
                assertEquals("canceled", end.get("state").getAsString(), what + end);
                assertTrue(took < CANCEL_MS, what + "the cancel took " + took + " ms");

                // The connection is as it was, and nothing of the cancel is
                // left on it for the statement after.
                server.assertAutoCommits(source);
                H2.query(source, "select count(*) from copied").assertOk();
                H2.close(source);
                if (!itself) {
                    H2.close(target);
                }
            }
        }
    }

    /** Nor does a write that fails wait for the rows it will not take. */
    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aFailedWriteEndsTheReadAtOnce(String product) throws Exception {
        Server server = server(product);
        for (boolean itself : new boolean[]{false, true}) {
            long source = server.open(true);
            long target = itself ? source : server.open(true);
            server.sql("delete from copied", "insert into copied values (1, 'taken')");
            JsonObject spec = transfer(server, target, fewThenNone(product));
            long started = System.nanoTime();
            JsonObject end = finish(start(source, spec));
            long took = (System.nanoTime() - started) / 1_000_000;
            assertEquals("failed", end.get("state").getAsString(), end.toString());
            assertTrue(took < CANCEL_MS, "the failure took " + took + " ms");
            server.assertAutoCommits(source);
            assertEquals(1, server.number("select count(*) from copied"));
            H2.close(source);
            if (!itself) {
                H2.close(target);
            }
        }
    }

    // ----------------------------------------------------------- transactions

    /** What the user has not committed is neither committed nor lost by a job's read. */
    @ParameterizedTest
    @ValueSource(strings = {"PG", "MYSQL", "MARIADB"})
    void aReadLeavesTheUsersTransactionOpen(String product) throws Exception {
        Server server = server(product);
        long session = server.open(false);
        for (String where : new String[]{"id <= 2500", "no_such_column = 1"}) {
            boolean fails = where.startsWith("no");
            server.sql("delete from mark");
            H2.exec(session, "insert into mark values (1)");
            JsonObject end = finish(start(session, extract(server, "csv", where)));
            assertEquals(fails ? "failed" : "done", end.get("state").getAsString(), end.toString());
            assertEquals(0, server.number("select count(*) from mark"), "the read committed");
            // Still the same transaction, whichever way the read ended.
            H2.call(Ops.COMMIT, session, 0, null).assertOk();
            assertEquals(1, server.number("select count(*) from mark"), "the read rolled back");
        }
        H2.close(session);
    }

    // ---------------------------------------------------------------- helpers

    /** A query that sends three thousand rows at once and then none for hours. */
    private static String fewThenNone(String product) {
        return "select id, pad from big where id <= 3000 union all select id, pad from big where "
                + (product.equals("PG") ? "pg_sleep(0.02) is null" : "sleep(0.02) = 1");
    }

    private static long start(long session, JsonObject spec) {
        return H2.call(Ops.JOB_START, session, 0, spec).num("job");
    }

    private static JsonObject finish(long job) throws InterruptedException {
        while (true) {
            JsonObject poll = H2.call(Ops.JOB_POLL, job, 0, null).json();
            if (!"running".equals(poll.get("state").getAsString())) {
                return poll;
            }
            Thread.sleep(50);
        }
    }

    private static JsonObject output(Path file) {
        JsonObject output = new JsonObject();
        output.addProperty("path", file.toString());
        return output;
    }

    private JsonObject extract(Server server, String mode, String where) {
        JsonObject spec = new JsonObject();
        spec.addProperty("kind", "extract");
        JsonArray objects = new JsonArray();
        objects.add(server.table("big"));
        spec.add("objects", objects);
        spec.add("output", output(tmp.resolve("extract." + mode)));
        JsonObject data = new JsonObject();
        data.addProperty("include", true);
        data.addProperty("mode", mode);
        data.addProperty("where", where);
        spec.add("data", data);
        return spec;
    }

    private static JsonObject transfer(Server server, long target, String query) {
        JsonObject spec = new JsonObject();
        spec.addProperty("kind", "transfer");
        spec.addProperty("source_sql", query);
        spec.addProperty("target_session", target);
        spec.add("target_table", server.table("copied"));
        return spec;
    }

    /** One product's server, its table filled. */
    private static Server server(String product) throws SQLException {
        String url = System.getenv("RUDBMAN_TEST_" + product + "_URL");
        assumeTrue(url != null && !url.isEmpty(), "skipped: RUDBMAN_TEST_" + product
                + "_URL is unset; start the server with"
                + " `docker compose -f docker/compose.yml up -d`");
        Server ready = READY.get(product);
        if (ready == null) {
            ready = new Server(product, url);
            ready.fill();
            READY.put(product, ready);
        }
        return ready;
    }

    /** Where a product's tables are, and how they are filled. */
    private static final class Server {
        private final String url;
        private final boolean postgres;
        private final String driver;
        private final String user;
        private final String password;

        Server(String product, String url) {
            this.url = url;
            postgres = product.equals("PG");
            driver = postgres ? "org.postgresql.Driver"
                    : product.equals("MYSQL") ? "com.mysql.cj.jdbc.Driver"
                    : "org.mariadb.jdbc.Driver";
            // Root: the fixture creates a database.
            user = postgres ? env("PG_USER") : "root";
            password = env(product + (postgres ? "_PASSWORD" : "_ROOT_PASSWORD"));
        }

        private static String env(String name) {
            String v = System.getenv("RUDBMAN_TEST_" + name);
            return v == null || v.isEmpty() ? "rudbman" : v;
        }

        void fill() throws SQLException {
            if (postgres) {
                sql("drop schema if exists bigread, bigread_first cascade",
                        "create schema bigread", "create schema bigread_first");
            } else {
                try (Connection c = DriverManager.getConnection(url, user, password);
                     Statement st = c.createStatement()) {
                    st.execute("drop database if exists bigread");
                    st.execute("create database bigread");
                }
            }
            for (String table : new String[]{"big", "copied"}) {
                sql("create table " + table + " (id int primary key, pad varchar(1000))");
            }
            String digits = "(select 0 d union all select 1 union all select 2 union all select 3"
                    + " union all select 4 union all select 5 union all select 6 union all"
                    + " select 7 union all select 8 union all select 9)";
            sql("create table mark (id int)",
                    postgres ? "insert into big select g, rpad(g::text, 1000, 'x')"
                            + " from generate_series(1, " + ROWS + ") g"
                            : "insert into big select n, rpad(n, 1000, 'x') from (select a.d"
                            + " + b.d*10 + c.d*100 + e.d*1000 + f.d*10000 + g.d*100000 + 1 n"
                            + " from " + digits + " a, " + digits + " b, " + digits + " c, "
                            + digits + " e, " + digits + " f, " + digits + " g) s"
                            + " where n <= " + ROWS);
        }

        /** A connection of the test's own, with the fixture's tables in reach. */
        private Connection connect() throws SQLException {
            Connection c = DriverManager.getConnection(url, user, password);
            if (postgres) {
                c.setSchema("bigread");
            } else {
                c.setCatalog("bigread");
            }
            return c;
        }

        void sql(String... statements) throws SQLException {
            try (Connection c = connect(); Statement st = c.createStatement()) {
                for (String s : statements) {
                    st.execute(s);
                }
            }
        }

        long number(String query) throws SQLException {
            try (Connection c = connect(); Statement st = c.createStatement();
                 ResultSet rs = st.executeQuery(query)) {
                rs.next();
                return rs.getLong(1);
            }
        }

        /**
         * A session pointed at the fixture by a statement, as a user points
         * one, rather than by its URL.
         */
        long open(boolean autoCommit) {
            JsonObject req = new JsonObject();
            req.addProperty("url", url);
            req.addProperty("driver_class", driver);
            req.addProperty("username", user);
            req.addProperty("password", password);
            req.addProperty("auto_commit", autoCommit);
            long session = H2.call(Ops.OPEN_SESSION, 0, 0, req).num("session");
            H2.exec(session, postgres ? "set search_path to bigread_first, bigread"
                    : "use bigread");
            if (!autoCommit) {
                H2.call(Ops.COMMIT, session, 0, null).assertOk();
            }
            return session;
        }

        JsonObject table(String name) {
            JsonObject at = new JsonObject();
            at.addProperty(postgres ? "schema" : "catalog", "bigread");
            if (name != null) {
                at.addProperty("name", name);
            }
            return at;
        }

        /** What the session writes is there for others at once. */
        void assertAutoCommits(long session) throws SQLException {
            sql("delete from mark");
            H2.exec(session, "insert into mark values (1)");
            assertEquals(1, number("select count(*) from mark"), "auto-commit was left off");
        }
    }
}
