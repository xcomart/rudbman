package comart.rudbman.bridge;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import comart.rudbman.bridge.support.Batch;
import comart.rudbman.bridge.support.H2;
import comart.rudbman.bridge.support.Resp;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.Driver;
import java.sql.DriverPropertyInfo;
import java.sql.SQLException;
import java.util.Properties;
import java.util.logging.Logger;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * What a job's read does to the transaction of the session it reads on, where
 * the product streams only with auto-commit off (architecture.md 6).
 *
 * <p>On H2 by way of a profile over PostgreSQL's answers: H2 needs none of it,
 * but turns auto-commit off and on again as well as any, and its
 * {@code AUTOCOMMIT()} and {@code SESSION_ID()} say from inside a query how that
 * query was run. That the rows then really stream is {@link StreamingReadTest}'s.
 */
class JobTransactionTest {

    @TempDir
    Path tmp;

    private String url;
    private long session;
    /** Another connection to the same database: what it sees is committed. */
    private long observer;

    @BeforeEach
    void setUp() {
        url = H2.freshUrl();
        observer = H2.open(url);
        H2.exec(observer, "create table src (id int)");
        H2.exec(observer, "insert into src select x from system_range(1, 50000)");
        H2.exec(observer, "create table dst (id int primary key)");
        H2.exec(observer, "create table seen (auto_commit boolean, session int)");
        H2.exec(observer, "create table mine (id int)");
        H2.exec(observer, "create view how as select autocommit() auto_commit");
    }

    @AfterEach
    void tearDown() {
        if (session != 0) {
            H2.close(session);
        }
        H2.close(observer);
    }

    @Test
    void aReadTurnsAutoCommitOffAndOnAgain() throws Exception {
        session = open(true);
        ends("done", transfer("select autocommit() auto_commit, session_id() session", "SEEN",
                observer));
        assertEquals("false", one(observer, "select auto_commit from seen"));
        assertEquals(one(session, "select session_id()"), one(observer, "select session from seen"),
                "a read beside no write needs no connection of its own");
        assertAutoCommits();

        JsonObject csv = new JsonObject();
        csv.addProperty("include", true);
        csv.addProperty("mode", "csv");
        ends("done", extract("HOW", csv));
        assertEquals("FALSE", Files.readAllLines(tmp.resolve("out")).get(1).toUpperCase());
        assertAutoCommits();
    }

    @Test
    void autoCommitComesBackFromAFailureAndACancel() throws Exception {
        session = open(true);
        ends("failed", transfer("select 1 / 0 id", "DST", observer));
        assertAutoCommits();
        // The write failed, with the rows still open.
        ends("failed", transfer("select 1 id from src", "DST", observer));
        assertAutoCommits();
        cancel(transfer("select id from src", "DST", observer));
        assertAutoCommits();
    }

    /** Neither committed nor rolled back, however the read ends. */
    @Test
    void aReadLeavesTheUsersTransactionToTheUser() throws Exception {
        session = open(false);
        for (int end : new int[]{Ops.COMMIT, Ops.ROLLBACK}) {
            H2.exec(session, "insert into mine values (1)");

            JsonObject insert = new JsonObject();
            insert.addProperty("include", true);
            ends("done", extract("SRC", insert));
            assertEquals("0", one(observer, "select count(*) from mine"), "a read committed");
            ends("failed", transfer("select 1 / 0 id", "DST", observer));
            cancel(transfer("select id from src", "DST", observer));
            assertEquals("0", one(observer, "select count(*) from mine"), "a read committed");
            assertEquals("1", one(session, "select count(*) from mine"), "a read rolled back");

            H2.call(end, session, 0, null).assertOk();
            assertEquals(end == Ops.COMMIT ? "1" : "0", one(observer, "select count(*) from mine"));
            H2.exec(observer, "delete from mine");
            H2.exec(observer, "delete from dst");
        }
    }

