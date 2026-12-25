//! Sessions, cursors and the worker thread behind each connection
//! (architecture document, §4.2).
//!
//! # One thread per connection
//!
//! A JDBC `Connection` is not thread safe, and no amount of locking in the
//! bridge makes it so. The structural answer is here: every session owns one
//! worker thread, that thread attaches to the JVM once and stays attached, and
//! every command for that connection is handed to it and executed in order.
//! Two callers can hold a [`Session`] and neither can interleave with the other.
//!
//! Staying attached is not an optimization detail. Attaching per command makes
//! the JVM build a thread structure every time, and the fetch path runs once
//! per screenful of scrolling.
//!
//! # Except cancellation
//!
//! [`Session::cancel`] deliberately does **not** go through the queue. It is
//! called precisely when the worker is blocked inside the statement it is meant
//! to interrupt, so queueing it behind that statement would mean waiting for
//! the thing being canceled. It attaches the calling thread for the duration
//! of the call and detaches again — expensive, and rare.
//!
//! [`Canceller`] is the `Send + Sync` handle for that. It reaches every
//! statement of the session, which is right for a caller that has the session to
//! itself. One that shares it runs its statements under a [`CancelToken`]
//! instead ([`Session::execute_with`]), which stops those and no others — also
//! the one still waiting behind another caller's statement, which then never
//! starts. [`Job::cancel`] takes the same path and for the same reason: the
//! worker may be blocked in a statement that is waiting for the connection lock
//! the job holds.
//!
//! # Jobs run beside the worker, not on it
//!
//! A [`Job`] is started through the queue and polled through the queue, but the
//! work itself runs on a thread inside the bridge and takes the session's
//! connection lock per phase. An `EXECUTE` issued while a job is streaming a
//! table therefore waits for that table — the second session is the answer,
//! not a second worker.
//!
//! # Panics stay inside
//!
//! Every JNI call runs inside `catch_unwind`. A panic there kills the session —
//! the worker stops and every later command answers [`Error::WorkerGone`] — but
//! it does not unwind into the JVM and does not take the process with it.
//!
//! # This crate does not know gpui
//!
//! Every method here blocks. Binding them to a UI thread — `background_spawn`,
//! a channel, whatever the application prefers — is `rudbman-app`'s job, and
//! keeping that out of here is what makes this layer testable without a window
//! (architecture document, §3.1).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use parking_lot::{Mutex, MutexGuard};
use serde::Deserialize;

use crate::codec::Batch;
use crate::error::{BridgeErrorKind, Error, Result};
use crate::jvm::Jvm;
use crate::protocol::{Op, parse_json, take_payload};
use crate::response::{
    Canceled, ColumnInfo, DdlResult, DescribeResult, ExecuteResult, JobProgress, Ping, SessionInfo,
};
use crate::spec::{
    BackupSpec, ConnectionSpec, DdlSource, DescribeRequest, ExtractSpec, ObjectKind, StatementSpec,
    TransferSpec,
};

/// The `OPEN_SESSION` response body.
#[derive(Deserialize)]
struct Opened {
    session: i64,
}

/// The `JOB_START` response body.
#[derive(Deserialize)]
struct Started {
    job: i64,
}

/// The `JOB_CANCEL` response body.
///
/// Not [`Canceled`], which counts statements: a job either was still running
/// or was not.
#[derive(Deserialize)]
struct JobCanceled {
    /// Older bridge JARs spell the key the British way.
    #[serde(alias = "cancelled")]
    canceled: bool,
}

