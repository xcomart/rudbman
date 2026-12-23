//! The transfer dialog: one explorer object's rows, into a table on a
//! connection the user picks.
//!
//! Opened over the object selected in the explorer, beside the extraction row
//! in the menu. It collects what `JOB_START`'s `transfer` kind needs — which
//! connection to write into, which table there, what writing a row means, and
//! what to do with a row that will not go in — starts the job on the *source*
//! session, and turns into a progress card until the job ends.
//!
//! # The same two halves the extraction has
//!
//! [`Stage`] is which one is on screen, the job is shared as an
//! `Arc<Mutex<Job>>`, dropping the polling task cancels, and `Escape` over a
//! running job is the cancel button rather than a close. All four are
//! [`crate::extract_dialog`]'s decisions and its module documentation is where
//! the reasoning lives; repeating it here would only let the two drift.
//!
//! # Two session handles, not one
//!
//! A transfer names its target by handle inside the specification, but a bare
//! `i64` keeps nothing alive: closing the target's tab would close the session
//! under a job that is still writing into it, and the bridge would cancel the
//! job. So the dialog holds a [`SessionHandle`] for *both* ends — the source it
//! reads with and the target it was pointed at — and both travel into the
//! polling task, which is what makes a tab closed mid-transfer harmless.
//!
//! # What the form deliberately does not offer
//!
//! `batch_size` and `commit_every` are left at the specification's defaults.
//! They are throughput knobs, not decisions about the result: every value of
//! them produces the same rows in the same table, and a form that asks four
//! questions instead of six is the one that gets answered correctly. The column
//! map is absent for a stronger reason — the source query is `SELECT *`, so the
//! source's own column names *are* the target's, which is exactly what an
//! absent map asks for.

use std::sync::Arc;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render, SharedString,
    Task, Window, div, prelude::*, px,
};
use parking_lot::Mutex;
use rudbman_jdbc::{
    Job, JobProgress, JobState, ObjectRef, OnError, StatementSpec, TransferMode, TransferSpec,
    Value,
};
use rugpui::{Button, ButtonVariant, Select, TextInput, form_row, modal, theme};

use crate::connection::SessionHandle;
use crate::explorer::{ConnectionId, ObjectTarget};
use crate::extract_dialog::{POLL_INTERVAL, non_empty};
use crate::i18n::ts;
use crate::icons;

/// Width of the dialog panel, matching the extraction's.
const DIALOG_WIDTH: f32 = 520.;

/// Tab order of the form, spaced so controls can be inserted without
/// renumbering.
mod tab {
    /// The connection to write into.
    pub const TARGET_CONNECTION: isize = 10;
    /// The schema there.
    pub const TARGET_SCHEMA: isize = 20;
    /// The table there.
    pub const TARGET_TABLE: isize = 21;
    /// What writing a row means.
    pub const MODE: isize = 30;
    /// The `WHERE` clause narrowing the source query.
    pub const WHERE: isize = 40;
    /// What a row the target refuses does to the job.
    pub const ON_ERROR: isize = 50;
    /// "Transfer".
    pub const START: isize = 60;
    /// "Cancel" / "Close".
    pub const DISMISS: isize = 61;
}

/// The write modes offered, in the order the dropdown lists them.
///
/// The labels are translated and the order is this array's, so `on_select` maps
/// an index back through here rather than comparing labels.
const MODES: [TransferMode; 3] = [
    TransferMode::Insert,
    TransferMode::Upsert,
    TransferMode::TruncateInsert,
];

/// The error policies offered, in dropdown order. Read like [`MODES`].
const POLICIES: [OnError; 3] = [OnError::Abort, OnError::Skip, OnError::Log];

/// Emitted by [`TransferDialog`] when the user closes it.
pub enum TransferDialogEvent {
    /// The dialog was dismissed; the shell should restore focus.
    Dismissed,
}

/// One connection a transfer can be pointed at.
///
/// Carries the [`SessionHandle`] rather than only the [`ConnectionId`], because
/// the dialog has to keep the target session standing for the length of the
/// job; see the module documentation. Named rather than a tuple: members of
/// which two are opaque handles read as nothing at a call site.
#[derive(Clone)]
pub struct TransferTarget {
    /// Which tab this is.
    pub connection: ConnectionId,
    /// What the dropdown lists it as: the profile's name.
    pub name: SharedString,
    /// The session the rows are written through.
    pub session: SessionHandle,
    /// Whether its profile is read-only: listed, so that the user sees why it
    /// is not a target, and never started on (see [`TransferDialog::blocked`]).
    pub read_only: bool,
}

/// Everything the form collects, apart from the object it was opened over and
/// the target session it was pointed at.
///
/// Pulled out of the widgets into a plain value so that [`build_spec`] is a
/// pure function and can be tested without a window — the shape the extraction
/// dialog established.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferForm {
    /// The schema the target table lives in. Blank means "wherever the target
    /// connection is pointed".
    pub target_schema: String,
    /// The target table's name. Blank is what disables the start button.
    pub target_table: String,
    /// What writing a row means.
    pub mode: TransferMode,
    /// A `WHERE` clause narrowing the source query, without the keyword.
    pub where_clause: String,
    /// What a row the target will not take does to the job.
    pub on_error: OnError,
}

impl Default for TransferForm {
    /// What the dialog would open with over an object with no name: a plain
    /// insert of every row, stopping at the first the target refuses.
    ///
    /// The two name fields are filled in from the source object by
    /// [`TransferDialog::open`]; a transfer into a table of the same name on
    /// another connection is what the command is for, and it is the one thing
    /// the user should not have to type.
    fn default() -> Self {
        TransferForm {
            target_schema: String::new(),
            target_table: String::new(),
            mode: TransferMode::default(),
            where_clause: String::new(),
            on_error: OnError::default(),
        }
    }
}

/// The specification `form` describes for `target`, or `None` when the form is
/// not ready to be sent.
///
/// Not ready means exactly one thing, and it is what the "Transfer" button is
/// disabled on: no target table named. Everything else the bridge judges,
/// because the bridge is the single authority on what a malformed request is —
/// an upsert into a table with no primary key is refused there, synchronously,
/// and shown in the dialog.
///
/// `target_session` is [`Session::handle`](rudbman_jdbc::Session::handle) of the
/// connection the dropdown is on. It is an argument rather than read out of the
/// form because a handle is not something a form collects: it is what the
/// session the dialog is holding happens to be called inside the bridge.
pub fn build_spec(
    target: &ObjectTarget,
    form: &TransferForm,
    target_session: i64,
) -> Option<TransferSpec> {
    let name = form.target_table.trim();
    if name.is_empty() {
        return None;
    }

    let mut table = ObjectRef::new(name);
    if let Some(schema) = non_empty(Some(&form.target_schema)) {
        table = table.with_schema(schema);
    }
    // No catalog: the form does not ask for one. A target catalog is
    // meaningful on two products out of the eight, and an absent one means
    // "wherever the target connection is pointed", which is what a user who
    // chose that connection already said.

    // `batch_size` and `commit_every` are left where `TransferSpec::new` puts
    // them; see the module documentation.
    Some(
        TransferSpec::new(
            source_sql(target, &form.where_clause),
            target_session,
            table,
        )
        .with_mode(form.mode)
        .with_on_error(form.on_error),
    )
}

/// The query the source session runs, as the explorer's own object reference
/// spells it.
///
/// `SELECT *` qualified by the schema, which is exactly what
/// [`Workspace::open_query_for`](crate::workspace::Workspace) puts in a query pane opened
/// over the same row: two commands over one explorer object have to read the
/// same rows, or "transfer this" would quietly mean a different table from
/// "query this".
fn source_sql(target: &ObjectTarget, where_clause: &str) -> String {
    let mut sql = format!("SELECT * FROM {}", target.qualified());
    let predicate = where_clause.trim();
    if !predicate.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(predicate);
    }
    sql
}

/// The connection a transfer opened over `source` starts pointed at.
///
/// The first open connection that is not the source's own, in tab order — the
/// command is a copy *between* connections, and the one target a form that is
/// accepted as it stands must never mean is the table it reads. One that can be
/// written into comes before one that is read-only. With nothing else open
/// there is no good guess, and the dropdown starts empty: copying into another
/// table of the same database is a real use, but one the user says by picking
/// the source's connection themselves.
fn default_target(targets: &[TransferTarget], source: ConnectionId) -> Option<usize> {
    let other = |candidate: &TransferTarget| candidate.connection != source;
    targets
        .iter()
        .position(|candidate| other(candidate) && !candidate.read_only)
        .or_else(|| targets.iter().position(other))
}

/// Whether `form`, pointed at `connection`, names the table `source` is.
///
/// The same tab is the same session, and on it the same schema and name are
/// the same table. Compared without regard to case, because most products fold
/// an unquoted name and a false "same" costs a retyped field where a false
/// "different" costs the table. A blank target schema means "wherever the
/// session is pointed", which may well be the source's own, so with the same
/// name it counts as the same table too.
fn same_table(source: &ObjectTarget, connection: ConnectionId, form: &TransferForm) -> bool {
    if connection != source.connection
        || !form.target_table.trim().eq_ignore_ascii_case(&source.name)
    {
        return false;
    }
    match non_empty(Some(&form.target_schema)) {
        None => true,
        Some(schema) => source
            .schema
            .as_deref()
            .is_some_and(|own| own.eq_ignore_ascii_case(schema.trim())),
    }
}