    /**
     * A transfer into its own session commits there while it reads, so it reads
     * over a connection of its own - from the schema the user is in by now.
     */
    @Test
    void aTransferIntoItsOwnSessionReadsBesideIt() throws Exception {
        H2.exec(observer, "create schema other");
        H2.exec(observer, "create table other.src (id int)");
        H2.exec(observer, "insert into other.src values (1), (2), (3)");
        for (boolean autoCommit : new boolean[]{true, false}) {
            session = open(autoCommit);
            H2.exec(session, "set schema other");
            H2.exec(observer, "delete from seen");

            JsonObject spec = transfer("select autocommit() auto_commit, session_id() session"
                    + " from src", "SEEN", session);
            spec.addProperty("batch_size", 1);
            spec.addProperty("commit_every", 1);
            ends("done", spec);
            assertEquals("3", one(observer, "select count(*) from seen where not auto_commit"));
            assertNotEquals(one(session, "select session_id()"),
                    one(observer, "select max(session) from seen"));
            assertEquals(String.valueOf(autoCommit), one(session, "select autocommit()"));
            assertEquals("0", one(observer, "select count(*) from information_schema.sessions"
                    + " where session_id = (select max(session) from seen)"), "left open");
            H2.close(session);
            session = 0;
        }
    }

    /** What only the session sees, it reads itself. */
    @Test
    void aTransferIntoItsOwnSessionStillReadsATemporaryTable() throws Exception {
        session = open(true);
        H2.exec(session, "create local temporary table scratch as"
                + " select x id from system_range(1, 3)");
        JsonObject spec = transfer("select id from scratch", "DST", session);
        spec.addProperty("batch_size", 1);
        spec.addProperty("commit_every", 1);
        ends("done", spec);
        assertEquals("3", one(observer, "select count(*) from dst"));
        assertAutoCommits();
    }

    /** The user would write on, believing each statement committed. */
    @Test
    void aSessionThatCannotGoBackToAutoCommitIsUnusable() throws Exception {
        JsonObject req = profile();
        req.addProperty("driver_class", StubbornDriver.class.getName());
        session = H2.open(url, req);
        JsonObject insert = new JsonObject();
        insert.addProperty("include", true);
        String said = ends("failed", extract("SRC", insert)).toString();
        assertTrue(said.contains("no more auto-commit"), said);

        JsonObject error = H2.query(session, "select 1").error();
        assertTrue(error.get("message").getAsString().contains("reconnect"), error.toString());
    }

    /** H2, but for a connection that never turns auto-commit back on. */
    public static final class StubbornDriver implements Driver {
        private final Driver h2 = new org.h2.Driver();

        @Override
        public Connection connect(String url, Properties info) throws SQLException {
            Connection conn = h2.connect(url, info);
            Connection[] self = new Connection[1];
            self[0] = proxy(Connection.class, conn, (method, args) -> {
                if (method.equals("setAutoCommit") && (Boolean) args[0]) {
                    throw new SQLException("no more auto-commit");
                }
                // Whose connection is the key the session's profile is under.
                return method.equals("getMetaData")
                        ? proxy(DatabaseMetaData.class, conn.getMetaData(),
                                (m, a) -> m.equals("getConnection") ? self[0] : null)
                        : null;
            });
            return self[0];
        }

        /** What a call answers instead, or {@code null} to let it through. */
        private interface Instead {
            Object of(String method, Object[] args) throws SQLException;
        }

        private static <T> T proxy(Class<T> type, T real, Instead instead) {
            return type.cast(Proxy.newProxyInstance(type.getClassLoader(), new Class<?>[]{type},
                    (p, method, args) -> {
                        Object answer = instead.of(method.getName(), args);
                        try {
                            return answer != null ? answer : method.invoke(real, args);
                        } catch (InvocationTargetException e) {
                            throw e.getCause();
                        }
                    }));
        }

        @Override
        public boolean acceptsURL(String url) throws SQLException {
            return h2.acceptsURL(url);
        }

