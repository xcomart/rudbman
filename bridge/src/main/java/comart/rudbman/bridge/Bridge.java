package comart.rudbman.bridge;

import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import comart.rudbman.bridge.job.Jobs;
import comart.rudbman.bridge.meta.Describe;
import comart.rudbman.bridge.meta.SessionInfo;

import java.sql.Connection;
import java.sql.PreparedStatement;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Statement;

/**
 * The single JNI entry point of the bridge (architecture.md 4.3).
 *
 * <p>Rust caches exactly one {@code jmethodID} and dispatches everything through
 * {@link #call(int, long, long, byte[])}. Coarse granularity is the point: a
 * per-cell JNI round trip would be tens of millions of crossings for a 100k row
 * result.
 */
public final class Bridge {

    private Bridge() {
    }

    /**
     * Executes one bridge operation.
     *
     * <p><strong>Never throws and never returns null.</strong> Every failure,
     * including {@link Error}s, comes back as an ERROR envelope. That guarantee
     * is what lets the Rust side drop {@code ExceptionCheck} from the normal
     * path: an exception crossing this boundary would be a bridge bug, not a
     * database error.
     *
     * <p>{@link Throwable} is caught rather than {@link Exception} because
     * {@link NoClassDefFoundError} really does come out of an incomplete driver
     * jar, and that is a message for the user, not a reason to take the process
     * down.
     *
     * @param op     operation code, see {@link Ops}
     * @param handle session, cursor or job handle; 0 when the operation takes none
     * @param arg    integer argument for hot paths (the FETCH row limit, the
     *               SET_AUTOCOMMIT flag, the request EXECUTE runs for and
     *               CANCEL is about), so those calls parse no JSON at all
     * @param req    request body as UTF-8 JSON, or {@code null}
     * @return the response envelope of architecture.md 4.5
     */
    public static byte[] call(int op, long handle, long arg, byte[] req) {
        try {
            return dispatch(op, handle, arg, req);
        } catch (Throwable t) {
            try {
                return Envelope.error(t);
            } catch (Throwable fatal) {
                // Encoding the error failed too, which in practice means the
                // heap is gone. Hand back a constant that needed no allocation.
                return Envelope.lastResort();
            }
        }
    }

    private static byte[] dispatch(int op, long handle, long arg, byte[] req) throws Exception {
        switch (op) {
            case Ops.OPEN_SESSION:
                return openSession(req);
            case Ops.CLOSE_SESSION:
                return closeSession(handle);
            case Ops.PING:
                return ping(handle);
            case Ops.SESSION_INFO:
                return Envelope.ok(SessionInfo.of(Registry.session(handle)));
            case Ops.DESCRIBE:
                return Envelope.ok(Describe.run(Registry.session(handle), Json.request(req)));
            case Ops.EXECUTE:
                return execute(handle, arg, Json.request(req));
            case Ops.FETCH:
                return Envelope.ok(Registry.cursor(handle).fetch(arg));
            case Ops.MORE_RESULTS:
                return moreResults(handle);
            case Ops.CLOSE_CURSOR:
                Registry.cursor(handle).close();
                return Envelope.ok();
            case Ops.CANCEL:
                return cancel(handle, arg);
            case Ops.SET_AUTOCOMMIT:
                return setAutoCommit(handle, arg != 0);
            case Ops.COMMIT:
                return commit(handle);
            case Ops.ROLLBACK:
                return rollback(handle);
            case Ops.PROBE_DRIVER:
                return Envelope.ok(DriverProbe.probe(Json.request(req)));
            case Ops.JOB_START:
                return Envelope.ok(Jobs.start(Registry.session(handle), Json.request(req)));
            case Ops.JOB_POLL:
                return Envelope.ok(Jobs.poll(handle));
            case Ops.JOB_CANCEL:
                return Envelope.ok(Jobs.cancel(handle));
            case Ops.LOB_READ:
                return Envelope.ok(Registry.cursor(handle).readLob(Json.request(req)));
            default:
                throw new BridgeException("protocol",
                        "unknown operation 0x" + Integer.toHexString(op));
        }
    }

    private static byte[] openSession(byte[] req) throws Exception {
        Session s = Session.open(Json.request(req));
        JsonObject o = new JsonObject();
        o.addProperty("session", s.handle());
        return Envelope.ok(o);
    }

    private static byte[] closeSession(long handle) {
        Session s = Registry.session(handle);
        // Removed first so a second CLOSE_SESSION reports a stale handle instead
        // of racing into the teardown.
        Registry.remove(handle);
        s.close();
        return Envelope.ok();
    }

    private static byte[] ping(long handle) throws SQLException {
        Session s = Registry.session(handle);
        long t0 = System.nanoTime();
        boolean ok;
        s.lock();
        try {
            Connection c = s.connection();
            try {
                ok = c.isValid(5);
            } catch (SQLException | AbstractMethodError e) {
                // isValid is JDBC 4.0 and a handful of drivers still do not
                // implement it; a trivial round trip proves the same thing.
                try (Statement st = c.createStatement()) {
                    st.execute("select 1");
                    ok = true;
                }
            }
        } finally {
            s.unlock();
        }
        JsonObject o = new JsonObject();
        o.addProperty("ok", ok);
        o.addProperty("elapsed_ms", (System.nanoTime() - t0) / 1_000_000L);
        return Envelope.ok(o);
    }

