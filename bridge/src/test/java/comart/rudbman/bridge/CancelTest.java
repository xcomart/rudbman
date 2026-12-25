package comart.rudbman.bridge;

import com.google.gson.JsonObject;
import comart.rudbman.bridge.support.H2;
import comart.rudbman.bridge.support.Resp;
import org.junit.jupiter.api.Test;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

/**
 * CANCEL while a statement is running.
 *
 * <p>This is the one operation that arrives on a thread other than the session
 * worker, and the one that must not take the connection lock: the worker is
 * holding it inside the very statement being canceled.
 */
class CancelTest {

    /**
     * A cross join of two ranges. H2 checks its cancellation flag between rows,
     * and 4x10^10 iterations leave a wide enough window that the test is not
     * racing the query.
     */
    private static final String LONG_QUERY =
            "select count(*) from system_range(1, 200000) a, system_range(1, 200000) b "
                    + "where a.x <> b.x";

    @Test
    void cancelInterruptsARunningStatement() throws Exception {
        long session = H2.open(H2.freshUrl());
        CountDownLatch started = new CountDownLatch(1);
        CountDownLatch done = new CountDownLatch(1);
        AtomicReference<Resp> result = new AtomicReference<>();

        Thread worker = new Thread(() -> {
            started.countDown();
            result.set(H2.query(session, LONG_QUERY));
            done.countDown();
        }, "rudbman-test-worker");
        worker.setDaemon(true);
        worker.start();

        assertTrue(started.await(5, TimeUnit.SECONDS));

        // The statement has to reach the driver before cancel can bite, and
        // there is no way to observe that from outside, so keep asking.
        boolean finished = false;
        for (int i = 0; i < 150 && !finished; i++) {
            Thread.sleep(100);
            H2.call(Ops.CANCEL, session, 0, null).assertOk();
            finished = done.await(100, TimeUnit.MILLISECONDS);
        }
        assertTrue(finished, "the canceled statement never returned");

        Resp r = result.get();
        assertNotNull(r);
        assertFalse(r.ok, "a canceled statement must come back as an error envelope");
        JsonObject err = r.error();
        assertEquals("sql", err.get("kind").getAsString());
        assertNotNull(err.get("sql_state"));
        assertFalse(err.get("sql_state").isJsonNull(),
                "a canceled statement still carries a SQLSTATE: " + err);

        H2.close(session);
    }

    @Test
    void aRequestIsCanceledWithoutTouchingTheOthers() throws Exception {
        long session = H2.open(H2.freshUrl());
        AtomicReference<Resp> result = new AtomicReference<>();
        Thread worker = new Thread(() -> result.set(execute(session, 1, LONG_QUERY)), "rudbman-test-worker");
        worker.setDaemon(true);
        worker.start();

        // Long enough for the statement to be running, by what the test above
        // needs; and a cancel for another request finds nothing, however often.
        for (int i = 0; i < 10; i++) {
            Thread.sleep(100);
            assertEquals(0, cancel(session, 2));
        }
        assertTrue(worker.isAlive(), "a cancel for request 2 ended request 1");
        for (int i = 0; i < 150 && worker.isAlive(); i++) {
            cancel(session, 1);
            worker.join(100);
        }
        assertFalse(worker.isAlive(), "the canceled statement never returned");
        assertFalse(result.get().ok);
        H2.close(session);
    }

    @Test
    void aCancelThatArrivesFirstKeepsTheStatementFromStarting() {
        long session = H2.open(H2.freshUrl());
        H2.exec(session, "create table t(id int)");

        assertEquals(0, cancel(session, 7));
        Resp refused = execute(session, 7, "insert into t values (1)");
        assertFalse(refused.ok, "the canceled statement ran");
        assertEquals("interrupted", refused.error().get("kind").getAsString());

        // Remembered for that one request, not held against the next.
        execute(session, 8, "insert into t values (2)").assertOk();
        assertEquals(1, H2.query(session, "update t set id = 3").json().get("update_count").getAsInt());
        H2.close(session);
    }

    /** A job holds the connection lock for as long as its table takes. */
    @Test
    void aStatementWaitingForTheConnectionIsCanceledWhileItWaits() throws Exception {
        long session = H2.open(H2.freshUrl());
        H2.exec(session, "create table t(id int)");
        AtomicReference<Resp> result = new AtomicReference<>();
        Thread worker = new Thread(() -> result.set(execute(session, 1, "insert into t values (1)")),
                "rudbman-test-worker");
        worker.setDaemon(true);

        Session s = Registry.session(session);
        s.lock();
        try {
            worker.start();
            Thread.sleep(200);
            cancel(session, 1);
            worker.join(5_000);
            assertFalse(worker.isAlive(), "the canceled statement still waits");
        } finally {
            s.unlock();
        }
        assertEquals("interrupted", result.get().error().get("kind").getAsString());
        assertEquals(0, H2.query(session, "update t set id = 3").json().get("update_count").getAsInt());
        H2.close(session);
    }

    /** Runs a statement for a request. */
    private static Resp execute(long session, long request, String sql) {
        JsonObject req = new JsonObject();
        req.addProperty("sql", sql);
        return H2.call(Ops.EXECUTE, session, request, req);
    }

    /** Cancels a request, and answers how many statements that reached. */
    private static int cancel(long session, long request) {
        return H2.call(Ops.CANCEL, session, request, null).json().get("canceled").getAsInt();
    }

    @Test
    void cancelOnAnIdleSessionIsHarmless() {
        long session = H2.open(H2.freshUrl());
        JsonObject o = H2.call(Ops.CANCEL, session, 0, null).json();
        assertEquals(0, o.get("canceled").getAsInt());
        assertTrue(H2.call(Ops.PING, session, 0, null).json().get("ok").getAsBoolean());
        H2.close(session);
    }
}