        @Override
        public DriverPropertyInfo[] getPropertyInfo(String url, Properties info) {
            return new DriverPropertyInfo[0];
        }

        @Override
        public int getMajorVersion() {
            return h2.getMajorVersion();
        }

        @Override
        public int getMinorVersion() {
            return h2.getMinorVersion();
        }

        @Override
        public boolean jdbcCompliant() {
            return h2.jdbcCompliant();
        }

        @Override
        public Logger getParentLogger() {
            return Logger.getGlobal();
        }
    }

    // ---------------------------------------------------------------- helpers

    private static JsonObject profile() {
        JsonObject profile = new JsonObject();
        profile.addProperty("id", "streams-in-transaction");
        profile.addProperty("base", "postgres");
        profile.add("bridge", new JsonObject());
        JsonObject req = new JsonObject();
        req.add("profile", profile);
        return req;
    }

    private long open(boolean autoCommit) {
        JsonObject req = profile();
        req.addProperty("auto_commit", autoCommit);
        return H2.open(url, req);
    }

    private JsonObject transfer(String sql, String table, long target) {
        JsonObject spec = new JsonObject();
        spec.addProperty("kind", "transfer");
        spec.addProperty("source_sql", sql);
        spec.addProperty("target_session", target);
        spec.add("target_table", at(table));
        return spec;
    }

    private JsonObject extract(String table, JsonObject data) {
        JsonObject spec = new JsonObject();
        spec.addProperty("kind", "extract");
        JsonArray objects = new JsonArray();
        objects.add(at(table));
        spec.add("objects", objects);
        JsonObject output = new JsonObject();
        output.addProperty("path", tmp.resolve("out").toString());
        spec.add("output", output);
        spec.add("data", data);
        return spec;
    }

    private static JsonObject at(String table) {
        JsonObject t = new JsonObject();
        t.addProperty("schema", "PUBLIC");
        t.addProperty("name", table);
        return t;
    }

    private JsonObject ends(String state, JsonObject spec) throws Exception {
        return await(state, H2.call(Ops.JOB_START, session, 0, spec).num("job"));
    }

    /** Cancels a transfer once some of its rows are through. */
    private void cancel(JsonObject spec) throws Exception {
        spec.addProperty("batch_size", 1);
        spec.addProperty("commit_every", 1);
        long job = H2.call(Ops.JOB_START, session, 0, spec).num("job");
        while (H2.call(Ops.JOB_POLL, job, 0, null).json().get("rows_done").getAsLong() == 0) {
            Thread.sleep(1);
        }
        H2.call(Ops.JOB_CANCEL, job, 0, null).assertOk();
        await("canceled", job);
    }

    private static JsonObject await(String state, long job) throws Exception {
        for (int i = 0; i < 1200; i++) {
            JsonObject poll = H2.call(Ops.JOB_POLL, job, 0, null).json();
            if (!"running".equals(poll.get("state").getAsString())) {
                assertEquals(state, poll.get("state").getAsString(), poll.toString());
                return poll;
            }
            Thread.sleep(25);
        }
        throw new AssertionError("job " + job + " never finished");
    }

    /** What the session writes is committed at once, and nothing else was. */
    private void assertAutoCommits() {
        assertEquals("true", one(session, "select autocommit()"));
        H2.exec(session, "insert into mine values (1)");
        assertEquals("1", one(observer, "select count(*) from mine"));
        H2.exec(observer, "delete from mine");
    }

    /** @return the first column of the first row as text */
    private static String one(long session, String sql) {
        long cursor = H2.query(session, sql).num("cursor");
        try {
            Batch.Column col = Resp.of(Bridge.call(Ops.FETCH, cursor, 1, null)).batch().columns[0];
            return col.kind == Batch.I64 ? Long.toString(col.i64[0])
                    : Boolean.toString(col.bools[0]);
        } finally {
            Resp.of(Bridge.call(Ops.CLOSE_CURSOR, cursor, 0, null)).assertOk();
        }
    }
}
