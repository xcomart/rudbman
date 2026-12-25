//! The query pane: an editor above, its results below, and the pipeline
//! between them.
//!
//! This is the pane the architecture document's §7.1 draws — a SQL editor over
//! a result area, in one leaf of the pane tree — and the whole of what makes
//! rudbman a thing that runs queries rather than a thing that browses metadata.
//!
//! # Two entry points, and the tree keeps its old one
//!
//! * **New query** (`Ctrl`/`Cmd`+`T`, or the menu row) opens an empty pane on
//!   the connection whose tab is showing.
//! * **Query the selected object** (`Ctrl`/`Cmd`+`Enter` with the focus in the
//!   explorer, or the menu row) opens one pre-filled with
//!   `SELECT * FROM <qualified name>`.
//!
//! Double clicking a table in the tree still opens the detail panel it always
//! did. Overloading that gesture would have meant choosing which of the two
//! things a double click means, and there is no answer that is right both for
//! the user who wants the columns and for the user who wants the rows.
//!
//! # One statement at a time, and cancellation goes round the queue
//!
//! A session serializes everything on its own worker thread (architecture
//! document, §4.2), so a fetch, a schema load and a `DESCRIBE` on one
//! connection queue behind each other whether or not this module arranges it.
//! What this module does arrange is that a *second* run is refused while one is
//! in flight: it would queue behind the first and look like a hang.
//!
//! [`rudbman_jdbc::Canceller`] deliberately does not queue — that is the point
//! of it — so the cancel button reaches a statement blocked inside the driver.
//!
//! # Generations
//!
//! Every run takes the next generation number, and every delivery carries the
//! generation it belongs to. A canceled statement's batch can still be in
//! flight when the next run starts, and the number is what stops it landing in
//! the new run's grid. Nothing here relies on a task being dropped in time.
//!
//! # One cursor per statement
//!
//! A script is split into statements first, so each statement gets a cursor of
//! its own and two `SELECT`s are two independently pageable grids. The
//! `MORE_RESULTS` walk — [`advance`], which the data pane shares and which is
//! therefore in [`crate::query_source`] — is what a stored procedure needs, not
//! what a script needs.
//!
//! # A result that can be written back
//!
//! A `SELECT` somebody wrote has no single table behind it in general, but the
//! cases that do are recognizable from metadata the wire already carries, and
//! the architecture document's §7.9 says such a result should be editable.
//! [`source_table`] is that gate, and it is the whole of the judgment: every
//! column that names a source table must name the same one, at least one must,
//! and then — asked of the catalog, not guessed — the table's primary key
//! must be present in the result in full. A column that names no table is a
//! computed one: read-only, but not disqualifying.
//!
//! Everything under the gate is the data pane's, reached rather than copied.
//! The staging buffer and the planner are [`crate::data_edit`]'s and the
//! transaction, the preview and the update-count guard are
//! [`crate::row_apply`]'s. What is written here is the gate, the second round
//! trip that resolves it, and the gestures.
//!
//! Two things this pane does *not* offer, both §7.9's:
//!
//! * **No inserts.** A result carries the columns the user selected, not the
//!   columns the table requires, so a row typed into `SELECT id, name FROM
//!   users` is missing every `NOT NULL` column that was not selected — and a
//!   row that did insert need not satisfy the query's own `WHERE`, so the
//!   re-run would not show it and the apply would look as though it failed.
//!   Inserting is what the data pane on that table is for.
//! * **No edit carried across a re-run.** A sort or a re-run replaces the
//!   source a staged edit is keyed to, so both ask first while anything is
//!   staged.

mod completion;
mod editing;
mod execution;
mod explain;
mod file;
pub(crate) use file::{
    FileStamp, Overwrite, SaveJob, Saved, decode_sql_file, read_sql_file, write_sql_file,
};
mod format;
mod keys;
mod menus;
mod render;
use render::{elapsed_label, preview};
pub use render::{error_lines, note, render_error};
mod results;
mod statements;
mod toolbar;
pub(crate) use keys::{COMMIT_KEY, EXPLAIN_KEY, ROLLBACK_KEY};
pub(crate) use statements::script_refusal;
use statements::source_table;
pub use statements::{is_write_statement, order_by};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Action, AnyElement, App, Axis, Context, Div, DragMoveEvent, Entity, EntityId, EventEmitter,
    FocusHandle, Focusable, Hsla, IntoElement, ParentElement, Pixels, Point, Render, SharedString,
    Styled, Subscription, Window, div, prelude::*, px, relative,
};
use rudbman_core::{AppSettings, ConnectionProfile};
use rudbman_jdbc::{
    BridgeErrorKind, CancelToken, ColumnInfo, Cursor, Error as JdbcError, StatementSpec,
};
use rudbman_sql::{
    Dialect, StatementAccess, ends_transaction, holds_procedural_block, split_statements,
    statement_access,
};
use rugpui::{Button, ButtonVariant, ContextMenu, ResizeHandle, Theme, theme};
use rugpui_editor::editor::{
    Copy, Cut, Find, Paste, Redo, Replace, RunAll, RunSelection, RunStatement, SelectAll,
    ToggleComment, Undo,
};
use rugpui_editor::{EditorEvent, EditorView, RunButtons};
use rugpui_grid::{
    GridEvent, GridRequest, GridSource, GridSourceState, GridView, MenuTarget, RowStatus,
    SortDirection,
};

use crate::SHORTCUT_MODIFIER;
use crate::builder_sql;
use crate::connection::{ConnectError, SessionHandle};
use crate::context_menu::{self, MenuRow};
use crate::data_edit::{
    EditCounts, EditableSource, PlannedStatement, StagedCell, TableSource, plan_apply,
};
use crate::explorer::ConnectionId;
use crate::i18n::ts;
use crate::notice::{Notice, NoticeClock, render_notice};
use crate::query_source::{
    Paged, ROW_LIMIT, RenderedBatch, ResultSource, Step, advance, column_name, key_index, page,
    read_page,
};
use crate::row_apply::{
    ApplyFailure, ApplyProblem, ApplyStop, apply_batch, plan_message, primary_key,
    render_apply_error, render_apply_preview, render_discard_confirm,
};
use crate::sql_highlight::DialectHighlighter;

/// Alias the sort round trip wraps the original statement under.
///
/// A derived table needs a name in most dialects; this one is unlikely enough
/// not to collide with anything the user wrote.
const SORT_ALIAS: &str = "rudbman_sort";

/// Share of the pane the editor gets before anyone drags the divider.
const DEFAULT_EDITOR_SHARE: f32 = 0.45;

/// Smallest share either half of the pane may be dragged to.
const MIN_SHARE: f32 = 0.12;

