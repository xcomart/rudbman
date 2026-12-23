package comart.rudbman.bridge;

import com.google.gson.JsonObject;
import comart.rudbman.bridge.job.Jobs;
import comart.rudbman.bridge.meta.Dialect;
import comart.rudbman.bridge.meta.Profiles;

import java.sql.Connection;
import java.sql.DatabaseMetaData;
import java.sql.Driver;
import java.sql.SQLException;
import java.sql.Statement;
import java.util.Map;
import java.util.Properties;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.Executor;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.locks.ReentrantLock;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * One JDBC connection plus the class loader it was created from and its
 * keep-alive timer.
 *
 * <p>Derived from jdbgen's {@code comart.tools.jdbgen.types.db.DBMeta} (MIT,
 * Dennis Soungjin Park): the child class loader, the deliberate avoidance of
 * {@link java.sql.DriverManager}, the explicit null check on
 * {@link Driver#connect}, the connection lock and the keep-alive scheduler all
 * come from there.
 *
 * <p>The connection lock is kept even though the Rust side already serializes
 * commands per session: the keep-alive timer still runs concurrently with
 * whatever the worker is doing, and a JDBC connection is not thread safe.
 */
public final class Session implements AutoCloseable {

    private static final Logger LOG = Logger.getLogger(Session.class.getName());

    /** How often a request waiting for the connection looks whether it was canceled. */
    private static final long CANCEL_CHECK_MS = 50;

    private final Connection conn;
    private final Driver driver;
    /** What {@link #conn} was opened with, the password included. */
    private final Properties props;
    private final Loaders.Lease lease;
    private final ReentrantLock connLock = new ReentrantLock();
    private final String keepAliveQuery;
    private final String url;
    private final String driverClass;
    private final String tableCommentsSql;
    private final String columnCommentsSql;
    private final boolean readOnly;

    /** Attached after construction, because the timer task needs the session. */
    private ScheduledExecutorService keepAliveExec;

    /** Guarded by {@link #connLock}. */
    private DatabaseMetaData dbmeta;

    /**
     * Live cursors of this session.
     *
     * <p>Concurrent on purpose: {@code CANCEL} arrives on a different thread
     * while the worker thread is blocked inside {@code EXECUTE}, and it has to
     * reach the statement without taking {@link #connLock} - taking it would
     * mean waiting for the very statement it is trying to abort.
     */
    private final ConcurrentHashMap<Long, Cursor> cursors = new ConcurrentHashMap<>();

    /**
     * Requests canceled while their {@code EXECUTE} had yet to start, which is
     * where it looks before it does. One left behind by a cancel that lost the
     * race with the end of its statement is harmless: no request is ever sent
     * under the same number twice.
     */
    private final Set<Long> canceledRequests = ConcurrentHashMap.newKeySet();

    private volatile boolean closed;
    private volatile String unusableReason;
    private volatile long handle;

    private Session(Connection conn, Driver driver, Properties props, Loaders.Lease lease,
                    String url, String driverClass, String keepAliveQuery,
                    String tableCommentsSql, String columnCommentsSql, boolean readOnly) {
        this.conn = conn;
        this.driver = driver;
        this.props = props;
        this.lease = lease;
        this.url = url;
        this.driverClass = driverClass;
        this.keepAliveQuery = keepAliveQuery;
        this.tableCommentsSql = tableCommentsSql;
        this.columnCommentsSql = columnCommentsSql;
        this.readOnly = readOnly;
    }

    /**
     * Opens a session from an {@code OPEN_SESSION} request body.
     *
     * <p>Recognized members: {@code url} (required), {@code driver_class}
     * (required), {@code jars[]}, {@code username}, {@code password},
     * {@code props{}}, {@code read_only}, {@code auto_commit},
     * {@code login_timeout_s}, {@code keep_alive{enabled, interval_s, query}},
     * {@code table_comments_sql}, {@code column_comments_sql}, {@code profile}
     * and {@code detect_profiles} - the dialect profile the session answers
     * with, see {@link Profiles}.
     *
     * <p>The last two belong to the driver definition rather than to the
     * connection: they are the queries this product answers comments with, for
     * a product whose driver does not, and they are carried on the session
     * because {@code DESCRIBE} is where they are used. See
     * {@code comart.rudbman.bridge.meta.Comments}.
     *
     * @param req the parsed request body
     * @return a live session, already registered in the {@link Registry}
     * @throws Exception whatever the driver threw, unwrapped
     */
    public static Session open(JsonObject req) throws Exception {
        String url = Json.str(req, "url");
        String driverClass = Json.str(req, "driver_class");
        if (url == null || url.isEmpty()) {
            throw new BridgeException("protocol", "open_session requires 'url'");
        }
        if (driverClass == null || driverClass.isEmpty()) {
            throw new BridgeException("protocol", "open_session requires 'driver_class'");
        }

        Loaders.Lease lease = Loaders.acquire(Json.strings(req, "jars"));
        Connection conn = null;
        try {
            Driver driver = instantiate(driverClass, lease);

            Properties props = new Properties();
            String user = Json.str(req, "username");
            String pass = Json.str(req, "password");
            if (user != null) {
                props.setProperty("user", user);
            }
            if (pass != null) {
                props.setProperty("password", pass);
            }
            JsonObject extra = Json.obj(req, "props");
            if (extra != null) {
                for (Map.Entry<String, com.google.gson.JsonElement> e : extra.entrySet()) {
                    if (!e.getValue().isJsonNull()) {
                        props.setProperty(e.getKey(), e.getValue().getAsString());
                    }
                }
            }

            int loginTimeout = Json.i32(req, "login_timeout_s", 0);
            if (loginTimeout > 0) {
                // java.sql.Driver has no login timeout; only DriverManager's
                // global one and per-driver properties exist, and the global one
                // is the shared mutable state this bridge stays away from. A
                // property is the best portable approximation, and a caller that
                // knows its driver can always set the real key in 'props'.
                props.putIfAbsent("loginTimeout", Integer.toString(loginTimeout));
            }
            if (driverClass.startsWith("com.ibm.db2.jcc.")) {
                // IBM's JCC reports a failed statement as its codes and nothing
                // else - "DB2 SQL Error: SQLCODE=-204, SQLSTATE=42704,
                // SQLERRMC=..." - unless it is told to fetch the server's own
                // text for it, which costs a round trip on the error path only.
                // A caller that wants the codes alone sets it to false.
                props.putIfAbsent("retrieveMessagesFromServerOnGetMessage", "true");
            }
            boolean readOnly = Json.bool(req, "read_only", false);
            if (readOnly) {
                openSqliteReadOnly(driverClass, props);
            }

            conn = driver.connect(url, props);
            if (conn == null) {
                // Per the JDBC spec a null return means "this driver does not
                // understand this URL". It is not an exception, and silently
                // dereferencing it would surface as a confusing NPE.
                throw new BridgeException("driver",
                        "driver '" + driverClass + "' does not accept the connection URL: " + url);
            }

            // Before anything asks the connection what it is: from here on
            // `Dialect.of` answers with the profile.
            Profiles.attach(conn, req);

            if (readOnly && !conn.isReadOnly()) {
                conn.setReadOnly(true);
            }
            if (req.has("auto_commit")) {
                conn.setAutoCommit(Json.bool(req, "auto_commit", true));
            }

            JsonObject ka = Json.obj(req, "keep_alive");
            String kaQuery = null;
            int kaInterval = 0;
            if (ka != null && Json.bool(ka, "enabled", false)) {
                String q = Json.str(ka, "query");
                int interval = Json.i32(ka, "interval_s", 0);
                if (interval > 0 && q != null && !q.isEmpty()) {
                    kaQuery = q;
                    kaInterval = interval;
                }
            }

            Session s = new Session(conn, driver, props, lease, url, driverClass, kaQuery,
                    sql(req, "table_comments_sql"), sql(req, "column_comments_sql"), readOnly);
            s.handle = Registry.put(s);
            if (kaInterval > 0) {
                try {
                    s.keepAliveExec = s.startKeepAlive(kaInterval);
                } catch (Exception e) {
                    // A keep-alive that cannot be started must not take down an
                    // otherwise healthy connection.
                    LOG.log(Level.WARNING, "cannot start keep-alive", e);
                }
            }
            return s;
        } catch (Throwable t) {
            if (conn != null) {
                Dialect.detach(conn);
                try {
                    conn.close();
                } catch (SQLException ignored) {
                    // The real failure is 't'; a close failure on an already
                    // broken connection adds nothing.
                }
            }
            lease.release();
            throw t;
        }
    }

    /**
     * Has SQLite's driver open the file read-only, which is the only moment it
     * can: once connected, its {@link Connection#setReadOnly} throws "Cannot
     * change read-only flag after establishing a connection".
     *
     * <p>{@code open_mode} is SQLite's own flag set, and 1 is
     * {@code SQLITE_OPEN_READONLY}. One the user set is left alone.
     *
     * @param driverClass the driver class name; any other driver's is ignored
     * @param props       the connection properties to add to
     */
    static void openSqliteReadOnly(String driverClass, Properties props) {
        if (driverClass.startsWith("org.sqlite.")) {
            props.putIfAbsent("open_mode", "1");
        }
    }

    /**
     * @return an optional SQL member of the open request, or {@code null} when
     *         it is absent or holds nothing but whitespace. A driver definition
     *         with an empty text box has to mean the same thing as one where the
     *         box was never filled in, and the Rust side cannot tell the
     *         difference either.
     */
    private static String sql(JsonObject req, String member) {
        String s = Json.str(req, member);
        return s == null || s.isBlank() ? null : s;
    }

    private static Driver instantiate(String driverClass, Loaders.Lease lease) throws Exception {
        Class<?> cls;
        try {
            cls = Class.forName(driverClass, true, lease.loader());
        } catch (ClassNotFoundException e) {
            throw new BridgeException("driver",
                    "driver class not found: " + driverClass
                            + " (check the driver jar list)", e);
        }
        if (!Driver.class.isAssignableFrom(cls)) {
            throw new BridgeException("driver",
                    "class " + driverClass + " does not implement java.sql.Driver");
        }
        return (Driver) cls.getDeclaredConstructor().newInstance();
    }

    private ScheduledExecutorService startKeepAlive(int intervalSeconds) {
        ScheduledExecutorService exec = Executors.newSingleThreadScheduledExecutor(r -> {
            Thread t = new Thread(r, "rudbman-keepalive-" + handle);
            // Must never hold the JVM up; the process exits without a JVM teardown.
            t.setDaemon(true);
            return t;
        });
        // scheduleAtFixedRate silently stops rescheduling as soon as a task
        // throws, so nothing may escape the task body.
        exec.scheduleAtFixedRate(() -> {
            try {
                keepAlive();
            } catch (Throwable t) {
                LOG.log(Level.WARNING, "keep-alive failed", t);
            }
        }, intervalSeconds, intervalSeconds, TimeUnit.SECONDS);
        return exec;
    }

    private void keepAlive() {
        if (isClosed() || keepAliveQuery == null) {
            return;
        }
        // A statement already in flight keeps the connection busy, which is all
        // the keep-alive wanted to achieve. Skip this round rather than queue.
        if (!connLock.tryLock()) {
            return;
        }
        try {
            if (isClosed() || conn.isClosed()) {
                return;
            }
            try (Statement stmt = conn.createStatement()) {
                stmt.execute(keepAliveQuery);
            }
        } catch (Exception e) {
            LOG.log(Level.WARNING, "keep-alive statement failed", e);
        } finally {
            connLock.unlock();
        }
    }

    /** @return this session's registry handle. */
    public long handle() {
        return handle;
    }

    /** @return the JDBC URL this session was opened with. */
    public String url() {
        return url;
    }

    /** @return the driver class name this session was opened with. */
    public String driverClass() {
        return driverClass;
    }

    /**
     * @return the driver-defined table comment query, or {@code null} when this
     *         session was opened without one
     */
    public String tableCommentsSql() {
        return tableCommentsSql;
    }

    /**
     * @return the driver-defined column comment query, or {@code null} when this
     *         session was opened without one
     */
    public String columnCommentsSql() {
        return columnCommentsSql;
    }

    /**
     * @return whether this session was opened read-only. What was asked for
     *         rather than {@link Connection#isReadOnly()}: several drivers take
     *         {@code setReadOnly} as a hint and answer {@code false}
     */
    public boolean readOnly() {
        return readOnly;
    }

    /**
     * @return the underlying connection; callers must hold {@link #lock()}
     */
    public Connection connection() {
        return conn;
    }

    /**
     * Opens a second connection to where this one was opened to, as the same
     * user, for what cannot share this one: a job that stops this one's query
     * or that writes here while it reads. Needs no lock.
     *
     * @return a connection as the driver opens it, for the caller to close
     *         before it lets go of the session
     * @throws SQLException if the driver cannot connect
     */
    public Connection connectAgain() throws SQLException {
        // A copy: what a driver does to the properties it is given is its own.
        Connection again = driver.connect(url, (Properties) props.clone());
        if (again == null) {
            throw new SQLException("driver '" + driverClass + "' did not connect again");
        }
        return again;
    }

    /** Acquires the connection lock. */
    public void lock() {
        ensureUsable();
        connLock.lock();
        try {
            ensureUsable();
        } catch (RuntimeException e) {
            connLock.unlock();
            throw e;
        }
    }

    /**
     * Acquires the connection lock for a request, giving up as soon as it is
     * canceled: a job may hold the lock for as long as its table takes.
     *
     * @param request the request, 0 for one that cannot be canceled by itself
     */
    void lockFor(long request) {
        if (request == 0) {
            lock();
            return;
        }
        ensureUsable();
        try {
            while (!connLock.tryLock(CANCEL_CHECK_MS, TimeUnit.MILLISECONDS)) {
                ensureNotCanceled(request);
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new BridgeException("interrupted", "interrupted while waiting for the connection", e);
        }
        try {
            ensureUsable();
        } catch (RuntimeException e) {
            connLock.unlock();
            throw e;
        }
    }

    /**
     * Throws when {@code request} was canceled before its statement started.
     *
     * @param request the request about to run, 0 for none
     */
    void ensureNotCanceled(long request) {
        if (canceledRequests.remove(request)) {
            throw new BridgeException("interrupted", "the statement was canceled before it started");
        }
    }

    /**
     * Drops the note of a cancel once the {@code EXECUTE} it was for is over.
     *
     * @param request the request that ran, 0 for none
     */
    void forgetCanceled(long request) {
        canceledRequests.remove(request);
    }

    /** Acquires the lock for resource cleanup, including on a poisoned session. */
    void lockForCleanup() {
        connLock.lock();
    }

    /** Marks a connection whose transaction outcome is uncertain as unusable. */
    public void markUnusable(String reason) {
        unusableReason = reason;
    }

    private void ensureUsable() {
        String reason = unusableReason;
        if (reason != null) {
            throw new BridgeException("driver", reason + "; reconnect before running another command");
        }
    }

    /** Releases the connection lock. */
    public void unlock() {
        connLock.unlock();
    }

    /**
     * @return the connection metadata; callers must hold {@link #lock()}
     * @throws SQLException if the driver fails
     */
    public DatabaseMetaData metaData() throws SQLException {
        // Cached like jdbgen did: some drivers build a fresh object on every
        // call, and the explorer tree asks for metadata constantly.
        if (dbmeta == null) {
            dbmeta = conn.getMetaData();
        }
        return dbmeta;
    }

    /**
     * Registers a cursor so that {@code CANCEL} can find its statement.
     *
     * @param c the cursor
     */
    void addCursor(Cursor c) {
        cursors.put(c.handle(), c);
    }

    /**
     * @param c the cursor to forget
     */
    void removeCursor(Cursor c) {
        cursors.remove(c.handle());
    }

    /**
     * Cancels every statement currently running on this session.
     *
     * <p>Deliberately does not take {@link #connLock}: it is called from another
     * thread precisely while the worker thread holds that lock inside a blocking
     * {@code execute}. {@link Statement#cancel()} is the one JDBC method
     * documented to be callable from a different thread.
     *
     * @return the number of statements a cancel was issued for
     */
    public int cancel() {
        int n = 0;
        for (Cursor c : cursors.values()) {
            if (c.cancel()) {
                n++;
            }
        }
        return n;
    }

    /**
     * Cancels what one request is running on this session and nothing else, or
     * keeps its {@code EXECUTE} from starting when that is still to come.
     *
     * <p>Takes no lock, as {@link #cancel()} does not.
     *
     * @param request the request, as its {@code EXECUTE} named it
     * @return the number of statements a cancel was issued for
     */
    public int cancel(long request) {
        // Noted before the cursors are looked at: an EXECUTE registers its
        // cursor first and looks here second, so one of the two sees the other.
        canceledRequests.add(request);
        int n = 0;
        for (Cursor c : cursors.values()) {
            if (c.request() == request && c.cancelRunning()) {
                n++;
            }
        }
        return n;
    }

    /** Closes every cursor, the connection, the keep-alive timer and the loader lease. */
    @Override
    public void close() {
        closed = true;
        // First, and deliberately before any lock is taken: a job worker is
        // holding the connection lock inside a streaming statement, and only a
        // statement cancel will make it let go. Closing the session behind a
        // running extract would otherwise block here until the extract finished.
        Jobs.cancelAll(this);
        if (keepAliveExec != null) {
            try {
                keepAliveExec.shutdownNow();
            } catch (Exception e) {
                LOG.log(Level.WARNING, "cannot stop keep-alive scheduler", e);
            }
        }
        for (Cursor c : cursors.values()) {
            c.closeQuietly();
        }
        cursors.clear();
        try {
            connLock.lock();
            try {
                shutDown(conn, unusableReason != null);
            } finally {
                connLock.unlock();
            }
        } finally {
            Dialect.detach(conn);
            lease.release();
        }
    }

    /** Runs a driver's abort work on a thread of its own, which nothing waits for. */
    private static final Executor ABORT_EXECUTOR = task -> {
        Thread t = new Thread(task, "rudbman-abort");
        t.setDaemon(true);
        t.start();
    };

    /**
     * Ends {@code conn} without letting the driver decide what becomes of an open
     * transaction.
     *
     * <p>JDBC leaves a transaction still open at {@link Connection#close()} to the
     * driver, and Oracle's commits it. So a connection with auto-commit off is
     * rolled back first - quietly, because a close is not the place to report
     * work that was never committed. A connection marked unusable is one whose
     * rollback already failed, so whatever it holds is of uncertain outcome:
     * it is {@linkplain Connection#abort aborted}, which ends it without a
     * commit, and only closed after one more rollback if the driver cannot abort
     * (a pre-JDBC 4.1 driver, or one that refuses).
     *
     * @param conn     the connection to end; the caller holds the connection lock
     * @param unusable whether the session was marked unusable
     */
    static void shutDown(Connection conn, boolean unusable) {
        if (unusable) {
            try {
                conn.abort(ABORT_EXECUTOR);
                return;
            } catch (SQLException | RuntimeException | AbstractMethodError e) {
                LOG.log(Level.WARNING, "cannot abort connection; closing it instead", e);
            }
        }
        try {
            if (!conn.getAutoCommit()) {
                conn.rollback();
            }
        } catch (SQLException | RuntimeException e) {
            LOG.log(Level.WARNING, "cannot roll back before closing the connection", e);
        }
        try {
            conn.close();
        } catch (SQLException e) {
            LOG.log(Level.WARNING, "cannot close connection", e);
        }
    }

    /** @return whether {@link #close()} has been called. */
    public boolean isClosed() {
        return closed || unusableReason != null;
    }
}