    private static byte[] execute(long handle, long request, JsonObject req) throws SQLException {
        Session s = Registry.session(handle);
        String sql = Json.str(req, "sql");
        if (sql == null || sql.isEmpty()) {
            throw new BridgeException("protocol", "execute requires 'sql'");
        }
        JsonArray params = Json.arr(req, "params");
        int fetchSize = Json.i32(req, "fetch_size", 0);
        int maxRows = Json.i32(req, "max_rows", 0);
        int timeout = Json.i32(req, "timeout_s", 0);
        boolean serverCursor = Json.bool(req, "server_cursor", false);

        s.lockFor(request);
        Cursor cursor = null;
        Params bindings = new Params();
        try {
            Connection conn = s.connection();
            Statement stmt;
            boolean prepared = params != null && params.size() > 0;
            if (serverCursor && isMicrosoftDriver(conn)) {
                stmt = prepared
                        ? conn.prepareStatement(sql, SQLSERVER_SERVER_CURSOR_FORWARD_ONLY, ResultSet.CONCUR_READ_ONLY)
                        : conn.createStatement(SQLSERVER_SERVER_CURSOR_FORWARD_ONLY, ResultSet.CONCUR_READ_ONLY);
            } else if (prepared) {
                PreparedStatement ps = conn.prepareStatement(sql);
                stmt = ps;
            } else {
                stmt = conn.createStatement();
            }
            // Own the statement before binding, so an invalid parameter also closes it.
            cursor = new Cursor(s, stmt, request);
            if (prepared) bindings.bind((PreparedStatement) stmt, params);
            if (fetchSize > 0) {
                stmt.setFetchSize(fetchSize);
            }
            if (maxRows > 0) {
                stmt.setMaxRows(maxRows);
            }
            if (timeout > 0) {
                stmt.setQueryTimeout(timeout);
            }

            // Registered before execute so that a CANCEL arriving mid-statement
            // finds the statement. This is the whole reason the cursor table is
            // concurrent.
            cursor.begin();
            try {
                // Asked once the cursor can be found: a CANCEL either sees it
                // running or was remembered before this line.
                s.ensureNotCanceled(request);
                boolean isRs = prepared ? ((PreparedStatement) stmt).execute() : stmt.execute(sql);
                cursor.afterExecute(isRs);
            } finally {
                cursor.end();
            }
            return Envelope.ok(cursor.describe());
        } catch (Throwable t) {
            if (cursor != null) {
                cursor.closeQuietly();
            }
            throw t;
        } finally {
            bindings.close();
            s.forgetCanceled(request);
            s.unlock();
        }
    }

    /**
     * {@code SQLServerResultSet.TYPE_SS_SERVER_CURSOR_FORWARD_ONLY}: a fast
     * forward-only, read-only server cursor. Spelled out rather than imported,
     * since the bridge compiles against no driver.
     */
    private static final int SQLSERVER_SERVER_CURSOR_FORWARD_ONLY = 2004;

    /**
     * Whether {@code conn} is Microsoft's SQL Server driver, the one driver
     * whose server-cursor result set type {@code server_cursor} asks for.
     *
     * <p>Asked of the driver rather than the product: jTDS also reports
     * "Microsoft SQL Server", and would refuse the type.
     */
    private static boolean isMicrosoftDriver(Connection conn) {
        try {
            String name = conn.getMetaData().getDriverName();
            return name != null && name.startsWith("Microsoft JDBC Driver");
        } catch (SQLException | RuntimeException | AbstractMethodError e) {
            return false;
        }
    }

    private static byte[] moreResults(long handle) throws SQLException {
        Cursor c = Registry.cursor(handle);
        c.session().lock();
        c.begin();
        try {
            return Envelope.ok(c.moreResults());
        } finally {
            c.end();
            c.session().unlock();
        }
    }

    private static byte[] cancel(long handle, long request) {
        // Deliberately takes no lock: the worker thread is holding it inside the
        // very statement this call is meant to interrupt.
        Session s = Registry.session(handle);
        JsonObject o = new JsonObject();
        o.addProperty("canceled", request == 0 ? s.cancel() : s.cancel(request));
        return Envelope.ok(o);
    }

    private static byte[] setAutoCommit(long handle, boolean on) throws SQLException {
        Session s = Registry.session(handle);
        s.lock();
        try {
            s.connection().setAutoCommit(on);
        } finally {
            s.unlock();
        }
        return Envelope.ok();
    }

    private static byte[] commit(long handle) throws SQLException {
        Session s = Registry.session(handle);
        s.lock();
        try {
            s.connection().commit();
        } finally {
            s.unlock();
        }
        return Envelope.ok();
    }

    private static byte[] rollback(long handle) throws SQLException {
        Session s = Registry.session(handle);
        s.lock();
        try {
            try {
                s.connection().rollback();
            } catch (SQLException e) {
                s.markUnusable("rollback failed and the transaction outcome is uncertain");
                throw e;
            }
        } finally {
            s.unlock();
        }
        return Envelope.ok();
    }
}