/// Thickness of the invisible grab strip over the divider, in pixels.
///
/// The strip is what answers the press; the accent bar
/// [`rugpui::ResizeHandle`] fades in inside it is thinner, and is the only part
/// of the divider the eye ever sees. Six pixels is what the workspace gives its
/// own dividers, so every seam in the window is equally easy to hit.
const DIVIDER_GRAB: f32 = 6.;

/// How often the elapsed clock redraws while a statement runs.
const CLOCK_TICK: Duration = Duration::from_millis(100);

/// Longest statement preview the write confirmation shows, in characters.
const PREVIEW_CHARS: usize = 400;

/// The divider between the editor and the results, while it is being dragged.
///
/// Carries the pane it belongs to because gpui delivers drag moves to every
/// ancestor of the element the drag started on, and a pane inside another
/// pane's subtree would otherwise write its neighbor's ratio.
pub struct DraggedQueryDivider(EntityId);

/// A table's three name parts, each `None` where the driver would not say.
///
/// The order is the catalog's own — catalog, schema, table — which is also
/// the order [`crate::row_apply::primary_key`] takes them in.
type TableName = (Option<String>, Option<String>, String);

/// The failure of one run, as the pane draws it.
///
/// Built from the bridge's own envelope (architecture document, §4.5) through
/// [`ConnectError`], which is where the message flattening and the `SQLSTATE`
/// class rule already live.
#[derive(Clone, Debug)]
pub struct QueryError {
    /// The driver's own words, with the first cause appended when there is one.
    pub message: SharedString,
    /// The `SQLSTATE`, exactly as it arrived.
    pub sql_state: Option<SharedString>,
    /// The failure category the bridge assigned.
    pub kind: BridgeErrorKind,
}

impl QueryError {
    /// Wraps whatever came back from the JNI layer.
    pub fn new(error: JdbcError) -> Self {
        if matches!(error, JdbcError::Canceled) {
            // Never sent, so there are no driver's words for it.
            return Self {
                message: ts!("query.hint_canceled"),
                sql_state: None,
                kind: BridgeErrorKind::Interrupted,
            };
        }
        let (sql_state, kind) = match &error {
            JdbcError::Bridge(bridge) => (
                bridge
                    .sql_state
                    .clone()
                    .map(SharedString::from)
                    .filter(|state| !state.is_empty()),
                bridge.kind,
            ),
            _ => (None, BridgeErrorKind::Unknown),
        };
        // `ConnectError::message` is the flattening that already exists: the
        // envelope's `Display` plus the first cause, and never the Java stack.
        let message = ConnectError::from(error).message();
        Self {
            message: message.into(),
            sql_state,
            kind,
        }
    }

    /// The leading two characters of the `SQLSTATE`, which is the only part
    /// drivers agree on (architecture document, §4.5).
    pub fn sql_state_class(&self) -> Option<&str> {
        self.sql_state
            .as_deref()
            .filter(|state| state.len() >= 2)
            .map(|state| &state[..2])
    }

    /// Whether this failure is the cancel button rather than the statement.
    ///
    /// Class `57` is "operator intervention", which is what a driver raises for
    /// a statement someone canceled; `interrupted` is what the bridge reports
    /// when the JVM call itself was interrupted.
    pub fn is_canceled(&self) -> bool {
        self.kind == BridgeErrorKind::Interrupted || self.sql_state_class() == Some("57")
    }

    /// A one-line suggestion, for the classes worth one.
    pub fn hint(&self) -> Option<SharedString> {
        if self.is_canceled() {
            let hint = ts!("query.hint_canceled");
            return (hint != self.message).then_some(hint);
        }
        match self.sql_state_class() {
            // Syntax error or access rule violation: the two the class cannot
            // separate, and the two the user fixes in the same place.
            Some("42") => Some(ts!("query.hint_syntax")),
            Some("23") => Some(ts!("query.hint_constraint")),
            Some("28") => Some(ts!("query.hint_auth")),
            Some("08") => Some(ts!("query.hint_network")),
            _ => None,
        }
    }
}

/// One executed statement, handed back from the background thread.
struct Executed {
    /// The SQL, kept for the sort round trip.
    sql: String,
    steps: Vec<Step>,
    /// Execution through the first fetch, excluding later paging.
    elapsed: Duration,
    /// How the last result set of `steps` goes on, while it has more to give.
    more: Option<More>,
}

/// How the rows after the ones a result grid holds are to be had.
///
/// # Why a page is a statement of its own where it can be
///
/// Every pane, the explorer and the metadata lookups share one JDBC
/// connection, and an open streaming result set is a poor neighbor on it.
/// MariaDB's Connector/J answers *any* other command sent while one is open by
/// reading the rest of it into the heap first (`fetchRemaining`) — and this
/// pane sends one itself, the primary key lookup that decides whether a result
/// is editable, straight after the first batch. Closing one reads the rest off
/// the network to throw it away (`skipRemaining`), so a re-run stalled for as
/// long as the table took to stream. pgjdbc does not stream at all under
/// autocommit and reads everything at `EXECUTE`. So a statement
/// [`statements::pageable_body`] accepts is read as `… LIMIT n OFFSET m`, a
/// page at a time, each page read whole and closed at once: nothing stays open
/// between one scroll and the next.
///
/// What that costs, and why it is still the better side of the trade:
///
/// * Each page runs the statement again. An expensive aggregate pays again per
///   page — but only once it has more rows than a page, and only when somebody
///   scrolls; and a function with side effects in the select list runs again
///   for the rows of each page, which is why only reads are paged.
/// * Pages are separate statements, so under autocommit each one sees the
///   table as it is then: a row inserted before the scroll position shifts the
///   rest by one. Under manual commit they share the user's transaction and
///   its snapshot, where the isolation level gives one.
/// * Without an `ORDER BY` the server owes no stable order between two runs
///   of the same statement, and in principle a page could repeat or skip a
///   row. In practice a plain scan comes back in the same order each time;
///   the user who needs a guarantee has the `ORDER BY` to write, and the sort
///   round trip writes one.
///
/// Everything else — `SHOW`, a statement with its own `LIMIT`, `FOR UPDATE`,
/// a stored procedure, a dialect with no page clause — keeps its cursor, which
/// is no worse than it was. On SQL Server, whose driver buffers a default
/// result set the same way MariaDB's does, a plain read keeps a *server*
/// cursor instead ([`statements::server_cursor_read`]); Oracle's cursors are
/// server-side already.
enum More {
    /// The statement's own cursor, still open and paged by `FETCH`. Dropping it
    /// closes it.
    Cursor(Cursor),
    /// The statement to repeat, and where its next page starts: every row read
    /// so far.
    Offset {
        /// Writes each page's statement.
        pager: Pager,
        /// Rows already read.
        next: u64,
    },
}