/// One JDBC connection, its worker thread, and everything that runs on it.
///
/// Dropping a session closes it. Prefer [`Session::close`] when the failure
/// matters: `Drop` can only log.
pub struct Session {
    jvm: &'static Jvm,
    worker: Arc<Worker>,
    handle: i64,
    closed: bool,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("handle", &self.handle)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Session {
    /// Opens a connection and starts its worker thread.
    ///
    /// Blocks until the driver has connected or refused.
    pub fn open(jvm: &'static Jvm, spec: &ConnectionSpec) -> Result<Session> {
        // The spec's Debug is the masked one; this line must stay loggable.
        log::debug!("opening a session: {spec:?}");

        let worker = Worker::start(jvm)?;
        let request = serde_json::to_vec(spec)?;
        let opened: Opened = match worker
            .call(Op::OpenSession, 0, 0, Some(request))
            .and_then(take_payload)
            .and_then(|payload| parse_json(&payload))
        {
            Ok(opened) => opened,
            Err(error) => {
                // No connection means no session to close, but the thread is
                // already running and would otherwise be left behind.
                worker.shutdown();
                return Err(error);
            }
        };

        Ok(Session {
            jvm,
            worker,
            handle: opened.session,
            closed: false,
        })
    }

    /// The bridge-side session handle.
    pub fn handle(&self) -> i64 {
        self.handle
    }

    /// Checks that the connection is alive.
    pub fn ping(&self) -> Result<Ping> {
        self.json_call(Op::Ping, self.handle, 0, None)
    }

    /// Product, driver and capability facts about this connection.
    pub fn info(&self) -> Result<SessionInfo> {
        self.json_call(Op::SessionInfo, self.handle, 0, None)
    }

    /// Runs a metadata query.
    ///
    /// Every kind but `ddl` comes back here as `{kind, items[]}`. `ddl` answers
    /// a document instead and has [`Session::describe_ddl`] to itself; asking
    /// for it through this method fails with a protocol error rather than
    /// half-parsing.
    pub fn describe(&self, request: &DescribeRequest) -> Result<DescribeResult> {
        let body = serde_json::to_vec(request)?;
        self.json_call(Op::Describe, self.handle, 0, Some(body))
    }

    /// Reads one table's `CREATE` statement.
    ///
    /// `catalog` and `schema` are exact names, `None` meaning "wherever the
    /// connection is pointed"; `table` is exact and required.
    ///
    /// [`DdlSource`] picks the layer, and [`DdlResult::source`] reports which
    /// one actually answered — with [`DdlSource::Auto`] a server that has no
    /// native path, or refuses it, silently yields reconstructed text, and the
    /// UI should say so.
    ///
    /// # Errors
    ///
    /// * [`DdlSource::Native`] against a product with no native path is a `sql`
    ///   error suggesting `metadata`, not a fallback.
    /// * An unknown table is whatever the driver says — usually a `sql` error of
    ///   class `42`, and on some drivers an empty `CREATE TABLE` shell, because
    ///   `getColumns` for a table that does not exist is an empty result rather
    ///   than a failure.
    pub fn describe_ddl(
        &self,
        catalog: Option<&str>,
        schema: Option<&str>,
        table: &str,
        source: DdlSource,
    ) -> Result<DdlResult> {
        let mut request = DescribeRequest::new("ddl").with_table(table);
        request.catalog = catalog.map(str::to_string);
        request.schema = schema.map(str::to_string);
        request.source = Some(source);
        let body = serde_json::to_vec(&request)?;
        self.json_call(Op::Describe, self.handle, 0, Some(body))
    }

    /// Reads one object's `CREATE` statement, whatever kind it is.
    ///
    /// The same shape as [`Session::describe_ddl`], which is this with
    /// [`ObjectKind::Table`]. `name` is exact and required. What each kind
    /// answers with:
    ///
    /// * a **view**: the server's own text where it keeps one, otherwise a
    ///   `CREATE VIEW` around `INFORMATION_SCHEMA.VIEWS.VIEW_DEFINITION`
    ///   (`metadata`) — never the `CREATE TABLE` its column list would rebuild
    ///   into;
    /// * a **sequence**: the server's own text, or a `CREATE SEQUENCE` rebuilt
    ///   from the sequence catalog, which holds every option a sequence has
    ///   and so says `catalog` rather than `metadata`;
    /// * a **trigger**: the server's own text, or one rebuilt from
    ///   `INFORMATION_SCHEMA.TRIGGERS` (`metadata`);
    /// * a **routine**: `SHOW CREATE PROCEDURE`, `pg_get_functiondef`,
    ///   `ALL_SOURCE` and their kin, or `INFORMATION_SCHEMA.ROUTINES` under a
    ///   header rebuilt from the parameter list (`metadata`); an overloaded name
    ///   answers every overload, one statement each.
    ///
    /// # Errors
    ///
    /// A `sql` error when no layer has text to show: an account that may run a
    /// routine but not read it gets this on MySQL, and so does a routine bound
    /// to an external method, such as an H2 alias asked for through
    /// [`DdlSource::Metadata`].
    pub fn describe_object_ddl(
        &self,
        catalog: Option<&str>,
        schema: Option<&str>,
        name: &str,
        kind: ObjectKind,
        source: DdlSource,
    ) -> Result<DdlResult> {
        if kind == ObjectKind::Table {
            return self.describe_ddl(catalog, schema, name, source);
        }
        let mut request = DescribeRequest::new("ddl").with_name(name);
        request.catalog = catalog.map(str::to_string);
        request.schema = schema.map(str::to_string);
        request.source = Some(source);
        request.object = Some(kind);
        let body = serde_json::to_vec(&request)?;
        self.json_call(Op::Describe, self.handle, 0, Some(body))
    }

    /// Executes a statement and returns its cursor.
    ///
    /// A cursor comes back even for an `UPDATE` that produced only a row count,
    /// so that [`Cursor::more_results`] always has something to advance and
    /// [`Cursor::close`] always has something to close.
    pub fn execute(&self, statement: &StatementSpec) -> Result<Cursor> {
        self.execute_with(statement, None)
    }

    /// [`Session::execute`], under a token that can stop it and what is then
    /// read from its cursor; see [`CancelToken`].
    ///
    /// # Errors
    ///
    /// [`Error::Canceled`] when the token was stopped before the statement
    /// started. One stopped while it ran ends in whatever the driver throws.
    pub fn execute_with(
        &self,
        statement: &StatementSpec,
        token: Option<&CancelToken>,
    ) -> Result<Cursor> {
        let body = serde_json::to_vec(statement)?;
        let request = token.map_or(0, |token| token.request);
        let response =
            self.worker
                .call_under(token, Op::Execute, self.handle, request, Some(body))?;
        let result: ExecuteResult = match take_payload(response) {
            Ok(payload) => parse_json(&payload)?,
            // The bridge's half of the same refusal: the cancel arrived after
            // the call had left here and before the statement started.
            Err(Error::Bridge(error))
                if error.kind == BridgeErrorKind::Interrupted
                    && token.is_some_and(CancelToken::is_stopped) =>
            {
                return Err(Error::Canceled);
            }
            Err(error) => return Err(error),
        };
        Ok(Cursor {
            worker: Arc::clone(&self.worker),
            handle: result.cursor,
            result,
            token: token.cloned(),
            closed: false,
        })
    }

    /// Starts a script extraction and returns its handle.
    ///
    /// The work runs on a thread of the bridge's own, not on this session's
    /// worker, so this call returns as soon as the specification has been
    /// accepted. Watch it with [`Job::poll`].
    ///
    /// **The job holds this session's connection lock while it streams a
    /// table.** An [`execute`](Session::execute) on the same session blocks for
    /// that stretch, which is why a UI that has to keep querying during a long
    /// extraction opens a second session.
    ///
    /// # Errors
    ///
    /// A malformed specification — no objects, no output path, a charset the
    /// JVM does not know, a `where` with more than one object, neither DDL nor
    /// data — fails **here**, as a `protocol` error envelope, rather than
    /// becoming a job that fails on its first poll. Nothing is validated on the
    /// Rust side: the bridge is the single authority on what a malformed
    /// request is.
    pub fn start_job(&self, spec: &ExtractSpec) -> Result<Job> {
        self.start_job_body(serde_json::to_vec(spec)?)
    }

    /// Starts a DB-to-DB transfer and returns its handle.
    ///
    /// **Called on the source session**; the target is named by handle inside
    /// the spec. Rows go source `ResultSet` → target `PreparedStatement` inside
    /// the JVM, so none of them reaches this process — see [`TransferSpec`].
    ///
    /// **Both sessions are locked for the whole stream**, taken in ascending
    /// [`Session::handle`] order. An [`execute`](Session::execute) on either
    /// one waits until the job ends, which is why a UI that has to keep
    /// querying during a transfer opens another session. Transferring a session
    /// into itself is allowed; the bridge's lock is reentrant.
    ///
    /// Closing either session cancels the job first — a job answers "do I use
    /// this session?" for both ends, or closing the target would wait forever.
    ///
    /// # Errors
    ///
    /// Fails **here**, as a `protocol` error envelope, for what can be judged
    /// without running anything: an unknown
    /// [`target_session`](TransferSpec::target_session),
    /// [`TransferMode::Upsert`](crate::TransferMode::Upsert) against a target
    /// with no primary key or a product with no portable upsert, a malformed
    /// spec. What depends on the source result set — a
    /// [`ColumnMapping::from`](crate::ColumnMapping::from) the query does not
    /// return — cannot be known until the query runs and arrives instead as an
    /// early [`JobState::Failed`](crate::JobState::Failed).
    pub fn start_transfer(&self, spec: &TransferSpec) -> Result<Job> {
        self.start_job_body(serde_json::to_vec(spec)?)
    }

    /// Starts a backup of a whole schema and returns its handle.
    ///
    /// An extraction with no object list: the bridge enumerates the scope's
    /// `TABLE`-typed tables by name and writes them through the same core. The
    /// locking, phases and cancellation are [`start_job`](Session::start_job)'s
    /// exactly — including that a cancel or a failure leaves the output path as
    /// it was.
    ///
    /// # Errors
    ///
    /// A malformed specification — no output path, a charset the JVM does not
    /// know, neither DDL nor data — fails here rather than becoming a job that
    /// fails on its first poll. A scope that turns out to hold no table at all
    /// is not malformed; it is a backup of nothing.
    pub fn start_backup(&self, spec: &BackupSpec) -> Result<Job> {
        self.start_job_body(serde_json::to_vec(spec)?)
    }

    /// The shared half of the three `JOB_START` calls.
    ///
    /// The kind is inside the body, so every job kind takes the same path: the
    /// session handle, the serialized spec, and a `{job}` back.
    fn start_job_body(&self, body: Vec<u8>) -> Result<Job> {
        let started: Started = self.json_call(Op::JobStart, self.handle, 0, Some(body))?;
        Ok(Job {
            jvm: self.jvm,
            worker: Arc::clone(&self.worker),
            handle: started.job,
            terminal: false,
        })
    }

    /// Turns auto-commit on or off.
    pub fn set_auto_commit(&self, on: bool) -> Result<()> {
        self.unit_call(Op::SetAutoCommit, self.handle, i64::from(on))
    }

    /// Commits the open transaction.
    pub fn commit(&self) -> Result<()> {
        self.unit_call(Op::Commit, self.handle, 0)
    }

    /// Rolls the open transaction back.
    pub fn rollback(&self) -> Result<()> {
        self.unit_call(Op::Rollback, self.handle, 0)
    }

    /// Cancels whatever is running on this connection.
    ///
    /// Returns how many statements a cancel was issued for; zero on an idle
    /// session, which is not an error. Runs on the calling thread rather than
    /// on the worker — see the module documentation.
    pub fn cancel(&self) -> Result<u32> {
        self.canceller().cancel()
    }

    /// A token for one caller's own statements on this session.
    pub fn cancel_token(&self) -> CancelToken {
        // Unique in the process, and so in the bridge, which runs in it: a
        // cancel that arrives late names a request that is never sent again.
        static NEXT_REQUEST: AtomicI64 = AtomicI64::new(1);
        CancelToken {
            jvm: self.jvm,
            session: self.handle,
            request: NEXT_REQUEST.fetch_add(1, Ordering::Relaxed),
            state: Arc::default(),
        }
    }

    /// A handle that can cancel this session from any thread.
    pub fn canceller(&self) -> Canceller {
        Canceller {
            jvm: self.jvm,
            session: self.handle,
        }
    }

    /// Calls an operation this crate does not model yet.
    ///
    /// An escape hatch for protocol extensions. Goes through the worker like
    /// every other command, so it stays serialized against the connection.
    /// Prefer typed methods such as [`Cursor::read_lob`] where available.
    pub fn call_raw(
        &self,
        op: Op,
        handle: i64,
        arg: i64,
        request: Option<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        take_payload(self.worker.call(op, handle, arg, request)?)
    }

    /// Closes the connection and stops the worker thread.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let result = self.unit_call(Op::CloseSession, self.handle, 0);
        self.worker.shutdown();
        result
    }