/// How many rows `table` holds on `session`, or `None` when the count could
/// not be had. **Blocks.**
///
/// The name goes in as the form spells it, unquoted: what the count is for is
/// a number in a question, and a name it cannot read leaves the question
/// without one rather than in doubt.
fn count_rows(session: &SessionHandle, table: &str) -> Option<u64> {
    let spec = StatementSpec::new(format!("SELECT COUNT(*) FROM {table}"));
    let cursor = session.session().execute(&spec).ok()?;
    let batch = cursor.fetch(1).ok()?;
    match batch.value(0, 0)? {
        Value::I64(count) => u64::try_from(count).ok(),
        // `NUMBER` on Oracle and `DECIMAL` elsewhere arrive as the driver's
        // own text.
        Value::Str(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// What a started transfer leaves for the next one to start from.
struct LastTransfer {
    /// The connection the rows went into.
    target: ConnectionId,
    /// How they were written — never "empty the target first".
    mode: TransferMode,
    /// What a refused row did.
    on_error: OnError,
}

/// The question "empty the target table first" asks before a job starts.
struct TruncateQuestion {
    /// The table as the question names it: the target connection's name, then
    /// the table the form spells.
    label: SharedString,
    /// What the count found, once it has answered.
    rows: Option<u64>,
    /// The count itself; dropping it abandons the count.
    _count: Task<()>,
}

/// Which half of the dialog is on screen.
enum Stage {
    /// Collecting the form.
    Form,
    /// A job is running.
    Running(Running),
    /// The job ended, and the card says how.
    Ended(Ended),
}

/// A job in flight, and the last reading taken of it.
///
/// No byte count: a transfer writes no file and the bridge leaves `bytes` at
/// zero, so a card showing it would only ever show "0 B".
struct Running {
    /// Shared with the polling task; see [`crate::extract_dialog`].
    job: Arc<Mutex<Job>>,
    /// The bridge's own phase text, or empty before the first reading.
    phase: SharedString,
    /// Rows written so far.
    rows_done: u64,
    /// Rows the target refused, under a policy that drops them.
    rows_skipped: u64,
    /// Whether a cancel has been issued and the job has not stopped yet.
    canceling: bool,
}

/// How a job ended.
enum Ended {
    /// The source query was read to its end.
    Done {
        /// Rows written.
        rows: u64,
        /// Rows dropped, which is zero unless the policy allowed any.
        skipped: u64,
        /// Why rows were dropped, in the target driver's words: one per row,
        /// the first ones only (the bridge keeps a hundred), and only under
        /// [`OnError::Log`] — [`OnError::Skip`] counts without keeping any.
        reasons: Vec<SharedString>,
    },
    /// The job failed. The message is the first error's, as the bridge wrote it.
    Failed(SharedString),
    /// The job was canceled. The rows already committed stay in the target,
    /// which is why the count is kept: it is the only record of what landed.
    Canceled {
        /// Rows written before the cancel took.
        rows: u64,
    },
}

/// Modal dialog that copies one object's rows into a table on another
/// connection.
///
/// Create it once with [`TransferDialog::new`], keep the handle, subscribe to
/// [`TransferDialogEvent`], and render it as the last child of a `relative()`
/// root. It renders nothing while [`TransferDialog::is_open`] is `false`.
pub struct TransferDialog {
    /// Whether the dialog is currently visible.
    open: bool,
    /// Focus of the dialog root; the anchor the shell's `Escape` resolves
    /// against.
    focus_handle: FocusHandle,
    /// Whether focus should move into the dialog on the next render.
    pending_focus: bool,
    /// The object the dialog was opened over, captured at that moment.
    target: Option<ObjectTarget>,
    /// The session the source query runs on, and which `JOB_START` is called
    /// on.
    source: Option<SessionHandle>,
    /// Every open connection, as the dropdown lists them.
    targets: Vec<TransferTarget>,
    /// Index into [`TransferDialog::targets`] of the chosen one.
    ///
    /// `None` until the user picks one, when no connection other than the
    /// source is open: see [`default_target`].
    selected_target: Option<usize>,
    /// Whether the connection dropdown is showing its list.
    connection_list_open: bool,
    /// The target schema.
    schema_input: Entity<TextInput>,
    /// The target table's name.
    table_input: Entity<TextInput>,
    /// What writing a row means.
    mode: TransferMode,
    /// Whether the mode dropdown is showing its list.
    mode_list_open: bool,
    /// The `WHERE` clause, without the keyword.
    where_input: Entity<TextInput>,
    /// What a refused row does to the job.
    on_error: OnError,
    /// Whether the policy dropdown is showing its list.
    on_error_list_open: bool,
    /// Which half of the dialog is on screen.
    stage: Stage,
    /// Whether `Escape` over a running job has asked "stop it?" and is
    /// waiting for the answer; see [`crate::extract_dialog::render_stop_question`].
    asking_stop: bool,
    /// A refusal to show under the form — a specification the bridge would not
    /// accept.
    notice: Option<SharedString>,
    /// What the last transfer that started was pointed at and how it wrote,
    /// for the next one to start from; see [`TransferDialog::open`].
    last: Option<LastTransfer>,
    /// "Empty the target table first", waiting for its yes.
    ///
    /// `Some` from the press of "Transfer" in that mode until the question is
    /// answered: the one write mode that destroys rows nobody selected asks
    /// first, naming the table, and starts nothing until it is told to.
    truncate: Option<TruncateQuestion>,
    /// The task that starts the job and then polls it.
    ///
    /// Dropping it cancels the job.
    _poll: Option<Task<()>>,
    /// The label column's width: the widest label of the form in the
    /// language on screen ([`rugpui::fit_label_width`]), measured each frame
    /// so a translated label is not broken mid-word and every row lines up.
    label_width: gpui::Pixels,
}

impl TransferDialog {
    /// Builds the dialog, closed.
    pub fn new(cx: &mut Context<Self>) -> Self {
        // No translated placeholders: these entities are built once, when the
        // shell is, and a placeholder captured then would still be in the old
        // language after the settings dialog switches it. The sample predicate
        // is not a word and reads the same everywhere.
        let schema_input = cx.new(|cx| TextInput::new(cx).tab_index(tab::TARGET_SCHEMA));
        let table_input = cx.new(|cx| TextInput::new(cx).tab_index(tab::TARGET_TABLE));
        let where_input = cx.new(|cx| {
            TextInput::new(cx)
                .placeholder("id > 1000")
                .tab_index(tab::WHERE)
        });

        Self {
            open: false,
            focus_handle: cx.focus_handle(),
            label_width: px(rugpui::modal::FORM_LABEL_WIDTH),
            pending_focus: false,
            target: None,
            source: None,
            targets: Vec::new(),
            selected_target: None,
            connection_list_open: false,
            schema_input,
            table_input,
            mode: TransferMode::default(),
            mode_list_open: false,
            where_input,
            on_error: OnError::default(),
            on_error_list_open: false,
            stage: Stage::Form,
            asking_stop: false,
            notice: None,
            truncate: None,
            last: None,
            _poll: None,
        }
    }

    /// Shows the dialog over `target`, reading through `source`.
    ///
    /// `targets` is every connection the rows could go into, the source
    /// included: copying a table into another schema of the same database is a
    /// real transfer and the bridge's lock is reentrant, so refusing it here
    /// would only be a rule the engine does not have.
    ///
    /// The form starts from the source object's own names — the same schema,
    /// the same table name — because "this table, over there" is the shape of
    /// the command. *Over there* is the part it does not guess at its own
    /// expense: the target connection starts on another open connection, never
    /// on the source's (see [`default_target`]), so a form that is merely
    /// accepted copies somewhere else rather than into the table it reads.
    pub fn open(
        &mut self,
        target: ObjectTarget,
        source: SessionHandle,
        targets: Vec<TransferTarget>,
        cx: &mut Context<Self>,
    ) {
        let defaults = TransferForm::default();
        // The last transfer's target and policies, when it had any: a run of
        // tables copied to the same place is the ordinary case, and choosing
        // the same dropdowns again for every one of them is the chore. The
        // target only while it is still open and is not the source's own.
        let remembered = self.last.as_ref().and_then(|last| {
            targets.iter().position(|candidate| {
                candidate.connection == last.target && candidate.connection != target.connection
            })
        });
        self.selected_target = remembered.or_else(|| default_target(&targets, target.connection));
        self.targets = targets;
        let schema = target.schema.clone().unwrap_or_default();
        let table = target.name.clone();
        self.schema_input
            .update(cx, |input, cx| input.set_content(schema, cx));
        self.table_input
            .update(cx, |input, cx| input.set_content(table, cx));
        self.where_input.update(cx, |input, cx| input.clear(cx));
        self.target = Some(target);
        self.source = Some(source);
        self.mode = self.last.as_ref().map_or(defaults.mode, |last| last.mode);
        self.on_error = self
            .last
            .as_ref()
            .map_or(defaults.on_error, |last| last.on_error);
        self.connection_list_open = false;
        self.mode_list_open = false;
        self.on_error_list_open = false;
        self.stage = Stage::Form;
        self.asking_stop = false;
        self.notice = None;
        self.truncate = None;
        self._poll = None;
        self.open = true;
        self.pending_focus = true;
        cx.notify();
    }

    /// Whether the dialog is visible.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether a job is running under the card.
    ///
    /// The one state nothing but the user's own answer may close the dialog
    /// from: closing cancels (see [`TransferDialog::close`]), and a job of
    /// minutes lost to a stray click or chord is not something anyone asked
    /// for. The shell asks this before it closes the dialog to open another.
    pub fn is_running(&self) -> bool {
        self.open && matches!(self.stage, Stage::Running(_))
    }

    /// What `Enter` means when no control on the card keeps it — a field
    /// that has no submit of its own, or the card itself: start from a form
    /// that can, close a job that ended, and nothing while one runs. A
    /// focused button keeps its own `Enter`, so the answer is never a guess
    /// about which one was meant.
    pub fn confirm(&mut self, cx: &mut Context<Self>) {
        match &self.stage {
            Stage::Form if self.truncate.is_none() && self.spec(cx).is_some() => self.start(cx),
            Stage::Ended(_) => self.dismiss(cx),
            _ => {}
        }
    }

    /// Hides the dialog without emitting an event.
    ///
    /// **A job still running is canceled**, by the drop chain
    /// [`crate::extract_dialog`] documents: the polling task goes, nobody holds
    /// the `Job`, and its `Drop` asks the bridge to stop. Rows already
    /// committed on the target stay there, which is the contract §6 states and
    /// what [`Ended::Canceled`] reports while the card is still up.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.pending_focus = false;
        self.connection_list_open = false;
        self.mode_list_open = false;
        self.on_error_list_open = false;
        self.stage = Stage::Form;
        self.asking_stop = false;
        self._poll = None;
        self.source = None;
        self.targets = Vec::new();
        self.target = None;
        self.notice = None;
        self.truncate = None;
        cx.notify();
    }

    /// Closes the dialog and reports it, so the shell can restore focus.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(TransferDialogEvent::Dismissed);
        self.close(cx);
    }

    /// What `Escape` means here, which depends on what is on screen.
    ///
    /// A dropdown takes it first — there are three of them — then a running
    /// job, where `Escape` is the cancel button and not a close. Only a form or
    /// a finished job is thrown away by it.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.connection_list_open || self.mode_list_open || self.on_error_list_open {
            self.connection_list_open = false;
            self.mode_list_open = false;
            self.on_error_list_open = false;
            cx.notify();
            return;
        }
        // The truncate question is answered "no" by it, and the form it was
        // asked over stays up.
        if self.truncate.take().is_some() {
            cx.notify();
            return;
        }
        if let Stage::Running(running) = &self.stage {
            // Asked rather than done: `Escape` is the key a user reaches for
            // to get out of *anything*, and over a running job getting out
            // means throwing the job away. A second `Escape` answers "keep
            // it running", and a cancel already on its way is not asked
            // about again.
            if self.asking_stop {
                self.asking_stop = false;
            } else if !running.canceling {
                self.asking_stop = true;
            }
            cx.notify();
            return;
        }
        self.dismiss(cx);
    }

    /// The form as a plain value, read out of the widgets.
    fn form(&self, cx: &App) -> TransferForm {
        TransferForm {
            target_schema: self.schema_input.read(cx).content().to_owned(),
            target_table: self.table_input.read(cx).content().to_owned(),
            mode: self.mode,
            where_clause: self.where_input.read(cx).content().to_owned(),
            on_error: self.on_error,
        }
    }

    /// The connection the rows go into.
    fn chosen(&self) -> Option<&TransferTarget> {
        self.targets.get(self.selected_target?)
    }

    /// The specification the form describes, or `None` while it is incomplete
    /// or [`TransferDialog::blocked`].
    fn spec(&self, cx: &App) -> Option<TransferSpec> {
        if self.blocked(cx).is_some() {
            return None;
        }
        let handle = self.chosen()?.session.session().handle();
        build_spec(self.target.as_ref()?, &self.form(cx), handle)
    }

    /// Why "Transfer" cannot be pressed as the form stands, when the reason is
    /// one the user has to be told rather than one they can see.
    ///
    /// Three of them. No target connection chosen, which only happens when the
    /// source's was the only one open; a target whose profile is read-only,
    /// which not every driver would refuse to write into by itself; and a
    /// target that *is* the source — the same session, the same table — which
    /// would read a table and write it back into itself: every row twice on a
    /// table with no primary key, and on "empty the target first" a `DELETE` of
    /// the very rows about to be read. An empty table name is not here: the
    /// disabled button says that one by itself, and the field is right beside
    /// it.
    fn blocked(&self, cx: &App) -> Option<SharedString> {
        let source = self.target.as_ref()?;
        let Some(chosen) = self.chosen() else {
            return Some(if self.targets.len() > 1 {
                ts!("transfer.choose_target")
            } else {
                ts!("transfer.no_other_connection")
            });
        };
        if chosen.read_only {
            return Some(ts!("transfer.read_only"));
        }
        same_table(source, chosen.connection, &self.form(cx)).then(|| ts!("transfer.same_table"))
    }

    /// The target table as the result card names it.
    fn target_name(&self, cx: &App) -> String {
        let form = self.form(cx);
        match non_empty(Some(&form.target_schema)) {
            Some(schema) => format!("{schema}.{}", form.target_table.trim()),
            None => form.target_table.trim().to_owned(),
        }
    }

    /// Starts the job the form describes, and begins polling it.
    ///
    /// `start_transfer` is called on the **source** session and goes on a
    /// background task like everything else that talks to the bridge. A
    /// specification the bridge refuses — an unknown target handle, an upsert
    /// into a table with no primary key — comes back as an error and lands in
    /// the notice line with the form still up, because the fix is in the form.
    fn start(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Form) {
            return;
        }
        if self.mode == TransferMode::TruncateInsert && self.spec(cx).is_some() {
            self.ask_truncate(cx);
            return;
        }
        self.begin(cx);
    }

    /// Puts the "empty the target table first" question up, and counts what
    /// it would delete.
    ///
    /// The count is a courtesy rather than a precondition: it goes to the
    /// target's own session on a background task and lands in the question if
    /// and when it answers, and a table the count cannot read — a name typed
    /// in a case the server folds differently, a table that is not there yet —
    /// leaves the question asked without a number rather than not asked.
    fn ask_truncate(&mut self, cx: &mut Context<Self>) {
        let Some(chosen) = self.chosen() else {
            return;
        };
        let table = self.target_name(cx);
        let label = SharedString::from(format!("{} / {table}", chosen.name));
        let session = chosen.session.clone();
        let counting = cx.background_spawn(async move { count_rows(&session, &table) });
        let task = cx.spawn(async move |dialog, cx| {
            let rows = counting.await;
            dialog
                .update(cx, |dialog, cx| {
                    if let Some(question) = &mut dialog.truncate {
                        question.rows = rows;
                        cx.notify();
                    }
                })
                .ok();
        });
        self.truncate = Some(TruncateQuestion {
            label,
            rows: None,
            _count: task,
        });
        cx.notify();
    }

    /// "Empty and transfer": the question was answered yes.
    fn confirm_truncate(&mut self, cx: &mut Context<Self>) {
        if self.truncate.take().is_some() {
            self.begin(cx);
        }
    }

    /// Starts the job, past every question the form asks first.
    fn begin(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Form) {
            return;
        }
        let (Some(spec), Some(source), Some(target)) = (
            self.spec(cx),
            self.source.clone(),
            self.chosen().map(|chosen| chosen.session.clone()),
        ) else {
            return;
        };
        // The job commits every so many rows and rolls back its tail on a
        // failure, on the target's own session — the one its query editors
        // share — so it would end an open transaction of theirs along the way.
        if target.has_uncommitted() {
            self.notice = Some(target.uncommitted_refusal());
            cx.notify();
            return;
        }
        self.notice = None;
        if let Some(chosen) = self.chosen() {
            self.last = Some(LastTransfer {
                target: chosen.connection,
                // Never carried over: the one mode that deletes rows is chosen
                // afresh each time, not inherited from the transfer before.
                mode: match self.mode {
                    TransferMode::TruncateInsert => TransferMode::Insert,
                    mode => mode,
                },
                on_error: self.on_error,
            });
        }

        // Both handles travel into the task and back out of the first step.
        // They are what keep the two sessions — and any tunnels under them —
        // alive for the length of the job; the job itself carries no claim on
        // either, and the target's is named only by an `i64` in the spec.
        let starting = cx.background_spawn(async move {
            let outcome = source.session().start_transfer(&spec);
            (source, target, outcome)
        });

        self._poll = Some(cx.spawn(async move |dialog, cx| {
            let (_source, _target, outcome) = starting.await;
            let job = match outcome {
                Ok(job) => Arc::new(Mutex::new(job)),
                Err(error) => {
                    dialog
                        .update(cx, |dialog, cx| {
                            dialog.notice = Some(SharedString::from(format!("{error}")));
                            cx.notify();
                        })
                        .ok();
                    return;
                }
            };

            if dialog
                .update(cx, |dialog, cx| dialog.enter_progress(Arc::clone(&job), cx))
                .is_err()
            {
                return;
            }

            loop {
                let reading = cx
                    .background_spawn({
                        let job = Arc::clone(&job);
                        async move { job.lock().poll() }
                    })
                    .await;
                let carry_on = dialog
                    .update(cx, |dialog, cx| dialog.deliver(reading, cx))
                    .unwrap_or(false);
                if !carry_on {
                    return;
                }
                cx.background_executor().timer(POLL_INTERVAL).await;
            }
        }));
        cx.notify();
    }

    /// Presses "Transfer", for the shell's tests, which cannot reach the
    /// button through a window they do not lay out.
    #[cfg(test)]
    pub(crate) fn press_start(&mut self, cx: &mut Context<Self>) {
        self.start(cx);
    }

    /// Points the form at candidate `target` and table `table`, for the same
    /// tests: the dropdown and the field are a click and some typing away.
    #[cfg(test)]
    pub(crate) fn point_at_for_test(&mut self, target: usize, table: &str, cx: &mut Context<Self>) {
        self.selected_target = Some(target);
        let table = table.to_string();
        self.table_input
            .update(cx, |input, cx| input.set_content(table, cx));
    }

    /// Switches the card into progress mode, before the first reading.
    fn enter_progress(&mut self, job: Arc<Mutex<Job>>, cx: &mut Context<Self>) {
        self.stage = Stage::Running(Running {
            job,
            phase: SharedString::default(),
            rows_done: 0,
            rows_skipped: 0,
            canceling: false,
        });
        cx.notify();
    }

    /// Records one reading. Answers whether the loop should take another.
    ///
    /// **A terminal reading retires the job's handle inside the bridge**, so a
    /// further poll would be a protocol error — which is why this, and not the
    /// task, is what decides that the loop stops.
    fn deliver(
        &mut self,
        reading: rudbman_jdbc::Result<JobProgress>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Stage::Running(running) = &mut self.stage else {
            // The dialog was closed under the task; there is nothing to record
            // and nothing left to poll.
            return false;
        };

        let progress = match reading {
            Ok(progress) => progress,
            Err(error) => {
                self.asking_stop = false;
                self.stage = Stage::Ended(Ended::Failed(SharedString::from(format!("{error}"))));
                cx.notify();
                return false;
            }
        };

        running.phase = SharedString::from(progress.phase.clone());
        running.rows_done = progress.rows_done;
        running.rows_skipped = progress.rows_skipped;

        if !progress.is_terminal() {
            cx.notify();
            return true;
        }

        // A job that ended while "stop it?" was up has answered the question
        // itself.
        self.asking_stop = false;
        self.stage = Stage::Ended(match progress.state {
            JobState::Done => Ended::Done {
                rows: progress.rows_done,
                skipped: progress.rows_skipped,
                // A job that finished stopped at no error of its own, so every
                // error it reports is a row the policy logged and dropped.
                reasons: progress
                    .errors
                    .iter()
                    .map(|error| SharedString::from(error.message.clone()))
                    .collect(),
            },
            JobState::Canceled => Ended::Canceled {
                rows: progress.rows_done,
            },
            // `Running` cannot reach here — `is_terminal` excluded it — and a
            // failure without an error envelope is a bridge that broke its own
            // contract, so the fallback says so rather than showing nothing.
            JobState::Failed | JobState::Running => Ended::Failed(
                progress
                    .errors
                    .first()
                    .map(|error| SharedString::from(error.message.clone()))
                    .unwrap_or_else(|| ts!("transfer.failed_unknown")),
            ),
        });
        cx.notify();
        false
    }

    /// Asks the job to stop.
    ///
    /// The card stays up: a cancel reaches both statements — the source
    /// `SELECT` and the target batch — and the state that follows is still read
    /// by a poll.
    fn request_cancel(&mut self, cx: &mut Context<Self>) {
        self.asking_stop = false;
        let Stage::Running(running) = &mut self.stage else {
            return;
        };
        if running.canceling {
            return;
        }
        running.canceling = true;
        // Taken on the UI thread rather than handed to a task: the bridge's
        // cancel is detached and quick, and a task would arrive after the work
        // it was meant to stop.
        if let Err(error) = running.job.lock().cancel() {
            log::warn!("canceling the transfer failed: {error}");
        }
        cx.notify();
    }

    /// Moves focus into the dialog when it opens, so `Escape` reaches the shell
    /// from inside it.
    fn apply_pending_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pending_focus {
            return;
        }
        self.pending_focus = false;
        let handle = self.focus_handle.clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    /// The source object row, which every half of the dialog shows.
    fn render_object(&self, cx: &App) -> impl IntoElement + use<> {
        let chrome = theme(cx);
        let name = self
            .target
            .as_ref()
            .map(ObjectTarget::qualified)
            .unwrap_or_default();
        form_row(
            ts!("transfer.object"),
            div().text_color(chrome.text).child(name),
        )
        .label_width(self.label_width)
    }

    /// The form half: everything the job is described by.
    fn render_form(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();

        let connection = Select::new("transfer-connection")
            .chevron_icon(icons::CHEVRON_DOWN)
            .options(
                self.targets
                    .iter()
                    .map(|candidate| candidate.name.clone())
                    .collect::<Vec<_>>(),
            )
            .selected(self.chosen().map(|chosen| chosen.name.clone()))
            .open(self.connection_list_open)
            .tab_index(tab::TARGET_CONNECTION)
            .on_select({
                let this = this.clone();
                // By index: two profiles may legitimately share a name, and
                // what is being chosen is a session rather than a label.
                move |index, _label, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        if index < dialog.targets.len() {
                            dialog.selected_target = Some(index);
                            cx.notify();
                        }
                    });
                }
            })
            .on_open_change({
                let this = this.clone();
                move |open, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        dialog.connection_list_open = open;
                        cx.notify();
                    });
                }
            });

        let mode = Select::new("transfer-mode")
            .chevron_icon(icons::CHEVRON_DOWN)
            .options(MODES.iter().map(|mode| mode_label(*mode)))
            .selected(Some(mode_label(self.mode)))
            .open(self.mode_list_open)
            .tab_index(tab::MODE)
            .on_select({
                let this = this.clone();
                move |index, _label, _window, cx| {
                    let Some(mode) = MODES.get(index).copied() else {
                        return;
                    };
                    this.update(cx, |dialog, cx| {
                        dialog.mode = mode;
                        cx.notify();
                    });
                }
            })
            .on_open_change({
                let this = this.clone();
                move |open, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        dialog.mode_list_open = open;
                        cx.notify();
                    });
                }
            });

        let on_error = Select::new("transfer-on-error")
            .chevron_icon(icons::CHEVRON_DOWN)
            .options(POLICIES.iter().map(|policy| policy_label(*policy)))
            .selected(Some(policy_label(self.on_error)))
            .open(self.on_error_list_open)
            .tab_index(tab::ON_ERROR)
            .on_select({
                let this = this.clone();
                move |index, _label, _window, cx| {
                    let Some(policy) = POLICIES.get(index).copied() else {
                        return;
                    };
                    this.update(cx, |dialog, cx| {
                        dialog.on_error = policy;
                        cx.notify();
                    });
                }
            })
            .on_open_change({
                let this = this.clone();
                move |open, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        dialog.on_error_list_open = open;
                        cx.notify();
                    });
                }
            });

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.render_object(cx))
            .child(
                form_row(ts!("transfer.target_connection"), connection)
                    .label_width(self.label_width),
            )
            .child(
                form_row(ts!("transfer.target_schema"), self.schema_input.clone())
                    .label_width(self.label_width),
            )
            .child(
                form_row(ts!("transfer.target_table"), self.table_input.clone())
                    .label_width(self.label_width),
            )
            .child(form_row(ts!("transfer.mode"), mode).label_width(self.label_width))
            .child(
                form_row(ts!("transfer.where"), self.where_input.clone())
                    .label_width(self.label_width),
            )
            .child(form_row(ts!("transfer.on_error"), on_error).label_width(self.label_width))
    }

    /// The progress half: what the job is doing, and how far it has got.
    fn render_running(
        &self,
        running: &Running,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let chrome = theme(cx);
        let phase = if running.phase.is_empty() {
            ts!("transfer.starting")
        } else {
            running.phase.clone()
        };
        // Only once something has actually been dropped: a permanent "0
        // skipped" beside the row count is a number that says nothing, and its
        // appearing is the signal.
        let skipped = (running.rows_skipped > 0).then(|| {
            div()
                .text_size(rugpui::TextSize::Sm.size(cx))
                .text_color(chrome.danger)
                .child(ts!("transfer.skipped", skipped = running.rows_skipped))
        });

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.render_object(cx))
            .child(
                div()
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .text_color(chrome.text_muted)
                    .child(if running.canceling {
                        ts!("transfer.canceling")
                    } else {
                        phase
                    }),
            )
            .child(
                div()
                    .text_color(chrome.text)
                    .child(ts!("transfer.counters", rows = running.rows_done)),
            )
            .children(skipped)
    }

    /// The card a finished job leaves behind.
    fn render_ended(&self, ended: &Ended, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let chrome = theme(cx);
        let table = self.target_name(cx);

        let reasons = match ended {
            Ended::Done {
                skipped, reasons, ..
            } if !reasons.is_empty() => Some((*skipped, reasons.clone())),
            _ => None,
        };
        let (message, color) = match ended {
            Ended::Done { rows, skipped, .. } => {
                let mut message = ts!("transfer.done", rows = rows, table = table).to_string();
                if *skipped > 0 {
                    message.push(' ');
                    message.push_str(&ts!("transfer.done_skipped", skipped = skipped));
                }
                (SharedString::from(message), chrome.success)
            }
            // The committed rows are named because they are still there: a
            // canceled transfer is not an undone one, and a user who does not
            // know how much landed cannot decide what to do next.
            Ended::Canceled { rows } => (
                ts!("transfer.canceled", rows = rows, table = table),
                chrome.text,
            ),
            Ended::Failed(message) => (
                ts!("transfer.failed", error = message.as_ref()),
                chrome.danger,
            ),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.render_object(cx))
            .child(
                div()
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .text_color(color)
                    .child(message),
            )
            .children(reasons.map(|(skipped, reasons)| {
                // What "record why" recorded: the first few, one line each,
                // and a count of the rest — of the rows skipped rather than of
                // the reasons kept, since the bridge stops keeping them at a
                // hundred.
                const SHOWN: usize = 5;
                let shown = reasons.len().min(SHOWN);
                let more = skipped.saturating_sub(shown as u64);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .child(
                        div()
                            .text_color(chrome.text)
                            .child(ts!("transfer.skipped_reasons")),
                    )
                    .children(reasons.into_iter().take(SHOWN).map(|reason| {
                        div()
                            .text_color(chrome.text_muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(reason)
                    }))
                    .children((more > 0).then(|| {
                        div()
                            .text_color(chrome.text_muted)
                            .child(ts!("transfer.skipped_more", count = more))
                    }))
            }))
    }

    /// The button row, which is a different pair in each stage.
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let chrome = theme(cx);

        // A refusal the bridge gave wins over the form's own, which would only
        // say again what the form already shows.
        let blocked = matches!(self.stage, Stage::Form)
            .then(|| self.blocked(cx))
            .flatten();
        let notice = self.notice.clone().or(blocked).map(|message| {
            div()
                .flex_1()
                .min_w_0()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.danger)
                .child(message)
        });

        // The truncate question takes the whole row: the two buttons that
        // answer it stand where "Transfer" was, so the press that asked cannot
        // land a second time on the answer that destroys.
        if let Some(question) = &self.truncate {
            let text = match question.rows {
                Some(rows) => ts!(
                    "transfer.truncate_confirm_rows",
                    table = question.label.to_string(),
                    rows = rows
                ),
                None => ts!(
                    "transfer.truncate_confirm",
                    table = question.label.to_string()
                ),
            };
            let keep = this.clone();
            let go = this.clone();
            return div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rugpui::TextSize::Sm.size(cx))
                        .text_color(chrome.danger)
                        .child(text),
                )
                .child(
                    Button::new("transfer-truncate-cancel", ts!("common.cancel"))
                        .variant(ButtonVariant::Secondary)
                        .tab_index(tab::DISMISS)
                        .on_click(move |_, _window, cx| {
                            keep.update(cx, |dialog, cx| {
                                dialog.truncate = None;
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("transfer-truncate-confirm", ts!("transfer.truncate_start"))
                        .variant(ButtonVariant::Danger)
                        .tab_index(tab::START)
                        .on_click(move |_, _window, cx| {
                            go.update(cx, |dialog, cx| dialog.confirm_truncate(cx));
                        }),
                );
        }

        let buttons = match &self.stage {
            Stage::Form => {
                let ready = self.spec(cx).is_some();
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        Button::new("transfer-cancel", ts!("common.cancel"))
                            .variant(ButtonVariant::Secondary)
                            .tab_index(tab::DISMISS)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |dialog, cx| dialog.dismiss(cx));
                                }
                            }),
                    )
                    .child(
                        Button::new("transfer-start", ts!("transfer.start"))
                            .variant(ButtonVariant::Primary)
                            .disabled(!ready)
                            .tab_index(tab::START)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |dialog, cx| dialog.start(cx));
                                }
                            }),
                    )
            }
            Stage::Running(_) if self.asking_stop => {
                let keep = this.clone();
                let stop = this.clone();
                return crate::extract_dialog::render_stop_question(
                    "transfer",
                    ts!("transfer.stop_question"),
                    move |cx| {
                        keep.update(cx, |dialog, cx| {
                            dialog.asking_stop = false;
                            cx.notify();
                        });
                    },
                    move |cx| {
                        stop.update(cx, |dialog, cx| dialog.request_cancel(cx));
                    },
                    cx,
                );
            }
            Stage::Running(running) => div().flex().flex_row().gap(px(8.)).child(
                Button::new("transfer-stop", ts!("common.cancel"))
                    .variant(ButtonVariant::Secondary)
                    .disabled(running.canceling)
                    .tab_index(tab::DISMISS)
                    .on_click({
                        let this = this.clone();
                        move |_, _window, cx| {
                            this.update(cx, |dialog, cx| dialog.request_cancel(cx));
                        }
                    }),
            ),
            Stage::Ended(_) => div().flex().flex_row().gap(px(8.)).child(
                Button::new("transfer-close", ts!("common.close"))
                    .variant(ButtonVariant::Primary)
                    .tab_index(tab::DISMISS)
                    .on_click({
                        let this = this.clone();
                        move |_, _window, cx| {
                            this.update(cx, |dialog, cx| dialog.dismiss(cx));
                        }
                    }),
            ),
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .children(notice)
            .child(div().flex_1())
            .child(buttons)
    }
}