/// A statement read a page at a time; see [`More`].
#[derive(Clone, Debug)]
struct Pager {
    /// The user's statement without its trailing trivia, which each page's
    /// clause is appended to.
    body: String,
    /// Writes the page clause.
    dialect: Dialect,
    /// Rows per page. Never zero: `LIMIT 0` would page forever and never get
    /// anywhere.
    limit: u32,
    /// Seconds each page's statement may run, `0` for no limit: Settings →
    /// *Statement timeout* as it was when the run started, so every page of
    /// one result is held to the same limit.
    timeout_s: u32,
}

impl Pager {
    /// A pager for `sql`, when it is a statement that can be read a page at a
    /// time.
    fn new(sql: &str, dialect: &Dialect, fetch_rows: u32, timeout_s: u32) -> Option<Self> {
        Some(Self {
            body: statements::pageable_body(sql, dialect)?.to_string(),
            dialect: *dialect,
            limit: fetch_rows.max(1),
            timeout_s,
        })
    }

    /// The statement for the page that starts `offset` rows in.
    fn statement(&self, offset: u64) -> String {
        match self.dialect.page_clause(u64::from(self.limit), offset) {
            Some(clause) => format!("{} {clause}", self.body),
            // `pageable_body` refuses a dialect without one.
            None => self.body.clone(),
        }
    }

    /// Reads the page that starts `offset` rows in, under `token` when it is
    /// part of a run. **Blocks.**
    ///
    /// Answers the page as a [`Step::Rows`] — `None` for a statement that,
    /// against expectation, produced no result set — and how to read on.
    fn read(
        self,
        session: &rudbman_jdbc::Session,
        offset: u64,
        token: Option<&CancelToken>,
    ) -> Result<Option<(Step, Option<More>)>, JdbcError> {
        let sql = self.statement(offset);
        let Some(page) = read_page(session, &sql, self.limit, self.timeout_s, token)? else {
            return Ok(None);
        };
        let complete = page.rows < self.limit as usize;
        let next = offset + page.rows as u64;
        let more = (!complete).then_some(More::Offset { pager: self, next });
        Ok(Some((
            Step::Rows {
                columns: page.columns,
                batch: page.batch,
                complete,
            },
            more,
        )))
    }

    /// Reads a later page, the one that starts `offset` rows in, as the grid's
    /// paging wants it. **Blocks.**
    ///
    /// Never any further results: a statement read a page at a time has the
    /// one.
    fn next(
        self,
        session: &rudbman_jdbc::Session,
        offset: u64,
    ) -> Result<(Paged, Option<More>), JdbcError> {
        let (batch, complete, more) = match self.read(session, offset, None)? {
            Some((
                Step::Rows {
                    batch, complete, ..
                },
                more,
            )) => (batch, complete, more),
            // A statement whose first page had a result set and whose later
            // one has none: there is nothing to read on from.
            _ => (RenderedBatch::default(), true, None),
        };
        let paged = Paged {
            batch,
            complete,
            steps: Vec::new(),
            pageable: false,
        };
        Ok((paged, more))
    }
}

/// A result set or the shared execution log, as a tab of the result area.
struct ResultTab {
    /// Stable identity, so a grid's subscription finds its own tab however the
    /// list has been rebuilt since.
    id: u64,
    label: SharedString,
    body: ResultBody,
}

/// What a result tab shows.
enum ResultBody {
    /// Rows, in a grid.
    Rows(Box<RowsTab>),
    /// Execution messages for every result of the current run.
    Log(ResultLog),
}

#[derive(Debug)]
struct ResultLogEntry {
    sql: SharedString,
    message: SharedString,
    elapsed: Duration,
    /// Whether this is the statement a run stopped at, drawn in the danger
    /// color; see [`QueryPane::deliver`].
    failed: bool,
}

#[derive(Default)]
struct ResultLog {
    entries: Vec<ResultLogEntry>,
    scroll: gpui::UniformListScrollHandle,
}

/// The table one result's rows may be written back to.
///
/// Only ever built by [`QueryPane::keyed`], which is where all three of §7.9's
/// clauses have been answered: a result that has one of these has passed the
/// gate, and one that has not simply has `None`.
struct EditTarget {
    /// The table's name parts, most significant first, as
    /// [`builder_sql::table_parts`] writes them — the same shape the data
    /// pane's apply hands `rudbman_sql::plan_edits`.
    parts: Vec<String>,
    /// The primary key's columns, in key order.
    keys: Vec<String>,
}

/// A result set and everything needed to go on reading it.
struct RowsTab {
    /// The rows, under the staging overlay.
    ///
    /// An [`EditableSource`] whether or not the result turned out editable: a
    /// result that fails §7.9's gate is one whose `writable` stayed false, not
    /// a second kind of grid. That is what lets the paging, the sorting and the
    /// menus be written once.
    grid: Entity<GridView<EditableSource>>,
    /// The statement the sort round trip wraps.
    ///
    /// The one the *user* wrote, not the one that produced these rows: a
    /// re-sort of an already-sorted result wraps the original, so clicking a
    /// header ten times sends ten statements of the same size rather than one
    /// nested ten deep.
    sql: String,
    /// The statement that actually produced these rows.
    ///
    /// [`RowsTab::sql`] with whatever ordering was asked for wrapped around it,
    /// and what an applied batch re-runs: the rows have to come back in the
    /// order they went away in, or the reload would look like a second sort.
    executed: String,
    /// The original execution time, reused for results discovered while paging.
    elapsed: Duration,
    /// The result's logical column types, for rendering later batches.
    columns: Arc<Vec<ColumnInfo>>,
    /// Where an apply would write, once the gate has been answered.
    ///
    /// `None` while the key lookup is out, and `None` for good on a result that
    /// did not pass.
    table: Option<EditTarget>,
    /// Why this result may only be read, in one line above the grid.
    ///
    /// `None` both while the answer is on its way and on a result that is
    /// editable — the difference between those two is not worth a word to
    /// anybody, since a lookup in flight lasts one round trip and says nothing
    /// either way.
    read_only: Option<SharedString>,
    /// How to read on, while this result is still ours to page. `None` once
    /// the rows ran out, and while a fetch has it.
    more: Option<More>,
    /// Whether a page is out with a background fetch.
    fetching: bool,
    /// Whether these rows are a statement's plan rather than its result.
    ///
    /// A plan has no table to be written back to and no statement a sort
    /// could wrap, so it is never offered either.
    plan: bool,
    /// Keeps the grid's subscriptions — its events and its key requests —
    /// alive for as long as the tab.
    _events: [Subscription; 2],
}