    /// Runs an operation whose response is JSON.
    fn json_call<T: serde::de::DeserializeOwned>(
        &self,
        op: Op,
        handle: i64,
        arg: i64,
        request: Option<Vec<u8>>,
    ) -> Result<T> {
        let payload = take_payload(self.worker.call(op, handle, arg, request)?)?;
        parse_json(&payload)
    }

    /// Runs an operation with no response body.
    fn unit_call(&self, op: Op, handle: i64, arg: i64) -> Result<()> {
        take_payload(self.worker.call(op, handle, arg, None)?).map(|_| ())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Err(error) = self.close_inner() {
            log::warn!("closing session {} failed: {error}", self.handle);
        }
    }
}

/// Cancels everything a session is running from another thread.
///
/// Cheap to clone and safe to keep: a stale handle is reported as a stale
/// handle, because the bridge never reuses one.
#[derive(Clone, Debug)]
pub struct Canceller {
    jvm: &'static Jvm,
    session: i64,
}

impl Canceller {
    /// Issues the cancel. Returns how many statements it reached.
    pub fn cancel(&self) -> Result<u32> {
        let response = self.jvm.call_detached(Op::Cancel, self.session, 0, None)?;
        let payload = take_payload(response)?;
        let canceled: Canceled = parse_json(&payload)?;
        Ok(canceled.canceled)
    }