/// The label the dropdown lists one write mode under.
fn mode_label(mode: TransferMode) -> SharedString {
    match mode {
        TransferMode::Insert => ts!("transfer.mode_insert"),
        TransferMode::Upsert => ts!("transfer.mode_upsert"),
        TransferMode::TruncateInsert => ts!("transfer.mode_truncate"),
    }
}

/// The label the dropdown lists one error policy under.
fn policy_label(policy: OnError) -> SharedString {
    match policy {
        OnError::Abort => ts!("transfer.on_error_abort"),
        OnError::Skip => ts!("transfer.on_error_skip"),
        OnError::Log => ts!("transfer.on_error_log"),
    }
}

impl EventEmitter<TransferDialogEvent> for TransferDialog {}

impl Focusable for TransferDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl TransferDialog {
    /// Every label the form can show, for [`rugpui::fit_label_width`].
    fn form_labels(&self) -> Vec<SharedString> {
        vec![
            ts!("transfer.object"),
            ts!("transfer.target_connection"),
            ts!("transfer.target_schema"),
            ts!("transfer.target_table"),
            ts!("transfer.mode"),
            ts!("transfer.where"),
            ts!("transfer.on_error"),
        ]
    }
}

impl Render for TransferDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.label_width = rugpui::fit_label_width(self.form_labels(), window, cx);
        if !self.open {
            return div().id("transfer-dialog");
        }

        self.apply_pending_focus(window, cx);

        let body = match &self.stage {
            Stage::Form => self.render_form(cx).into_any_element(),
            Stage::Running(running) => self.render_running(running, cx).into_any_element(),
            Stage::Ended(ended) => self.render_ended(ended, cx).into_any_element(),
        };
        let footer = self.render_footer(cx);

        let on_dismiss = {
            let this = cx.entity();
            move |_window: &mut Window, cx: &mut App| {
                this.update(cx, |dialog, cx| dialog.escape(cx));
            }
        };
        let confirm = {
            let this = cx.entity();
            move |_window: &mut Window, cx: &mut App| {
                this.update(cx, |dialog, cx| dialog.confirm(cx));
            }
        };

        // Absolute and full-size for the same reason as the other dialogs: an
        // absolutely positioned child is laid out against its direct parent.
        div()
            .id("transfer-dialog")
            .absolute()
            .inset_0()
            .size_full()
            .track_focus(&self.focus_handle)
            .child(
                modal(
                    "transfer-modal",
                    ts!("transfer.title"),
                    rugpui::scaled(DIALOG_WIDTH, cx),
                    body,
                    on_dismiss,
                )
                .footer(footer)
                // A press beside the card is the least deliberate gesture
                // there is, so while a job runs it is the one that does
                // nothing at all — not even ask; `Escape` asks (see
                // `escape`).
                .backdrop_dismisses(!self.is_running())
                .on_confirm(confirm),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, WindowHandle};
    use rudbman_core::AppSettings;
    use rudbman_jdbc::{StatementSpec, Value};

    use super::*;
    use crate::connection::{self, Connected};
    use crate::explorer::Folder;

    /// The source object every test below transfers.
    fn object(name: &str) -> ObjectTarget {
        ObjectTarget {
            connection: ConnectionId(1),
            catalog: None,
            schema: Some("PUBLIC".to_string()),
            folder: Folder::Tables,
            name: name.to_string(),
        }
    }

    /// A live H2 database with `setup` already run against it.
    ///
    /// Every call opens a database of its own — the profile carries a fresh
    /// name — which is what makes a transfer between two of these a transfer
    /// between two databases rather than one session talking to itself.
    fn h2(name: &str, setup: &[&str]) -> Connected {
        let mut profile = connection::h2::profile(name);
        profile.url = format!("{};DB_CLOSE_DELAY=-1", profile.url);
        profile.confirm_writes = false;
        profile.read_only = false;
        let connected = connection::connect(
            &profile,
            &connection::h2::driver(),
            &connection::Credentials::typed(Some(String::new()), None),
            &AppSettings::default(),
        )
        .expect("H2 opens an in-memory database without a server");

        for sql in setup {
            connected
                .session()
                .execute(&StatementSpec::new(*sql))
                .unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
        connected
    }

    /// How many rows one table holds, read on the calling thread.
    fn count(connected: &Connected, table: &str) -> i64 {
        let cursor = connected
            .session()
            .execute(&StatementSpec::new(format!("SELECT COUNT(*) FROM {table}")))
            .expect("the count runs");
        let batch = cursor.fetch(1).expect("the count has a row");
        match batch.value(0, 0) {
            Some(Value::I64(count)) => count,
            other => panic!("expected a count, got {other:?}"),
        }
    }

    /// A window holding nothing but the dialog, open over `name` on `source`
    /// and already pointed at `target`.
    fn dialog(
        source: &Connected,
        target: &Connected,
        name: &str,
        cx: &mut TestAppContext,
    ) -> WindowHandle<TransferDialog> {
        cx.update(|cx| {
            rugpui::init(cx);
        });
        let candidates = vec![
            TransferTarget {
                connection: ConnectionId(1),
                name: SharedString::from("source"),
                session: source.handle(),
                read_only: false,
            },
            TransferTarget {
                connection: ConnectionId(2),
                name: SharedString::from("target"),
                session: target.handle(),
                read_only: false,
            },
        ];
        let object = object(name);
        let session = source.handle();
        let window = cx.add_window(|_window, cx| TransferDialog::new(cx));
        window
            .update(cx, |dialog, _window, cx| {
                dialog.open(object, session, candidates, cx);
                // The dropdown would be a click; the field behind it is what
                // the click sets.
                dialog.selected_target = Some(1);
            })
            .expect("the window is open");
        window
    }

    /// Runs the poll loop to its end, moving the test clock the way the real
    /// one moves on its own.
    ///
    /// `run_until_parked` runs what is ready; it does *not* advance the
    /// simulated clock, so a loop that sleeps between readings has to be walked
    /// forward one interval at a time. The one real millisecond per turn is
    /// what lets the bridge thread — which is not simulated — actually move.
    fn drive(window: &WindowHandle<TransferDialog>, cx: &mut TestAppContext) {
        for _ in 0..2_000 {
            cx.run_until_parked();
            let ended = window
                .update(cx, |dialog, _window, _cx| {
                    matches!(dialog.stage, Stage::Ended(_))
                })
                .expect("the window is open");
            if ended {
                return;
            }
            cx.executor().advance_clock(POLL_INTERVAL);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the job never reported a terminal state");
    }

    #[test]
    fn the_form_becomes_the_specification_the_bridge_is_sent() {
        let source = object("ORDERS");

        // The default form, which is what opening the dialog over an object
        // produces: the same name in the same schema, inserted, stopping at the
        // first row the target refuses.
        let plain = TransferForm {
            target_schema: "PUBLIC".to_string(),
            target_table: "ORDERS".to_string(),
            ..TransferForm::default()
        };
        let spec = build_spec(&source, &plain, 7).expect("a target table is all that is required");
        assert_eq!(spec.source_sql, "SELECT * FROM PUBLIC.ORDERS");
        assert_eq!(spec.target_session, 7);
        assert_eq!(spec.target_table.name, "ORDERS");
        assert_eq!(spec.target_table.schema.as_deref(), Some("PUBLIC"));
        // Never asked for and never sent: the form has no catalog field.
        assert_eq!(spec.target_table.catalog, None);
        assert_eq!(spec.mode, TransferMode::Insert);
        assert_eq!(spec.on_error, OnError::Abort);
        // The throughput defaults the form deliberately does not offer.
        assert_eq!(spec.batch_size, 500);
        assert_eq!(spec.commit_every, 10_000);
        // Absent, which is what asks the bridge to use the source result set's
        // own column names — and `SELECT *` means those are the source
        // table's.
        assert!(spec.column_map.is_empty());

        // The WHERE joins the query with its keyword, trimmed the way the
        // extraction dialog trims its own.
        let narrowed = TransferForm {
            target_table: "ORDERS".to_string(),
            where_clause: "  state = 'open'  ".to_string(),
            ..plain.clone()
        };
        assert_eq!(
            build_spec(&source, &narrowed, 1)
                .expect("a target table is enough")
                .source_sql,
            "SELECT * FROM PUBLIC.ORDERS WHERE state = 'open'"
        );

        // A blank target schema is no schema, not an empty one: the rows go
        // wherever the target connection is pointed.
        let unscoped = TransferForm {
            target_schema: "   ".to_string(),
            ..plain.clone()
        };
        assert_eq!(
            build_spec(&source, &unscoped, 1)
                .expect("a target table is enough")
                .target_table
                .schema,
            None
        );

        // A source with no schema of its own queries the bare name.
        let mut bare = source.clone();
        bare.schema = None;
        assert_eq!(
            build_spec(&bare, &plain, 1)
                .expect("a target table is enough")
                .source_sql,
            "SELECT * FROM ORDERS"
        );

        // Every dropdown value reaches the wire, and the pairs are the ones
        // the labels claim.
        for (mode, policy) in [
            (TransferMode::Insert, OnError::Abort),
            (TransferMode::Upsert, OnError::Skip),
            (TransferMode::TruncateInsert, OnError::Log),
        ] {
            let form = TransferForm {
                mode,
                on_error: policy,
                ..plain.clone()
            };
            let spec = build_spec(&source, &form, 1).expect("a target table is enough");
            assert_eq!(spec.mode, mode);
            assert_eq!(spec.on_error, policy);
        }
    }

    /// One candidate per connection id, all over the same session — which
    /// session a candidate holds plays no part in which one is picked.
    fn candidates(session: &Connected, ids: &[u64]) -> Vec<TransferTarget> {
        ids.iter()
            .map(|id| TransferTarget {
                connection: ConnectionId(*id),
                name: SharedString::from(format!("connection {id}")),
                session: session.handle(),
                read_only: false,
            })
            .collect()
    }

    /// The form never starts pointed at the table it reads: another open
    /// connection when there is one, and nothing at all when there is not.
    #[test]
    fn the_target_starts_on_another_connection_or_on_none() {
        let session = h2("transfer-default-target", &[]);
        assert_eq!(
            default_target(&candidates(&session, &[1, 2, 3]), ConnectionId(1)),
            Some(1),
            "the first connection that is not the source's"
        );
        assert_eq!(
            default_target(&candidates(&session, &[3, 1, 2]), ConnectionId(1)),
            Some(0),
            "in tab order, wherever the source's own tab stands"
        );
        assert_eq!(
            default_target(&candidates(&session, &[1]), ConnectionId(1)),
            None,
            "the source alone is no guess at all"
        );

        let mut some_read_only = candidates(&session, &[1, 2, 3]);
        some_read_only[1].read_only = true;
        assert_eq!(
            default_target(&some_read_only, ConnectionId(1)),
            Some(2),
            "one that can be written into comes first"
        );
        some_read_only[2].read_only = true;
        assert_eq!(
            default_target(&some_read_only, ConnectionId(1)),
            Some(1),
            "with none, the form says why rather than pointing at nothing"
        );
    }

    /// The same session, schema and name is the same table, whatever the case
    /// it is typed in — and a blank schema on the same session may be it too.
    #[test]
    fn the_source_table_is_recognized_as_its_own_target() {
        let source = object("ORDERS");
        let form = |schema: &str, table: &str| TransferForm {
            target_schema: schema.to_string(),
            target_table: table.to_string(),
            ..TransferForm::default()
        };
        assert!(same_table(
            &source,
            ConnectionId(1),
            &form("PUBLIC", "ORDERS")
        ));
        assert!(same_table(
            &source,
            ConnectionId(1),
            &form("public", " orders ")
        ));
        assert!(same_table(&source, ConnectionId(1), &form("", "ORDERS")));
        assert!(
            !same_table(&source, ConnectionId(2), &form("PUBLIC", "ORDERS")),
            "the same name on another connection is the copy the command is for"
        );
        assert!(
            !same_table(&source, ConnectionId(1), &form("ARCHIVE", "ORDERS")),
            "another schema of the same database is a real target"
        );
        assert!(!same_table(
            &source,
            ConnectionId(1),
            &form("PUBLIC", "ORDERS_OLD")
        ));
    }

    /// Opened with nothing but the source to write into, the dialog points at
    /// nothing and says why "Transfer" will not press; pointed back at the
    /// source by hand, it says the target is the source and still will not.
    #[gpui::test]
    fn the_source_table_is_never_a_target_it_can_start_on(cx: &mut TestAppContext) {
        let source = h2("transfer-self-source", &["CREATE TABLE ORDERS (ID INT)"]);
        cx.update(rugpui::init);
        let window = cx.add_window(|_window, cx| TransferDialog::new(cx));
        let session = source.handle();
        window
            .update(cx, |dialog, _window, cx| {
                dialog.open(object("ORDERS"), session, candidates(&source, &[1]), cx);
                assert_eq!(dialog.selected_target, None);
                assert!(dialog.spec(cx).is_none(), "nothing to point the job at");
                assert_eq!(
                    dialog.blocked(cx),
                    Some(ts!("transfer.no_other_connection"))
                );

                dialog.selected_target = Some(0);
                assert_eq!(dialog.blocked(cx), Some(ts!("transfer.same_table")));
                assert!(dialog.spec(cx).is_none());
                dialog.start(cx);
                assert!(matches!(dialog.stage, Stage::Form), "the press did nothing");

                // Another table of the same database is a transfer it allows.
                dialog
                    .table_input
                    .update(cx, |input, cx| input.set_content("ORDERS_COPY", cx));
                assert_eq!(dialog.blocked(cx), None);
                assert!(dialog.spec(cx).is_some());
            })
            .expect("the window is open");
    }

    /// A connection whose profile is read-only is listed and never written
    /// into, whichever write mode asks, and the form says why. H2 would take
    /// the rows: its `setReadOnly` changes nothing. Reading from one stays
    /// allowed.
    #[gpui::test]
    fn a_read_only_target_is_shown_and_never_started_on(cx: &mut TestAppContext) {
        let table = "CREATE TABLE ORDERS (ID INT)";
        let source = h2(
            "transfer-read-only-source",
            &[table, "INSERT INTO ORDERS VALUES (1)"],
        );
        let target = h2(
            "transfer-read-only-target",
            &[table, "INSERT INTO ORDERS VALUES (7), (8)"],
        );
        let window = dialog(&source, &target, "ORDERS", cx);

        window
            .update(cx, |dialog, _window, cx| {
                dialog.targets[1].read_only = true;
                for mode in MODES {
                    dialog.mode = mode;
                    assert_eq!(dialog.blocked(cx), Some(ts!("transfer.read_only")));
                    assert!(dialog.spec(cx).is_none());
                    dialog.start(cx);
                    assert!(dialog.truncate.is_none(), "nothing to confirm");
                    dialog.begin(cx);
                    assert!(dialog._poll.is_none(), "no job was started");
                    assert!(matches!(dialog.stage, Stage::Form));
                }
            })
            .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(count(&target, "ORDERS"), 2, "nothing was emptied or added");

        window
            .update(cx, |dialog, _window, cx| {
                dialog.targets[0].read_only = true;
                dialog.targets[1].read_only = false;
                dialog.mode = TransferMode::Insert;
                assert_eq!(dialog.blocked(cx), None, "a read-only source is read");
                dialog.start(cx);
            })
            .expect("the window is open");
        drive(&window, cx);
        assert_eq!(count(&target, "ORDERS"), 3);
    }

    /// "Empty the target table first" deletes nothing until it is told yes,
    /// and the question counts what it would delete.
    #[gpui::test]
    fn emptying_the_target_asks_first_and_counts_what_goes(cx: &mut TestAppContext) {
        let source = h2(
            "transfer-truncate-source",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY)",
                "INSERT INTO ORDERS VALUES (1), (2), (3)",
            ],
        );
        let target = h2(
            "transfer-truncate-target",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY)",
                "INSERT INTO ORDERS VALUES (7), (8)",
            ],
        );
        let window = dialog(&source, &target, "ORDERS", cx);

        window
            .update(cx, |dialog, _window, cx| {
                dialog.mode = TransferMode::TruncateInsert;
                dialog.start(cx);
                assert!(matches!(dialog.stage, Stage::Form), "only asked so far");
                let question = dialog.truncate.as_ref().expect("the question is up");
                assert_eq!(question.label.as_ref(), "target / PUBLIC.ORDERS");
            })
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(cx, |dialog, _window, _cx| {
                let question = dialog.truncate.as_ref().expect("still asking");
                assert_eq!(question.rows, Some(2), "the two rows it would delete");
            })
            .expect("the window is open");
        assert_eq!(count(&target, "ORDERS"), 2, "asking deleted nothing");

        // `Escape` answers no, and the form stays up.
        window
            .update(cx, |dialog, _window, cx| {
                dialog.escape(cx);
                assert!(dialog.truncate.is_none());
                assert!(dialog.is_open());
                dialog.start(cx);
                dialog.confirm_truncate(cx);
            })
            .expect("the window is open");
        drive(&window, cx);

        window
            .update(cx, |dialog, _window, _cx| {
                assert!(matches!(
                    dialog.stage,
                    Stage::Ended(Ended::Done { rows: 3, .. })
                ));
            })
            .expect("the window is open");
        assert_eq!(
            count(&target, "ORDERS"),
            3,
            "emptied, then filled from the source"
        );
    }

    #[test]
    fn without_a_target_table_there_is_nothing_to_send() {
        let source = object("ORDERS");

        // This is what disables the "Transfer" button. A schema alone names no
        // table, and a name of nothing but spaces is not a name.
        for table in ["", "   "] {
            assert!(
                build_spec(
                    &source,
                    &TransferForm {
                        target_schema: "PUBLIC".to_string(),
                        target_table: table.to_string(),
                        ..TransferForm::default()
                    },
                    1
                )
                .is_none(),
                "{table:?} was accepted as a table name"
            );
        }

        // And the name it does send is trimmed, so a stray space cannot become
        // part of an identifier the target has to quote.
        assert_eq!(
            build_spec(
                &source,
                &TransferForm {
                    target_table: "  ORDERS  ".to_string(),
                    ..TransferForm::default()
                },
                1
            )
            .expect("a name with spaces round it is still a name")
            .target_table
            .name,
            "ORDERS"
        );
    }

    /// Every half of the dialog lays out, in every shape it can take.
    ///
    /// A render test rather than an assertion about pixels: the three dropdowns
    /// and the skipped-row line are built conditionally, and a branch that is
    /// never drawn is a branch that can panic on the day it is.
    #[gpui::test]
    fn every_shape_of_the_dialog_lays_out(cx: &mut TestAppContext) {
        let source = h2("transfer-render-source", &["CREATE TABLE ORDERS (ID INT)"]);
        let target = h2("transfer-render-target", &["CREATE TABLE ORDERS (ID INT)"]);
        let window = dialog(&source, &target, "ORDERS", cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);

        for (mode, policy, list) in [
            (TransferMode::Insert, OnError::Abort, 0),
            (TransferMode::Upsert, OnError::Skip, 1),
            (TransferMode::TruncateInsert, OnError::Log, 2),
        ] {
            window
                .update(&mut cx, |dialog, _window, cx| {
                    dialog.mode = mode;
                    dialog.on_error = policy;
                    dialog.connection_list_open = list == 0;
                    dialog.mode_list_open = list == 1;
                    dialog.on_error_list_open = list == 2;
                    cx.notify();
                })
                .expect("the window is open");
            cx.run_until_parked();
        }

        // The truncate question, before and after its count has answered, and
        // the form's own refusal line with no target chosen.
        window
            .update(&mut cx, |dialog, _window, cx| {
                dialog.connection_list_open = false;
                dialog.mode_list_open = false;
                dialog.on_error_list_open = false;
                dialog.start(cx);
                assert!(dialog.truncate.is_some());
            })
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(&mut cx, |dialog, _window, cx| {
                dialog.truncate = None;
                dialog.selected_target = None;
                cx.notify();
            })
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(&mut cx, |dialog, _window, _cx| {
                dialog.selected_target = Some(1);
                dialog.mode = TransferMode::Insert;
            })
            .expect("the window is open");

        // The progress card, which needs a real job to hold: `Running` owns
        // one and there is no way to build the card without it. The job is
        // started here rather than through `start`, so that nothing polls it
        // and the card can be posed in each of the shapes it draws. Outside the
        // update because the call blocks, which is the rule the shell itself
        // follows.
        let spec = build_spec(
            &object("ORDERS"),
            &TransferForm {
                target_schema: "PUBLIC".to_string(),
                target_table: "ORDERS".to_string(),
                ..TransferForm::default()
            },
            target.session().handle(),
        )
        .expect("a target table is enough");
        let job = source
            .session()
            .start_transfer(&spec)
            .expect("the specification is accepted");
        let job = Arc::new(Mutex::new(job));
        window
            .update(&mut cx, |dialog, _window, cx| {
                dialog.enter_progress(job, cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        for (skipped, canceling, asking) in [
            (0, false, false),
            (4, false, false),
            (4, true, false),
            (0, false, true),
        ] {
            window
                .update(&mut cx, |dialog, _window, cx| {
                    let Stage::Running(running) = &mut dialog.stage else {
                        panic!("the card was entered above");
                    };
                    running.rows_skipped = skipped;
                    running.canceling = canceling;
                    running.phase = SharedString::from("transfer");
                    dialog.asking_stop = asking;
                    cx.notify();
                })
                .expect("the window is open");
            cx.run_until_parked();
        }

        // And the three cards a job leaves behind, without running one.
        for ended in [
            Ended::Done {
                rows: 120,
                skipped: 0,
                reasons: Vec::new(),
            },
            Ended::Done {
                rows: 118,
                skipped: 2,
                reasons: Vec::new(),
            },
            Ended::Done {
                rows: 110,
                skipped: 10,
                reasons: (1..=10)
                    .map(|n| SharedString::from(format!("duplicate key {n}")))
                    .collect(),
            },
            Ended::Canceled { rows: 40 },
            Ended::Failed(SharedString::from("the target table went away")),
        ] {
            window
                .update(&mut cx, |dialog, _window, cx| {
                    dialog.stage = Stage::Ended(ended);
                    cx.notify();
                })
                .expect("the window is open");
            cx.run_until_parked();
        }
    }

    /// The whole path, against two real databases: the form becomes a job, the
    /// job is polled to its end, and the rows are in the other database.
    #[gpui::test]
    fn a_transfer_moves_the_rows_into_the_other_connection(cx: &mut TestAppContext) {
        let source = h2(
            "transfer-done-source",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))",
                "INSERT INTO ORDERS VALUES (1, 'open'), (2, 'shipped'), (3, 'open')",
            ],
        );
        let target = h2(
            "transfer-done-target",
            &["CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))"],
        );
        let window = dialog(&source, &target, "ORDERS", cx);

        window
            .update(cx, |dialog, _window, cx| dialog.start(cx))
            .expect("the window is open");
        drive(&window, cx);

        window
            .update(cx, |dialog, _window, _cx| {
                let Stage::Ended(Ended::Done { rows, skipped, .. }) = &dialog.stage else {
                    // The bridge's own words, because a CI log has nothing else
                    // to diagnose a one-off failure by.
                    match &dialog.stage {
                        Stage::Ended(Ended::Failed(message)) => {
                            panic!("the job failed: {message}")
                        }
                        _ => panic!("the job did not finish cleanly"),
                    }
                };
                assert_eq!(*rows, 3);
                assert_eq!(*skipped, 0, "nothing was refused");
                assert!(
                    dialog.notice.is_none(),
                    "nothing was refused, so nothing is reported"
                );
            })
            .expect("the window is open");

        assert_eq!(count(&target, "ORDERS"), 3, "the rows are in the target");
        assert_eq!(count(&source, "ORDERS"), 3, "the source kept its own");

        // The next transfer starts where this one went, whichever tab order
        // the connections are listed in now.
        window
            .update(cx, |dialog, _window, cx| {
                let session = source.handle();
                let candidates = vec![
                    TransferTarget {
                        connection: ConnectionId(3),
                        name: SharedString::from("another"),
                        session: source.handle(),
                        read_only: false,
                    },
                    TransferTarget {
                        connection: ConnectionId(1),
                        name: SharedString::from("source"),
                        session: source.handle(),
                        read_only: false,
                    },
                    TransferTarget {
                        connection: ConnectionId(2),
                        name: SharedString::from("target"),
                        session: target.handle(),
                        read_only: false,
                    },
                ];
                dialog.open(object("ORDERS"), session, candidates, cx);
                assert_eq!(dialog.selected_target, Some(2), "the last target");
                assert_eq!(dialog.mode, TransferMode::Insert);
            })
            .expect("the window is open");
    }

    /// A specification the bridge will not accept is a refusal, not a job: the
    /// form stays up with the reason under it.
    #[gpui::test]
    fn a_refused_specification_keeps_the_form_up(cx: &mut TestAppContext) {
        let source = h2(
            "transfer-refused-source",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))",
                "INSERT INTO ORDERS VALUES (1, 'open')",
            ],
        );
        // No primary key on the target, so an upsert has no conflict key to
        // read — the one refusal the form deliberately does not pre-empt,
        // because the bridge is the authority on what a malformed request is.
        let target = h2(
            "transfer-refused-target",
            &["CREATE TABLE ORDERS (ID INT, STATE VARCHAR(16))"],
        );
        let window = dialog(&source, &target, "ORDERS", cx);

        window
            .update(cx, |dialog, _window, cx| {
                dialog.mode = TransferMode::Upsert;
                dialog.start(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |dialog, _window, _cx| {
                assert!(
                    matches!(dialog.stage, Stage::Form),
                    "a refused start never becomes a progress card"
                );
                assert!(
                    dialog.notice.is_some(),
                    "the reason the bridge gave is shown in the form"
                );
            })
            .expect("the window is open");
        assert_eq!(
            count(&target, "ORDERS"),
            0,
            "a specification that was never accepted moved nothing"
        );
    }

    /// `skip` survives the rows the target refuses, and the card counts them.
    #[gpui::test]
    fn skipped_rows_are_counted_and_shown(cx: &mut TestAppContext) {
        let source = h2(
            "transfer-skip-source",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))",
                "INSERT INTO ORDERS VALUES (1, 'open'), (2, 'shipped'), (3, 'open')",
            ],
        );
        // Two of the three keys are already sitting in the target, so two rows
        // cannot go in.
        let target = h2(
            "transfer-skip-target",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))",
                "INSERT INTO ORDERS VALUES (1, 'sitting'), (3, 'sitting')",
            ],
        );
        let window = dialog(&source, &target, "ORDERS", cx);

        window
            .update(cx, |dialog, _window, cx| {
                dialog.on_error = OnError::Skip;
                dialog.start(cx);
            })
            .expect("the window is open");
        drive(&window, cx);

        window
            .update(cx, |dialog, _window, _cx| {
                let Stage::Ended(Ended::Done { rows, skipped, .. }) = &dialog.stage else {
                    panic!("`skip` means the job survives its bad rows");
                };
                assert_eq!(*rows, 1, "the one row that fitted");
                assert_eq!(*skipped, 2, "the two that clashed");
            })
            .expect("the window is open");

        // The rows already there were left alone, and the one that fitted went
        // in beside them.
        assert_eq!(count(&target, "ORDERS"), 3);
    }

    /// `log` skips as `skip` does, and keeps why for the card to show: one
    /// reason per skipped row, while `skip` keeps none.
    #[gpui::test]
    fn logged_rows_keep_the_reason_they_were_skipped(cx: &mut TestAppContext) {
        let source = h2(
            "transfer-log-source",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))",
                "INSERT INTO ORDERS VALUES (1, 'open'), (2, 'shipped'), (3, 'open')",
            ],
        );
        let target = h2(
            "transfer-log-target",
            &[
                "CREATE TABLE ORDERS (ID INT PRIMARY KEY, STATE VARCHAR(16))",
                "INSERT INTO ORDERS VALUES (1, 'sitting'), (3, 'sitting')",
            ],
        );
        let window = dialog(&source, &target, "ORDERS", cx);

        window
            .update(cx, |dialog, _window, cx| {
                dialog.on_error = OnError::Log;
                dialog.start(cx);
            })
            .expect("the window is open");
        drive(&window, cx);

        window
            .update(cx, |dialog, _window, _cx| {
                let Stage::Ended(Ended::Done {
                    rows,
                    skipped,
                    reasons,
                }) = &dialog.stage
                else {
                    panic!("`log` means the job survives its bad rows");
                };
                assert_eq!((*rows, *skipped), (1, 2));
                assert_eq!(reasons.len(), 2, "{reasons:?}");
                assert!(
                    reasons.iter().all(|reason| !reason.is_empty()),
                    "{reasons:?}"
                );
            })
            .expect("the window is open");
        assert_eq!(count(&target, "ORDERS"), 3);
    }

    /// Canceling ends the job as canceled and leaves both sessions usable.
    #[gpui::test]
    fn canceling_stops_the_transfer_and_leaves_the_sessions_usable(cx: &mut TestAppContext) {
        // Not a big table but a slow one, for the extraction dialog's reason: a
        // big table only loses the race on a fast enough disk, whereas a view
        // that sleeps a millisecond per row cannot reach the end inside the
        // test's lifetime.
        let source = h2(
            "transfer-cancel-source",
            &[
                "CREATE ALIAS NAP AS 'long nap(long ms) throws Exception { \
                     Thread.sleep(ms); return ms; }'",
                "CREATE VIEW BIG AS SELECT X AS ID, NAP(1) AS PAUSE \
                     FROM SYSTEM_RANGE(1, 400000)",
            ],
        );
        let target = h2(
            "transfer-cancel-target",
            &["CREATE TABLE BIG (ID BIGINT, PAUSE BIGINT)"],
        );
        let window = dialog(&source, &target, "BIG", cx);

        window
            .update(cx, |dialog, _window, cx| dialog.start(cx))
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(cx, |dialog, _window, cx| {
                assert!(
                    matches!(dialog.stage, Stage::Running(_)),
                    "the job was accepted and the card is showing it"
                );
                // `Enter` neither starts a second job nor stops this one.
                dialog.confirm(cx);
                assert!(dialog.is_running() && !dialog.asking_stop);
                // `Escape` asks, a second one answers "keep running", and
                // neither of them has stopped the job.
                dialog.escape(cx);
                assert!(dialog.asking_stop);
                dialog.escape(cx);
                assert!(!dialog.asking_stop);
                assert!(dialog.is_running(), "two presses of Escape stopped nothing");
                dialog.escape(cx);
                // "Stop", which is the cancel the question stood in for.
                dialog.request_cancel(cx);
                assert!(!dialog.asking_stop);
            })
            .expect("the window is open");

        drive(&window, cx);

        window
            .update(cx, |dialog, _window, _cx| {
                assert!(
                    matches!(dialog.stage, Stage::Ended(Ended::Canceled { .. })),
                    "a canceled job ends as canceled, not as done or failed"
                );
            })
            .expect("the window is open");

        // Neither session is left holding its connection lock: the source had a
        // SELECT canceled underneath it and the target a batch. Counting a
        // plain range on the source, not the sleeping view, so the check itself
        // is instant.
        assert_eq!(count(&source, "SYSTEM_RANGE(1, 10)"), 10);
        assert!(
            count(&target, "BIG") < 400_000,
            "a cancel that only landed after the last row proves nothing"
        );
    }
}