/// What the pane is doing.
enum RunState {
    /// Nothing is running.
    Idle,
    /// A statement is in flight.
    Running(Box<Running>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransactionAction {
    Commit,
    Rollback,
}

/// A run in flight.
struct Running {
    generation: u64,
    started: Instant,
    /// Stops this run's statements and no other pane's, without queueing behind
    /// the one it aborts.
    canceller: CancelToken,
    /// Whether the cancel has been issued, so the button says so and cannot be
    /// pressed twice.
    canceling: bool,
}

/// How a finished run is summarized in the status bar.
struct Finished {
    /// Rows the grids of the run have read so far.
    rows: usize,
    /// Whether any of those grids has more to read than it has.
    more: bool,
    /// Rows the run's writes reported changing, for a run with no grid.
    affected: u64,
    elapsed: Duration,
}

/// What the pane asks the workspace for.
pub enum QueryPaneEvent {
    /// A write is about to run and the profile asks first.
    ///
    /// The workspace owns the modal: a dialog centered inside a pane is centered
    /// in the wrong box, and every other dialog in the application is already
    /// rendered at the window's root.
    ConfirmWrites(Box<ConfirmRequest>),
}

/// What the write confirmation shows.
pub struct ConfirmRequest {
    /// How many of the statements about to run are writes.
    pub count: usize,
    /// The first of them, trimmed to something a dialog can hold.
    pub preview: SharedString,
}

/// A right-click inside the pane, while the menu it asked for is open.
///
/// One field for both halves of the pane, which is what keeps them mutually
/// exclusive: a right-click in the grid puts away a menu the editor had open,
/// the way the backdrop under either of them would have.
enum PaneMenu {
    /// In the SQL editor. The caret and the selection are wherever they were —
    /// the menu is nearly always raised *over* a selection in order to copy or
    /// run it — so the rows read the editor rather than the press.
    Editor {
        /// Where the pointer was, in window coordinates.
        position: Point<Pixels>,
    },
    /// On one row of the execution log, by its index there.
    Log {
        /// The row.
        index: usize,
        /// Where the pointer was, in window coordinates.
        position: Point<Pixels>,
    },
    /// In the grid of one result tab.
    Grid {
        /// The tab, by [`ResultTab::id`] rather than by position: a menu is
        /// open across at most one frame, but the id is what every other path
        /// into a result already names, and a tab index is not stable under a
        /// re-run.
        id: u64,
        /// A cell or a heading, as the grid read the press.
        target: MenuTarget,
        /// Where the pointer was, in window coordinates.
        position: Point<Pixels>,
    },
}

/// The editor, the results, and the pipeline between them.
pub struct QueryPane {
    editor: Entity<EditorView>,
    /// The session everything here runs on, until the connection is closed.
    ///
    /// `None` once [`QueryPane::detach`] has run: the tab outlives its
    /// connection, because the SQL in the editor is the user's and closing a
    /// connection tab must not take it away, but nothing in it can be run any
    /// more.
    session: Option<SessionHandle>,
    /// Which connection tab this pane belongs to.
    connection: ConnectionId,
    /// The number its tab is titled with until it has a file or a name of the
    /// user's; the workspace's to give, see [`QueryPane::set_tab_number`].
    number: u64,
    /// The name the user gave its tab, when they did.
    custom_name: Option<String>,
    dialect: Dialect,
    /// The profile refuses writes outright rather than confirming them.
    ///
    /// Both kinds of write: a statement the user typed, and an apply the result
    /// grid would send (§7.9 gives the profile the same veto over the second).
    read_only: bool,
    /// The profile asks before a write.
    confirm_writes: bool,
    /// Whether the product behind this session has transactions.
    ///
    /// What an apply's batch runs under; see [`DataPane::with_transactions`]
    /// for why a driver that would not say is taken as having them.
    ///
    /// [`DataPane::with_transactions`]: crate::data_pane::DataPane::with_transactions
    transactional: bool,
    /// The autocommit setting the session was opened with (§8).
    ///
    /// What an apply puts *back* rather than a flat `true`: a profile opened
    /// with autocommit off is a session the user asked to be in a transaction.
    restore_auto_commit: bool,
    /// The manual transaction operation in flight on the session's worker.
    transaction: Option<TransactionAction>,
    /// Rows per `FETCH`, from the settings.
    fetch_rows: u32,
    /// The editor's share of the pane's height.
    editor_share: f32,
    results: Vec<ResultTab>,
    active_result: usize,
    error: Option<QueryError>,
    /// A line the pane wants to say without it being a failure of the
    /// statement — "already running", "committed" — at the level it matters;
    /// see [`crate::notice`].
    notice: Option<Notice>,
    /// Takes an informational notice away after a while.
    notice_clock: NoticeClock,
    run: RunState,
    /// The generation of the newest run. Every delivery carries one, and one
    /// that is not this is an answer the user has already moved on from.
    generation: u64,
    /// Whether anything has been run in this pane at all.
    ran: bool,
    /// Whether the run in flight, or the last one, read a plan rather than
    /// running a statement; see [`QueryPane::explain`].
    explaining: bool,
    /// The profile the pane's connection was opened from, whose query
    /// history its runs are written into.
    profile: uuid::Uuid,
    /// Whether the run in flight is one the user asked for, and so goes into
    /// the query history: not a sort's re-run, an apply's or a plan.
    recording: bool,
    finished: Option<Finished>,
    /// Rows the writes of the run in flight have reported changing so far.
    affected: u64,
    /// The statements the write confirmation is holding up.
    pending: Option<Vec<String>>,
    /// Where in the editor each statement of the next run was cut from, when
    /// the editor is where it came from; see [`QueryPane::start`].
    run_spans: Vec<Option<std::ops::Range<usize>>>,
    /// The same, for the run in flight, and the edit count it was taken at:
    /// a failed statement is selected in the editor only while the text it
    /// was cut from is still the text there.
    active_spans: (Vec<Option<std::ops::Range<usize>>>, u64),
    /// The statement a sort round trip should keep offering to wrap.
    ///
    /// Set while a run was started by [`QueryPane::reorder`], whose SQL is a
    /// wrapper around what the user wrote. Without it every sort would wrap the
    /// last wrapper.
    sort_base: Option<String>,
    /// The marker the grid of the run in flight should wear when it arrives.
    ///
    /// A sort is a re-run, and a re-run replaces the grid — so the marker the
    /// header click moved would be thrown away with the grid that carried it,
    /// leaving the rows ordered and nothing saying so. Set by
    /// [`QueryPane::reorder`], taken by [`QueryPane::push_rows`], and cleared
    /// by any run that is not a sort.
    pending_sort: Option<(usize, SortDirection)>,
    /// Mints [`ResultTab::id`].
    next_tab_id: u64,
    /// The right-click menu of one half of the pane, while one is open.
    context_menu: Option<PaneMenu>,
    /// The Cancel button of the apply preview and the discard question, which
    /// takes the keyboard when either opens.
    confirm_focus: FocusHandle,
    /// Whether `Shift+F10` or the Menu key opened the menu showing, so it
    /// opens on its first row.
    menu_by_keyboard: bool,
    /// Where the result grid on screen was drawn last, for the menu
    /// `Shift+F10` opens over it: the grid does not say where its cells are,
    /// so the menu hangs just inside its top edge.
    grid_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<Pixels>>>,
    /// Whether "throw the staged edits away" is waiting to be confirmed.
    ///
    /// A modal of the pane's own, exactly as the data pane's is and for the
    /// same reason: it asks about work that lives in one tab, so the sheet
    /// belongs over that tab rather than over the workspace.
    confirm_discard: bool,
    /// The statements an apply would send, while they are being shown.
    ///
    /// The write confirmation §7.9 always raises, which is a superset of what
    /// the profile's `confirm_writes` asks for and therefore answers it — so
    /// the batch never goes through [`QueryPane::request`]'s question as well.
    preview: Option<ApplyPreview>,
    /// Scroll of that preview's statements, and of a failed run's error where
    /// the results would be.
    preview_scroll: gpui::ScrollHandle,
    error_scroll: gpui::ScrollHandle,
    /// Whether a batch is out on the session.
    applying: bool,
    /// Why the last apply did not happen.
    ///
    /// Held apart from [`QueryPane::notice`] and drawn in the danger color: a
    /// failed apply leaves every staged change where it was, and a line that
    /// faded in with the other passing remarks would be the wrong weight for
    /// "nothing you asked for has happened".
    apply_error: Option<Box<ApplyProblem>>,
    completion: completion::CompletionState,
    lob_dialog: Option<Entity<crate::lob_dialog::LobDialog>>,
    lob_events: Option<Subscription>,
    /// How many times the editor has said [`EditorEvent::Changed`].
    ///
    /// The editor keeps no revision of its own, so the pane counts one: it is
    /// what lets [`QueryPane::workspace_sql`] tell an unchanged draft from an
    /// edited one without copying the buffer to compare it. The count moves in
    /// the event handler, which gpui runs when the update that made the edit
    /// ends — before any frame, timer or close that could ask for the draft.
    edits: u64,
    /// The draft as the workspace last took it, and the edit it was taken at.
    ///
    /// Behind a `RefCell` because the workspace takes it through a shared
    /// read of the pane, from the autosave that a running query's clock alone
    /// keeps waking. See [`QueryPane::workspace_sql`].
    saved_draft: RefCell<Option<SavedDraft>>,
    /// A "Format SQL" being worked out off the UI thread; see
    /// [`QueryPane::format_sql`]. Dropping it abandons that format.
    format_task: Option<gpui::Task<()>>,
    /// The file the SQL was read from or last saved to; see [`file`].
    file: Option<std::path::PathBuf>,
    /// What that file looked like on disk then; see [`file::FileStamp`].
    stamp: Option<FileStamp>,
    /// Whether a save of this pane is writing; see [`QueryPane::begin_save`].
    saving: bool,
    /// Whether a restored pane is rereading its file; see
    /// [`QueryPane::begin_reload`].
    reloading: bool,
    /// Whether the draft the workspace restored held changes the file did not.
    ///
    /// The editor's own dirty flag cannot carry that across a restart: setting
    /// the restored text leaves it clean. Cleared by the next save.
    draft_unsaved: bool,
    _completion_blur: Subscription,
    _editor_events: Subscription,
}

/// The largest SQL draft the workspace keeps across a restart, in bytes.
///
/// Past it the draft is saved empty rather than copied and written out again
/// after every pause in typing, and the pane says so once (see
/// [`QueryPane::warn_oversized_draft`]). A script that size is a file the user
/// has somewhere already; the workspace is for drafts.
pub(crate) const DRAFT_LIMIT: usize = 4 * 1024 * 1024;

/// One copy of the editor's text, as [`QueryPane::workspace_sql`] keeps it.
struct SavedDraft {
    /// [`QueryPane::edits`] when the copy was taken.
    edits: u64,
    /// What the workspace saves: the text, or nothing past [`DRAFT_LIMIT`].
    ///
    /// Shared rather than owned so that every autosave snapshot of an
    /// unchanged editor holds this same allocation, and comparing two of them
    /// is a pointer comparison instead of a pass over the whole draft.
    sql: Arc<str>,
    /// Whether the text was over [`DRAFT_LIMIT`].
    oversized: bool,
    /// Whether the pane has said so since the draft grew past it.
    warned: bool,
}

/// One planned batch, and the result tab it was planned against.
///
/// The tab is carried rather than assumed to still be the active one: a
/// confirmation is answered a frame or several later, and a batch that landed
/// on the wrong result would write rows nobody looked at.
struct ApplyPreview {
    /// [`ResultTab::id`] of the tab the statements were planned from.
    tab: u64,
    /// The statements, in the order they will run.
    statements: Vec<PlannedStatement>,
}

impl EventEmitter<QueryPaneEvent> for QueryPane {}

impl QueryPane {
    /// A pane over `session`, with `sql` already in the editor.
    ///
    /// `settings` supplies the batch size; the profile supplies the two write
    /// guards. Both are read once, when the pane opens: a pane that re-read
    /// them per statement would change behavior under a run already in flight.
    ///
    /// The pane holds a [`SessionHandle`], which is what that type is for — it
    /// keeps the session, and the tunnel under it, alive while a fetch is out.
    /// Closing the connection tab therefore leaves a pane holding an open
    /// cursor working until the pane itself goes.
    ///
    /// `window` is threaded in for the editor's subscription, which
    /// [`cx.subscribe_in`] registers: a run ends in a result grid, and answering
    /// a double click in one with [`GridView::begin_edit`] means putting the
    /// keyboard in a field — which there is no window to do inside a plain
    /// `cx.subscribe` (§7.9).
    ///
    /// [`cx.subscribe_in`]: gpui::Context::subscribe_in
    // Eight arguments, and each one is a fact the pane cannot work out: the
    // session, which connection it belongs to, the two profile guards, the
    // batch size, the SQL to open with, and the window its subscriptions are
    // registered against. Gathering them into a struct would move the same
    // eight values one line up the call site.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session: SessionHandle,
        connection: ConnectionId,
        profile: &ConnectionProfile,
        driver_dialect: &str,
        settings: &AppSettings,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        completion::init(cx);
        format::init(cx);
        keys::init(cx);
        let dialect = Dialect::from_id(driver_dialect);
        let editor = cx.new(|cx| {
            let mut editor = EditorView::new(cx)
                .highlighter(DialectHighlighter::shared(dialect))
                // A ▶ beside each statement's first line, which runs that one
                // statement down the same path as "Run statement". The
                // tooltip is asked for each time, so it follows the language.
                .run_buttons(
                    RunButtons::new(|_| ts!("context.run_this_statement"))
                        .icon(crate::icons::RUN_STATEMENT),
                )
                // Unlike the fonts, wrapping is state the editor carries rather
                // than something it reads back from the settings each frame, so
                // a pane opened while the switch is on has to be built with it
                // and a pane already open is handed the change by the shell.
                .word_wrap(settings.editor_word_wrap);
            if !sql.is_empty() {
                editor.set_text(sql, cx);
            }
            editor
        });
        let editor_events =
            cx.subscribe_in(
                &editor,
                window,
                |pane, editor, event, window, cx| match event {
                    // The statement under the caret, or the one whose run button
                    // was pressed: both arrive here, and both are sent as "Run
                    // all" would send that statement.
                    EditorEvent::RunStatement { span } => {
                        let text = editor.read(cx).text();
                        match statements::editor_statement(&text, *span, &pane.dialect) {
                            Ok(statement) => pane.request_from_editor(vec![statement], window, cx),
                            Err(error) => pane.refuse_script(&error, cx),
                        }
                    }
                    EditorEvent::RunSelection { span } => {
                        let text = editor.read(cx).text();
                        let selected = text.get(span.clone()).unwrap_or_default();
                        match statements::selection_statements(selected, span.start, &pane.dialect)
                        {
                            Ok(statements) => pane.request_from_editor(statements, window, cx),
                            Err(error) => pane.refuse_script(&error, cx),
                        }
                    }
                    EditorEvent::RunAll => {
                        let text = editor.read(cx).text();
                        // Split rather than sent whole: one cursor per statement is
                        // what makes two `SELECT`s two independently pageable grids.
                        // Each keeps where it was cut from, so a failure can point
                        // at its statement in the editor. Cut as the product's own
                        // client cuts a script, so a `DELIMITER` or a `GO` works.
                        match statements::script_statements(&text, 0, &pane.dialect) {
                            Ok(statements) => pane.request_from_editor(statements, window, cx),
                            Err(error) => pane.refuse_script(&error, cx),
                        }
                    }
                    // The editor holds no strings, so its menu is drawn here
                    // (architecture document, §7.8).
                    EditorEvent::ContextMenu { position } => {
                        pane.close_completion(cx);
                        pane.context_menu = Some(PaneMenu::Editor {
                            position: *position,
                        });
                        pane.menu_by_keyboard = false;
                        cx.notify();
                    }
                    // The toolbar belongs to the pane, so editor changes must
                    // also redraw its selection and undo/redo availability.
                    EditorEvent::Changed => {
                        pane.edits += 1;
                        pane.refresh_completion(false, window, cx);
                        cx.notify();
                    }
                    EditorEvent::SelectionChanged => {
                        if pane.completion.wanted {
                            pane.completion_caret_moved(window, cx);
                        }
                        cx.notify();
                    }
                    EditorEvent::Intercepted(key) => pane.completion_key(*key, cx),
                },
            );

        let completion_blur = cx.on_blur(
            &editor.read(cx).focus_handle(cx),
            window,
            |pane, _window, cx| {
                pane.close_completion(cx);
            },
        );
        Self {
            editor,
            session: Some(session),
            connection,
            number: 0,
            custom_name: None,
            dialect,
            read_only: profile.read_only,
            confirm_writes: profile.confirm_writes,
            transactional: true,
            restore_auto_commit: profile.auto_commit,
            transaction: None,
            fetch_rows: settings.fetch_batch_rows,
            editor_share: DEFAULT_EDITOR_SHARE,
            results: Vec::new(),
            active_result: 0,
            error: None,
            notice: None,
            notice_clock: NoticeClock::default(),
            run: RunState::Idle,
            generation: 0,
            ran: false,
            explaining: false,
            profile: profile.id,
            recording: false,
            finished: None,
            affected: 0,
            pending: None,
            run_spans: Vec::new(),
            active_spans: (Vec::new(), 0),
            sort_base: None,
            pending_sort: None,
            next_tab_id: 1,
            context_menu: None,
            confirm_discard: false,
            menu_by_keyboard: false,
            grid_bounds: std::rc::Rc::default(),
            confirm_focus: cx.focus_handle(),
            preview: None,
            preview_scroll: gpui::ScrollHandle::new(),
            error_scroll: gpui::ScrollHandle::new(),
            applying: false,
            apply_error: None,
            completion: completion::CompletionState::default(),
            lob_dialog: None,
            lob_events: None,
            edits: 0,
            saved_draft: RefCell::new(None),
            format_task: None,
            file: None,
            stamp: None,
            saving: false,
            reloading: false,
            draft_unsaved: false,
            _completion_blur: completion_blur,
            _editor_events: editor_events,
        }
    }

    /// Records whether the product behind the session has transactions.
    ///
    /// A builder step for the same reason the data pane's is: everything
    /// [`QueryPane::new`] takes is a fact about the profile or the settings,
    /// and this is a fact about the *product* — one the host already has from
    /// the `SESSION_INFO` the connection was opened with, so the pane spends no
    /// round trip on it.
    pub fn with_transactions(mut self, supported: bool) -> Self {
        self.transactional = supported;
        self
    }

    /// Which connection tab this pane runs against.
    pub fn connection(&self) -> ConnectionId {
        self.connection
    }

    /// Tells the pane how its tab is titled: the number it was opened under,
    /// and the name the user gave it, if any.
    ///
    /// The tab strip is the workspace's, so the title is too; the pane keeps a
    /// copy for one purpose — a write it sends under manual commit records
    /// which tab sent it, so that whatever refuses to run behind the open
    /// transaction can say which tab to commit it from. The name is given by
    /// [`QueryPane::set_tab_name`].
    pub fn set_tab_number(&mut self, number: u64) {
        self.number = number;
    }

    /// The name the user gave the tab, or `None` once it has none.
    pub fn set_tab_name(&mut self, name: Option<String>) {
        self.custom_name = name.filter(|name| !name.trim().is_empty());
    }

    /// The title the pane's tab carries, as far as the pane knows it; `None`
    /// for a pane no workspace has numbered.
    pub fn tab_label(&self) -> Option<SharedString> {
        if let Some(name) = &self.custom_name {
            return Some(SharedString::from(name.clone()));
        }
        self.file_title()
            .or_else(|| (self.number > 0).then(|| ts!("query.tab", index = self.number)))
    }

    /// Lets the session go, leaving the tab standing.
    ///
    /// The connection tab this pane belongs to has been closed. The
    /// [`SessionHandle`] is what keeps the session — and the SSH tunnel under it
    /// — alive while a fetch is out, so holding on to it would keep both open
    /// behind a pane nobody can run anything in, and §9.3's rule that a tunnel
    /// dies with its session would hold only until someone had opened an editor.
    ///
    /// What stays is everything that is the user's: the statement they wrote and
    /// the rows already fetched. Every path that would talk to the database
    /// refuses from here on, and the status bar says the pane is disconnected
    /// rather than idle.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.lob_dialog {
            dialog.update(cx, |dialog, cx| dialog.detach(cx));
        }
        self.close_completion(cx);
        self.completion.tables.clear();
        self.session = None;
        // A confirmation still on screen would run nothing if it were answered.
        self.pending = None;
        // The cursors of the results are answered by a session that is being
        // closed; dropping every way on is what stops a scroll asking it for a
        // page.
        for tab in &mut self.results {
            if let ResultBody::Rows(rows) = &mut tab.body {
                rows.more = None;
            }
        }
        cx.notify();
    }

    /// Wraps — or stops wrapping — the lines in this pane's editor.
    ///
    /// The settings dialog's counterpart of the `word_wrap` the constructor
    /// applies: [`crate::workspace::Workspace::apply_settings`] walks every open pane so a
    /// change reaches the editors already on screen, not only the next one.
    pub fn set_word_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_word_wrap(wrap, cx));
    }

    /// Whether this pane still has a session behind it.
    #[cfg(test)]
    pub fn is_attached(&self) -> bool {
        self.session.is_some()
    }

    /// The whole text of the editor.
    pub fn editor_text(&self, cx: &App) -> String {
        self.editor.read(cx).text()
    }

    /// The SQL draft saved with this connection's workspace.
    ///
    /// The workspace asks for it on every autosave, and an autosave follows
    /// every redraw of the window — a running query's clock is enough — for
    /// every tab of every connection. So the buffer is copied out only when it
    /// has changed since the last ask, and an unchanged draft hands back the
    /// same shared allocation as before, which is what keeps the snapshot
    /// comparison in the workspace a pointer comparison. A draft over
    /// [`DRAFT_LIMIT`] is saved empty.
    pub(crate) fn workspace_sql(&self, cx: &App) -> Arc<str> {
        let mut saved = self.saved_draft.borrow_mut();
        if let Some(draft) = saved.as_ref().filter(|draft| draft.edits == self.edits) {
            return draft.sql.clone();
        }
        let text = self.editor_text(cx);
        let oversized = text.len() > DRAFT_LIMIT;
        let sql: Arc<str> = if oversized { "".into() } else { text.into() };
        // Said once per crossing: a draft that stays too large is not warned
        // about again on every edit, and one that shrinks and grows again is.
        let warned = oversized && saved.as_ref().is_some_and(|draft| draft.warned);
        *saved = Some(SavedDraft {
            edits: self.edits,
            sql: sql.clone(),
            oversized,
            warned,
        });
        sql
    }

    /// Whether [`QueryPane::warn_oversized_draft`] has something to say.
    pub(crate) fn owes_draft_warning(&self) -> bool {
        self.saved_draft
            .borrow()
            .as_ref()
            .is_some_and(|draft| draft.oversized && !draft.warned)
    }

    /// Says that the draft is too large to be kept across a restart.
    ///
    /// Called by the workspace after an autosave found it so, rather than
    /// from [`QueryPane::workspace_sql`], which only has a shared read of the
    /// pane and so cannot redraw it.
    pub(crate) fn warn_oversized_draft(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.saved_draft.get_mut().as_mut()
            && draft.oversized
            && !draft.warned
        {
            draft.warned = true;
            self.notice = Some(Notice::warn(ts!(
                "query.draft_too_large",
                limit = DRAFT_LIMIT / (1024 * 1024)
            )));
            cx.notify();
        }
    }

    pub(crate) fn workspace_selection(&self, cx: &App) -> std::ops::Range<usize> {
        self.editor.read(cx).selection()
    }

    pub(crate) fn workspace_editor_share(&self) -> f32 {
        self.editor_share
    }

    /// Restore the editor, without submitting any SQL to the database.
    pub(crate) fn restore_workspace_editor(
        &mut self,
        selection: std::ops::Range<usize>,
        share: f32,
        cx: &mut Context<Self>,
    ) {
        self.editor_share = if share.is_finite() {
            share.clamp(MIN_SHARE, 1. - MIN_SHARE)
        } else {
            DEFAULT_EDITOR_SHARE
        };
        self.editor
            .update(cx, |editor, cx| editor.select_range(selection, cx));
        cx.notify();
    }

    /// Puts the keyboard in the editor.
    pub fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.editor.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Whether the keyboard is anywhere inside this pane, as the last drawn
    /// frame had it.
    ///
    /// The pane has two focusable halves — the editor and the grid of the active
    /// result, which takes the focus when a cell is clicked — and
    /// [`Focusable::focus_handle`] can only name one of them. Deciding whether a
    /// tab about to stop being rendered is holding the keyboard has to ask about
    /// both, or a focus left on a grid strands exactly the way the workspace's
    /// `reclaim_focus` exists to prevent.
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        if self.lob_dialog.as_ref().is_some_and(|dialog| {
            dialog
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        }) {
            return true;
        }
        if self
            .editor
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            return true;
        }
        self.results.iter().any(|tab| match &tab.body {
            ResultBody::Rows(rows) => rows
                .grid
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx),
            ResultBody::Log(_) => false,
        })
    }

    /// Whether the pane has a sheet of its own up — the batch preview, the
    /// discard question or a value viewer — which the window's shortcuts must
    /// not act behind.
    pub fn modal_open(&self) -> bool {
        self.preview.is_some() || self.confirm_discard || self.lob_dialog.is_some()
    }

    /// Whether the result tab showing is a grid the keyboard can be put on.
    pub fn has_result_grid(&self) -> bool {
        self.active_rows().is_some()
    }

    /// Whether the keyboard is on a result grid of this pane.
    pub fn results_hold_focus(&self, window: &Window, cx: &App) -> bool {
        self.results.iter().any(|tab| match &tab.body {
            ResultBody::Rows(rows) => rows
                .grid
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx),
            ResultBody::Log(_) => false,
        })
    }

    /// Puts the keyboard on the grid of the result tab showing — the way out
    /// of an editor whose `Tab` indents rather than moving on.
    pub fn focus_results(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rows) = self.active_rows() {
            let handle = rows.grid.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    /// Whether a statement is in flight.
    pub fn is_running(&self) -> bool {
        matches!(self.run, RunState::Running(_))
    }

    /// The two right-hand status bar cells: rows, and elapsed time.
    ///
    /// Both blank while nothing has run, so the bar never carries a count from
    /// a pane whose results the user has already replaced.
    ///
    /// A detached pane says so instead of counting: its rows are a snapshot of a
    /// connection that is gone, and "idle" would read as a pane that is merely
    /// waiting to be told what to run.
    pub fn status_cells(&self) -> (SharedString, SharedString) {
        if self.session.is_none() {
            return (ts!("statusbar.disconnected"), SharedString::default());
        }
        match (&self.run, &self.finished) {
            (RunState::Running(running), _) => (
                ts!("query.running"),
                elapsed_label(running.started.elapsed()),
            ),
            // What the run read, with a "+" while there is more to read — the
            // number alone would pass for the size of the answer — and for a
            // run that read nothing, what its writes changed, which is the
            // number the log reports.
            (RunState::Idle, Some(finished)) => (
                if finished.more {
                    ts!("query.row_count_more", count = finished.rows)
                } else if finished.rows == 0 && finished.affected > 0 {
                    ts!("query.rows_affected", count = finished.affected)
                } else {
                    ts!("query.row_count", count = finished.rows)
                },
                elapsed_label(finished.elapsed),
            ),
            (RunState::Idle, None) => (SharedString::default(), SharedString::default()),
        }
    }

    /// Runs `statements`, once the profile's guards allow it — for the tests,
    /// which send SQL that was never in the editor.
    #[cfg(test)]
    fn request(&mut self, statements: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let statements = statements.into_iter().map(|sql| (sql, None)).collect();
        self.request_from_editor(statements, window, cx);
    }

    /// Runs `statements`, once the profile's guards allow it, each with the
    /// range of the editor it was cut from when it was: what a failure selects
    /// in the editor ([`QueryPane::deliver`]).
    /// Refuses a run over a script line it cannot send, selecting that line
    /// so the reader sees which one.
    fn refuse_script(&mut self, error: &rudbman_sql::ScriptError, cx: &mut Context<Self>) {
        self.notice = Some(Notice::warn(statements::script_refusal(error)));
        let range = error.range.clone();
        self.editor.update(cx, |editor, cx| {
            if editor.text().get(range.clone()).is_some() {
                editor.select_range(range, cx);
            }
        });
        cx.notify();
    }

    fn request_from_editor(
        &mut self,
        statements: Vec<(String, Option<std::ops::Range<usize>>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_completion(cx);
        if self.lob_dialog.is_some() || self.transaction.is_some() {
            return;
        }
        let (statements, spans): (Vec<String>, Vec<_>) = statements
            .into_iter()
            .filter(|(sql, _)| {
                !split_statements(sql, &self.dialect).is_empty()
                    || sql.contains("/*!")
                    || sql.contains("/*M!")
            })
            .unzip();
        self.notice = None;

        if statements.is_empty() {
            self.notice = Some(Notice::warn(ts!("query.no_statement")));
            cx.notify();
            return;
        }
        if self.has_pending_edits(cx) {
            // A run replaces every result, and a staged edit is keyed to a row
            // index of the source it was typed on and nothing else (§7.9).
            self.notice = Some(Notice::warn(ts!("data.discard_first")));
            cx.notify();
            return;
        }
        if self.session.is_none() {
            // Said before the write confirmation rather than after it: being
            // asked whether to run something that cannot be run is worse than
            // being told there is nothing to run it on.
            self.notice = Some(Notice::warn(ts!("explorer.disconnected")));
            cx.notify();
            return;
        }
        if self.is_running() {
            // The session would queue it behind the statement already running,
            // which looks like a hang rather than like a queue.
            self.notice = Some(Notice::warn(ts!("query.busy")));
            cx.notify();
            return;
        }

        let writes = statements
            .iter()
            .filter(|sql| is_write_statement(sql, &self.dialect))
            .count();
        if writes > 0 {
            if self.read_only {
                // A refusal, not a question: the profile says this connection
                // does not write, and asking would offer something it will not
                // do anyway.
                self.error = None;
                self.notice = Some(Notice::warn(ts!("query.read_only")));
                cx.notify();
                return;
            }
            if self.confirm_writes {
                let first = statements
                    .iter()
                    .find(|sql| is_write_statement(sql, &self.dialect))
                    .map(String::as_str)
                    .unwrap_or_default();
                let request = ConfirmRequest {
                    count: writes,
                    preview: preview(first),
                };
                self.pending = Some(statements);
                self.run_spans = spans;
                cx.emit(QueryPaneEvent::ConfirmWrites(Box::new(request)));
                cx.notify();
                return;
            }
        }

        self.run_spans = spans;
        self.start(statements, None, window, cx);
    }

    /// The grid of result tab `id`, if that tab is still open and holds rows.
    fn grid_of(&self, id: u64) -> Option<&Entity<GridView<EditableSource>>> {
        self.results
            .iter()
            .find(|tab| tab.id == id)
            .and_then(|tab| match &tab.body {
                ResultBody::Rows(rows) => Some(&rows.grid),
                ResultBody::Log(_) => None,
            })
    }

    /// The result tab showing, when it holds rows.
    fn active_rows(&self) -> Option<&RowsTab> {
        match self.results.get(self.active_result) {
            Some(ResultTab {
                body: ResultBody::Rows(rows),
                ..
            }) => Some(rows),
            _ => None,
        }
    }

    /// The id of the result tab showing.
    fn active_id(&self) -> Option<u64> {
        self.results.get(self.active_result).map(|tab| tab.id)
    }

    /// Whether this pane is holding changes the user has not applied.
    ///
    /// Asked by every path that replaces a result wholesale — a run, a sort,
    /// and closing the tab — because a staged edit is keyed to a row index of
    /// the source it was typed on and nothing else (§7.9). Over *every* result
    /// and not only the one showing: a run replaces them all, and edits staged
    /// in a tab the user has scrolled away from are still edits.
    ///
    /// Public because the last of those three paths is the shell's: the tab
    /// strip is what closes a tab, so the tab strip is what has to ask.
    pub fn has_pending_edits(&self, cx: &App) -> bool {
        self.lob_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.read(cx).has_changes())
            || self.results.iter().any(|tab| match &tab.body {
                ResultBody::Rows(rows) => !rows.grid.read(cx).source().edits().is_empty(),
                ResultBody::Log(_) => false,
            })
    }
}

impl Focusable for QueryPane {
    /// The editor's handle: focusing the pane means putting the caret in the
    /// SQL, which is the only thing in here anyone types into.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.lob_dialog.as_ref().map_or_else(
            || self.editor.read(cx).focus_handle(cx),
            |dialog| dialog.read(cx).focus_handle(cx),
        )
    }
}

#[cfg(test)]
mod tests;