    /// The session this handle cancels.
    pub fn session(&self) -> i64 {
        self.session
    }
}

/// How many times [`CancelToken::cancel`] asks, and how long it waits between
/// two: the driver may not have entered the statement yet when the first arrives,
/// and a cancel that comes too early cancels nothing.
const CANCEL_ATTEMPTS: u32 = 20;
const CANCEL_RETRY: Duration = Duration::from_millis(100);

/// Cancels the statements one caller runs on a session it shares, and no others.
///
/// Every statement run with it ([`Session::execute_with`]) and every read from
/// their cursors belongs to it. Once stopped it stays stopped: nothing that has
/// not started yet does, whether it waits behind another caller's statement or
/// has not been sent at all. So a token is for one run, one statement at a time,
/// and the next run takes a new one ([`Session::cancel_token`]).
///
/// Cheap to clone; the clones are the same token.
#[derive(Clone, Debug)]
pub struct CancelToken {
    jvm: &'static Jvm,
    session: i64,
    /// What the bridge knows this token's calls by. Never zero, which is "no
    /// request" on the wire.
    request: i64,
    state: Arc<Mutex<TokenState>>,
}

/// Where the calls of a [`CancelToken`] stand.
#[derive(Debug, Default)]
struct TokenState {
    /// Whether nothing more may start.
    stopped: bool,
    /// Whether the bridge has one of its calls.
    in_flight: bool,
}

