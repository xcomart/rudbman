package comart.rudbman.bridge.job;

import comart.rudbman.bridge.Session;
import comart.rudbman.bridge.meta.Dialect;
import comart.rudbman.bridge.meta.Vendor;

import java.sql.Connection;
import java.sql.ResultSet;
import java.sql.SQLException;
import java.sql.Savepoint;
import java.sql.Statement;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * One query of a job, its rows handed over as the server sends them rather than
 * once the driver holds them all: a table may be larger than the heap.
 *
 * <p>What that takes is the product's to say ({@link Vendor#streaming}). What
 * it does to the session's connection is undone here, on every way out:
 * <ul>
 *   <li>Where the driver streams only in a transaction, auto-commit is turned
 *       off for the read and on again after it. A session in manual-commit mode
 *       is in the user's transaction, which is neither committed nor rolled
 *       back: the read is fenced with a savepoint, so that one that fails does
 *       not take the user's uncommitted work with it.</li>
 *   <li>Where {@link Statement#cancel} does nothing for rows on their way, the
 *       query is stopped as the product has it - for a cancel, and before a
 *       result is closed early where closing it reads the rest.</li>
 *   <li>A job that writes to the session it reads from reads over a second
 *       connection as well, where the first cannot do both and there is a
 *       second to be had.</li>
 * </ul>
 *
 * <p>The caller holds the session's lock throughout, so nobody else ever sees
 * the connection as it is meanwhile.
 */
final class StreamingRead {

    private static final Logger LOG = Logger.getLogger(StreamingRead.class.getName());

    /** Rows requested per round trip. */
    private static final int FETCH_SIZE = 1000;

    /** The result read into the heap, as a driver does unasked. */
    private static final Vendor.Streaming WHOLE =
            new Vendor.Streaming(0, false, false, false, null);

    /** What a job does with the rows. */
    @FunctionalInterface
    interface Rows {
        /**
         * Reads the result to its end, or to where the job should stop. Runs
         * nothing on the connection the result comes from.
         *
         * @param rs the result, closed by the caller
         * @throws Exception on failure
         */
        void take(ResultSet rs) throws Exception;
    }

    private final Jobs.Job job;
    private final Connection conn;
    private final Vendor.Streaming how;

    /** The second connection a stop asked for, if one did. Guarded by this. */
    private Connection stopper;

    /**
     * Whether a stop failed, and is not tried again: a cancel is repeated
     * several times a second, and a server that refuses the user a second
     * connection may count the attempts. Guarded by this.
     */
    private boolean refused;

    /**
     * Whether the query is done with, and a stop would hit whatever the
     * connection runs next. Guarded by this.
     */
    private boolean over;

    private StreamingRead(Jobs.Job job, Connection conn, Vendor.Streaming how) {
        this.job = job;
        this.conn = conn;
        this.how = how;
    }

    /**
     * Runs a query on the job's session.
     *
     * @param job  the job, holding its session's lock
     * @param sql  the query
     * @param rows what takes the rows; not called if the job is to stop
     * @throws Exception what the query or {@code rows} threw
     */
    static void run(Jobs.Job job, String sql, Rows rows) throws Exception {
        Connection conn = job.session().connection();
        new StreamingRead(job, conn, vendor(job).streaming(conn, FETCH_SIZE)).run(sql, rows);
    }

    /**
     * Runs a query on the job's session for {@code rows} that write to that
     * very session, and commit there.
     *
     * @param job  the job, holding its session's lock
     * @param sql  the query
     * @param rows what takes the rows; not called if the job is to stop
     * @throws Exception what the query or {@code rows} threw
     */
    static void runBesideWrites(Jobs.Job job, String sql, Rows rows) throws Exception {
        Session session = job.session();
        Vendor vendor = vendor(job);
        if (!vendor.streaming(session.connection(), FETCH_SIZE).exclusive()) {
            run(job, sql, rows);
            return;
        }
        boolean[] started = new boolean[1];
        try (Connection own = session.connectAgain()) {
            vendor.follow(session.connection(), own);
            new StreamingRead(job, own, vendor.streaming(own, FETCH_SIZE)).run(sql, rs -> {
                started[0] = true;
                rows.take(rs);
            });
            return;
        } catch (SQLException e) {
            if (started[0] || job.shouldStop()) {
                throw e;
            }
            LOG.log(Level.FINE, "a job cannot read beside its session", e);
        }
        // Not to be had, or it does not see what the session does - a temporary
        // table, say. The session's own can do both once it has read it all.
        new StreamingRead(job, session.connection(), WHOLE).run(sql, rows);
    }

    private static Vendor vendor(Jobs.Job job) throws SQLException {
        return Dialect.of(job.session().metaData()).vendor();
    }

    private void run(String sql, Rows rows) throws Exception {
        if (!how.inTransaction()) {
            read(sql, rows);
        } else if (conn.getAutoCommit()) {
            readInTransaction(sql, rows);
        } else {
            readInUsersTransaction(sql, rows);
        }
    }

    // ------------------------------------------------------------ transaction

    private void readInTransaction(String sql, Rows rows) throws Exception {
        conn.setAutoCommit(false);
        boolean committed = false;
        Throwable failure = null;
        try {
            read(sql, rows);
            if (!job.shouldStop()) {
                // As auto-commit would have: the query may be one that writes.
                conn.commit();
                committed = true;
            }
        } catch (Throwable t) {
            failure = t;
            throw t;
        } finally {
            try {
                // First, because turning auto-commit on commits, and is refused
                // in a transaction that failed.
                if (!committed) {
                    conn.rollback();
                }
                conn.setAutoCommit(true);
            } catch (SQLException e) {
                Session session = job.session();
                if (conn == session.connection()) {
                    // Left as it is, it would keep the user's next writes in a
                    // transaction nobody knows is open.
                    session.markUnusable("auto-commit could not be restored after a job's read");
                }
                if (failure == null) {
                    throw e;
                }
                failure.addSuppressed(e);
            }
        }
    }

    private void readInUsersTransaction(String sql, Rows rows) throws Exception {
        Savepoint before = conn.setSavepoint();
        try {
            read(sql, rows);
        } catch (Throwable t) {
            try {
                conn.rollback(before);
            } catch (SQLException e) {
                t.addSuppressed(e);
            }
            throw t;
        }
        try {
            conn.releaseSavepoint(before);
        } catch (SQLException e) {
            // Freed by the end of the transaction anyway.
            LOG.log(Level.FINE, "cannot release a savepoint", e);
        }
    }

    // ------------------------------------------------------------------- read

    private void read(String sql, Rows rows) throws Exception {
        try (Statement st = conn.createStatement()) {
            try {
                st.setFetchSize(how.fetchSize());
            } catch (SQLException ignored) {
                // A driver entitled to refuse the hint; nothing is lost.
            }
            job.inFlight(Jobs.Job.SOURCE, () -> {
                if (!stop()) {
                    st.cancel();
                }
            });
            try {
                // A cancel that raced the statement's creation was answered by
                // Statement.cancel on a statement that was not yet executing,
                // which JDBC lets a driver treat as a no-op - H2 does. The flag
                // is the durable half of the request, so it gets one last look
                // before execution begins; without it, a query the driver
                // materializes (a view over a generator, say) would run to
                // completion with the cancel already lost.
                if (job.shouldStop()) {
                    return;
                }
                try (ResultSet rs = st.executeQuery(sql)) {
                    boolean whole = false;
                    try {
                        rows.take(rs);
                        whole = !job.shouldStop();
                    } finally {
                        if (!whole && how.drains()) {
                            stop();
                        }
                    }
                }
            } finally {
                job.inFlight(Jobs.Job.SOURCE, null);
                end();
            }
        }
    }

    // ------------------------------------------------------------------- stop

    /**
     * Has the server stop the query where a cancel does not: from the thread
     * that cancels the job, as often as that is repeated, or from the job's own.
     *
     * @return whether nothing is left to do: the query is over, or the server
     *         was told
     */
    private synchronized boolean stop() {
        if (over) {
            return true;
        }
        if (how.stop() == null || refused) {
            return false;
        }
        try {
            if (conn.isClosed()) {
                return false;
            }
            how.stop().send(this::stopper);
            return true;
        } catch (SQLException | RuntimeException e) {
            // The read still ends at the next row, only not before it comes.
            refused = true;
            LOG.log(Level.WARNING, "cannot stop a job's query", e);
            return false;
        }
    }

    private synchronized Connection stopper() throws SQLException {
        if (stopper == null) {
            stopper = job.session().connectAgain();
        }
        return stopper;
    }

    /** Waits for a stop on its way, and lets no other hit what runs after. */
    private synchronized void end() {
        over = true;
        if (stopper != null) {
            try {
                stopper.close();
            } catch (SQLException e) {
                LOG.log(Level.FINE, "cannot close the connection of a stop", e);
            }
        }
    }
}