impl CancelToken {
    /// Keeps anything more from starting under this token, without interrupting
    /// what already has. Does not block.
    pub fn stop(&self) {
        self.state.lock().stopped = true;
    }

    /// Whether the token has been stopped.
    pub fn is_stopped(&self) -> bool {
        self.state.lock().stopped
    }

    /// Stops the token and interrupts its statement in flight, if there is one.
    ///
    /// Returns whether a cancel reached a statement; `false` when none was
    /// running, which is not an error. Blocks for as long as the driver takes to
    /// let go, two seconds at most.
    pub fn cancel(&self) -> Result<bool> {
        self.stop();
        let mut reached = false;
        for _ in 0..CANCEL_ATTEMPTS {
            // Only while one of its calls is out: what the session runs after
            // that is somebody else's.
            if !self.state.lock().in_flight {
                break;
            }
            let response = self
                .jvm
                .call_detached(Op::Cancel, self.session, self.request, None)?;
            let canceled: Canceled = parse_json(&take_payload(response)?)?;
            reached |= canceled.canceled > 0;
            std::thread::sleep(CANCEL_RETRY);
        }
        Ok(reached)
    }

    /// Marks a call as sent, unless the token has been stopped.
    fn begin(&self) -> Result<()> {
        let mut state = self.state.lock();
        if state.stopped {
            return Err(Error::Canceled);
        }
        state.in_flight = true;
        Ok(())
    }

    /// Marks the call [`CancelToken::begin`] let through as answered.
    fn end(&self) {
        self.state.lock().in_flight = false;
    }
}

/// One executed statement: its result metadata and its rows.
///
/// A cursor runs on the session's worker thread and does not keep the session
/// alive: once the session is closed, every call here answers
/// [`Error::WorkerGone`], which is the same answer the bridge would give for a
/// handle whose connection is gone.
///
/// Dropping a cursor closes it. Prefer [`Cursor::close`] when the failure
/// matters.
pub struct Cursor {
    worker: Arc<Worker>,
    handle: i64,
    result: ExecuteResult,
    /// What the statement was run under, for as long as reading from it is part
    /// of the same run; see [`Cursor::detach`].
    token: Option<CancelToken>,
    closed: bool,
}

impl std::fmt::Debug for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cursor")
            .field("handle", &self.handle)
            .field("columns", &self.result.columns.len())
            .field("update_count", &self.result.update_count)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Cursor {
    /// The bridge-side cursor handle.
    pub fn handle(&self) -> i64 {
        self.handle
    }

    /// The current result's metadata.
    ///
    /// Replaced by [`Cursor::more_results`] when the statement produced several
    /// results.
    pub fn result(&self) -> &ExecuteResult {
        &self.result
    }

    /// The current result's columns.
    pub fn columns(&self) -> &[ColumnInfo] {
        &self.result.columns
    }

    /// Takes the cursor out of the [`CancelToken`] it was executed with.
    ///
    /// For a cursor that is kept once the run it came from is over: what is read
    /// from it later is not that run's, and a cancel pressed just as the run
    /// ended must not refuse it.
    pub fn detach(&mut self) {
        self.token = None;
    }

    /// Reads the next batch of rows.
    ///
    /// `max_rows` is the row limit; `0` asks the bridge for its default of 500.
    ///
    /// A batch that fills the limit exactly does **not** carry the last-batch
    /// flag — the driver had not run out of rows yet, and there is no way to
    /// find out without asking. Keep fetching until
    /// [`Batch::is_last`](crate::Batch::is_last).
    pub fn fetch(&self, max_rows: u32) -> Result<Batch> {
        let payload = take_payload(self.worker.call_under(
            self.token.as_ref(),
            Op::Fetch,
            self.handle,
            i64::from(max_rows),
            None,
        )?)?;
        Ok(Batch::decode(&payload)?)
    }

    /// Reads up to 1 MiB from a LOB in the current result. Offsets are bytes;
    /// CLOB chunks contain UTF-8 and may split a character. An empty chunk is EOF.
    pub fn read_lob(&self, id: u64, offset: u64, length: u32) -> Result<Vec<u8>> {
        if length == 0 || length > 1024 * 1024 || offset > i64::MAX as u64 || id > i64::MAX as u64 {
            return Err(Error::Protocol("invalid LOB read range".into()));
        }
        let request = serde_json::to_vec(&serde_json::json!({
            "id": id, "offset": offset, "length": length
        }))?;
        let bytes = take_payload(
            self.worker
                .call(Op::LobRead, self.handle, 0, Some(request))?,
        )?;
        if bytes.len() > length as usize {
            return Err(Error::Protocol("LOB chunk exceeds requested length".into()));
        }
        Ok(bytes)
    }

    /// Copies a LOB to a private local snapshot before the cursor advances or
    /// closes. Uses bounded buffers even for values larger than available memory.
    pub fn cache_lob(&self, id: u64, binary: bool) -> Result<crate::LobFile> {
        struct Chunks<'a> {
            cursor: &'a Cursor,
            id: u64,
            offset: u64,
        }
        impl std::io::Read for Chunks<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if buffer.is_empty() {
                    return Ok(0);
                }
                let bytes = self
                    .cursor
                    .read_lob(self.id, self.offset, buffer.len().min(1024 * 1024) as u32)
                    .map_err(std::io::Error::other)?;
                buffer[..bytes.len()].copy_from_slice(&bytes);
                self.offset += bytes.len() as u64;
                Ok(bytes.len())
            }
        }
        Ok(crate::LobFile::from_reader(
            Chunks {
                cursor: self,
                id,
                offset: 0,
            },
            binary,
        )?)
    }

    /// Advances to the statement's next result.
    ///
    /// Returns the new result's metadata, which also replaces
    /// [`Cursor::result`]. Keep calling until
    /// [`ExecuteResult::is_exhausted`] holds: `may_have_more` is a hint, and a
    /// single reading of it proves nothing.
    pub fn more_results(&mut self) -> Result<&ExecuteResult> {
        let payload = take_payload(self.worker.call_under(
            self.token.as_ref(),
            Op::MoreResults,
            self.handle,
            0,
            None,
        )?)?;
        self.result = parse_json(&payload)?;
        Ok(&self.result)
    }

    /// Closes the cursor and its statement.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        take_payload(self.worker.call(Op::CloseCursor, self.handle, 0, None)?).map(|_| ())
    }
}

impl Drop for Cursor {
    fn drop(&mut self) {
        if let Err(error) = self.close_inner() {
            log::debug!("closing cursor {} failed: {error}", self.handle);
        }
    }
}

/// One long-running operation inside the bridge: a script extraction, a backup
/// or a DB-to-DB transfer (architecture document, §6).
///
/// A job runs on a thread of the bridge's own and does its work where the rows
/// already are — writing a file, or feeding another connection's
/// `PreparedStatement`. Nothing of it crosses the JNI boundary except a handle
/// and, per poll, a [`JobProgress`].
///
/// # The terminal reading retires the handle
///
/// The first [`poll`](Job::poll) that answers a terminal state unregisters the
/// job **inside that call**. Polling again is a `protocol` error, and this type
/// does not hide it: the loop belongs to the caller, and quietly repeating the
/// last answer would let a poller spin forever on a job that is long gone.
///
/// ```no_run
/// # fn main() -> anyhow::Result<()> {
/// # let session: rudbman_jdbc::Session = unimplemented!();
/// # let spec: rudbman_jdbc::ExtractSpec = unimplemented!();
/// let mut job = session.start_job(&spec)?;
/// let progress = loop {
///     let progress = job.poll()?;
///     if progress.is_terminal() {
///         break progress;
///     }
///     std::thread::sleep(std::time::Duration::from_millis(200));
/// };
/// # Ok(())
/// # }
/// ```
///
/// # Threads
///
/// [`Job::poll`] goes through the session's worker, like every other command.
/// [`Job::cancel`] does not, for the same reason [`Canceller`] does not: the
/// worker may be blocked in a statement waiting for the connection lock the job
/// itself is holding, and queueing the cancel behind that would deliver it
/// after the work it was meant to stop.
///
/// Dropping a job that never reported a terminal state cancels it and takes one
/// reading, so the bridge-side handle is released. That is best effort — a job
/// that has not noticed the cancel yet is still registered when the poll
/// returns — and the real backstop is closing the session, which cancels and
/// forgets every job of its own.
pub struct Job {
    jvm: &'static Jvm,
    worker: Arc<Worker>,
    handle: i64,
    /// Whether a terminal reading has already been taken, which is exactly when
    /// the bridge-side handle stopped existing.
    terminal: bool,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Job")
            .field("handle", &self.handle)
            .field("terminal", &self.terminal)
            .finish()
    }
}

impl Job {
    /// The bridge-side job handle.
    pub fn handle(&self) -> i64 {
        self.handle
    }

    /// Whether a terminal reading has already been taken.
    ///
    /// Once this is true the handle no longer exists inside the bridge, so
    /// [`Job::poll`] can only fail and [`Job::cancel`] has nothing to cancel.
    pub fn is_terminal(&self) -> bool {
        self.terminal
    }

    /// Takes one reading.
    ///
    /// Two hundred milliseconds is the interval the architecture document
    /// suggests; the call is cheap — it reads a handful of volatile counters —
    /// but it is still a JNI round trip per progress bar frame.
    ///
    /// # Errors
    ///
    /// After a terminal reading, a `protocol` error: the handle was retired by
    /// the call that reported the end. Stop polling when
    /// [`JobProgress::is_terminal`] holds.
    pub fn poll(&mut self) -> Result<JobProgress> {
        let payload = take_payload(self.worker.call(Op::JobPoll, self.handle, 0, None)?)?;
        let progress: JobProgress = parse_json(&payload)?;
        if progress.is_terminal() {
            // The bridge unregistered the job while answering this very call.
            self.terminal = true;
        }
        Ok(progress)
    }

    /// Asks the job to stop, and returns whether it was still running.
    ///
    /// The cancel sets a flag and interrupts the statement in flight; the job
    /// notices at the next row or phase boundary and ends as
    /// [`JobState::Canceled`](crate::JobState::Canceled) — which a
    /// [`poll`](Job::poll) still has to read. **The output path is left as it
    /// was**: the bridge writes beside it, renames only on success, and deletes
    /// the unfinished file before it reports the cancel.
    ///
    /// `false` once a terminal reading has been taken, without a call: a cancel
    /// button clicked in the same instant the job finished is a race, not a
    /// mistake, and answering "there was nothing left to cancel" is the honest
    /// reading of it. That is deliberately not what [`Job::poll`] does with the
    /// same situation — a poll loop is the caller's own and has to be told to
    /// stop.
    pub fn cancel(&self) -> Result<bool> {
        if self.terminal {
            return Ok(false);
        }
        let response = self
            .jvm
            .call_detached(Op::JobCancel, self.handle, 0, None)?;
        let payload = take_payload(response)?;
        let canceled: JobCanceled = parse_json(&payload)?;
        Ok(canceled.canceled)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.terminal {
            // The handle is already gone; there is nothing to release.
            return;
        }
        if let Err(error) = self.cancel() {
            log::debug!("canceling job {} failed: {error}", self.handle);
        }
        // One reading, to retire the handle if the job has already stopped. It
        // often has not — the worker notices the flag at the next row boundary
        // — and then the handle lives on until the session is closed, which
        // cancels and forgets what is left.
        let _ = self.worker.call(Op::JobPoll, self.handle, 0, None);
    }
}

/// One command for a session worker.
enum Command {
    /// Invoke `Bridge.call` and send the raw response envelope back.
    Call {
        op: Op,
        handle: i64,
        arg: i64,
        request: Option<Vec<u8>>,
        reply: Sender<Result<Vec<u8>>>,
    },
    /// Leave the loop, detach and end the thread.
    Stop,
}

/// How often a command waiting at a worker's door looks whether its token has
/// been stopped.
const DOOR_CHECK: Duration = Duration::from_millis(50);

/// The worker thread of one session.
struct Worker {
    /// `None` once the worker has been told to stop.
    ///
    /// The mutex is what makes an `Arc<Worker>` usable from several threads —
    /// an `mpsc::Sender` is `Send` but not `Sync` — and holding it across the
    /// reply is deliberate: commands for one connection are serialized at the
    /// door rather than piling up in a queue whose depth nobody bounds.
    sender: Mutex<Option<Sender<Command>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    /// Spawns the thread and waits for it to attach to the JVM.
    fn start(jvm: &'static Jvm) -> Result<Arc<Worker>> {
        let (sender, receiver) = channel();
        let (ready_tx, ready_rx) = channel();

        let thread = std::thread::Builder::new()
            .name("rudbman-session".to_string())
            .spawn(move || run(jvm, receiver, ready_tx))
            .map_err(|source| Error::Jni(format!("cannot spawn the session thread: {source}")))?;

        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(Error::WorkerGone),
        }

        Ok(Arc::new(Worker {
            sender: Mutex::new(Some(sender)),
            thread: Mutex::new(Some(thread)),
        }))
    }

    /// Hands one command to the worker and waits for its answer.
    fn call(&self, op: Op, handle: i64, arg: i64, request: Option<Vec<u8>>) -> Result<Vec<u8>> {
        Self::send(&self.sender.lock(), op, handle, arg, request)
    }

    /// [`Worker::call`] for a command that belongs to a token: refused once that
    /// is stopped, also while the command waits at the door for another
    /// caller's to be answered.
    fn call_under(
        &self,
        token: Option<&CancelToken>,
        op: Op,
        handle: i64,
        arg: i64,
        request: Option<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let Some(token) = token else {
            return self.call(op, handle, arg, request);
        };
        let door = loop {
            if token.is_stopped() {
                return Err(Error::Canceled);
            }
            if let Some(door) = self.sender.try_lock_for(DOOR_CHECK) {
                break door;
            }
        };
        token.begin()?;
        let answer = Self::send(&door, op, handle, arg, request);
        token.end();
        answer
    }

    /// Sends one command through the held door and waits for its answer.
    fn send(
        door: &MutexGuard<'_, Option<Sender<Command>>>,
        op: Op,
        handle: i64,
        arg: i64,
        request: Option<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let (reply, answer) = channel();
        let sender = door.as_ref().ok_or(Error::WorkerGone)?;
        sender
            .send(Command::Call {
                op,
                handle,
                arg,
                request,
                reply,
            })
            .map_err(|_| Error::WorkerGone)?;
        // A dropped reply channel means the worker stopped mid-command, which
        // is what a panic in a JNI call looks like from here.
        answer.recv().map_err(|_| Error::WorkerGone)?
    }

    /// Stops the worker and waits for the thread to end.
    fn shutdown(&self) {
        if let Some(sender) = self.sender.lock().take() {
            let _ = sender.send(Command::Stop);
        }
        if let Some(thread) = self.thread.lock().take()
            && thread.join().is_err()
        {
            // `run` catches panics around the JNI calls, so this is only
            // reachable if the thread body itself came apart.
            log::error!("the session worker thread panicked");
        }
    }
}

/// The worker thread body: attach once, then serve the queue until told to stop.
fn run(jvm: &'static Jvm, receiver: Receiver<Command>, ready: Sender<Result<()>>) {
    // The attachment lasts for the whole closure, which is the whole life of
    // the session. `jni` 0.22 has no `AttachCurrentThreadAsDaemon` of its own;
    // it attaches permanently and detaches when the thread ends, and since this
    // process never calls `DestroyJavaVM` — the one thing daemon status changes
    // — the two are equivalent here.
    let attached: Result<()> = jvm.vm().attach_current_thread(|env| {
        if ready.send(Ok(())).is_err() {
            // Nobody is waiting for this worker any more.
            return Ok(());
        }
        while let Ok(command) = receiver.recv() {
            let Command::Call {
                op,
                handle,
                arg,
                request,
                reply,
            } = command
            else {
                break;
            };

            // A panic here must take the session down, not the process
            // (architecture document, §4.2). `AssertUnwindSafe` is honest: the
            // only state that survives the panic is the JVM's, and the session
            // is abandoned right after.
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                jvm.call_attached(env, op, handle, arg, request.as_deref())
            }));

            match outcome {
                Ok(result) => {
                    // A caller that gave up before the answer arrived is normal.
                    let _ = reply.send(result);
                }
                Err(panic) => {
                    let message = panic_message(panic.as_ref());
                    log::error!("session worker panicked in {op:?}: {message}");
                    let _ = reply.send(Err(Error::WorkerPanic(message)));
                    // The connection's state is unknown from here on.
                    break;
                }
            }
        }
        Ok(())
    });

    if let Err(error) = attached {
        log::error!("session worker could not attach to the JVM: {error}");
        let _ = ready.send(Err(error));
    }
}

/// Best effort rendering of a panic payload.
fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else {
        "a panic with no message".to_string()
    }
}
