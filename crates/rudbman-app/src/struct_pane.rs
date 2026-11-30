//! The structure pane: one table's shape, and the `ALTER TABLE` batch that
//! would change it.
//!
//! What the architecture document's §7.10 draws, and a sibling of
//! [`crate::data_pane`] rather than a fifth tab of [`crate::table_detail`]: the
//! panel keeps its rows as display strings — a column's size folded into
//! `VARCHAR(255)`, its nullability into the word `NOT NULL` — so nothing an
//! editor needs survives in it. This pane issues its own
//! `DESCRIBE columns` / `primary_keys` / `imported_keys` / `indexes` and keeps
//! what it reads.
//!
//! # What it holds and what it shows
//!
//! One [`Structure`], read once and never modified, and one [`StructEdits`]
//! staged beside it. Everything drawn is the *effective* value —
//! [`StructEdits::draft`] — so a row the user has typed into shows what they
//! typed while the snapshot underneath still says what the catalog does, which
//! is what lets the plan carry both sides (§7.10).
//!
//! # The apply, and why it pretends nothing
//!
//! [`StructPane::apply`] raises the statements and [`StructPane::confirm_apply`]
//! sends them, which is [`crate::data_pane`]'s shape. What is not that pane's
//! shape is the transaction, because there is none: MySQL and Oracle commit
//! implicitly at every DDL statement, so [`apply_alter`] forces autocommit *on*
//! for every product alike, stops at the first failure, and reports how many
//! statements were committed before it stopped (§7.10). Nothing here rolls
//! anything back, and the confirmation says so before the user reaches it.
//!
//! Both endings — the batch that ran and the batch that stopped half way —
//! throw the staging away and read the catalog again. See
//! [`StructPane::applied`] for why the failure cannot do what §7.9's does and
//! leave the staging standing.
//!
//! # The form is one column at a time
//!
//! Three [`TextInput`]s and two checkboxes, refilled as the selection moves,
//! rather than an input per cell: a table of two hundred columns would
//! otherwise be six hundred entities, and a column's four fields are read
//! together anyway. Every keystroke stages immediately, so moving the selection
//! needs no commit step and nothing can be lost by clicking elsewhere.
//!
//! # Moving a column
//!
//! Two buttons under the form move the selected column one place, and the
//! staging keeps the order as a list of slots ([`ColumnSlot`]), so a moved
//! column keeps its selection and whatever is staged against it. A table being
//! created can be ordered on every product — the order is the `CREATE
//! TABLE`'s — and one that exists only where the generator has a statement for
//! a move: the MySQL family, which restates the column, and Firebird, which
//! names a position. Everywhere else the buttons give way to a line naming
//! the product.
//!
//! # The MySQL family is read from its own `CREATE TABLE`
//!
//! The MySQL family moves, retypes and renames a column by restating all of
//! it, so on those products [`load_structure`] reads every column out of
//! `SHOW CREATE TABLE` as well: the type as the server spells it (an
//! `enum('a','b')` JDBC would fold into `ENUM`, a character set), the default
//! quoted as it has to go back, and the rest — `AUTO_INCREMENT`, a comment —
//! carried untouched through every restatement. Where a column's clause could
//! not be read, nothing that would restate it is sent: a move is not offered,
//! and a retype or rename is refused by name.
//!
//! # Constraints and indexes: a list, a toolbar and a dialog
//!
//! The shape every DDL tool gives them: a row is picked, and **Add…**,
//! **Edit…** and **Drop** under the list act on it — a double click edits. The
//! first two open a modal dialog ([`StructPane::render_key_editor`]) that is a
//! working copy until OK: a name, a kind, the key's columns as a numbered list
//! in key order with buttons that reorder them — the order is half of what a
//! key is, and a set of ticked boxes cannot show it — and for a foreign key
//! its other side and its `ON DELETE` and `ON UPDATE` actions, of which only
//! the ones the product takes are offered. An edit of a row the catalog
//! reported is staged as its drop and its add.
//!
//! # The second mode: a table being created
//!
//! §7.10's create path is **this pane with an empty snapshot**, and that is
//! meant literally rather than as an analogy: [`StructPane::creating`] reaches
//! [`Load::Ready`] without a `DESCRIBE`, holding a [`Structure`] whose `table`
//! is the catalog and schema the table goes in and whose columns and
//! constraints are empty lists. From there the column list draws nothing, "add
//! column" already works, the one-column-at-a-time form already works, the drop
//! toggles have nothing to toggle, and the live batch and the apply are the
//! ones that were already here. A second surface would have duplicated the
//! largest part of the pane in order to change the verb.
//!
//! [`Mode`] is the discriminant, and it is an enum rather than an
//! `Option`-shaped origin because [`StructPane::target`] stays total in both
//! modes: a create pane names the schema it is making a table in, and the
//! reload, the dedup, the icon and the focus all go on reading it. Five things
//! branch on it and nothing else does:
//!
//! * **The plan.** [`StructEdits::plan_create`] instead of [`StructEdits::plan`].
//! * **The name.** The same field and the same staging slot, with a label that
//!   says "the table's name" rather than "a new name for it" — and required,
//!   where a rename left alone is the commonest thing to do with one.
//! * **The drop.** Only a table that exists can be dropped, so the header's
//!   drop button is drawn in [`Mode::Alter`] alone. It writes and sends
//!   nothing itself: see [`StructPane::request_drop`].
//! * **The refusals that only say "not finished yet".** See
//!   [`StructPane::plan`].
//! * **What an apply ends in.** A create that succeeds *becomes* the editor for
//!   the table it just made: see [`StructPane::applied`].
//!
//! The apply itself is not one of them. [`apply_alter`] sends a `Vec<String>`
//! and has no opinion about what is in it, the confirmation is the statements
//! either way, and the line saying this cannot be undone is as true of a
//! `CREATE TABLE` as of an `ALTER`.

use std::collections::{BTreeMap, BTreeSet};

use gpui::{
    AnyElement, App, Context, Div, DragMoveEvent, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, MouseButton, MouseUpEvent, Render, ScrollHandle, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use rudbman_core::ConnectionProfile;
use rudbman_jdbc::{DdlSource, DescribeRequest, Error as JdbcError, Session, StatementSpec};
use rudbman_sql::{
    ColumnDef, ColumnOrder, ConstraintDrop, ConstraintKind, Dialect, MovedColumn,
    ReferentialAction, TableAlter, TableConstraint, column_clause, column_definitions, plan_alter,
    referential_actions,
};
use rugpui::{
    Button, ButtonVariant, Checkbox, DraggedThumb, Scrollbar, ScrollbarAxis, ScrollbarExt as _,
    ScrollbarState, Segmented, Select, TextInput, Theme, form_row, hide_later, hide_now, modal,
    scroll_to, scrolled, theme,
};

use crate::builder_sql;
use crate::connection::SessionHandle;
use crate::explorer::{ConnectionId, ObjectTarget};
use crate::i18n::ts;
use crate::icons;
use crate::notice::{Notice, NoticeClock, render_notice};
use crate::query::{QueryError, error_lines, note};
use crate::struct_edit::{
    ColumnDraft, ColumnField, ColumnSlot, ConstraintDraft, DraftValue, IndexDraft, LoadedColumn,
    LoadedConstraint, LoadedIndex, LoadedReference, NewConstraintKind, PlanError, StructEdits,
    Structure, Toward,
};
use crate::table_detail::{NOTHING, flag, items, number, text, type_of};

/// Element id of the body's overlay scroll indicator.
const BODY_SCROLLBAR: &str = "struct-body-scrollbar";

/// Database changes the workspace must reflect in its explorer.
pub enum StructPaneEvent {
    /// A new table was successfully committed.
    Created(ObjectTarget),
    /// The user asked to drop the table this pane edits.
    ///
    /// The workspace answers with the explorer's own drop question, which
    /// shows the statement and wants the table's name typed back; see
    /// [`StructPane::request_drop`].
    DropRequested(ObjectTarget),
}

impl EventEmitter<StructPaneEvent> for StructPane {}

/// One item of a `DESCRIBE` answer.
type Item = serde_json::Map<String, serde_json::Value>;

/// Where the pane's structure has got to.
///
/// [`crate::table_detail::Load`]'s shape: one fetch, and the two ways it can
/// end.
enum Load {
    /// A fetch is out.
    Running,
    /// It came back.
    Ready(Box<Structure>),
    /// It failed; the driver's own message.
    Failed(SharedString),
}

/// Which of the two things the pane is doing.
///
/// A table being created is a table whose current shape is empty (§7.10), so
/// this is not two panes and not two of anything below it: it is which of
/// [`StructEdits`]'s two entry points the staging is planned through, and the
/// handful of labels that read differently on either side of that. See the
/// [module documentation](self) for the whole list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// An existing table, read from the catalog and amended.
    Alter,
    /// A table that does not exist yet, filled in and made.
    ///
    /// Turns into [`Mode::Alter`] the moment the server takes it: what proves
    /// the shape asked for is the shape stored is reading it back
    /// ([`StructPane::applied`]).
    Create,
}

/// Which column the editor form is filled from.
///
/// Two spaces, because an added column has no snapshot row to be indexed
/// against — see [`StructEdits`]. Both are positions into collections that a
/// reload throws away, which is why nothing outside one frame holds a
/// [`Selection`] across a refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Selection {
    /// A row of the snapshot, by index into [`Structure::columns`].
    Column(usize),
    /// A column being added, by position in [`StructEdits::added`].
    Added(usize),
}

impl Selection {
    /// The column this is, as the staging's column order names it.
    fn slot(self) -> ColumnSlot {
        match self {
            Selection::Column(index) => ColumnSlot::Existing(index),
            Selection::Added(position) => ColumnSlot::Added(position),
        }
    }
}

/// What a stopped batch left behind, and what to say about it.
///
/// Two parts where the data pane's has three, because there is only one shape
/// of failure to report: a driver refused a statement. This pane's own refusals
/// — a plan the generator would not write — never reach a send, and are already
/// on screen in the statements block when they happen.
struct ApplyProblem {
    /// The driver's own envelope, through the query pane's flattening.
    error: Box<QueryError>,
    /// How far the batch got: which statement failed, and how many before it
    /// were committed and cannot be taken back.
    stopped: SharedString,
}

/// Tab order of the pane's own fields, after the column rows (which sit at
/// the default `0`, in the order they are drawn), spaced so a field can be
/// added between two without renumbering.
mod tab {
    /// The selected column's name.
    pub const NAME: isize = 20;
    /// Its type.
    pub const TYPE: isize = 21;
    /// Its default.
    pub const DEFAULT: isize = 22;
    /// "NOT NULL".
    pub const NOT_NULL: isize = 23;
    /// "Has a default".
    pub const HAS_DEFAULT: isize = 24;
    /// The first of the two move buttons.
    pub const MOVE: isize = 25;
    /// The table's new name.
    pub const RENAME: isize = 30;
    /// The first of the key dialog's three fields.
    pub const KEY: isize = 40;
}

/// A row of the constraint list or of the index list: one the catalog
/// reported, by index into the structure's list, or one being added, by its
/// position in the staging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyRow {
    /// Read from the catalog.
    Loaded(usize),
    /// Being added.
    Added(usize),
}

/// Which of the two lists a row, a button or the dialog belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyList {
    /// The primary key, unique constraints and foreign keys.
    Constraints,
    /// The indexes no constraint owns.
    Indexes,
}

/// Which of the key dialog's dropdowns is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyMenu {
    /// The one that adds a column to the key.
    Column,
    /// A foreign key's `ON DELETE`.
    OnDelete,
    /// A foreign key's `ON UPDATE`.
    OnUpdate,
}

/// The constraint or index the dialog is filling in.
///
/// A working copy, so that Cancel leaves the staging as it was: nothing is
/// staged until OK. The name and a reference's two text fields are
/// [`StructPane::key_fields`].
#[derive(Clone, Debug, PartialEq)]
struct KeyEditor {
    /// Which list it goes in.
    list: KeyList,
    /// The row it edits, or `None` for a new one.
    row: Option<KeyRow>,
    /// The kind, for a constraint.
    kind: NewConstraintKind,
    /// `UNIQUE`, for an index.
    unique: bool,
    /// The columns, in key order — which the list in the dialog shows and the
    /// arrows beside each change.
    columns: Vec<String>,
    /// A foreign key's `ON DELETE`, `None` for the server's default.
    on_delete: Option<ReferentialAction>,
    /// A foreign key's `ON UPDATE`, `None` for the default.
    on_update: Option<ReferentialAction>,
    /// The dropdown that is open, if one is.
    menu: Option<KeyMenu>,
}

/// One table's structure, and whatever is staged against it.
pub struct StructPane {
    /// What is being edited. Also the tab's title, and the identity two "edit
    /// structure" gestures are deduplicated on.
    ///
    /// In [`Mode::Create`] its `name` is empty until the table exists — the
    /// name being typed lives in the staging buffer, which is what makes it
    /// discardable — and its catalog and schema are the place the table is
    /// being made in.
    target: ObjectTarget,
    /// Whether this is an existing table or one being made.
    mode: Mode,
    /// Which connection tab this pane belongs to.
    connection: ConnectionId,
    /// The session the metadata is read over.
    ///
    /// `None` once [`StructPane::detach`] has run: the tab outlives its
    /// connection, because the structure already read is worth looking at, but
    /// nothing more can be asked for.
    session: Option<SessionHandle>,
    /// Writes the statements, and nothing here writes one by hand.
    dialect: Dialect,
    /// The profile refuses writes outright (§8), so nothing can be staged.
    read_only: bool,
    /// The autocommit setting the session was opened with (§8).
    ///
    /// What the batch puts *back*, rather than a flat `true`: a profile opened
    /// with autocommit off is a session the user asked to be in a transaction,
    /// and a batch that handed it back in the other mode would be an edit to
    /// the connection nobody made. It is not what the batch *runs* under — see
    /// [`apply_alter`], which forces autocommit on whatever this says.
    restore_auto_commit: bool,
    /// Where the fetch has got to.
    load: Load,
    /// Everything staged against [`Load::Ready`]'s structure.
    edits: StructEdits,
    /// The column the form below the table is filled from.
    selected: Option<Selection>,
    /// The form's three fields: name, type, default.
    name_input: Entity<TextInput>,
    type_input: Entity<TextInput>,
    default_input: Entity<TextInput>,
    /// The table's new bare name — or, in [`Mode::Create`], its name.
    rename_input: Entity<TextInput>,
    /// The constraint row the toolbar under that list acts on.
    selected_constraint: Option<KeyRow>,
    /// The index row the toolbar under that list acts on.
    selected_index: Option<KeyRow>,
    /// The dialog that adds or edits a constraint or an index, while it is up.
    editor: Option<KeyEditor>,
    /// The dialog's three fields: the name, and a foreign key's referenced
    /// table and columns.
    ///
    /// Read when OK is pressed rather than staged per keystroke — the dialog
    /// is a working copy — and observed only so that OK lights up once what
    /// it needs has been typed.
    key_fields: [Entity<TextInput>; 3],
    /// What was last *put into* the four fields, or last read out of them.
    ///
    /// The guard that keeps refilling the form from staging an edit nobody
    /// made. gpui delivers an observation after the update that caused it, so a
    /// flag set and cleared around [`TextInput::set_content`] would already be
    /// clear by the time the handler ran; comparing against the last value
    /// seen is decided in the handler itself and cannot race. Updated on the
    /// way out as well as on the way in, so a field typed over and typed back
    /// stages the value it was typed back to rather than being mistaken for a
    /// refill.
    filled: [String; 3],
    /// The same guard for the rename field.
    filled_rename: String,
    /// Keeps the field observations alive for as long as the pane.
    _watch: Vec<Subscription>,
    /// The generation of the newest load. Every delivery carries one, and one
    /// that is not this is an answer a later load has already replaced.
    ///
    /// One async path today and two from the commit that applies a batch: a
    /// successful apply reloads (§7.10), and its reload has to be able to
    /// supersede whatever a refresh had already asked for.
    generation: u64,
    /// A line the pane wants to say, at the level it matters; see
    /// [`crate::notice`].
    notice: Option<Notice>,
    /// Takes an informational notice away after a while.
    notice_clock: NoticeClock,
    /// The statements an apply is about to send, while they are being shown.
    ///
    /// This pane's write confirmation, and the one modal it raises: §7.10 and
    /// §7.9 agree that the question worth asking before a write is not "are you
    /// sure" but "is this what you meant", and for DDL only the statements
    /// themselves can answer it — a type nobody can parse is visible there and
    /// nowhere else.
    preview: Option<Vec<String>>,
    /// Whether the user has asked to apply since the last discard.
    ///
    /// What decides when a create's two "not finished yet" refusals become
    /// visible; see [`StructPane::plan`]. Inert in [`Mode::Alter`], where
    /// neither of them can arise.
    apply_asked: bool,
    /// Whether a batch is out on the session.
    ///
    /// Not a state of [`StructPane::load`], because the structure is still on
    /// screen and still readable while it runs; what it gates is a second apply
    /// on top of the first, and a tab closed out from under one.
    applying: bool,
    /// Why the last batch stopped, and how far it got.
    ///
    /// Held apart from [`StructPane::notice`] and drawn in the danger color: a
    /// batch that stopped half way has committed everything before the
    /// statement that failed, and a line that faded in with the other passing
    /// remarks would be the wrong weight for that.
    apply_error: Option<ApplyProblem>,
    focus_handle: FocusHandle,
    /// Scroll of everything below the header.
    body_scroll: ScrollHandle,
    /// Scroll of the statements the apply question lists.
    preview_scroll: ScrollHandle,
    /// Whether the body's overlay bar is on screen.
    body_scrollbar: ScrollbarState,
    /// The apply preview's Cancel button, which takes the keyboard when it
    /// opens.
    confirm_focus: FocusHandle,
}

impl StructPane {
    /// A pane over `target`, before it has asked for anything.
    ///
    /// It does **not** load, for the reason [`crate::table_detail::TableDetail`]
    /// does not: the host is still inside `cx.new` and has a tab to open first.
    /// [`StructPane::refresh`] is the one way in, and it is also what the
    /// header's button calls.
    pub fn new(
        session: SessionHandle,
        connection: ConnectionId,
        target: ObjectTarget,
        profile: &ConnectionProfile,
        driver_dialect: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        // Disabled once and for the pane's life rather than per render: both
        // halves of "this may not be written" — the profile's flag and the
        // absence of an apply — are settled before the first frame.
        let read_only = profile.read_only;
        // In the tab ring, in the order they are read: a field left out of it
        // is one Tab skips — from the name straight to the next column row.
        let field = |cx: &mut Context<Self>, index: isize| {
            cx.new(|cx| TextInput::new(cx).disabled(read_only).tab_index(index))
        };
        let name_input = field(cx, tab::NAME);
        let type_input = field(cx, tab::TYPE);
        let default_input = field(cx, tab::DEFAULT);
        let rename_input = field(cx, tab::RENAME);
        let key_fields = [
            field(cx, tab::KEY),
            field(cx, tab::KEY + 1),
            field(cx, tab::KEY + 2),
        ];

        // Observed rather than left alone: a `TextInput` emits nothing, so the
        // only way a keystroke reaches the staging buffer is for the pane to
        // watch the entity and read it back.
        let mut watch = vec![
            Self::watch(&name_input, ColumnField::Name, cx),
            Self::watch(&type_input, ColumnField::Type, cx),
            Self::watch(&default_input, ColumnField::Default, cx),
            cx.observe(&rename_input, |pane, input, cx| {
                let typed = input.read(cx).content().to_string();
                pane.renamed(typed, cx);
            }),
        ];
        watch.extend(
            key_fields
                .iter()
                .map(|input| cx.observe(input, |_pane, _input, cx| cx.notify())),
        );

        Self {
            target,
            mode: Mode::Alter,
            connection,
            session: Some(session),
            dialect: Dialect::from_id(driver_dialect),
            read_only,
            restore_auto_commit: profile.auto_commit,
            load: Load::Running,
            edits: StructEdits::new(),
            selected: None,
            name_input,
            type_input,
            default_input,
            rename_input,
            selected_constraint: None,
            selected_index: None,
            editor: None,
            key_fields,
            filled: Default::default(),
            filled_rename: String::new(),
            _watch: watch,
            generation: 0,
            notice: None,
            notice_clock: NoticeClock::default(),
            preview: None,
            apply_asked: false,
            applying: false,
            apply_error: None,
            focus_handle: cx.focus_handle(),
            confirm_focus: cx.focus_handle(),
            body_scroll: ScrollHandle::new(),
            preview_scroll: ScrollHandle::new(),
            body_scrollbar: ScrollbarState::new(),
        }
    }

    /// A pane over a table that does not exist yet, in `target`'s catalog and
    /// schema.
    ///
    /// `target.name` is ignored and left empty: the name is the one thing about
    /// a new table that is staged rather than known, and it is typed into the
    /// same field a rename is (§7.10).
    ///
    /// Unlike [`StructPane::new`] this **is** loaded when it returns, and
    /// without a round trip: the shape a table being created currently has is
    /// the empty one, and there is nothing to ask a server for. The host
    /// therefore opens the tab and does not call [`StructPane::refresh`].
    pub fn creating(
        session: SessionHandle,
        connection: ConnectionId,
        target: ObjectTarget,
        profile: &ConnectionProfile,
        driver_dialect: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self::new(session, connection, target, profile, driver_dialect, cx);
        pane.target.name = String::new();
        pane.mode = Mode::Create;
        pane.load = Load::Ready(Box::new(blank_structure(&pane.target)));
        pane.fill_rename(cx);
        pane
    }

    /// Watches one of the three column fields.
    fn watch(
        input: &Entity<TextInput>,
        field: ColumnField,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.observe(input, move |pane, input, cx| {
            let typed = input.read(cx).content().to_string();
            pane.typed(field, typed, cx);
        })
    }

    /// The object whose structure this is.
    pub fn target(&self) -> &ObjectTarget {
        &self.target
    }

    /// The title its tab carries.
    ///
    /// A table being created has no name to be titled after — it has a field
    /// somebody is typing into — so the tab says what the pane is instead. It
    /// stops saying that the moment the table exists, because by then
    /// [`StructPane::target`] names it and every other tab of that table is
    /// titled the same way.
    pub fn title(&self) -> SharedString {
        match self.mode {
            Mode::Alter => SharedString::from(self.target.qualified()),
            Mode::Create => ts!("struct.new_table"),
        }
    }

    /// What the header says this pane is, which is the title with the schema
    /// still in it.
    fn heading(&self) -> SharedString {
        match self.mode {
            Mode::Alter => SharedString::from(self.target.qualified()),
            // Where it is going matters here in a way it does not in a tab:
            // "new table" alone would not say which schema is about to grow one.
            Mode::Create => match self
                .target
                .schema
                .as_deref()
                .or(self.target.catalog.as_deref())
            {
                Some(scope) if !scope.is_empty() => ts!("struct.new_table_in", scope = scope),
                _ => ts!("struct.new_table"),
            },
        }
    }

    /// The verb on the apply button and on the confirmation's own.
    ///
    /// One word apart, and worth the key: "apply" is what one does to a batch
    /// of amendments, and a table is created.
    fn apply_label(&self) -> SharedString {
        match self.mode {
            Mode::Alter => ts!("struct.apply"),
            Mode::Create => ts!("struct.create"),
        }
    }

    /// Which connection tab this pane runs against.
    pub fn connection(&self) -> ConnectionId {
        self.connection
    }

    /// Lets the session go, leaving the tab standing.
    ///
    /// The same bargain a data pane's detach strikes (§9.3): what stays is the
    /// structure already read, which is the user's to look at.
    pub fn detach(&mut self, cx: &mut Context<Self>) {
        self.session = None;
        cx.notify();
    }

    /// Whether the pane is holding edits nobody has sent anywhere.
    ///
    /// Asked by the tab strip before a close and by [`StructPane::refresh`]
    /// before a reload, for one reason: a staged edit is keyed to an index into
    /// the snapshot it was staged against, and a snapshot read again is a new
    /// set of indices (§7.10).
    ///
    /// A batch already out on the session counts as pending too, even though
    /// the answer will throw the buffer away whichever answer it is: what the
    /// user is owed is how far that batch got, and a tab closed in the meantime
    /// is a tab that takes the report with it.
    pub fn has_pending_edits(&self) -> bool {
        !self.edits.is_empty() || self.applying
    }

    /// Whether the pane has a sheet of its own up — the batch preview — which
    /// the window's shortcuts must not act behind.
    pub fn modal_open(&self) -> bool {
        self.preview.is_some() || self.editor.is_some()
    }

    /// Says, in the pane itself, why the gesture that was just tried is being
    /// refused while changes are staged.
    ///
    /// The counterpart of [`StructPane::has_pending_edits`] for the shell: a
    /// tab that simply would not close, with nothing said, would read as a bug.
    pub fn warn_pending(&mut self, cx: &mut Context<Self>) {
        self.notice = Some(Notice::warn(ts!("struct.discard_first")));
        cx.notify();
    }

    /// Whether the keyboard is anywhere inside this pane, as the last drawn
    /// frame had it.
    ///
    /// The four fields as well as the pane's own handle, for the reason a data
    /// pane asks about its grid: a focus left on a field of a tab that has
    /// stopped being rendered swallows every shortcut in the window.
    pub fn contains_focus(&self, window: &Window, cx: &App) -> bool {
        if self.focus_handle.contains_focused(window, cx) {
            return true;
        }
        self.fields()
            .iter()
            .any(|input| input.read(cx).focus_handle(cx).contains_focused(window, cx))
    }

    /// Puts the keyboard on the pane.
    ///
    /// On the name field in [`Mode::Create`], because §7.10 opens a new table
    /// with its name field focused: it is the one thing a create cannot do
    /// without, and it is the first field of the first block. An existing
    /// table's pane takes the keyboard on its own root instead — there the
    /// field is a rename, and starting in it would invite one nobody asked for.
    pub fn take_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Create && self.read_only_reason().is_none() {
            let handle = self.rename_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            cx.notify();
            return;
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// Every field of the pane, for the focus question only.
    ///
    /// The key dialog's three are in here as well as the four column and
    /// name fields: a focus left on a field of a tab that has stopped being
    /// rendered swallows every shortcut in the window, whichever block the
    /// field was in.
    fn fields(&self) -> [&Entity<TextInput>; 7] {
        let [name, references, referenced] = &self.key_fields;
        [
            &self.name_input,
            &self.type_input,
            &self.default_input,
            &self.rename_input,
            name,
            references,
            referenced,
        ]
    }

    /// Why nothing here can be staged, when something says so.
    ///
    /// One reason today where the data pane has two, and stated in the same
    /// place and the same weight: a standing fact about what is being shown,
    /// not a failure, and the answer to a question the user has not asked yet.
    fn read_only_reason(&self) -> Option<SharedString> {
        self.read_only.then(|| ts!("struct.read_only"))
    }

    /// Reads the structure again, from scratch.
    ///
    /// Refuses while anything is staged, exactly as a data pane's refresh
    /// does: the indices the staging holds are the snapshot's, and a snapshot
    /// read again is a different one.
    ///
    /// In [`Mode::Create`] there is nothing to read — the table is not there
    /// yet — so the empty snapshot is simply put back. That is the same
    /// sentence the loader would have produced if a `DESCRIBE` could have been
    /// sent, and it keeps this the one way the pane arrives at a structure.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.has_pending_edits() {
            self.notice = Some(Notice::warn(ts!("struct.discard_first")));
            cx.notify();
            return;
        }
        if self.mode == Mode::Create {
            self.load = Load::Ready(Box::new(blank_structure(&self.target)));
            self.notice = None;
            self.preview = None;
            self.apply_error = None;
            self.select(None, cx);
            return;
        }
        let Some(session) = self.session.clone() else {
            self.notice = Some(Notice::warn(ts!("explorer.disconnected")));
            cx.notify();
            return;
        };

        self.generation += 1;
        let generation = self.generation;
        self.load = Load::Running;
        self.notice = None;
        // Both describe a batch over the structure being replaced: the one that
        // would have been sent, and the one that stopped.
        self.preview = None;
        self.apply_error = None;
        self.select(None, cx);

        let target = self.target.clone();
        let dialect = self.dialect;
        cx.spawn(async move |pane, cx| {
            let outcome = cx
                .background_spawn(
                    async move { load_structure(session.session(), &target, &dialect) },
                )
                .await;
            pane.update(cx, |pane, cx| pane.deliver(generation, outcome, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// Records what one load produced.
    fn deliver(
        &mut self,
        generation: u64,
        outcome: Result<Structure, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            // A superseded load's answer, and one nothing on screen is keyed to.
            return;
        }
        // Whatever was staged was staged against the structure being replaced,
        // and every row a selection points at is a row of that structure.
        self.edits.clear();
        self.selected = None;
        self.selected_constraint = None;
        self.selected_index = None;
        self.editor = None;
        self.load = match outcome {
            Ok(structure) => Load::Ready(Box::new(structure)),
            Err(message) => Load::Failed(SharedString::from(message)),
        };
        self.fill_rename(cx);
        self.fill_fields(cx);
        cx.notify();
    }

    /// The table's own bare name, as the catalog spells it.
    fn bare_name(&self) -> &str {
        &self.target.name
    }

    /// The structure, once it has been read.
    fn structure(&self) -> Option<&Structure> {
        match &self.load {
            Load::Ready(structure) => Some(structure),
            Load::Running | Load::Failed(_) => None,
        }
    }

    /// Whether a fetch is out.
    fn is_loading(&self) -> bool {
        matches!(self.load, Load::Running)
    }

    /// The effective draft of whichever column is selected.
    fn selected_draft(&self) -> Option<ColumnDraft> {
        match self.selected? {
            Selection::Column(index) => Some(self.edits.draft(self.structure()?, index)),
            Selection::Added(position) => self.edits.added().get(position).cloned(),
        }
    }

    /// Moves the form onto another column, and refills it.
    fn select(&mut self, selection: Option<Selection>, cx: &mut Context<Self>) {
        self.selected = selection;
        self.fill_fields(cx);
        cx.notify();
    }

    /// Puts the table's effective name into the rename field.
    ///
    /// The staged one where there is one and the catalog's own where there is
    /// not, which is [`StructPane::fill_fields`]'s rule for the other three
    /// fields. That it always answers the catalog today — a reload and a
    /// discard both clear the staging first — is a fact about its two callers
    /// and not about what the field is meant to show.
    fn fill_rename(&mut self, cx: &mut Context<Self>) {
        self.filled_rename = self
            .edits
            .rename_to()
            .unwrap_or_else(|| self.bare_name())
            .to_string();
        let name = self.filled_rename.clone();
        self.rename_input
            .update(cx, |input, cx| input.set_content(name, cx));
    }

    /// Puts the selected column's values into the three fields.
    ///
    /// `filled` is written *before* the fields are, so that the observation
    /// each `set_content` provokes reads its own value back and stages nothing.
    fn fill_fields(&mut self, cx: &mut Context<Self>) {
        let draft = self.selected_draft().unwrap_or_default();
        self.filled = [
            draft.name,
            draft.type_sql,
            draft.default_sql.unwrap_or_default(),
        ];
        let inputs = [
            self.name_input.clone(),
            self.type_input.clone(),
            self.default_input.clone(),
        ];
        for (input, value) in inputs.into_iter().zip(self.filled.clone()) {
            input.update(cx, |input, cx| input.set_content(value, cx));
        }
    }

    /// One of the three fields was typed into.
    fn typed(&mut self, field: ColumnField, value: String, cx: &mut Context<Self>) {
        let (slot, staged) = match field {
            ColumnField::Name => (0, DraftValue::Name(value.clone())),
            ColumnField::Type => (1, DraftValue::Type(value.clone())),
            // Typing into the default field is what gives a column a default;
            // the box beside it is how one is taken away. That is the whole
            // reason the pair exists: `None` and `Some("")` are two states the
            // server distinguishes, and one field cannot say both.
            ColumnField::Default => (2, DraftValue::Default(Some(value.clone()))),
            // Not a field: the nullability is a box, and it stages through
            // [`StructPane::set_field`] directly.
            ColumnField::NotNull => return,
        };
        // The value this field was last seen holding. Equal means the field is
        // being refilled from the selection rather than typed into, and staging
        // that would mark a row the user only clicked on as edited.
        if self.filled[slot] == value {
            return;
        }
        self.set_field(staged, cx);
    }

    /// The rename field was typed into.
    ///
    /// A field holding the name the table already has is not a rename — it is
    /// the pre-filled value, and leaving it alone is the commonest thing to do
    /// with it — so it stages nothing rather than staging an edit that would
    /// plan to nothing while counting as pending.
    fn renamed(&mut self, value: String, cx: &mut Context<Self>) {
        if self.filled_rename == value {
            return;
        }
        self.filled_rename = value.clone();
        if self.read_only {
            return;
        }
        self.edits
            .set_rename((value != self.bare_name()).then_some(value));
        cx.notify();
    }

    /// Stages one field of the selected column.
    ///
    /// The guard is brought into step with whatever is being staged, and here
    /// rather than in [`StructPane::typed`] because two of the four controls
    /// are boxes: a default the box has just taken away would otherwise leave
    /// the field's guard still holding the old text, and the next keystroke in
    /// that field would read as a refill and stage nothing.
    fn set_field(&mut self, value: DraftValue, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(selected) = self.selected else {
            return;
        };
        match (value.field(), &value) {
            (ColumnField::Name, DraftValue::Name(typed)) => self.filled[0] = typed.clone(),
            (ColumnField::Type, DraftValue::Type(typed)) => self.filled[1] = typed.clone(),
            (ColumnField::Default, DraftValue::Default(typed)) => {
                self.filled[2] = typed.clone().unwrap_or_default();
            }
            // The nullability, which lands in no field at all.
            _ => {}
        }
        match selected {
            Selection::Column(index) => {
                let Load::Ready(structure) = &self.load else {
                    return;
                };
                self.edits.set_column(structure, index, value);
            }
            Selection::Added(position) => self.edits.set_added(position, value),
        }
        cx.notify();
    }

    /// Turns a column's default on or off.
    ///
    /// The fields are refilled afterwards rather than left as they were: with
    /// the default dropped the text beside the box says nothing true, and a
    /// form that disagrees with the row above it is worse than one that forgot
    /// what was typed.
    fn set_has_default(&mut self, has_default: bool, cx: &mut Context<Self>) {
        let value = has_default.then(|| self.filled[2].clone());
        self.set_field(DraftValue::Default(value), cx);
        self.fill_fields(cx);
    }

    /// Puts the caret in the column form's name field, where filling in a
    /// column starts.
    fn focus_name(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.name_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Appends a column and starts filling it in.
    fn add_column(&mut self, cx: &mut Context<Self>) {
        if self.read_only || self.structure().is_none() {
            return;
        }
        let position = self.edits.add_column();
        self.select(Some(Selection::Added(position)), cx);
    }

    /// Takes an added column back off the list.
    ///
    /// The selection goes with it whatever it pointed at: the positions after
    /// this one all move up, and a form left filled from the old numbering
    /// would be editing a different column than the one on screen.
    fn remove_added(&mut self, position: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        self.edits.remove_added(position);
        self.select(None, cx);
    }

    /// Marks a column to be dropped, or takes the mark off.
    ///
    /// Marking one discards whatever was staged against it — that is
    /// [`StructEdits::toggle_column_drop`]'s rule, not this one — so the form
    /// lets go of it too rather than going on offering fields for a column that
    /// is going.
    fn toggle_drop(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let dropped = self.edits.toggle_column_drop(index);
        if dropped && self.selected == Some(Selection::Column(index)) {
            self.select(None, cx);
            return;
        }
        self.fill_fields(cx);
        cx.notify();
    }

    /// Selects a row of the constraint list or of the index list, for the
    /// toolbar under it.
    fn select_key(&mut self, list: KeyList, row: Option<KeyRow>, cx: &mut Context<Self>) {
        match list {
            KeyList::Constraints => self.selected_constraint = row,
            KeyList::Indexes => self.selected_index = row,
        }
        cx.notify();
    }

    /// The selected row of `list`.
    fn selected_key(&self, list: KeyList) -> Option<KeyRow> {
        match list {
            KeyList::Constraints => self.selected_constraint,
            KeyList::Indexes => self.selected_index,
        }
    }

    /// Whether **Add…** can open the dialog for `list`.
    ///
    /// An index can be made on every product. A constraint can be written into
    /// any `CREATE TABLE`, and added to a table that exists where the product
    /// has an `ALTER` for it — not SQLite.
    fn can_add_key(&self, list: KeyList) -> bool {
        self.read_only_reason().is_none()
            && match list {
                KeyList::Constraints => {
                    self.mode == Mode::Create || adds_constraints(&self.dialect)
                }
                KeyList::Indexes => true,
            }
    }

    /// Whether **Edit…** can open the dialog over `row`.
    ///
    /// A row being added always can. One the catalog reported is edited as a
    /// drop and an add, so a constraint needs a product that does both, and
    /// neither a check constraint — which the dialog does not write — nor a
    /// row marked to be dropped can be edited.
    fn can_edit_key(&self, list: KeyList, row: KeyRow) -> bool {
        if self.read_only_reason().is_some() {
            return false;
        }
        let Some(structure) = self.structure() else {
            return false;
        };
        match (list, row) {
            (KeyList::Constraints, KeyRow::Added(position)) => {
                position < self.edits.added_constraints().len()
            }
            (KeyList::Indexes, KeyRow::Added(position)) => {
                position < self.edits.added_indexes().len()
            }
            (KeyList::Constraints, KeyRow::Loaded(index)) => {
                !self.edits.is_constraint_dropped(index)
                    && self.edits.constraint_draft(structure, index).is_some()
                    && drops_constraints(&self.dialect)
                    && adds_constraints(&self.dialect)
            }
            (KeyList::Indexes, KeyRow::Loaded(index)) => {
                index < structure.indexes.len() && !self.edits.is_index_dropped(index)
            }
        }
    }

    /// Whether the third button can drop, keep or remove `row`.
    fn can_drop_key(&self, list: KeyList, row: KeyRow) -> bool {
        self.read_only_reason().is_none()
            && match (list, row) {
                (KeyList::Constraints, KeyRow::Loaded(_)) => drops_constraints(&self.dialect),
                _ => true,
            }
    }

    /// Opens the dialog over `row`, or over a new constraint or index when it
    /// is `None`, filled from what the row says now.
    fn open_key_editor(&mut self, list: KeyList, row: Option<KeyRow>, cx: &mut Context<Self>) {
        let allowed = match row {
            Some(row) => self.can_edit_key(list, row),
            None => self.can_add_key(list),
        };
        let Some(structure) = self.structure().filter(|_| allowed) else {
            return;
        };
        let (editor, texts) = match list {
            KeyList::Constraints => {
                let draft = match row {
                    Some(KeyRow::Loaded(index)) => self.edits.constraint_draft(structure, index),
                    Some(KeyRow::Added(position)) => {
                        self.edits.added_constraints().get(position).cloned()
                    }
                    None => Some(ConstraintDraft {
                        kind: self.default_constraint_kind(structure),
                        ..ConstraintDraft::default()
                    }),
                };
                let Some(draft) = draft else {
                    return;
                };
                (
                    KeyEditor {
                        list,
                        row,
                        kind: draft.kind,
                        unique: false,
                        columns: draft.columns,
                        on_delete: draft.on_delete,
                        on_update: draft.on_update,
                        menu: None,
                    },
                    [draft.name, draft.references, draft.referenced_columns],
                )
            }
            KeyList::Indexes => {
                let draft = match row {
                    Some(KeyRow::Loaded(index)) => self.edits.index_draft(structure, index),
                    Some(KeyRow::Added(position)) => {
                        self.edits.added_indexes().get(position).cloned()
                    }
                    None => Some(IndexDraft::default()),
                };
                let Some(draft) = draft else {
                    return;
                };
                (
                    KeyEditor {
                        list,
                        row,
                        kind: NewConstraintKind::default(),
                        unique: draft.unique,
                        columns: draft.columns,
                        on_delete: None,
                        on_update: None,
                        menu: None,
                    },
                    [draft.name, String::new(), String::new()],
                )
            }
        };
        for (input, text) in self.key_fields.clone().into_iter().zip(texts) {
            input.update(cx, |input, cx| input.set_content(text, cx));
        }
        if let Some(row) = row {
            self.select_key(list, Some(row), cx);
        }
        self.editor = Some(editor);
        cx.notify();
    }

    /// A new constraint's kind: a primary key while the table has none, and
    /// otherwise a unique constraint, which is the next most common thing to
    /// add.
    fn default_constraint_kind(&self, structure: &Structure) -> NewConstraintKind {
        let has_key = structure
            .constraints
            .iter()
            .enumerate()
            .any(|(index, constraint)| {
                constraint.kind == ConstraintKind::PrimaryKey
                    && !self.edits.is_constraint_dropped(index)
            })
            || self
                .edits
                .added_constraints()
                .iter()
                .any(|draft| draft.kind == NewConstraintKind::PrimaryKey);
        if has_key {
            NewConstraintKind::Unique
        } else {
            NewConstraintKind::PrimaryKey
        }
    }

    /// Changes the dialog's working copy, and draws it again.
    fn edit_key(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut KeyEditor)) {
        if let Some(editor) = &mut self.editor {
            change(editor);
            cx.notify();
        }
    }

    /// Whether the dialog holds enough for OK: a column at least, an index's
    /// name — which every product but PostgreSQL requires — and a foreign
    /// key's referenced table.
    fn key_editor_ready(&self, cx: &App) -> bool {
        let Some(editor) = &self.editor else {
            return false;
        };
        let filled = |at: usize| !self.key_fields[at].read(cx).content().trim().is_empty();
        !editor.columns.is_empty()
            && match editor.list {
                KeyList::Indexes => filled(0),
                KeyList::Constraints => editor.kind != NewConstraintKind::ForeignKey || filled(1),
            }
    }

    /// Stages what the dialog holds and closes it.
    ///
    /// A new row is added, a row being added is replaced, and a row the
    /// catalog reported is edited — staged as its drop and the add of what
    /// the dialog holds — or, when the dialog holds what was read, left alone.
    fn confirm_key_editor(&mut self, cx: &mut Context<Self>) {
        if self.read_only || !self.key_editor_ready(cx) {
            return;
        }
        let Some(editor) = self.editor.take() else {
            return;
        };
        let [name, references, referenced] = self
            .key_fields
            .clone()
            .map(|input| input.read(cx).content().trim().to_string());
        let Load::Ready(structure) = &self.load else {
            return;
        };
        match editor.list {
            KeyList::Constraints => {
                let foreign = editor.kind == NewConstraintKind::ForeignKey;
                let draft = ConstraintDraft {
                    kind: editor.kind,
                    name,
                    columns: editor.columns,
                    references: if foreign { references } else { String::new() },
                    referenced_columns: if foreign { referenced } else { String::new() },
                    on_delete: editor.on_delete.filter(|_| foreign),
                    on_update: editor.on_update.filter(|_| foreign),
                };
                match editor.row {
                    None => {
                        let position = self.edits.add_constraint(draft);
                        self.selected_constraint = Some(KeyRow::Added(position));
                    }
                    Some(KeyRow::Added(position)) => {
                        self.edits.set_added_constraint(position, draft);
                    }
                    Some(KeyRow::Loaded(index)) => {
                        self.edits.replace_constraint(structure, index, draft);
                    }
                }
            }
            KeyList::Indexes => {
                let draft = IndexDraft {
                    name,
                    columns: editor.columns,
                    unique: editor.unique,
                };
                match editor.row {
                    None => {
                        let position = self.edits.add_index(draft);
                        self.selected_index = Some(KeyRow::Added(position));
                    }
                    Some(KeyRow::Added(position)) => self.edits.set_added_index(position, draft),
                    Some(KeyRow::Loaded(index)) => {
                        self.edits.replace_index(structure, index, draft);
                    }
                }
            }
        }
        cx.notify();
    }

    /// Closes the dialog and stages nothing.
    fn cancel_key_editor(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        cx.notify();
    }

    /// The third button: marks the selected row the catalog reported to be
    /// dropped or takes the mark off, or takes a row being added back off the
    /// list.
    fn drop_key(&mut self, list: KeyList, cx: &mut Context<Self>) {
        let Some(row) = self.selected_key(list) else {
            return;
        };
        if !self.can_drop_key(list, row) {
            return;
        }
        match (list, row) {
            (KeyList::Constraints, KeyRow::Loaded(index)) => {
                self.edits.toggle_constraint_drop(index);
            }
            (KeyList::Constraints, KeyRow::Added(position)) => {
                self.edits.remove_added_constraint(position);
                self.selected_constraint = None;
            }
            (KeyList::Indexes, KeyRow::Loaded(index)) => {
                self.edits.toggle_index_drop(index);
            }
            (KeyList::Indexes, KeyRow::Added(position)) => {
                self.edits.remove_added_index(position);
                self.selected_index = None;
            }
        }
        cx.notify();
    }

    /// Moves the selected column one place toward either end of the table.
    ///
    /// The selection goes with it: a moved column keeps its slot, so the form
    /// stays on the column it was filled from.
    fn move_selected(&mut self, toward: Toward, cx: &mut Context<Self>) {
        if self.read_only || self.move_refusal().is_some() {
            return;
        }
        let (Some(selected), Load::Ready(structure)) = (self.selected, &self.load) else {
            return;
        };
        if self.edits.move_column(structure, selected.slot(), toward) {
            cx.notify();
        }
    }

    /// Why the selected column cannot be moved on this product, or `None`
    /// when it can.
    ///
    /// A table being created can always be ordered — the order is that of its
    /// `CREATE TABLE` — and one that exists only where the product has a
    /// statement for a move. On a product that restates a column to move it,
    /// the server's own clause for every column is wanted too, since restating
    /// one without it would drop what the pane does not show.
    fn move_refusal(&self) -> Option<SharedString> {
        if self.mode == Mode::Create {
            return None;
        }
        if !moves_columns(&self.dialect) {
            return Some(ts!("struct.no_column_move", dialect = self.dialect.name()));
        }
        let unread = self.structure().is_some_and(|structure| {
            restates_to_move(&self.dialect)
                && structure
                    .columns
                    .iter()
                    .any(|column| column.definition.is_none())
        });
        unread.then(|| ts!("struct.no_column_definition"))
    }

    /// Whether the header's drop button can be pressed at all.
    ///
    /// A table that exists, on a session that is still there and may write,
    /// with nothing out on it. Staged edits do not gray it out: they refuse it
    /// with a line saying why, the way a reload is refused.
    fn can_drop(&self) -> bool {
        self.mode == Mode::Alter
            && self.read_only_reason().is_none()
            && self.session.is_some()
            && !self.is_loading()
            && !self.applying
    }

    /// Asks the workspace to drop the table.
    ///
    /// Nothing here writes or sends the statement. A drop is the explorer's
    /// command, with the confirmation that shows the statement and wants the
    /// table's name typed back before it runs, and a second copy of that in
    /// this pane would be a second place to keep right. The workspace closes
    /// this tab once the table is gone.
    ///
    /// Refused while anything is staged, with the line a reload is refused
    /// with: the edits would go with the table, and the user should be the
    /// one to throw them away.
    pub(crate) fn request_drop(&mut self, cx: &mut Context<Self>) {
        if !self.can_drop() {
            return;
        }
        if self.has_pending_edits() {
            self.notice = Some(Notice::warn(ts!("struct.discard_first")));
            cx.notify();
            return;
        }
        cx.emit(StructPaneEvent::DropRequested(self.target.clone()));
    }

    /// Throws away everything staged.
    fn discard(&mut self, cx: &mut Context<Self>) {
        self.edits.clear();
        self.notice = None;
        // A preview describes changes that are about to stop existing, and a
        // failure describes an attempt to send them.
        self.preview = None;
        self.apply_error = None;
        // Nothing is left to be unfinished, so the question of whether to say
        // so goes back to where it started.
        self.apply_asked = false;
        self.selected_constraint = None;
        self.selected_index = None;
        self.editor = None;
        self.fill_rename(cx);
        self.select(None, cx);
    }

    /// Plans the staged edits and puts the statements up for confirmation.
    ///
    /// Half of §7.10's apply, and the half that sends nothing.
    /// [`StructPane::confirm_apply`] is what runs them.
    ///
    /// The read-only check is made again here even though the header's button
    /// is drawn disabled on a pane that has one: this is the only function in
    /// the pane that leads to a write, and the refusal is worth stating where
    /// the write is rather than only where the button is.
    ///
    /// A plan the generator refused raises nothing and says nothing new. Its
    /// sentence — which product, and why it cannot do this — is already on
    /// screen in the statements block, and a second copy of it in the failure
    /// strip would be the same words twice.
    ///
    /// The one refusal that is *not* already on screen when this is reached is
    /// a create that has not been finished: no name, or no columns. Asking to
    /// apply is the moment those stop being a state the user is in and become
    /// an answer they are owed, and the flag this sets is what puts them in the
    /// statements block — where every other refusal is, rather than in a strip
    /// of their own. See [`StructPane::plan`].
    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.read_only_reason().is_some() || self.applying || self.preview.is_some() {
            return;
        }
        // The batch ends with a commit or a rollback, or for an `ALTER` with an
        // autocommit flip, and on a session every pane shares that would end a
        // query editor's open transaction along with it.
        if self
            .session
            .as_ref()
            .is_some_and(SessionHandle::has_uncommitted)
        {
            self.notice = Some(Notice::warn(
                self.session
                    .as_ref()
                    .map(SessionHandle::uncommitted_refusal)
                    .unwrap_or_else(|| ts!("query.uncommitted_pending")),
            ));
            cx.notify();
            return;
        }
        self.apply_error = None;
        self.apply_asked = true;
        // An empty batch is what an empty staging plans to, and there is
        // nothing to confirm about it.
        if let Some(Ok(statements)) = self.plan()
            && !statements.is_empty()
        {
            self.preview_scroll.set_offset(gpui::Point::default());
            self.preview = Some(statements);
        }
        cx.notify();
    }

    /// Runs the statements the confirmation showed.
    ///
    /// The batch goes out on the session's own worker thread, so it queues
    /// behind whatever else this connection is doing rather than racing it, and
    /// the autocommit flip and every statement happen inside that one
    /// background call. Splitting it across awaits would leave the connection
    /// in a mode nothing else on this session asked for between them.
    fn confirm_apply(&mut self, cx: &mut Context<Self>) {
        // Asked again, since an editor may have written in the meantime; the
        // preview stays up so the apply can be confirmed once that is settled.
        if self
            .session
            .as_ref()
            .is_some_and(SessionHandle::has_uncommitted)
        {
            self.notice = Some(Notice::warn(
                self.session
                    .as_ref()
                    .map(SessionHandle::uncommitted_refusal)
                    .unwrap_or_else(|| ts!("query.uncommitted_pending")),
            ));
            cx.notify();
            return;
        }
        let Some(statements) = self.preview.take() else {
            return;
        };
        if self.read_only_reason().is_some() {
            return;
        }
        let Some(session) = self.session.clone() else {
            self.notice = Some(Notice::warn(ts!("explorer.disconnected")));
            cx.notify();
            return;
        };

        self.applying = true;
        self.apply_error = None;
        self.notice = Some(Notice::warn(ts!("struct.applying")));
        let generation = self.generation;
        let restore = self.restore_auto_commit;

        // `cx.spawn` and not the data pane's `spawn_in`: what this ends in is
        // [`StructPane::refresh`], which builds no entity that needs a window.
        cx.spawn(async move |pane, cx| {
            let outcome = cx
                .background_spawn(
                    async move { apply_alter(session.session(), &statements, restore) },
                )
                .await;
            pane.update(cx, |pane, cx| pane.applied(generation, outcome, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    /// Records what one batch did.
    ///
    /// **Both endings clear the staging and reload**, and that is where this
    /// parts company with §7.9's apply. There a failure leaves every staged
    /// change exactly where it was, because the rollback means nothing was
    /// written. Here there is no rollback: the statements before the one that
    /// failed are committed and cannot be taken back, so the catalog has
    /// moved and the staging — keyed, like the row editor's, to indices into
    /// the reading it was staged against — is describing a table that no longer
    /// exists in that shape. Replaying it would apply the committed half twice.
    /// What the user gets instead is exactly how far the batch got: which
    /// statement failed, the driver's reason, and how many before it were
    /// committed. The whole batch was on screen a moment earlier, so that
    /// number locates the work still to do.
    ///
    /// Success reloads for its own reason: what a server did with a DDL
    /// statement is not always what it was asked — a type widened, a default
    /// normalized, a column added at the end regardless of where it was typed —
    /// so the pane re-reads the catalog and shows that (§7.10).
    ///
    /// **A create that succeeds turns the pane into the editor for the table it
    /// just made** (§7.10): the mode becomes [`Mode::Alter`], the target takes
    /// the name the statement was sent with, and the reload that was going to
    /// happen anyway finds it. Nothing else has to change — the tab retitles
    /// itself from the target, the name field becomes a rename field, the
    /// constraint table starts offering drops — and the reading that comes back
    /// is what proves the server stored the shape that was asked for.
    ///
    /// **A create whose `CREATE TABLE` fails keeps its staging**, which is
    /// where this parts company with the paragraph above and with an alter's
    /// own failure. The reason an alter discards is that the statements before
    /// the one that failed are committed, so the catalog has moved out from
    /// under indices the staging holds. The `CREATE TABLE` is a create's first
    /// statement: if it failed, nothing ran, nothing was committed, the
    /// snapshot is the same empty one it always was and the staging is still
    /// describing exactly the table the user is trying to make. Throwing away
    /// a table definition because a type had a typo in it would be destroying
    /// the work for the reason it was worth keeping.
    ///
    /// The `CREATE INDEX`es that follow it are the other case. Once the table
    /// statement is committed the table exists, and a create sent again would
    /// be refused for that alone — so a batch that stopped at an index ends
    /// the way a create that succeeded does, in the editor for the table it
    /// made, with the stopped index said in red like any alter's.
    fn applied(
        &mut self,
        generation: u64,
        outcome: Result<usize, AlterFailure>,
        cx: &mut Context<Self>,
    ) {
        self.applying = false;
        if generation != self.generation {
            // A superseded load has already thrown the staging away, and the
            // structure this batch was planned against is not what is on
            // screen. Only reachable through a discard that raced the batch.
            cx.notify();
            return;
        }
        // The name the batch was sent with, read before the discard that
        // throws it away — and only on the endings that mean the server has
        // it: the whole batch, or the `CREATE TABLE` at its head and some of
        // the indexes after it.
        let made = match &outcome {
            Ok(_) => true,
            Err(failure) => failure.committed > 0,
        };
        if made
            && self.mode == Mode::Create
            && let Some(name) = self.edits.rename_to()
        {
            self.target.name = name.to_string();
            self.mode = Mode::Alter;
            cx.emit(StructPaneEvent::Created(self.target.clone()));
        }
        let stale = made || self.mode == Mode::Alter;
        if stale {
            // Cleared before the reload, not after: `refresh` refuses while
            // anything is staged.
            self.discard(cx);
            self.refresh(cx);
        }
        match outcome {
            Ok(applied) => self.notice = Some(Notice::info(ts!("struct.applied", count = applied))),
            Err(failure) => {
                self.notice = None;
                self.apply_error = Some(ApplyProblem {
                    stopped: ts!(
                        "struct.apply_stopped",
                        number = failure.committed + 1,
                        total = failure.total,
                        committed = failure.committed
                    ),
                    error: Box::new(QueryError::new(failure.error)),
                });
            }
        }
        cx.notify();
    }

    /// The statements the staged edits would send, as the block under the
    /// tables shows them.
    ///
    /// `None` while nothing is staged or nothing has been read — an empty
    /// staging plans to an empty batch, and a box with nothing in it says less
    /// than no box at all. Computed on every render rather than kept in a
    /// field: it is a function of the snapshot, the staging and the dialect,
    /// and a cached copy would be one more thing that can be stale.
    ///
    /// `None` too, in [`Mode::Create`], for the two refusals that only say the
    /// table is not finished yet — no name, or no columns
    /// ([`PlanError::is_unfinished`]). A pane that has just been opened is in
    /// both of those states, and a red line telling somebody their table has no
    /// columns while they are still typing its name would be scolding them for
    /// the state everybody starts in. They become visible the moment the user
    /// asks to apply, which is the moment the question stops being rhetorical —
    /// and they appear in the statements block, where the pane's refusals
    /// already live, rather than in a surface of their own. Every other refusal
    /// names a row that can be gone and looked at, and those are shown as they
    /// arise in both modes.
    fn plan(&self) -> Option<Result<Vec<String>, PlanError>> {
        let structure = self.structure()?;
        if self.edits.is_empty() {
            return None;
        }
        let planned = match self.mode {
            Mode::Alter => self.edits.plan(structure, &self.dialect),
            Mode::Create => self.edits.plan_create(structure, &self.dialect),
        };
        match &planned {
            Err(refusal) if refusal.is_unfinished() && !self.apply_asked => None,
            _ => Some(planned),
        }
    }

    /// The overlay bar of the body, as it stands.
    fn scrollbar(&self) -> Scrollbar {
        Scrollbar::for_handle(BODY_SCROLLBAR, ScrollbarAxis::Vertical, &self.body_scroll)
            .fade(self.body_scrollbar.fade())
    }

    /// Puts the bar up when the body has moved, and starts the clock.
    fn watch_scroll(&mut self, cx: &mut Context<Self>) {
        let moved = scrolled(&self.body_scroll, ScrollbarAxis::Vertical);
        if let Some(epoch) = self.body_scrollbar.moved(moved) {
            hide_later(epoch, cx, |pane: &mut Self| Some(&mut pane.body_scrollbar));
        }
    }

    /// Lets go of the body's thumb and starts its clock again.
    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(epoch) = self.body_scrollbar.release() {
            hide_later(epoch, cx, |pane: &mut Self| Some(&mut pane.body_scrollbar));
            cx.notify();
        }
    }

    /// Puts the bar up while the pointer rests on the edge it rides.
    fn hover_scrollbar(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.body_scrollbar.hover_enter() {
                cx.notify();
            }
            return;
        }
        if let Some(epoch) = self.body_scrollbar.hover_leave() {
            hide_now(self, epoch, cx, |pane: &mut Self| {
                Some(&mut pane.body_scrollbar)
            });
        }
    }

    /// The header: what is being edited, how much is staged, and the three
    /// buttons that act on all of it.
    fn render_header(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let loading = self.is_loading();
        let staged = self.has_pending_edits();
        let writable = self.read_only_reason().is_none();
        let pending = staged.then(|| ts!("struct.pending", count = self.edits.pending_count()));

        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(rugpui::scaled(30., cx))
            .px(px(10.))
            .border_b_1()
            .border_color(chrome.border)
            .child(icons::icon(
                self.target.folder.icon(),
                rugpui::scaled(14., cx),
                chrome.text_muted,
            ))
            .child(
                div()
                    .flex_none()
                    .text_size(rugpui::TextSize::Body.size(cx))
                    .text_color(chrome.text)
                    .child(self.heading()),
            )
            .child(div().flex_1().min_w_0())
            .when(loading, |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(chrome.text_muted)
                        .child(ts!("struct.loading")),
                )
            })
            .children(pending.map(|pending| {
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .text_color(chrome.accent)
                    .child(pending)
            }))
            .child({
                let this = this.clone();
                // Drawn on a read-only pane as well as a writable one, unlike
                // the data pane's: this header has no third button to keep it
                // company, and a header that loses one of two buttons reads as
                // a pane in a different mode rather than one that may not be
                // written to. The banner underneath is where that is said.
                Button::new("struct-apply", self.apply_label())
                    .compact()
                    .variant(ButtonVariant::Primary)
                    .disabled(!writable || !staged || loading || self.applying)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |pane, cx| pane.apply(cx));
                    })
            })
            .child({
                let this = this.clone();
                Button::new("struct-discard", ts!("struct.discard"))
                    .compact()
                    .variant(ButtonVariant::Secondary)
                    .disabled(!staged || self.applying)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |pane, cx| pane.discard(cx));
                    })
            })
            .child({
                let this = this.clone();
                Button::new("struct-refresh", ts!("struct.refresh"))
                    .compact()
                    .variant(ButtonVariant::Secondary)
                    .disabled(loading)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |pane, cx| pane.refresh(cx));
                    })
            })
            // The explorer's own label, because it opens the explorer's own
            // question; see `request_drop`.
            .when(self.mode == Mode::Alter, |header| {
                header.child(
                    Button::new("struct-drop-table", ts!("menu.drop_table"))
                        .compact()
                        .variant(ButtonVariant::Danger)
                        .disabled(!self.can_drop())
                        .on_click(move |_, _window, cx| {
                            this.update(cx, |pane, cx| pane.request_drop(cx));
                        }),
                )
            })
    }

    /// The one line that says why nothing here can be staged.
    fn render_banner(&self, chrome: &Theme, cx: &App) -> Option<impl IntoElement + use<>> {
        let reason = self.read_only_reason()?;
        Some(
            div()
                .flex_none()
                .px(px(10.))
                .py(px(4.))
                .border_b_1()
                .border_color(chrome.border)
                .bg(chrome.surface)
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(reason),
        )
    }

    /// The structure, or the one line that stands in for it.
    fn render_body(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let content = match &self.load {
            Load::Running => note(ts!("struct.loading"), chrome.text_muted, cx),
            Load::Failed(message) => note(message.clone(), chrome.danger, cx),
            Load::Ready(structure) => self.render_structure(structure, chrome, cx),
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("struct-body")
                    .track_scroll(&self.body_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(14.))
                    .p(px(10.))
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis()
                    .child(content),
            )
            .children(
                self.scrollbar()
                    .on_hover(cx.listener(|pane, hovered: &bool, _window, cx| {
                        pane.hover_scrollbar(*hovered, cx);
                    }))
                    .render(chrome),
            )
    }

    /// The five blocks: the columns, the form, the constraints, the indexes,
    /// the name — and the statements they add up to.
    ///
    /// The name block moves to the front in [`Mode::Create`] and stays at the
    /// back in [`Mode::Alter`], which is the same rule read twice: it goes
    /// where the attention does. A new table is named before it is filled in —
    /// §7.10 opens the pane with that field focused — and an existing table is
    /// renamed, if at all, after everything else has been decided.
    fn render_structure(
        &self,
        structure: &Structure,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let creating = self.mode == Mode::Create;
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .children(creating.then(|| self.render_name(chrome, cx)))
            .child(self.render_columns(structure, chrome, cx))
            .child(self.render_editor(chrome, cx))
            .child(self.render_keys(KeyList::Constraints, structure, chrome, cx))
            .child(self.render_keys(KeyList::Indexes, structure, chrome, cx))
            .children((!creating).then(|| self.render_name(chrome, cx)))
            .children(self.render_statements(chrome, cx))
            .into_any_element()
    }

    /// The columns: a row per snapshot column and per added column, in the
    /// staged order — the snapshot's and then the added ones until something
    /// is moved.
    ///
    /// A dropped row is struck through and stays where it is rather than
    /// vanishing, for §7.9's reason: a row that disappears when it is marked
    /// takes with it the one thing that would let the mark be taken off again.
    fn render_columns(
        &self,
        structure: &Structure,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let this = cx.entity();
        let writable = self.read_only_reason().is_none();

        let order = self.edits.column_order(structure);
        let mut drawn = Vec::with_capacity(order.len());
        for (place, slot) in order.into_iter().enumerate() {
            drawn.push(match slot {
                ColumnSlot::Existing(index) if index < structure.columns.len() => {
                    self.existing_row(structure, index, place, writable, chrome, cx)
                }
                ColumnSlot::Added(position) if position < self.edits.added().len() => {
                    self.added_row(position, place, writable, chrome, cx)
                }
                _ => continue,
            });
        }

        let adder = this.clone();
        let add = writable.then(|| {
            Button::new("struct-add-column", ts!("struct.add_column"))
                .variant(ButtonVariant::Secondary)
                // And straight into its name: a column is added to be named.
                .on_click(move |_, window, cx| {
                    adder.update(cx, |pane, cx| {
                        pane.add_column(cx);
                        pane.focus_name(window, cx);
                    });
                })
        });

        section(
            ts!("struct.columns"),
            div()
                .flex()
                .flex_col()
                .w_full()
                .child(
                    headings(
                        [
                            ts!("struct.column"),
                            ts!("struct.type"),
                            ts!("struct.nullable"),
                            ts!("struct.default"),
                            ts!("struct.state"),
                        ],
                        chrome,
                        cx,
                    )
                    .child(div().flex_none().w(rugpui::scaled(84., cx))),
                )
                .children(drawn)
                .child(div().flex().flex_row().pt(px(6.)).children(add)),
            chrome,
            cx,
        )
        .into_any_element()
    }

    /// One of the snapshot's rows, drawn `place`th: its values as staged, and
    /// its drop toggle.
    fn existing_row(
        &self,
        structure: &Structure,
        index: usize,
        place: usize,
        writable: bool,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let this = cx.entity();
        let draft = self.edits.draft(structure, index);
        let dropped = self.edits.is_column_dropped(index);
        let state = if dropped {
            ts!("struct.state_dropped")
        } else if self.edits.is_column_changed(index) {
            ts!("struct.state_changed")
        } else {
            NOTHING
        };
        let label = if dropped {
            ts!("struct.keep")
        } else {
            ts!("struct.drop")
        };
        let selector = this.clone();
        let dropper = this.clone();
        // The row's *index* in the id, never its name or its place: an
        // element id that changed while a name was being retyped, or a
        // column moved, would make gpui treat the row as a new one.
        self.row(
            ("struct-column", index),
            &draft,
            state,
            dropped,
            self.selected == Some(Selection::Column(index)),
            place % 2 == 1,
            chrome,
            move |_window, cx| {
                selector.update(cx, |pane, cx| {
                    pane.select(Some(Selection::Column(index)), cx);
                });
            },
            cx,
        )
        .child(
            div()
                .flex_none()
                .w(rugpui::scaled(84., cx))
                .px(px(4.))
                .children(writable.then(|| {
                    Button::new(("struct-drop", index), label)
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            dropper.update(cx, |pane, cx| pane.toggle_drop(index, cx));
                        })
                })),
        )
    }

    /// One of the rows being added, drawn `place`th, and the button that
    /// takes it back off the list.
    fn added_row(
        &self,
        position: usize,
        place: usize,
        writable: bool,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let this = cx.entity();
        let selector = this.clone();
        let remover = this.clone();
        let draft = self.edits.added()[position].clone();
        self.row(
            ("struct-added", position),
            &draft,
            ts!("struct.state_added"),
            false,
            self.selected == Some(Selection::Added(position)),
            place % 2 == 1,
            chrome,
            move |_window, cx| {
                selector.update(cx, |pane, cx| {
                    pane.select(Some(Selection::Added(position)), cx);
                });
            },
            cx,
        )
        .child(
            div()
                .flex_none()
                .w(rugpui::scaled(84., cx))
                .px(px(4.))
                .children(writable.then(|| {
                    Button::new(("struct-remove", position), ts!("struct.remove"))
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            remover.update(cx, |pane, cx| pane.remove_added(position, cx));
                        })
                })),
        )
    }

    /// One column row, up to the button at the end of it.
    #[allow(clippy::too_many_arguments)]
    fn row(
        &self,
        id: (&'static str, usize),
        draft: &ColumnDraft,
        state: SharedString,
        struck: bool,
        selected: bool,
        zebra: bool,
        chrome: &Theme,
        click: impl Fn(&mut Window, &mut App) + 'static,
        cx: &App,
    ) -> gpui::Stateful<Div> {
        let cells = [
            (SharedString::from(draft.name.clone()), false),
            (SharedString::from(draft.type_sql.clone()), true),
            // SQL keywords, not words: NULL and NOT NULL read the same in every
            // language and are what the column's own DDL says.
            (
                SharedString::new_static(if draft.not_null { "NOT NULL" } else { "NULL" }),
                true,
            ),
            (
                draft
                    .default_sql
                    .clone()
                    .map_or(NOTHING, SharedString::from),
                true,
            ),
            (state, true),
        ];

        div()
            .id(id)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(|style| style.border_color(chrome.accent))
            .flex()
            .flex_row()
            .items_center()
            .cursor_pointer()
            // Zebra striping, because a row of five truncated cells is hard to
            // follow across otherwise — and the selected row instead of it,
            // because which row the form is filled from matters more.
            .when(zebra && !selected, |row| row.bg(chrome.surface))
            .when(selected, |row| row.bg(chrome.surface_hover))
            .children(cells.into_iter().map(|(text, muted)| {
                cell(text, muted, chrome, cx).when(struck, |cell| cell.line_through())
            }))
            .on_click(move |_, window, cx| click(window, cx))
    }

    /// The form: the selected column's four fields, one column at a time.
    fn render_editor(&self, chrome: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(draft) = self.selected_draft() else {
            return section(
                ts!("struct.edit_column"),
                div()
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .text_color(chrome.text_muted)
                    .child(ts!("struct.no_selection")),
                chrome,
                cx,
            )
            .into_any_element();
        };
        let this = cx.entity();
        let nulls = this.clone();
        let writable = self.read_only_reason().is_none();

        section(
            ts!("struct.edit_column"),
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(form_row(ts!("struct.name"), self.name_input.clone()))
                .child(form_row(ts!("struct.type"), self.type_input.clone()))
                .child(form_row(ts!("struct.default"), self.default_input.clone()))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(16.))
                        .child(
                            // The SQL keyword, untranslated: it is what the
                            // column's own DDL says.
                            Checkbox::new("struct-not-null", SharedString::new_static("NOT NULL"))
                                .checked(draft.not_null)
                                .tab_index(tab::NOT_NULL)
                                .on_toggle(move |checked, _window, cx| {
                                    nulls.update(cx, |pane, cx| {
                                        pane.set_field(DraftValue::NotNull(checked), cx);
                                    });
                                }),
                        )
                        .child(
                            Checkbox::new("struct-has-default", ts!("struct.has_default"))
                                .checked(draft.default_sql.is_some())
                                .tab_index(tab::HAS_DEFAULT)
                                .on_toggle(move |checked, _window, cx| {
                                    this.update(cx, |pane, cx| pane.set_has_default(checked, cx));
                                }),
                        ),
                )
                .children(writable.then(|| self.render_move(chrome, cx)))
                .when(!writable, |form| form.opacity(0.6)),
            chrome,
            cx,
        )
        .into_any_element()
    }

    /// The selected column's two move buttons, or the line saying why there
    /// are none.
    ///
    /// The line rather than nothing, for §7.8's reason, and only for a table
    /// that exists: the order of a table being created is the order of its
    /// `CREATE TABLE`, which every product takes. A button is disabled at the
    /// end it points to, and for a dropped column, which goes nowhere.
    fn render_move(&self, chrome: &Theme, cx: &mut Context<Self>) -> AnyElement {
        if let Some(reason) = self.move_refusal() {
            return div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(reason)
                .into_any_element();
        }
        let movable = |toward| match (self.selected, self.structure()) {
            (Some(selected), Some(structure)) => {
                self.edits.can_move(structure, selected.slot(), toward)
            }
            _ => false,
        };
        let buttons = [
            (
                "struct-move-up",
                ts!("struct.move_up"),
                Toward::Front,
                tab::MOVE,
            ),
            (
                "struct-move-down",
                ts!("struct.move_down"),
                Toward::Back,
                tab::MOVE + 1,
            ),
        ]
        .map(|(id, label, toward, tab_index)| {
            let this = cx.entity();
            Button::new(id, label)
                .variant(ButtonVariant::Secondary)
                .disabled(!movable(toward))
                .tab_index(tab_index)
                .on_click(move |_, _window, cx| {
                    this.update(cx, |pane, cx| pane.move_selected(toward, cx));
                })
        });
        div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .children(buttons)
            .into_any_element()
    }

    /// The constraints or the indexes: one row per entry the catalog
    /// reported and per entry being added, and a toolbar under them.
    ///
    /// The shape every DDL tool gives these lists: pick a row, then **Add…**,
    /// **Edit…** or **Drop** — and a double click edits. The dialog the first
    /// two open is [`StructPane::render_key_editor`]. A row the catalog
    /// reported keeps its place when it is marked, struck through, for the
    /// column table's reason, and says in its last cell what is staged
    /// against it.
    ///
    /// What a product cannot do is said under the toolbar rather than left to
    /// a button that does nothing: SQLite neither drops nor adds a constraint
    /// on a table that exists. The indexes no constraint owns are the only
    /// ones listed, and an index a constraint is built on goes with it.
    fn render_keys(
        &self,
        list: KeyList,
        structure: &Structure,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let writable = self.read_only_reason().is_none();
        let creating = self.mode == Mode::Create;
        let selected = self.selected_key(list);
        let rows = self.key_rows(list, structure);

        let drawn = rows.iter().enumerate().map(|(place, entry)| {
            let this = cx.entity();
            let row = entry.row;
            let id = match (list, row) {
                (KeyList::Constraints, KeyRow::Loaded(index)) => ("struct-constraint", index),
                (KeyList::Constraints, KeyRow::Added(position)) => {
                    ("struct-constraint-new", position)
                }
                (KeyList::Indexes, KeyRow::Loaded(index)) => ("struct-index", index),
                (KeyList::Indexes, KeyRow::Added(position)) => ("struct-index-new", position),
            };
            let is_selected = selected == Some(row);
            constraint_row(
                entry.kind.clone(),
                &entry.name,
                entry.columns.clone(),
                entry.struck,
                false,
                chrome,
                cx,
            )
            .child(cell(entry.state.clone(), true, chrome, cx))
            .id(id)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(|style| style.border_color(chrome.accent))
            .cursor_pointer()
            .when(place % 2 == 1 && !is_selected, |div| div.bg(chrome.surface))
            .when(is_selected, |div| div.bg(chrome.surface_hover))
            .on_click(move |event, _window, cx| {
                let twice = event.click_count() >= 2;
                this.update(cx, |pane, cx| {
                    pane.select_key(list, Some(row), cx);
                    if twice {
                        pane.open_key_editor(list, Some(row), cx);
                    }
                });
            })
        });

        let listing = if rows.is_empty() {
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(ts!("struct.empty"))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .w_full()
                .child(headings(
                    [
                        ts!("struct.kind"),
                        ts!("struct.name"),
                        ts!("struct.columns"),
                        ts!("struct.state"),
                    ],
                    chrome,
                    cx,
                ))
                .children(drawn)
                .into_any_element()
        };

        let drop_label = match selected {
            Some(KeyRow::Added(_)) => ts!("struct.remove"),
            Some(KeyRow::Loaded(index))
                if match list {
                    KeyList::Constraints => self.edits.is_constraint_dropped(index),
                    KeyList::Indexes => self.edits.is_index_dropped(index),
                } =>
            {
                ts!("struct.keep")
            }
            _ => ts!("struct.drop"),
        };
        let slot: usize = match list {
            KeyList::Constraints => 0,
            KeyList::Indexes => 1,
        };
        let toolbar = writable.then(|| {
            let (adder, editor, dropper) = (cx.entity(), cx.entity(), cx.entity());
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .child(
                    Button::new(("struct-key-add", slot), ts!("struct.add_key"))
                        .variant(ButtonVariant::Secondary)
                        .disabled(!self.can_add_key(list))
                        .on_click(move |_, _window, cx| {
                            adder.update(cx, |pane, cx| pane.open_key_editor(list, None, cx));
                        }),
                )
                .child(
                    Button::new(("struct-key-edit", slot), ts!("struct.edit_key"))
                        .variant(ButtonVariant::Secondary)
                        .disabled(!selected.is_some_and(|row| self.can_edit_key(list, row)))
                        .on_click(move |_, _window, cx| {
                            editor.update(cx, |pane, cx| {
                                let row = pane.selected_key(list);
                                pane.open_key_editor(list, row, cx);
                            });
                        }),
                )
                .child(
                    Button::new(("struct-key-drop", slot), drop_label)
                        .variant(ButtonVariant::Secondary)
                        .disabled(!selected.is_some_and(|row| self.can_drop_key(list, row)))
                        .on_click(move |_, _window, cx| {
                            dropper.update(cx, |pane, cx| pane.drop_key(list, cx));
                        }),
                )
        });

        let mut notes = Vec::new();
        if writable && list == KeyList::Constraints {
            if !drops_constraints(&self.dialect) && !structure.constraints.is_empty() {
                notes.push(ts!(
                    "struct.no_constraint_drop",
                    dialect = self.dialect.name()
                ));
            }
            if !creating && !adds_constraints(&self.dialect) {
                notes.push(ts!(
                    "struct.no_constraint_add",
                    dialect = self.dialect.name()
                ));
            }
        }

        let title = match list {
            KeyList::Constraints => ts!("struct.constraints"),
            KeyList::Indexes => ts!("struct.indexes"),
        };
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(listing)
            .children(toolbar)
            .children(notes.into_iter().map(|note| {
                div()
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .text_color(chrome.text_muted)
                    .child(note)
            }));
        section(title, body, chrome, cx).into_any_element()
    }

    /// What each row of a list says: the staged edit where there is one,
    /// and what the catalog read where there is not.
    fn key_rows(&self, list: KeyList, structure: &Structure) -> Vec<KeyEntry> {
        let state = |dropped: bool, replaced: bool| {
            if dropped {
                ts!("struct.state_dropped")
            } else if replaced {
                ts!("struct.state_changed")
            } else {
                NOTHING
            }
        };
        match list {
            KeyList::Constraints => {
                let loaded = structure
                    .constraints
                    .iter()
                    .enumerate()
                    .map(|(index, constraint)| {
                        let dropped = self.edits.is_constraint_dropped(index);
                        let draft = self.edits.constraint_draft(structure, index);
                        KeyEntry {
                            row: KeyRow::Loaded(index),
                            kind: kind_name(constraint.kind),
                            name: draft.as_ref().map_or_else(
                                || constraint.name.clone(),
                                |draft| draft.name.clone(),
                            ),
                            columns: draft.as_ref().map_or_else(
                                || SharedString::from(constraint.columns.join(", ")),
                                reference_summary,
                            ),
                            state: state(dropped, self.edits.is_constraint_replaced(index)),
                            struck: dropped,
                        }
                    });
                let added =
                    self.edits
                        .added_constraints()
                        .iter()
                        .enumerate()
                        .map(|(position, draft)| KeyEntry {
                            row: KeyRow::Added(position),
                            kind: SharedString::new_static(draft.kind.keyword()),
                            name: draft.name.clone(),
                            columns: reference_summary(draft),
                            state: ts!("struct.state_added"),
                            struck: false,
                        });
                loaded.chain(added).collect()
            }
            KeyList::Indexes => {
                let loaded = structure.indexes.iter().enumerate().map(|(index, _)| {
                    let dropped = self.edits.is_index_dropped(index);
                    let draft = self.edits.index_draft(structure, index).unwrap_or_default();
                    KeyEntry {
                        row: KeyRow::Loaded(index),
                        kind: index_kind(draft.unique),
                        columns: SharedString::from(draft.columns.join(", ")),
                        name: draft.name,
                        state: state(dropped, self.edits.is_index_replaced(index)),
                        struck: dropped,
                    }
                });
                let added =
                    self.edits
                        .added_indexes()
                        .iter()
                        .enumerate()
                        .map(|(position, draft)| KeyEntry {
                            row: KeyRow::Added(position),
                            kind: index_kind(draft.unique),
                            name: draft.name.clone(),
                            columns: SharedString::from(draft.columns.join(", ")),
                            state: ts!("struct.state_added"),
                            struck: false,
                        });
                loaded.chain(added).collect()
            }
        }
    }

    /// The dialog that adds or edits a constraint or an index, while it is
    /// up.
    ///
    /// A name; for a new constraint, its kind; the key's columns as a
    /// numbered list in key order, each with the arrows that move it and the
    /// button that takes it out, and a dropdown that adds one of the columns
    /// the table will have; and for a foreign key, the referenced table and
    /// columns and the `ON DELETE` and `ON UPDATE` actions, of which only the
    /// ones the product takes are offered. OK is lit once the key has a
    /// column — and an index a name, a foreign key a table to point at.
    fn render_key_editor(&self, chrome: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let structure = self.structure()?;
        let this = cx.entity();
        let [name, references, referenced] = self.key_fields.clone();
        let constraint = editor.list == KeyList::Constraints;
        let foreign = constraint && editor.kind == NewConstraintKind::ForeignKey;
        let muted = |text: SharedString, cx: &App| {
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(text)
        };
        let label_width = rugpui::scaled(120., cx);
        let labeled = |label: SharedString, control: AnyElement, cx: &App| {
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .w(label_width)
                        .pt(px(4.))
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(chrome.text_muted)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(control))
        };

        let mut body = div().flex().flex_col().gap(px(10.));

        if constraint {
            let control = match editor.row {
                Some(KeyRow::Loaded(_)) => {
                    muted(SharedString::new_static(editor.kind.keyword()), cx).into_any_element()
                }
                _ => {
                    let kinds = this.clone();
                    let chosen = NewConstraintKind::ALL
                        .iter()
                        .position(|kind| *kind == editor.kind)
                        .unwrap_or(0);
                    Segmented::new("struct-key-kind")
                        .options(
                            NewConstraintKind::ALL.map(|kind| {
                                (kind.keyword(), SharedString::new_static(kind.keyword()))
                            }),
                        )
                        .selected(chosen)
                        .on_select(move |at, _window, cx| {
                            let kind = NewConstraintKind::ALL[at.min(2)];
                            kinds.update(cx, |pane, cx| pane.edit_key(cx, |e| e.kind = kind));
                        })
                        .into_any_element()
                }
            };
            body = body.child(labeled(ts!("struct.kind"), control, cx));
        }

        let name_label = if constraint {
            ts!("struct.constraint_name")
        } else {
            ts!("struct.name")
        };
        body = body.child(form_row(name_label, name.clone()).label_width(label_width));

        if !constraint {
            let unique = this.clone();
            body = body.child(labeled(
                SharedString::default(),
                // The SQL keyword, untranslated, as `NOT NULL` is.
                Checkbox::new("struct-key-unique", SharedString::new_static("UNIQUE"))
                    .checked(editor.unique)
                    .on_toggle(move |checked, _window, cx| {
                        unique.update(cx, |pane, cx| pane.edit_key(cx, |e| e.unique = checked));
                    })
                    .into_any_element(),
                cx,
            ));
        }

        // The key's columns, in key order.
        let count = editor.columns.len();
        let members = editor.columns.iter().enumerate().map(|(at, column)| {
            let (up, down, out) = (this.clone(), this.clone(), this.clone());
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .py(px(2.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rugpui::TextSize::Sm.size(cx))
                        .text_color(chrome.text)
                        .child(SharedString::from(format!("{}. {column}", at + 1))),
                )
                .child(
                    Button::new(("struct-key-up", at), ts!("struct.move_up"))
                        .variant(ButtonVariant::Secondary)
                        .disabled(at == 0)
                        .on_click(move |_, _window, cx| {
                            up.update(cx, |pane, cx| {
                                pane.edit_key(cx, |e| e.columns.swap(at, at - 1));
                            });
                        }),
                )
                .child(
                    Button::new(("struct-key-down", at), ts!("struct.move_down"))
                        .variant(ButtonVariant::Secondary)
                        .disabled(at + 1 >= count)
                        .on_click(move |_, _window, cx| {
                            down.update(cx, |pane, cx| {
                                pane.edit_key(cx, |e| e.columns.swap(at, at + 1));
                            });
                        }),
                )
                .child(
                    Button::new(("struct-key-out", at), ts!("struct.remove"))
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            out.update(cx, |pane, cx| {
                                pane.edit_key(cx, |e| {
                                    e.columns.remove(at);
                                });
                            });
                        }),
                )
        });
        let remaining: Vec<String> = self
            .constraint_candidates(structure)
            .into_iter()
            .filter(|column| !editor.columns.contains(column))
            .collect();
        let (picker, opener) = (this.clone(), this.clone());
        let choices = remaining.clone();
        let add_column = Select::new("struct-key-column")
            .chevron_icon(icons::CHEVRON_DOWN)
            .options(remaining.iter().cloned().map(SharedString::from))
            .selected(None::<SharedString>)
            .placeholder(ts!("struct.add_key_column"))
            .open(editor.menu == Some(KeyMenu::Column))
            .width(rugpui::scaled(220., cx))
            .on_select(move |at, _label, _window, cx| {
                let Some(column) = choices.get(at).cloned() else {
                    return;
                };
                picker.update(cx, |pane, cx| {
                    pane.edit_key(cx, |e| {
                        e.columns.push(column);
                        e.menu = None;
                    });
                });
            })
            .on_open_change(move |open, _window, cx| {
                opener.update(cx, |pane, cx| {
                    pane.edit_key(cx, |e| e.menu = open.then_some(KeyMenu::Column));
                });
            });
        let column_block = div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(count == 0, |block| {
                block.child(muted(ts!("struct.no_key_columns"), cx))
            })
            .children(members)
            .child(div().pt(px(4.)).child(add_column));
        body = body.child(labeled(
            ts!("struct.key_columns"),
            column_block.into_any_element(),
            cx,
        ));

        if foreign {
            body = body
                .child(
                    form_row(ts!("struct.references"), references.clone()).label_width(label_width),
                )
                .child(
                    form_row(ts!("struct.referenced_columns"), referenced.clone())
                        .label_width(label_width),
                );
            let taken = referential_actions(&self.dialect);
            for (menu, label, current, actions) in [
                (
                    KeyMenu::OnDelete,
                    "ON DELETE",
                    editor.on_delete,
                    taken.on_delete,
                ),
                (
                    KeyMenu::OnUpdate,
                    "ON UPDATE",
                    editor.on_update,
                    taken.on_update,
                ),
            ] {
                // The clause itself is SQL, untranslated; a product with no
                // such clause at all — Oracle's ON UPDATE — offers no choice.
                let label = SharedString::new_static(label);
                if actions.is_empty() {
                    body = body.child(labeled(
                        label,
                        muted(
                            ts!("struct.no_action_clause", dialect = self.dialect.name()),
                            cx,
                        )
                        .into_any_element(),
                        cx,
                    ));
                    continue;
                }
                let mut options = vec![ts!("struct.action_default")];
                options.extend(
                    actions
                        .iter()
                        .map(|a| SharedString::new_static(a.keyword())),
                );
                let picked = actions.to_vec();
                let (chooser, opener) = (this.clone(), this.clone());
                let select = Select::new(match menu {
                    KeyMenu::OnDelete => "struct-key-on-delete",
                    _ => "struct-key-on-update",
                })
                .chevron_icon(icons::CHEVRON_DOWN)
                .options(options)
                .selected(Some(current.map_or_else(
                    || ts!("struct.action_default"),
                    |action| SharedString::new_static(action.keyword()),
                )))
                .open(editor.menu == Some(menu))
                .width(rugpui::scaled(220., cx))
                .on_select(move |at, _label, _window, cx| {
                    let action = at.checked_sub(1).and_then(|at| picked.get(at).copied());
                    chooser.update(cx, |pane, cx| {
                        pane.edit_key(cx, |e| {
                            match menu {
                                KeyMenu::OnDelete => e.on_delete = action,
                                _ => e.on_update = action,
                            }
                            e.menu = None;
                        });
                    });
                })
                .on_open_change(move |open, _window, cx| {
                    opener.update(cx, |pane, cx| {
                        pane.edit_key(cx, |e| e.menu = open.then_some(menu));
                    });
                });
                body = body.child(labeled(label, select.into_any_element(), cx));
            }
        }

        let (cancel, confirm) = (this.clone(), this.clone());
        body = body.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .pt(px(4.))
                .child(
                    Button::new("struct-key-cancel", ts!("common.cancel"))
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            cancel.update(cx, |pane, cx| pane.cancel_key_editor(cx));
                        }),
                )
                .child(
                    Button::new("struct-key-ok", ts!("struct.key_ok"))
                        .variant(ButtonVariant::Primary)
                        .disabled(!self.key_editor_ready(cx))
                        .on_click(move |_, _window, cx| {
                            confirm.update(cx, |pane, cx| pane.confirm_key_editor(cx));
                        }),
                ),
        );

        let title = match (editor.list, editor.row) {
            (KeyList::Constraints, None) => ts!("struct.add_constraint_title"),
            (KeyList::Constraints, Some(_)) => ts!("struct.edit_constraint_title"),
            (KeyList::Indexes, None) => ts!("struct.add_index_title"),
            (KeyList::Indexes, Some(_)) => ts!("struct.edit_index_title"),
        };
        let (dismiss, enter) = (this.clone(), this);
        let focus = name.read(cx).focus_handle(cx);
        Some(
            modal(
                "struct-key-modal",
                title,
                rugpui::scaled(560., cx),
                body,
                move |_window, cx| {
                    dismiss.update(cx, |pane, cx| pane.cancel_key_editor(cx));
                },
            )
            .initial_focus(&focus)
            .escape_dismisses(true)
            .on_confirm(move |_window, cx| {
                enter.update(cx, |pane, cx| pane.confirm_key_editor(cx));
            })
            .into_any_element(),
        )
    }

    /// The columns a constraint or an index can be put over: everything the
    /// table will have once the batch has run, in the order the column table
    /// draws it.
    ///
    /// In the order the column table draws them, which in [`Mode::Create`]
    /// means only the added ones — the snapshot is empty. A snapshot column
    /// goes by its effective name and a dropped one not at all, because the constraint adds come after every column statement and
    /// name the columns as the batch leaves them. A column with no name yet is
    /// left out because there is nothing to offer, and a constraint already
    /// staged goes on naming whatever it was given: a column renamed
    /// underneath one is visible in the statement, which is where §7.10 puts
    /// every question of this kind.
    fn constraint_candidates(&self, structure: &Structure) -> Vec<String> {
        self.edits
            .column_order(structure)
            .into_iter()
            .filter_map(|slot| match slot {
                ColumnSlot::Existing(index) if !self.edits.is_column_dropped(index) => {
                    Some(self.edits.draft(structure, index).name)
                }
                ColumnSlot::Added(position) => self
                    .edits
                    .added()
                    .get(position)
                    .map(|draft| draft.name.clone()),
                ColumnSlot::Existing(_) => None,
            })
            .filter(|name| !name.is_empty())
            .collect()
    }

    /// The name field: one input, and two things to call it.
    ///
    /// In [`Mode::Alter`] it is pre-filled with the table's bare name and
    /// leaving it alone is what almost everybody does. In [`Mode::Create`] it
    /// starts empty and is the one field the statement cannot be written
    /// without. The same input and the same staging slot either way — there is
    /// one name being typed — and only the words around it differ.
    fn render_name(&self, chrome: &Theme, cx: &App) -> AnyElement {
        let (title, label) = match self.mode {
            Mode::Alter => (ts!("struct.rename_table"), ts!("struct.new_name")),
            Mode::Create => (ts!("struct.new_table"), ts!("struct.table_name")),
        };
        section(
            title,
            form_row(label, self.rename_input.clone()),
            chrome,
            cx,
        )
        .into_any_element()
    }

    /// The statements the staged edits would send, or the refusal they earned.
    fn render_statements(&self, chrome: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mono = crate::app_settings::monospace_family(cx);
        let body = match self.plan()? {
            // Nothing to send. A box with nothing in it would say less than no
            // box at all.
            Ok(statements) if statements.is_empty() => return None,
            Ok(statements) => div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .font_family(mono)
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text)
                .children(statements.into_iter().map(SharedString::from)),
            // The generator's own sentence, which already names the product and
            // the reason it cannot do this — see `struct_edit::PlanError`.
            Err(error) => div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.danger)
                .child(SharedString::from(error.to_string())),
        };

        Some(
            section(
                ts!("struct.statements"),
                div()
                    .w_full()
                    .p(px(8.))
                    .rounded_md()
                    .bg(chrome.surface)
                    .border_1()
                    .border_color(chrome.border)
                    .child(body),
                chrome,
                cx,
            )
            .into_any_element(),
        )
    }

    /// The statements a batch is about to send, while they are being shown.
    ///
    /// The same list the block under the tables already draws, raised over it:
    /// §7.10 and §7.9 both have the preview *be* the write confirmation, which
    /// is a superset of the profile's "ask before a write" and therefore
    /// answers it. Each statement is its own block in the monospace family,
    /// because a `?` is the one thing that cannot appear in one of these and a
    /// type the server has never heard of is the one thing that can.
    ///
    /// The line above them saying this cannot be undone is not a conditional
    /// the way the data pane's is. There it depends on the product; here it is
    /// true on every product, because the batch runs under autocommit on all of
    /// them (§7.10) — so it is always drawn.
    fn render_apply_preview(&self, chrome: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let statements = self.preview.as_ref()?;
        let this = cx.entity();
        let dismiss = this.clone();
        let mono = crate::app_settings::monospace_family(cx);

        let listing = statements.iter().enumerate().map(|(index, statement)| {
            div()
                .when(index > 0, |block| block.mt(px(8.)))
                .font_family(mono.clone())
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text)
                .child(SharedString::from(statement.clone()))
        });

        let body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .text_color(chrome.danger)
                    .child(ts!("struct.apply_no_undo")),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(
                        div()
                            .id("struct-apply-preview")
                            .track_scroll(&self.preview_scroll)
                            .max_h(rugpui::scaled(260., cx))
                            .overflow_y_scroll()
                            .restrict_scroll_to_axis()
                            .p(px(8.))
                            .rounded_md()
                            .bg(chrome.surface)
                            .border_1()
                            .border_color(chrome.border)
                            .children(listing),
                    )
                    .with_scrollbar("struct-apply-preview-scrollbar", &self.preview_scroll),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("struct-apply-cancel", ts!("common.cancel"))
                            .focus_handle(&self.confirm_focus)
                            .variant(ButtonVariant::Secondary)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |pane, cx| {
                                        pane.preview = None;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .child(
                        Button::new("struct-apply-run", self.apply_label())
                            .variant(ButtonVariant::Primary)
                            .on_click(move |_, _window, cx| {
                                this.update(cx, |pane, cx| pane.confirm_apply(cx));
                            }),
                    ),
            );

        Some(
            modal(
                "struct-apply-modal",
                ts!("struct.apply_title", count = statements.len()),
                rugpui::scaled(560., cx),
                body,
                move |_window, cx| {
                    dismiss.update(cx, |pane, cx| {
                        pane.preview = None;
                        cx.notify();
                    });
                },
            )
            // On Cancel, for the apply preview's reason: a batch of DDL is
            // read before it is run, and Enter must not be what runs it.
            .initial_focus(&self.confirm_focus)
            .escape_dismisses(true)
            .into_any_element(),
        )
    }

    /// How far the last batch got, above the structure it has already changed.
    ///
    /// A strip and not the body, for the data pane's reason: the structure is
    /// still on screen — the reloaded one, which is the point — and a failure
    /// drawn in its place would take away the one reading that says what the
    /// committed half did.
    fn render_apply_error(&self, chrome: &Theme, cx: &App) -> Option<impl IntoElement + use<>> {
        let problem = self.apply_error.as_ref()?;
        Some(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(4.))
                .px(px(10.))
                .py(px(6.))
                .border_b_1()
                .border_color(chrome.border)
                .bg(chrome.surface)
                .child(error_lines(&problem.error, chrome, cx))
                .child(
                    div()
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(chrome.danger)
                        .child(problem.stopped.clone()),
                ),
        )
    }
}

impl Focusable for StructPane {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StructPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch_scroll(cx);
        let chrome = theme(cx);
        let header = self.render_header(&chrome, cx);
        let banner = self.render_banner(&chrome, cx);
        self.notice_clock
            .watch(self.notice.as_ref(), cx, |pane, shown| {
                let still = pane.notice.as_ref() == Some(shown);
                if still {
                    pane.notice = None;
                }
                still
            });
        let notice = self.notice.as_ref().map(|notice| {
            let this = cx.entity();
            render_notice(
                ("struct-notice", cx.entity_id()),
                notice,
                &chrome,
                move |_, cx| {
                    this.update(cx, |pane, cx| {
                        pane.notice = None;
                        cx.notify();
                    });
                },
                cx,
            )
        });
        let failure = self.render_apply_error(&chrome, cx);
        let body = self.render_body(&chrome, cx);
        let preview = self.render_apply_preview(&chrome, cx);
        let key_editor = self.render_key_editor(&chrome, cx);

        div()
            .id("struct-pane")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .relative()
            .on_drag_move::<DraggedThumb>(cx.listener(
                |pane, event: &DragMoveEvent<DraggedThumb>, _window, cx| {
                    let Some(progress) = pane.scrollbar().dragged(event, cx) else {
                        return;
                    };
                    pane.body_scrollbar.hold();
                    scroll_to(&pane.body_scroll, ScrollbarAxis::Vertical, progress);
                    cx.notify();
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|pane, _: &MouseUpEvent, _window, cx| pane.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|pane, _: &MouseUpEvent, _window, cx| pane.release(cx)),
            )
            .child(header)
            .children(notice)
            .children(banner)
            .children(failure)
            .child(body)
            // Last, so it draws over everything else including the notice
            // (architecture document, §7.8).
            .children(key_editor)
            .children(preview)
    }
}

/// A titled block of the body.
fn section<E: IntoElement>(
    title: SharedString,
    body: E,
    chrome: &Theme,
    cx: &App,
) -> impl IntoElement + use<E> {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(title),
        )
        .child(body)
}

/// One cell of one of the pane's tables.
///
/// Every column shares the width evenly rather than being measured, and the
/// widest cell truncates: [`crate::table_detail`]'s idiom, and for its reason —
/// a column list is tens of rows and never the millions the result grid has to
/// survive.
fn cell(text: SharedString, muted: bool, chrome: &Theme, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .px(px(6.))
        .py(px(3.))
        .text_size(rugpui::TextSize::Xs.size(cx))
        .text_color(if muted {
            chrome.text_muted
        } else {
            chrome.text
        })
        .child(text)
}

/// The heading row of one of the pane's tables.
fn headings<const N: usize>(headers: [SharedString; N], chrome: &Theme, cx: &App) -> Div {
    div()
        .flex()
        .flex_row()
        .border_b_1()
        .border_color(chrome.border)
        .children(headers.into_iter().map(|text| cell(text, true, chrome, cx)))
}

/// One row of the constraint table, up to the button at the end of it.
///
/// The same three cells whether the constraint was read from the catalog or
/// is being added, because they are the same three facts: what kind it is, what
/// it is called, and what it covers.
fn constraint_row(
    kind: SharedString,
    name: &str,
    columns: SharedString,
    struck: bool,
    zebra: bool,
    chrome: &Theme,
    cx: &App,
) -> Div {
    let named = if name.is_empty() {
        NOTHING
    } else {
        SharedString::from(name.to_string())
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .when(zebra, |row| row.bg(chrome.surface))
        .children(
            [(kind, false), (named, true), (columns, true)]
                .into_iter()
                .map(|(text, muted)| {
                    cell(text, muted, chrome, cx).when(struck, |cell| cell.line_through())
                }),
        )
}

/// What a staged constraint covers, and — on a foreign key — what it points at.
///
/// Folded into the one cell the table has for it rather than given a column of
/// its own, because two of the three kinds would leave that column empty. The
/// arrow is punctuation and not a word, so it needs no translation.
fn reference_summary(draft: &ConstraintDraft) -> SharedString {
    let columns = draft.columns.join(", ");
    if draft.kind != NewConstraintKind::ForeignKey || draft.references.is_empty() {
        return SharedString::from(columns);
    }
    let mut other = if draft.referenced_columns.is_empty() {
        draft.references.clone()
    } else {
        format!("{} ({})", draft.references, draft.referenced_columns)
    };
    for (event, action) in [("DELETE", draft.on_delete), ("UPDATE", draft.on_update)] {
        if let Some(action) = action {
            other.push_str(&format!(" ON {event} {}", action.keyword()));
        }
    }
    SharedString::from(format!("{columns} → {other}"))
}

/// One row of a key list, as [`StructPane::key_rows`] reads it.
struct KeyEntry {
    /// Which row it is.
    row: KeyRow,
    /// Its kind, as SQL spells it.
    kind: SharedString,
    /// Its name, or empty for none.
    name: String,
    /// What it covers — and, for a foreign key, what it points at.
    columns: SharedString,
    /// What is staged against it.
    state: SharedString,
    /// Whether it is marked to be dropped.
    struck: bool,
}

/// An index's kind, as the statement that makes it spells it.
///
/// Untranslated, for [`kind_name`]'s reason.
fn index_kind(unique: bool) -> SharedString {
    SharedString::new_static(if unique { "UNIQUE INDEX" } else { "INDEX" })
}

/// The empty snapshot a table being created is edited against.
///
/// §7.10's whole design for the create path in one function: the current shape
/// of a table that does not exist yet is no columns and no constraints, in the
/// catalog and schema it is going to be made in. The name is not part of it —
/// that is staged, and discardable, like everything else the user types.
fn blank_structure(target: &ObjectTarget) -> Structure {
    // Through `table_parts` so that which of the catalog and the schema
    // qualifies a name is decided in one place, and then without the name,
    // which is the field nobody has filled in yet.
    let mut table = builder_sql::table_parts(
        target.catalog.as_deref(),
        target.schema.as_deref(),
        &target.name,
    );
    table.pop();
    Structure {
        table,
        columns: Vec::new(),
        constraints: Vec::new(),
        indexes: Vec::new(),
    }
}

/// A constraint's kind, as SQL spells it.
///
/// Untranslated for the reason `NOT NULL` is: these are the words the table's
/// own DDL carries, and a localized `PRIMARY KEY` would stop matching the
/// statement the block below shows.
fn kind_name(kind: ConstraintKind) -> SharedString {
    SharedString::new_static(match kind {
        ConstraintKind::PrimaryKey => "PRIMARY KEY",
        ConstraintKind::ForeignKey => "FOREIGN KEY",
        ConstraintKind::Unique => "UNIQUE",
        ConstraintKind::Check => "CHECK",
    })
}

/// Whether this dialect can drop a constraint at all.
///
/// Asked of the generator rather than answered here: SQLite is the product that
/// cannot, and a second list of which products those are would be a list that
/// can disagree with the one that writes the statements. The probe costs a
/// handful of string operations and reaches no database.
fn drops_constraints(dialect: &Dialect) -> bool {
    let mut probe = TableAlter::new(["t"]);
    probe.drop_constraints.push(ConstraintDrop {
        kind: ConstraintKind::PrimaryKey,
        name: "c".to_string(),
    });
    plan_alter(&probe, dialect).is_ok()
}

/// Whether this dialect can add a constraint to a table that exists.
///
/// Asked of the generator for [`drops_constraints`]' reason, with a probe of
/// the same cost.
fn adds_constraints(dialect: &Dialect) -> bool {
    let mut probe = TableAlter::new(["t"]);
    probe.add_constraints.push(TableConstraint::unique(["c"]));
    plan_alter(&probe, dialect).is_ok()
}

/// Two columns trading places, as a probe of what the generator writes.
fn swap_probe(definition: Option<&str>) -> TableAlter {
    let mut probe = TableAlter::new(["t"]);
    let mut first = MovedColumn::new(ColumnDef::new("b", "int"));
    if let Some(definition) = definition {
        first = first.with_definition(definition);
    }
    probe.order = Some(ColumnOrder {
        current: vec!["a".to_string(), "b".to_string()],
        wanted: vec![first, MovedColumn::new(ColumnDef::new("a", "int"))],
    });
    probe
}

/// Whether this dialect can move a column of a table that exists.
///
/// Asked of the generator for [`drops_constraints`]' reason: the MySQL family
/// and Firebird can, and a second list saying so here could disagree with the
/// one that writes the statements.
fn moves_columns(dialect: &Dialect) -> bool {
    plan_alter(&swap_probe(None), dialect).is_ok()
}

/// Whether this dialect moves a column by restating it, and so wants the
/// server's own clause for it — which is what the probe's marker, restated
/// back, says.
fn restates_to_move(dialect: &Dialect) -> bool {
    const MARKER: &str = "\u{1}restated";
    plan_alter(&swap_probe(Some(MARKER)), dialect)
        .is_ok_and(|batch| batch.iter().any(|statement| statement.contains(MARKER)))
}

/// A batch that stopped: what the driver refused, and how much of the batch is
/// already in.
///
/// There is no `half_applied` flag the way §7.9's failure has one, because
/// there is nothing to be uncertain about: every statement before the one that
/// failed is committed, and `committed` says how many that is.
///
/// Shared with the explorer's drop and truncate, which run their batch the
/// same way.
pub(crate) struct AlterFailure {
    /// The driver's own envelope, from the statement that failed.
    pub(crate) error: JdbcError,
    /// How many statements ran and committed before it.
    pub(crate) committed: usize,
    /// How many there were in the batch. What makes `committed` legible: "1 of
    /// 4 committed" is a position in a list the user has just read.
    pub(crate) total: usize,
}

/// Runs one `ALTER TABLE` batch and reports how far it got.
///
/// **Blocks**, and is called from `cx.background_spawn` with a
/// [`SessionHandle`]: every call in here goes through the session's own worker
/// thread, so the batch runs without anything else on this connection getting
/// in between.
///
/// §7.10's shape, and deliberately not §7.9's:
///
/// * **Autocommit is forced on**, whatever the profile opened with. MySQL and
///   Oracle commit implicitly at every DDL statement, so `setAutoCommit(false)`
///   would buy a rollback that silently does nothing on a third of the products
///   rudbman supports — and a profile that opened with autocommit *off* would
///   leave the batch sitting in a transaction this pane never commits. One
///   model for every product is the only honest one.
/// * **The first failure stops the batch**, and the statements before it stay
///   in. There is no `rollback` call in this function and there is nothing for
///   one to do.
/// * **No update count is checked.** What a DDL statement reports as a count is
///   not a number about the table, and §7.9's staleness guard has no meaning
///   here.
/// * Autocommit goes back to `restore` whatever happened. A failure to restore
///   it is logged and no more: the work is committed either way, and reporting
///   it as this batch's failure would say something untrue about the batch.
///
/// The explorer's drop and truncate run through here too: they are DDL with
/// the same implicit commits, and one function is what keeps the autocommit
/// flip and its restore in one place.
pub(crate) fn apply_alter(
    session: &Session,
    statements: &[String],
    restore: bool,
) -> Result<usize, AlterFailure> {
    let total = statements.len();
    let failed = |error, committed| AlterFailure {
        error,
        committed,
        total,
    };

    if let Err(error) = session.set_auto_commit(true) {
        // Nothing has run, so there is nothing to put back: the session is
        // still in whatever mode it was opened in.
        return Err(failed(error, 0));
    }

    let mut committed = 0;
    let mut stopped = None;
    for statement in statements {
        // Dropping the cursor closes it; a DDL statement holds nothing worth
        // paging.
        if let Err(error) = session.execute(&StatementSpec::new(statement.clone())) {
            stopped = Some(error);
            break;
        }
        committed += 1;
    }

    if let Err(error) = session.set_auto_commit(restore) {
        log::warn!("restoring auto-commit after an ALTER batch failed: {error}");
    }

    match stopped {
        Some(error) => Err(failed(error, committed)),
        None => Ok(total),
    }
}

/// Reads one table's structure: its columns, the constraints that can be
/// dropped, and the indexes no constraint owns.
///
/// **Blocks**, and is called from `cx.background_spawn` with a
/// [`SessionHandle`]. Every request goes through the session's own worker
/// thread, so they queue behind whatever else that connection is doing rather
/// than racing it.
///
/// Four `DESCRIBE`s and no more, because four is what JDBC's
/// `DatabaseMetaData` answers: there is no call for check constraints at all,
/// so a [`Structure`] read this way never holds one (§7.10).
pub fn load_structure(
    session: &Session,
    target: &ObjectTarget,
    dialect: &Dialect,
) -> Result<Structure, String> {
    let scoped = |kind: &str| {
        let mut request = DescribeRequest::new(kind).with_table(&target.name);
        request.catalog = target.catalog.clone();
        request.schema = target.schema.clone();
        request
    };

    let columns = items(session, &{
        let mut request = DescribeRequest::new("columns");
        request.catalog = target.catalog.clone();
        request.schema = target.schema.clone();
        request.table = Some(target.name.clone());
        request
    })?;
    let primary = items(session, &scoped("primary_keys"))?;
    let imported = items(session, &scoped("imported_keys"))?;
    let indexes = items(session, &scoped("indexes"))?;

    let mut constraints = constraints_of(&primary, &imported, &indexes);
    for constraint in &mut constraints {
        if let Some(reference) = &mut constraint.reference {
            let taken = referential_actions(dialect);
            reference.on_delete = as_written(reference.on_delete, taken.on_delete);
            reference.on_update = as_written(reference.on_update, taken.on_update);
        }
    }
    let mut columns = columns_of(&columns);
    if restates_to_move(dialect) {
        read_definitions(session, target, &mut columns);
    }
    Ok(Structure {
        table: builder_sql::table_parts(
            target.catalog.as_deref(),
            target.schema.as_deref(),
            &target.name,
        ),
        columns,
        indexes: indexes_of(&indexes, &constraints),
        constraints,
    })
}

/// A rule `imported_keys` reported, as the action an edit should write back.
///
/// `NO ACTION` is what writing nothing says on every product, so it is `None`,
/// and so is a `RESTRICT` the product has no word for: Oracle and SQL Server
/// report their only refusal as JDBC's `importedKeyRestrict`, and writing
/// `RESTRICT` there would be refused. Anything else the product takes is kept.
fn as_written(
    action: Option<ReferentialAction>,
    taken: &[ReferentialAction],
) -> Option<ReferentialAction> {
    match action {
        Some(ReferentialAction::NoAction) | None => None,
        Some(action) if taken.contains(&action) => Some(action),
        Some(ReferentialAction::Restrict) => None,
        Some(action) => Some(action),
    }
}

/// Reads each column from the server's own `CREATE TABLE`, for a product that
/// restates a column to move, retype or rename it.
///
/// The clause replaces what `DESCRIBE columns` said of the column's type,
/// nullability and default — JDBC folds an `enum('a','b')` into `ENUM` and
/// reports a string default without its quotes, neither of which can be sent
/// back — and what the four fields do not hold is carried in
/// [`LoadedColumn::extra_sql`].
///
/// Not a failure when it cannot: the table is still worth showing and every
/// other edit still works, and a column left without its clause is one the
/// pane will not restate — it declines to move it ([`StructPane::move_refusal`])
/// and refuses to retype or rename it ([`PlanError::NoServerDefinition`]).
/// Matched by name as the catalog spells it, and then without regard to case,
/// which is how the MySQL family compares column names.
fn read_definitions(session: &Session, target: &ObjectTarget, columns: &mut [LoadedColumn]) {
    let ddl = match session.describe_ddl(
        target.catalog.as_deref(),
        target.schema.as_deref(),
        &target.name,
        DdlSource::Native,
    ) {
        Ok(result) => result.ddl,
        Err(error) => {
            log::warn!(
                "reading {}'s own DDL for column moves: {error}",
                target.name
            );
            return;
        }
    };
    let clauses = column_definitions(&ddl);
    for column in columns {
        let Some((_, clause)) = clauses
            .iter()
            .find(|(name, _)| *name == column.name)
            .or_else(|| {
                clauses
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(&column.name))
            })
        else {
            continue;
        };
        // The clause is the column, where it can be read as one: its type as
        // the server spells it — `enum('a','b')`, a character set — its
        // default quoted as it has to be sent back, and the rest carried.
        // One that cannot is left unread, and the column is not restated.
        let Some(parts) = column_clause(clause) else {
            continue;
        };
        column.type_sql = parts.type_sql;
        column.not_null = parts.not_null;
        column.default_sql = parts.default_sql;
        column.extra_sql = parts.extra_sql;
        column.definition = Some(clause.clone());
    }
}

/// The columns of one `DESCRIBE columns` answer, in ordinal order.
///
/// Sorted rather than taken as they came: a reload that reshuffled the rows
/// would move every index the staging buffer holds, and drivers are not
/// required to answer in any order at all. The sort is stable, so a driver that
/// reported no ordinal keeps the order it gave.
fn columns_of(items: &[Item]) -> Vec<LoadedColumn> {
    let mut columns: Vec<(i64, LoadedColumn)> = items
        .iter()
        .map(|column| {
            (
                number(column, "ordinal").unwrap_or(i64::MAX),
                LoadedColumn {
                    name: text(column, "name").unwrap_or_default().to_string(),
                    // The panel's own folding: `VARCHAR(255)`, `NUMERIC(12,2)`.
                    // That is the form the user retypes and the only form the
                    // generator passes on.
                    type_sql: type_of(column),
                    not_null: !flag(column, "is_nullable").unwrap_or(true),
                    // `text` answers `None` for an absent *and* for an empty
                    // value, which is exactly the distinction the generator
                    // needs: no default at all, rather than a default of the
                    // empty string.
                    default_sql: text(column, "default").map(str::to_owned),
                    // Read from the server's own DDL afterwards, on the products
                    // that restate a column to move, retype or rename it.
                    extra_sql: None,
                    definition: None,
                },
            )
        })
        .collect();
    columns.sort_by_key(|(ordinal, _)| *ordinal);
    columns.into_iter().map(|(_, column)| column).collect()
}

/// The constraints three `DESCRIBE` answers add up to.
///
/// In kind order and then in name order — the primary key, the foreign keys,
/// the unique indexes — so that a reload does not reshuffle the table and the
/// indices the staging buffer holds go on meaning what they meant.
///
/// Four rules worth stating:
///
/// * **An unnamed primary key is kept.** A driver that reports no `PK_NAME`
///   still leaves a droppable key on MySQL, whose `DROP PRIMARY KEY` names no
///   constraint because a table has at most one. An unnamed *foreign key* is
///   skipped instead: every product's spelling of that drop needs the name.
/// * **An index row with no column is a table statistic** — JDBC's
///   `tableIndexStatistic` — and not an index, exactly as the detail panel has
///   it.
/// * **The primary key's own index is not offered twice.** It arrives once from
///   `getPrimaryKeys` and again from `getIndexInfo`, and the second copy would
///   offer a `DROP CONSTRAINT` against a name the server does not know as a
///   constraint. Matched by name and, for the drivers that name the index and
///   the key differently, by covering exactly the key's columns.
/// * **A unique index goes by the constraint it enforces, where the bridge can
///   say.** PostgreSQL, Oracle, SQL Server, Db2, Firebird and H2 rows carry
///   `constraint`, read from the product's dictionary: the name a drop has to
///   send — H2 names a constraint's index `<constraint>_INDEX_<n>` — or `null`
///   for a unique index made by `CREATE UNIQUE INDEX`, which enforces no
///   constraint, cannot be dropped as one, and is not offered. A row without
///   the field comes from a product that drops a unique constraint as the
///   index it is (the MySQL family, CockroachDB), where every unique index is
///   droppable that way. A row naming one of the table's foreign keys is that
///   key's index — H2 and Firebird make one for every key — and is not a
///   unique constraint whatever its uniqueness says.
fn constraints_of(primary: &[Item], imported: &[Item], indexes: &[Item]) -> Vec<LoadedConstraint> {
    let mut constraints = Vec::new();

    let key_columns = ordered(primary, "column", "seq");
    let key_name = primary
        .iter()
        .find_map(|row| text(row, "name"))
        .unwrap_or_default()
        .to_string();
    if !primary.is_empty() {
        constraints.push(LoadedConstraint {
            kind: ConstraintKind::PrimaryKey,
            name: key_name.clone(),
            columns: key_columns.clone(),
            reference: None,
        });
    }

    let mut foreign: BTreeMap<&str, Vec<&Item>> = BTreeMap::new();
    for row in imported {
        let (Some(name), Some(_)) = (text(row, "fk_name"), text(row, "fk_column")) else {
            continue;
        };
        foreign.entry(name).or_default().push(row);
    }
    for (name, mut rows) in foreign {
        rows.sort_by_key(|row| number(row, "seq").unwrap_or(0));
        let first = rows[0];
        let column = |row: &&Item, key: &str| text(row, key).unwrap_or_default().to_string();
        constraints.push(LoadedConstraint {
            kind: ConstraintKind::ForeignKey,
            name: name.to_string(),
            columns: rows.iter().map(|row| column(row, "fk_column")).collect(),
            reference: Some(LoadedReference {
                table: builder_sql::table_parts(
                    text(first, "pk_catalog"),
                    text(first, "pk_schema"),
                    text(first, "pk_table").unwrap_or_default(),
                ),
                columns: rows.iter().map(|row| column(row, "pk_column")).collect(),
                on_delete: number(first, "delete_rule").and_then(ReferentialAction::from_jdbc),
                on_update: number(first, "update_rule").and_then(ReferentialAction::from_jdbc),
            }),
        });
    }

    let references: BTreeSet<&str> = imported
        .iter()
        .filter_map(|row| text(row, "fk_name"))
        .collect();
    let mut unique: BTreeMap<&str, Vec<(i64, String)>> = BTreeMap::new();
    for row in indexes {
        let (Some(index), Some(column)) = (text(row, "name"), text(row, "column")) else {
            continue;
        };
        let name = match row.get("constraint") {
            None => index,
            // A foreign key's index, on H2 or Firebird: unique only when the
            // key took over one somebody made, and listed above as the key.
            Some(serde_json::Value::String(constraint))
                if references.contains(constraint.as_str()) =>
            {
                continue;
            }
            Some(serde_json::Value::String(constraint)) => constraint.as_str(),
            // A unique index that enforces no constraint.
            Some(_) => continue,
        };
        if flag(row, "non_unique").unwrap_or(true) || name == key_name {
            continue;
        }
        unique
            .entry(name)
            .or_default()
            .push((number(row, "ordinal").unwrap_or(0), column.to_string()));
    }
    for (name, mut members) in unique {
        members.sort_by_key(|(ordinal, _)| *ordinal);
        let columns: Vec<String> = members.into_iter().map(|(_, column)| column).collect();
        if !key_columns.is_empty() && columns == key_columns {
            continue;
        }
        constraints.push(LoadedConstraint {
            kind: ConstraintKind::Unique,
            name: name.to_string(),
            columns,
            reference: None,
        });
    }

    constraints
}

/// The indexes of one `DESCRIBE indexes` answer that no constraint owns: the
/// ones a `DROP INDEX` can drop.
///
/// In name order, for [`constraints_of`]' reason. An index is a constraint's,
/// and left out, in three cases:
///
/// * **The bridge names the constraint.** A row whose `constraint` is a string
///   is the index of that key, unique constraint or — on H2 and Firebird,
///   which make one for every foreign key — reference, and the products refuse
///   to drop it while the constraint stands.
/// * **The bridge cannot say, and the index is unique.** A row without the
///   field comes from a product that drops a unique constraint as the index
///   it is, and [`constraints_of`] has listed every such index already.
/// * **It carries a constraint's name.** The MySQL family names the index it
///   makes for a foreign key after the key, and will not drop it while the
///   key needs it.
///
/// A row with no column is a table statistic, as [`constraints_of`] has it.
fn indexes_of(indexes: &[Item], constraints: &[LoadedConstraint]) -> Vec<LoadedIndex> {
    /// Whether an index is unique, and its columns beside their ordinals.
    type Found = (bool, Vec<(i64, String)>);

    let named: BTreeSet<&str> = constraints
        .iter()
        .map(|constraint| constraint.name.as_str())
        .collect();
    let mut found: BTreeMap<&str, Found> = BTreeMap::new();
    for row in indexes {
        let (Some(name), Some(column)) = (text(row, "name"), text(row, "column")) else {
            continue;
        };
        let unique = !flag(row, "non_unique").unwrap_or(true);
        let owned = match row.get("constraint") {
            Some(serde_json::Value::String(_)) => true,
            Some(_) => false,
            None => unique,
        };
        if owned || named.contains(name) {
            continue;
        }
        found
            .entry(name)
            .or_insert_with(|| (unique, Vec::new()))
            .1
            .push((number(row, "ordinal").unwrap_or(0), column.to_string()));
    }
    found
        .into_iter()
        .map(|(name, (unique, mut members))| {
            members.sort_by_key(|(ordinal, _)| *ordinal);
            LoadedIndex {
                name: name.to_string(),
                columns: members.into_iter().map(|(_, column)| column).collect(),
                unique,
            }
        })
        .collect()
}

/// One key's columns, in the order the sequence member gives them.
fn ordered(rows: &[Item], column: &str, sequence: &str) -> Vec<String> {
    let mut members: Vec<(i64, String)> = rows
        .iter()
        .filter_map(|row| {
            Some((
                number(row, sequence).unwrap_or(0),
                text(row, column)?.to_string(),
            ))
        })
        .collect();
    members.sort_by_key(|(seq, _)| *seq);
    members.into_iter().map(|(_, column)| column).collect()
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, WindowHandle};

    use super::*;
    use crate::app_settings;
    use crate::connection::Connected;
    use crate::explorer::Folder;

    /// Parses one `DESCRIBE` item out of JSON.
    fn item(json: &str) -> Item {
        serde_json::from_str(json).expect("the fixture parses")
    }

    /// Parses a list of them.
    fn list(rows: &[&str]) -> Vec<Item> {
        rows.iter().copied().map(item).collect()
    }

    /// A table of the fixture's `APP` schema.
    fn target(name: &str) -> ObjectTarget {
        ObjectTarget {
            connection: ConnectionId(1),
            catalog: None,
            schema: Some("APP".to_string()),
            folder: Folder::Tables,
            name: name.to_string(),
        }
    }

    /// A window whose whole content is one structure pane, already loaded.
    fn pane(
        connected: &Connected,
        target: ObjectTarget,
        cx: &mut TestAppContext,
    ) -> WindowHandle<StructPane> {
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let session = connected.handle();
        let profile = crate::connection::h2::profile("struct-pane");
        let window = cx.add_window(move |_window, cx| {
            StructPane::new(session, ConnectionId(1), target, &profile, "h2", cx)
        });
        window
            .update(cx, |pane, _window, cx| pane.refresh(cx))
            .expect("the window is open");
        cx.run_until_parked();
        window
    }

    /// Opens the key dialog over `row`, or over a new entry, lets `fill` set
    /// its parts, types `texts` into its three fields — `None` leaves one as
    /// it is — and presses OK, as a user would.
    fn stage_key(
        pane: &mut StructPane,
        list: KeyList,
        row: Option<KeyRow>,
        fill: impl FnOnce(&mut KeyEditor),
        texts: [Option<&str>; 3],
        cx: &mut Context<StructPane>,
    ) {
        pane.open_key_editor(list, row, cx);
        assert!(pane.editor.is_some(), "the dialog opened");
        pane.edit_key(cx, fill);
        for (input, text) in pane.key_fields.clone().into_iter().zip(texts) {
            if let Some(text) = text {
                input.update(cx, |input, cx| input.set_content(text.to_string(), cx));
            }
        }
        pane.confirm_key_editor(cx);
    }

    /// Selects `row` of `list` and presses the toolbar's third button.
    fn drop_row(pane: &mut StructPane, list: KeyList, row: KeyRow, cx: &mut Context<StructPane>) {
        pane.select_key(list, Some(row), cx);
        pane.drop_key(list, cx);
    }

    /// The fixture table, read through the pane's own loader.
    #[test]
    fn a_table_is_read_as_its_columns_and_its_droppable_constraints() {
        let connected = crate::explorer::tests::h2_fixture("struct-load");
        let structure = load_structure(connected.session(), &target("PERSON"), &Dialect::H2)
            .unwrap_or_else(|error| panic!("PERSON: {error}"));

        assert_eq!(structure.table, ["APP", "PERSON"]);
        let names: Vec<&str> = structure
            .columns
            .iter()
            .map(|column| column.name.as_str())
            .collect();
        assert_eq!(names, ["ID", "TEAM_ID", "EMAIL", "SALARY"], "ordinal order");

        let id = &structure.columns[0];
        assert_eq!(id.type_sql, "INTEGER", "{id:?}");
        assert!(id.not_null, "a primary key column refuses NULL");
        // No default, rather than a default of the empty string: the two are
        // different statements.
        assert_eq!(id.default_sql, None);
        // The size folded in, exactly as the detail panel spells it.
        assert_eq!(structure.columns[2].type_sql, "CHARACTER VARYING(200)");
        assert_eq!(structure.columns[3].type_sql, "NUMERIC(12,2)");
        assert!(!structure.columns[2].not_null);

        // One primary key and one foreign key. The index behind the primary
        // key is *not* a third, and neither is `UX_PERSON_EMAIL`: it was made
        // by `CREATE UNIQUE INDEX`, enforces no constraint, and H2 says so.
        let kinds: Vec<ConstraintKind> = structure
            .constraints
            .iter()
            .map(|constraint| constraint.kind)
            .collect();
        assert_eq!(
            kinds,
            [ConstraintKind::PrimaryKey, ConstraintKind::ForeignKey],
            "{:?}",
            structure.constraints
        );
        assert_eq!(structure.constraints[0].columns, ["ID"]);
        assert_eq!(structure.constraints[1].name, "FK_PERSON_TEAM");
        assert_eq!(structure.constraints[1].columns, ["TEAM_ID"]);

        // `UX_PERSON_EMAIL` is the one index no constraint owns. The key's
        // index and the one H2 made for the foreign key are the constraints',
        // and H2 would refuse to drop either.
        assert_eq!(
            structure.indexes,
            [LoadedIndex {
                name: "UX_PERSON_EMAIL".to_string(),
                columns: vec!["EMAIL".to_string()],
                unique: true,
            }]
        );
    }

    /// The indexes offered for a `DROP INDEX` are the ones no constraint owns,
    /// whether the bridge can say which those are or not.
    #[test]
    fn only_the_indexes_no_constraint_owns_are_offered_for_a_drop() {
        // A product that names each index's constraint: PostgreSQL's shape,
        // and H2's, whose foreign key has an index of its own.
        let primary = list(&[r#"{"column":"ID","seq":1,"name":"t_pkey"}"#]);
        let imported = list(&[r#"{"fk_name":"t_team_fk","fk_column":"TEAM","seq":1}"#]);
        let indexes = list(&[
            r#"{"name":"t_pkey","column":"ID","ordinal":1,"non_unique":false,"constraint":"t_pkey"}"#,
            r#"{"name":"t_code_key","column":"CODE","ordinal":1,"non_unique":false,"constraint":"t_code_key"}"#,
            r#"{"name":"t_team_fk_index_2","column":"TEAM","ordinal":1,"non_unique":true,"constraint":"t_team_fk"}"#,
            r#"{"name":"t_one_ref","column":"REF","ordinal":1,"non_unique":false,"constraint":null}"#,
            r#"{"name":"t_by_both","column":"B","ordinal":2,"non_unique":true,"constraint":null}"#,
            r#"{"name":"t_by_both","column":"A","ordinal":1,"non_unique":true,"constraint":null}"#,
            r#"{"type":0,"cardinality":12}"#,
        ]);
        let constraints = constraints_of(&primary, &imported, &indexes);
        let names: Vec<&str> = constraints.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["t_pkey", "t_team_fk", "t_code_key"]);
        assert_eq!(
            indexes_of(&indexes, &constraints),
            [
                LoadedIndex {
                    name: "t_by_both".to_string(),
                    columns: vec!["A".to_string(), "B".to_string()],
                    unique: false,
                },
                LoadedIndex {
                    name: "t_one_ref".to_string(),
                    columns: vec!["REF".to_string()],
                    unique: true,
                },
            ]
        );

        // A product that cannot say: the MySQL family. Its unique indexes are
        // its unique constraints, and the index it made for a foreign key goes
        // by the key's name.
        let primary = list(&[r#"{"column":"id","seq":1,"name":"PRIMARY"}"#]);
        let imported = list(&[r#"{"fk_name":"fk_team","fk_column":"team","seq":1}"#]);
        let indexes = list(&[
            r#"{"name":"PRIMARY","column":"id","ordinal":1,"non_unique":false}"#,
            r#"{"name":"uq_code","column":"code","ordinal":1,"non_unique":false}"#,
            r#"{"name":"fk_team","column":"team","ordinal":1,"non_unique":true}"#,
            r#"{"name":"ix_note","column":"note","ordinal":1,"non_unique":true}"#,
        ]);
        let constraints = constraints_of(&primary, &imported, &indexes);
        assert_eq!(
            indexes_of(&indexes, &constraints),
            [LoadedIndex {
                name: "ix_note".to_string(),
                columns: vec!["note".to_string()],
                unique: false,
            }]
        );
    }

    /// A foreign key that took over a unique index somebody made is still a
    /// foreign key, and its index is neither a unique constraint nor an index
    /// that can be dropped.
    #[test]
    fn a_unique_index_a_foreign_key_owns_is_neither_constraint_nor_index() {
        let imported = list(&[r#"{"fk_name":"FK_LEAD","fk_column":"LEAD","seq":1}"#]);
        let indexes = list(&[
            r#"{"name":"UX_LEAD","column":"LEAD","ordinal":1,"non_unique":false,"constraint":"FK_LEAD"}"#,
        ]);
        let constraints = constraints_of(&[], &imported, &indexes);
        let kinds: Vec<ConstraintKind> = constraints.iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [ConstraintKind::ForeignKey]);
        assert!(indexes_of(&indexes, &constraints).is_empty());
    }

    /// The primary key's own index is the same constraint under two names, and
    /// offering it twice would offer a drop that fails.
    #[test]
    fn the_primary_keys_index_is_not_offered_as_a_second_constraint() {
        let primary = list(&[
            r#"{"column":"ID","seq":1,"name":"PK_ORDERS"}"#,
            r#"{"column":"LINE","seq":2,"name":"PK_ORDERS"}"#,
        ]);
        let indexes = list(&[
            // The key's index, reported under the key's own name.
            r#"{"name":"PK_ORDERS","column":"ID","ordinal":1,"non_unique":false}"#,
            r#"{"name":"PK_ORDERS","column":"LINE","ordinal":2,"non_unique":false}"#,
            // The same index under a name of its own, which several drivers do.
            r#"{"name":"PRIMARY_KEY_4","column":"ID","ordinal":1,"non_unique":false}"#,
            r#"{"name":"PRIMARY_KEY_4","column":"LINE","ordinal":2,"non_unique":false}"#,
            // A statistic row: no column, and not an index at all.
            r#"{"name":"STATS","non_unique":true}"#,
            // A non-unique index is not a constraint and cannot be dropped as
            // one.
            r#"{"name":"IX_NOTE","column":"NOTE","ordinal":1,"non_unique":true}"#,
            // And a genuine unique index, which is.
            r#"{"name":"UX_CODE","column":"CODE","ordinal":1,"non_unique":false}"#,
        ]);

        let constraints = constraints_of(&primary, &[], &indexes);
        assert_eq!(constraints.len(), 2, "{constraints:?}");
        assert_eq!(constraints[0].kind, ConstraintKind::PrimaryKey);
        assert_eq!(constraints[0].columns, ["ID", "LINE"], "in KEY_SEQ order");
        assert_eq!(constraints[1].name, "UX_CODE");
        assert_eq!(constraints[1].kind, ConstraintKind::Unique);
    }

    /// Where the bridge says which constraint an index enforces, the unique
    /// constraint goes by that name, and a unique index that enforces none is
    /// not offered: `DROP CONSTRAINT` could not drop it.
    #[test]
    fn a_unique_index_goes_by_the_constraint_it_enforces() {
        let primary = list(&[r#"{"column":"ID","seq":1,"name":"PK_ORDERS"}"#]);
        let indexes = list(&[
            r#"{"name":"PRIMARY_KEY_4","column":"ID","ordinal":1,"non_unique":false,"constraint":"PK_ORDERS"}"#,
            r#"{"name":"UQ_CODE_INDEX_2","column":"CODE","ordinal":1,"non_unique":false,"constraint":"UQ_CODE"}"#,
            r#"{"name":"UQ_CODE_INDEX_2","column":"REGION","ordinal":2,"non_unique":false,"constraint":"UQ_CODE"}"#,
            r#"{"name":"UX_EMAIL","column":"EMAIL","ordinal":1,"non_unique":false,"constraint":null}"#,
            r#"{"name":"IX_NOTE","column":"NOTE","ordinal":1,"non_unique":true,"constraint":null}"#,
        ]);

        let constraints = constraints_of(&primary, &[], &indexes);
        assert_eq!(
            constraints,
            [
                LoadedConstraint {
                    kind: ConstraintKind::PrimaryKey,
                    name: "PK_ORDERS".to_string(),
                    columns: vec!["ID".to_string()],
                    reference: None,
                },
                LoadedConstraint {
                    kind: ConstraintKind::Unique,
                    name: "UQ_CODE".to_string(),
                    columns: vec!["CODE".to_string(), "REGION".to_string()],
                    reference: None,
                },
            ]
        );
    }

    /// On H2, a unique constraint is read under its own name and its drop goes
    /// through, and a unique index that enforces no constraint is not offered.
    #[gpui::test]
    fn an_h2_unique_constraint_is_dropped_by_its_own_name(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-h2-unique");
        connected
            .session()
            .execute(&StatementSpec::new(
                "alter table APP.TEAM add constraint UQ_TEAM_NAME unique (NAME)",
            ))
            .expect("the constraint is added");

        let person = pane(&connected, target("PERSON"), cx);
        person
            .update(cx, |pane, _window, _cx| {
                let names: Vec<String> = pane
                    .structure()
                    .expect("the structure arrived")
                    .constraints
                    .iter()
                    .map(|constraint| constraint.name.clone())
                    .collect();
                assert!(
                    !names.iter().any(|name| name == "UX_PERSON_EMAIL"),
                    "a CREATE UNIQUE INDEX is not a constraint: {names:?}"
                );
            })
            .expect("the window is open");

        let window = pane(&connected, target("TEAM"), cx);
        window
            .update(cx, |pane, _window, cx| {
                let structure = pane.structure().expect("the structure arrived");
                let index = structure
                    .constraints
                    .iter()
                    .position(|constraint| {
                        constraint.kind == ConstraintKind::Unique
                            && constraint.name == "UQ_TEAM_NAME"
                            && constraint.columns == ["NAME"]
                    })
                    .unwrap_or_else(|| panic!("{:?}", structure.constraints));
                drop_row(pane, KeyList::Constraints, KeyRow::Loaded(index), cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "ALTER TABLE APP.TEAM DROP CONSTRAINT UQ_TEAM_NAME".to_string()
                    ]))
                );
                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(pane.apply_error.is_none(), "the drop was refused");
                let structure = pane.structure().expect("the reload arrived");
                assert!(
                    structure
                        .constraints
                        .iter()
                        .all(|constraint| constraint.kind != ConstraintKind::Unique),
                    "{:?}",
                    structure.constraints
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A primary key a driver would not name is still a primary key: MySQL's
    /// `DROP PRIMARY KEY` writes no name. A foreign key without one is not,
    /// because every spelling of that drop needs it.
    #[test]
    fn an_unnamed_primary_key_is_kept_and_an_unnamed_foreign_key_is_not() {
        let primary = list(&[r#"{"column":"ID","seq":1}"#]);
        let imported = list(&[
            r#"{"fk_column":"TEAM_ID","seq":1}"#,
            r#"{"fk_name":"FK_B","fk_column":"B2","seq":2}"#,
            r#"{"fk_name":"FK_B","fk_column":"B1","seq":1}"#,
            r#"{"fk_name":"FK_A","fk_column":"A1","seq":1}"#,
        ]);

        let constraints = constraints_of(&primary, &imported, &[]);
        assert_eq!(constraints.len(), 3, "{constraints:?}");
        assert_eq!(constraints[0].kind, ConstraintKind::PrimaryKey);
        assert_eq!(constraints[0].name, "", "unnamed, and kept");
        // Name order among the foreign keys, and key-sequence order inside one.
        assert_eq!(constraints[1].name, "FK_A");
        assert_eq!(constraints[2].name, "FK_B");
        assert_eq!(constraints[2].columns, ["B1", "B2"]);
    }

    /// An absent or empty default is "no default", which is a different
    /// statement from a default of the empty string.
    #[test]
    fn an_empty_default_is_no_default_at_all() {
        let columns = columns_of(&list(&[
            r#"{"name":"A","type_name":"INTEGER","data_type":4,"ordinal":1,"is_nullable":true}"#,
            r#"{"name":"B","type_name":"INTEGER","data_type":4,"ordinal":2,"default":""}"#,
            r#"{"name":"C","type_name":"INTEGER","data_type":4,"ordinal":3,"default":"0"}"#,
        ]));

        assert_eq!(columns[0].default_sql, None, "absent");
        assert_eq!(columns[1].default_sql, None, "empty is not Some(\"\")");
        assert_eq!(columns[2].default_sql, Some("0".to_string()));
        // A driver that would not say is taken as nullable, which is JDBC's own
        // default and the safer of the two.
        assert!(!columns[0].not_null);
    }

    /// The columns come out in ordinal order however the driver listed them.
    #[test]
    fn columns_are_ordered_so_a_reload_does_not_reshuffle_them() {
        let columns = columns_of(&list(&[
            r#"{"name":"C","type_name":"INTEGER","data_type":4,"ordinal":3}"#,
            r#"{"name":"A","type_name":"INTEGER","data_type":4,"ordinal":1}"#,
            r#"{"name":"B","type_name":"INTEGER","data_type":4,"ordinal":2}"#,
        ]));
        let names: Vec<&str> = columns.iter().map(|column| column.name.as_str()).collect();
        assert_eq!(names, ["A", "B", "C"]);
    }

    /// SQLite has no `ALTER` that drops a constraint, and the pane asks the
    /// generator rather than keeping a list of its own.
    #[test]
    fn only_the_products_that_can_drop_a_constraint_offer_the_toggle() {
        assert!(drops_constraints(&Dialect::POSTGRES));
        assert!(drops_constraints(&Dialect::MYSQL));
        assert!(drops_constraints(&Dialect::ORACLE));
        assert!(!drops_constraints(&Dialect::SQLITE));
        // The same products can add one to a table that exists.
        assert!(adds_constraints(&Dialect::POSTGRES));
        assert!(adds_constraints(&Dialect::MYSQL));
        assert!(adds_constraints(&Dialect::ORACLE));
        assert!(!adds_constraints(&Dialect::SQLITE));
    }

    /// The block under the tables is the staged state turned into statements,
    /// recomputed and never cached.
    #[gpui::test]
    fn the_statements_follow_what_is_staged(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-statements");
        let window = pane(&connected, target("PERSON"), cx);

        window
            .update(cx, |pane, _window, cx| {
                assert!(pane.structure().is_some(), "the structure arrived");
                assert!(!pane.has_pending_edits());
                assert_eq!(pane.plan(), None, "nothing staged is nothing to show");

                // The type of the third column, retyped through the form: the
                // selection fills the fields, and the field stages.
                pane.select(Some(Selection::Column(2)), cx);
                assert_eq!(pane.filled[0], "EMAIL", "the form filled from the row");
                assert!(
                    !pane.has_pending_edits(),
                    "selecting a row is not an edit of it"
                );

                pane.typed(ColumnField::Type, "VARCHAR(300)".to_string(), cx);
                assert!(pane.edits.is_column_changed(2));
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "ALTER TABLE APP.PERSON ALTER COLUMN EMAIL SET DATA TYPE VARCHAR(300)"
                            .to_string()
                    ]))
                );

                // A drop of the same column replaces the change rather than
                // joining it.
                pane.toggle_drop(2, cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "ALTER TABLE APP.PERSON DROP COLUMN EMAIL".to_string()
                    ]))
                );
                assert_eq!(pane.selected, None, "a dropped column is not editable");

                // And a discard puts it all back.
                pane.discard(cx);
                assert!(!pane.has_pending_edits());
                assert_eq!(pane.plan(), None);
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The constraint dialog works on a table that exists: it offers the
    /// columns as the batch leaves them, and what it adds is an `ADD` after
    /// every column statement — which a real server takes, and the reload
    /// reads back.
    #[gpui::test]
    fn an_existing_table_is_given_a_key_from_the_form(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-add-constraint");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                let structure = pane.structure().expect("the structure arrived").clone();
                assert_eq!(pane.constraint_candidates(&structure), ["ID", "NAME"]);

                // A renamed column is offered by its new name, a dropped one
                // not at all, and an added one once it has a name.
                pane.select(Some(Selection::Column(1)), cx);
                pane.typed(ColumnField::Name, "TITLE".to_string(), cx);
                assert_eq!(pane.constraint_candidates(&structure), ["ID", "TITLE"]);
                pane.toggle_drop(1, cx);
                assert_eq!(pane.constraint_candidates(&structure), ["ID"]);
                pane.discard(cx);

                pane.add_column(cx);
                pane.typed(ColumnField::Name, "LEAD_ID".to_string(), cx);
                pane.typed(ColumnField::Type, "INT".to_string(), cx);
                assert_eq!(
                    pane.constraint_candidates(&structure),
                    ["ID", "NAME", "LEAD_ID"]
                );

                stage_key(
                    pane,
                    KeyList::Constraints,
                    None,
                    |editor| {
                        editor.kind = NewConstraintKind::ForeignKey;
                        editor.columns = vec!["LEAD_ID".to_string()];
                    },
                    [Some("FK_TEAM_LEAD"), Some("APP.PERSON"), Some("ID")],
                    cx,
                );
                assert_eq!(pane.edits.added_constraints().len(), 1);
                assert!(pane.editor.is_none(), "OK closed the dialog");
                assert_eq!(pane.selected_constraint, Some(KeyRow::Added(0)));
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "ALTER TABLE APP.TEAM ADD COLUMN LEAD_ID INT".to_string(),
                        "ALTER TABLE APP.TEAM ADD CONSTRAINT FK_TEAM_LEAD FOREIGN KEY (LEAD_ID) \
                         REFERENCES APP.PERSON (ID)"
                            .to_string(),
                    ]))
                );

                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(pane.apply_error.is_none(), "the batch ran");
                assert!(!pane.has_pending_edits());
                let structure = pane.structure().expect("the reload arrived");
                assert!(
                    structure.constraints.iter().any(|constraint| {
                        constraint.kind == ConstraintKind::ForeignKey
                            && constraint.name == "FK_TEAM_LEAD"
                            && constraint.columns == ["LEAD_ID"]
                            && constraint.reference.as_ref().is_some_and(|reference| {
                                reference.table == ["APP", "PERSON"] && reference.columns == ["ID"]
                            })
                    }),
                    "{:?}",
                    structure.constraints
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The products that can move a column are the generator's to say, and
    /// the one family that restates to do it is told apart from the one that
    /// names a position.
    #[test]
    fn only_the_products_with_a_statement_offer_a_move() {
        for dialect in [Dialect::MYSQL, Dialect::MARIADB] {
            assert!(moves_columns(&dialect), "{}", dialect.name());
            assert!(restates_to_move(&dialect), "{}", dialect.name());
        }
        for dialect in [
            Dialect::GENERIC,
            Dialect::H2,
            Dialect::POSTGRES,
            Dialect::SQLITE,
            Dialect::ORACLE,
            Dialect::MSSQL,
            Dialect::DB2,
        ] {
            assert!(!moves_columns(&dialect), "{}", dialect.name());
            assert!(!restates_to_move(&dialect), "{}", dialect.name());
        }
    }

    /// A table being created is ordered on every product, H2 among them: the
    /// buttons move the selected column, the selection goes with it, and the
    /// `CREATE TABLE` is written in the new order. An existing H2 table has no
    /// statement for it, and the pane says so instead.
    #[gpui::test]
    fn the_columns_of_a_new_table_are_ordered_and_an_h2_table_is_not(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-order");
        let window = create_pane(&connected, false, cx);
        window
            .update(cx, |pane, _window, cx| {
                stage_new_table(pane, cx);
                assert_eq!(pane.move_refusal(), None);
                pane.select(Some(Selection::Added(1)), cx);
                pane.move_selected(Toward::Front, cx);
                assert_eq!(pane.selected, Some(Selection::Added(1)), "it went with it");
                let structure = pane.structure().expect("blank").clone();
                assert_eq!(pane.constraint_candidates(&structure), ["BODY", "ID"]);
                assert!(
                    !pane
                        .edits
                        .can_move(&structure, ColumnSlot::Added(1), Toward::Front)
                );
                let Some(Ok(batch)) = pane.plan() else {
                    panic!("the create plans: {:?}", pane.plan());
                };
                assert!(
                    batch[0].contains("BODY varchar(40),\n  ID integer NOT NULL"),
                    "{batch:?}"
                );
            })
            .expect("the window is open");
        connected.close().expect("close");

        let connected = crate::explorer::tests::h2_fixture("struct-order-h2");
        let window = pane(&connected, target("TEAM"), cx);
        window
            .update(cx, |pane, _window, cx| {
                assert_eq!(
                    pane.move_refusal(),
                    Some(ts!("struct.no_column_move", dialect = Dialect::H2.name()))
                );
                pane.select(Some(Selection::Column(1)), cx);
                pane.move_selected(Toward::Front, cx);
                assert!(
                    !pane.has_pending_edits(),
                    "nothing is staged where nothing can run"
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The index dialog makes an index on a table that exists, the reload reads
    /// it back as one no constraint owns, and its drop toggle drops it again.
    #[gpui::test]
    fn an_index_is_made_and_dropped_from_the_form(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-index");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                assert!(pane.structure().expect("loaded").indexes.is_empty());
                // Ticked in this order, which is the index's.
                // In this order, which is the index's.
                stage_key(
                    pane,
                    KeyList::Indexes,
                    None,
                    |editor| {
                        editor.columns = vec!["NAME".to_string(), "ID".to_string()];
                        editor.unique = true;
                    },
                    [Some("IX_TEAM_NAME"), None, None],
                    cx,
                );
                assert_eq!(pane.edits.added_indexes().len(), 1);
                assert!(pane.editor.is_none());
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "CREATE UNIQUE INDEX APP.IX_TEAM_NAME ON APP.TEAM (NAME, ID)".to_string()
                    ]))
                );
                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, cx| {
                assert!(pane.apply_error.is_none(), "the batch ran");
                let structure = pane.structure().expect("the reload arrived");
                assert_eq!(
                    structure.indexes,
                    [LoadedIndex {
                        name: "IX_TEAM_NAME".to_string(),
                        columns: vec!["NAME".to_string(), "ID".to_string()],
                        unique: true,
                    }]
                );
                drop_row(pane, KeyList::Indexes, KeyRow::Loaded(0), cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec!["DROP INDEX APP.IX_TEAM_NAME".to_string()]))
                );
                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(pane.apply_error.is_none(), "the drop ran");
                assert!(pane.structure().expect("reloaded").indexes.is_empty());
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// An existing foreign key is edited as a drop and an add, and the dialog
    /// starts from all of it — so the `ON DELETE CASCADE` it was made with is
    /// still there after a rename, on the server as well as in the statement.
    /// An existing index is made again the same way, in its new column order.
    #[gpui::test]
    fn an_existing_key_is_edited_without_losing_what_it_was(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-key-edit");
        let window = pane(&connected, target("PERSON"), cx);

        window
            .update(cx, |pane, _window, cx| {
                let reference = KeyRow::Loaded(1);
                pane.open_key_editor(KeyList::Constraints, Some(reference), cx);
                let editor = pane.editor.clone().expect("the dialog opened");
                assert_eq!(editor.kind, NewConstraintKind::ForeignKey);
                assert_eq!(editor.columns, ["TEAM_ID"]);
                assert_eq!(editor.on_delete, Some(ReferentialAction::Cascade));
                assert_eq!(pane.key_fields[0].read(cx).content(), "FK_PERSON_TEAM");
                assert_eq!(pane.key_fields[1].read(cx).content(), "APP.TEAM");
                assert_eq!(pane.key_fields[2].read(cx).content(), "ID");
                pane.cancel_key_editor(cx);
                assert!(!pane.has_pending_edits(), "Cancel stages nothing");

                stage_key(
                    pane,
                    KeyList::Constraints,
                    Some(reference),
                    |_| {},
                    [Some("FK_PERSON_TEAM2"), None, None],
                    cx,
                );
                stage_key(
                    pane,
                    KeyList::Indexes,
                    Some(KeyRow::Loaded(0)),
                    |editor| editor.columns = vec!["SALARY".to_string(), "EMAIL".to_string()],
                    [None, None, None],
                    cx,
                );
                let Some(Ok(batch)) = pane.plan() else {
                    panic!("{:?}", pane.plan());
                };
                assert_eq!(
                    batch[0],
                    "ALTER TABLE APP.PERSON DROP CONSTRAINT FK_PERSON_TEAM"
                );
                assert_eq!(batch[1], "DROP INDEX APP.UX_PERSON_EMAIL");
                assert_eq!(
                    batch[2],
                    "CREATE UNIQUE INDEX APP.UX_PERSON_EMAIL ON APP.PERSON (SALARY, EMAIL)"
                );
                assert!(
                    batch[3].starts_with(
                        "ALTER TABLE APP.PERSON ADD CONSTRAINT FK_PERSON_TEAM2 FOREIGN KEY \
                         (TEAM_ID) REFERENCES APP.TEAM (ID) ON DELETE CASCADE"
                    ),
                    "{batch:?}"
                );
                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(pane.apply_error.is_none(), "the batch ran");
                let structure = pane.structure().expect("the reload arrived");
                let reference = structure
                    .constraints
                    .iter()
                    .find(|constraint| constraint.name == "FK_PERSON_TEAM2")
                    .and_then(|constraint| constraint.reference.clone())
                    .unwrap_or_else(|| panic!("{:?}", structure.constraints));
                assert_eq!(reference.on_delete, Some(ReferentialAction::Cascade));
                assert_eq!(structure.indexes[0].columns, ["SALARY", "EMAIL"]);
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// OK is lit only once the dialog holds a statement's worth: a column, an
    /// index's name, a foreign key's table. The toolbar's buttons follow the
    /// selection, and a dropped row cannot be edited.
    #[gpui::test]
    fn the_key_dialog_asks_for_what_a_statement_needs(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-key-ready");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                pane.open_key_editor(KeyList::Indexes, None, cx);
                assert!(!pane.key_editor_ready(cx), "no column yet");
                pane.edit_key(cx, |editor| editor.columns.push("NAME".to_string()));
                assert!(!pane.key_editor_ready(cx), "an index needs a name");
                pane.key_fields[0]
                    .update(cx, |input, cx| input.set_content("IX_A".to_string(), cx));
                assert!(pane.key_editor_ready(cx));
                pane.cancel_key_editor(cx);

                pane.open_key_editor(KeyList::Constraints, None, cx);
                pane.edit_key(cx, |editor| {
                    editor.kind = NewConstraintKind::ForeignKey;
                    editor.columns.push("ID".to_string());
                });
                assert!(!pane.key_editor_ready(cx), "a reference needs a table");
                pane.key_fields[1].update(cx, |input, cx| {
                    input.set_content("APP.PERSON".to_string(), cx)
                });
                assert!(pane.key_editor_ready(cx));
                // A unique constraint needs no name and no table.
                pane.edit_key(cx, |editor| editor.kind = NewConstraintKind::Unique);
                pane.key_fields[1].update(cx, |input, cx| input.set_content(String::new(), cx));
                assert!(pane.key_editor_ready(cx));
                pane.confirm_key_editor(cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec!["ALTER TABLE APP.TEAM ADD UNIQUE (ID)".to_string()])),
                    "a reference's fields are not carried into another kind"
                );

                let key = KeyRow::Loaded(0);
                assert!(pane.can_edit_key(KeyList::Constraints, key));
                drop_row(pane, KeyList::Constraints, key, cx);
                assert!(!pane.can_edit_key(KeyList::Constraints, key), "it is going");
                pane.open_key_editor(KeyList::Constraints, Some(key), cx);
                assert!(pane.editor.is_none());
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The header's drop button asks the workspace and writes nothing itself,
    /// and a pane holding staged edits refuses it the way a reload is refused.
    #[gpui::test]
    fn the_drop_button_asks_the_shell_and_only_from_a_clean_pane(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-drop-request");
        let window = pane(&connected, target("TEAM"), cx);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let pane = window.update(cx, |_pane, _window, cx| cx.entity()).unwrap();
        let _subscription = cx.update(|cx| {
            let asked = asked.clone();
            cx.subscribe(&pane, move |_pane, event, _cx| {
                if let StructPaneEvent::DropRequested(target) = event {
                    asked.borrow_mut().push(target.clone());
                }
            })
        });

        window
            .update(cx, |pane, _window, cx| {
                assert!(pane.can_drop());
                pane.add_column(cx);
                pane.request_drop(cx);
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("struct.discard_first"))
                );
                pane.discard(cx);
                pane.request_drop(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), [target("TEAM")]);

        // A detached pane has no session to drop over.
        window
            .update(cx, |pane, _window, cx| {
                pane.detach(cx);
                assert!(!pane.can_drop());
                pane.request_drop(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(asked.borrow().len(), 1);
        connected.close().expect("close");
    }

    /// An added column is typed from nothing, and its refusal names the row.
    #[gpui::test]
    fn an_added_column_is_staged_from_the_form(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-add");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                pane.add_column(cx);
                assert_eq!(pane.selected, Some(Selection::Added(0)));
                // A column with no name cannot be added, and the refusal points
                // at the row rather than at a statement.
                assert_eq!(
                    pane.plan(),
                    Some(Err(PlanError::AddedHasNoName { position: 0 }))
                );

                pane.typed(ColumnField::Name, "MOTTO".to_string(), cx);
                pane.typed(ColumnField::Type, "VARCHAR(40)".to_string(), cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "ALTER TABLE APP.TEAM ADD COLUMN MOTTO VARCHAR(40)".to_string()
                    ]))
                );

                // The default pair: typing one sets it, and the box takes it
                // away again. `None` and `Some("")` stay two states.
                pane.set_has_default(true, cx);
                assert_eq!(
                    pane.edits.added()[0].default_sql,
                    Some(String::new()),
                    "a default of nothing is still a default"
                );
                pane.typed(ColumnField::Default, "'?'".to_string(), cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        "ALTER TABLE APP.TEAM ADD COLUMN MOTTO VARCHAR(40) DEFAULT '?'".to_string()
                    ]))
                );
                pane.set_has_default(false, cx);
                assert_eq!(pane.edits.added()[0].default_sql, None);

                pane.remove_added(0, cx);
                assert!(!pane.has_pending_edits());
                assert_eq!(pane.selected, None);
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The rename field is pre-filled from the catalog, so filling it is not a
    /// rename and typing the same name back is not one either.
    #[gpui::test]
    fn the_rename_field_only_counts_once_it_says_something_else(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-rename");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                assert_eq!(pane.filled_rename, "TEAM");
                assert!(!pane.has_pending_edits(), "the pre-fill is not an edit");

                pane.renamed("SQUAD".to_string(), cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec!["ALTER TABLE APP.TEAM RENAME TO SQUAD".to_string()]))
                );

                pane.renamed("TEAM".to_string(), cx);
                assert!(!pane.has_pending_edits(), "typed back is not a rename");
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A read-only profile browses and stages nothing, and says so where the
    /// data pane says its own.
    #[gpui::test]
    fn a_read_only_profile_stages_nothing(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-read-only");
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let session = connected.handle();
        let mut profile = crate::connection::h2::profile("struct-read-only");
        profile.read_only = true;
        let window = cx.add_window(move |_window, cx| {
            StructPane::new(session, ConnectionId(1), target("TEAM"), &profile, "h2", cx)
        });
        window
            .update(cx, |pane, _window, cx| pane.refresh(cx))
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, cx| {
                assert_eq!(pane.read_only_reason(), Some(ts!("struct.read_only")));
                assert!(pane.structure().is_some(), "it still browses");

                pane.select(Some(Selection::Column(0)), cx);
                pane.typed(ColumnField::Type, "BIGINT".to_string(), cx);
                pane.toggle_drop(0, cx);
                pane.add_column(cx);
                pane.renamed("SQUAD".to_string(), cx);
                assert!(!pane.has_pending_edits(), "nothing may be staged");
                assert!(!pane.can_drop(), "nor dropped");
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A window whose whole content is one structure pane over a table that
    /// does not exist yet.
    ///
    /// Nothing is refreshed, because there is nothing to read: a table being
    /// created is loaded the moment the pane is built.
    fn create_pane(
        connected: &Connected,
        read_only: bool,
        cx: &mut TestAppContext,
    ) -> WindowHandle<StructPane> {
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let session = connected.handle();
        let mut profile = crate::connection::h2::profile("struct-create");
        profile.read_only = read_only;
        // The name is ignored — a new table has none yet — and the schema is
        // the place it is going.
        let target = ObjectTarget {
            name: String::new(),
            ..target("IGNORED")
        };
        let window = cx.add_window(move |_window, cx| {
            StructPane::creating(session, ConnectionId(1), target, &profile, "h2", cx)
        });
        cx.run_until_parked();
        window
    }

    /// Stages `APP.NOTE(ID integer NOT NULL, BODY varchar(40))` through the
    /// pane's own form, exactly as a user would.
    fn stage_new_table(pane: &mut StructPane, cx: &mut Context<StructPane>) {
        pane.renamed("NOTE".to_string(), cx);
        pane.add_column(cx);
        pane.typed(ColumnField::Name, "ID".to_string(), cx);
        pane.typed(ColumnField::Type, "integer".to_string(), cx);
        pane.set_field(DraftValue::NotNull(true), cx);
        pane.add_column(cx);
        pane.typed(ColumnField::Name, "BODY".to_string(), cx);
        pane.typed(ColumnField::Type, "varchar(40)".to_string(), cx);
    }

    /// A pane over a table that does not exist yet is loaded, empty, and quiet.
    ///
    /// The whole of §7.10's create design in one assertion: the current shape
    /// of a table being created is an empty one, reached without a `DESCRIBE`.
    #[gpui::test]
    fn a_create_pane_opens_empty_and_plans_nothing(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-open");
        let window = create_pane(&connected, false, cx);

        window
            .update(cx, |pane, _window, _cx| {
                assert!(!pane.is_loading(), "nothing was asked for");
                let structure = pane.structure().expect("it is already loaded");
                assert_eq!(structure.table, ["APP"], "the schema, and no name yet");
                assert!(structure.columns.is_empty());
                assert!(structure.constraints.is_empty());

                assert!(!pane.has_pending_edits());
                assert_eq!(pane.plan(), None, "an empty create shows nothing");
                assert_eq!(pane.filled_rename, "", "the name field starts empty");

                // The tab and the header say what the pane is, because there is
                // no table to name it after.
                assert_eq!(pane.title(), ts!("struct.new_table"));
                assert_eq!(pane.heading(), ts!("struct.new_table_in", scope = "APP"));
                assert_eq!(pane.apply_label(), ts!("struct.create"));
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A name and one column plan exactly the `CREATE TABLE` the generator
    /// writes — and the two states before that show nothing rather than a
    /// refusal.
    #[gpui::test]
    fn a_name_and_a_column_plan_the_statement_that_makes_the_table(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-plan");
        let window = create_pane(&connected, false, cx);

        window
            .update(cx, |pane, _window, cx| {
                // A name and no columns: staged, and still nothing shown.
                pane.renamed("NOTE".to_string(), cx);
                assert!(pane.has_pending_edits());
                assert_eq!(
                    pane.plan(),
                    None,
                    "a table with no columns yet is a state, not a mistake"
                );

                // A column with no name is a mistake, and one that names a row.
                pane.add_column(cx);
                assert_eq!(
                    pane.plan(),
                    Some(Err(PlanError::AddedHasNoName { position: 0 })),
                    "and this one is shown as it is typed"
                );

                pane.typed(ColumnField::Name, "ID".to_string(), cx);
                pane.typed(ColumnField::Type, "integer".to_string(), cx);
                pane.set_field(DraftValue::NotNull(true), cx);
                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        ["CREATE TABLE APP.NOTE (", "  ID integer NOT NULL", ")"].join("\n")
                    ]))
                );

                // And a discard puts the pane back where it opened, without
                // taking the schema with it.
                pane.discard(cx);
                assert!(!pane.has_pending_edits());
                assert_eq!(pane.plan(), None);
                assert_eq!(pane.structure().expect("still loaded").table, ["APP"]);
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The name is required, and the refusal waits until it is asked for.
    #[gpui::test]
    fn the_missing_name_is_refused_when_the_apply_is_asked_for(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-name");
        let window = create_pane(&connected, false, cx);

        window
            .update(cx, |pane, _window, cx| {
                pane.add_column(cx);
                pane.typed(ColumnField::Name, "ID".to_string(), cx);
                pane.typed(ColumnField::Type, "integer".to_string(), cx);
                assert_eq!(
                    pane.plan(),
                    None,
                    "the name field is not scolded for being empty"
                );

                pane.apply(cx);
                assert!(pane.preview.is_none(), "nothing to confirm");
                assert_eq!(
                    pane.plan(),
                    Some(Err(PlanError::NoTableName)),
                    "asking to apply is what makes the question worth answering"
                );

                // Typed in, and the refusal is replaced by the statement.
                pane.renamed("NOTE".to_string(), cx);
                assert!(matches!(pane.plan(), Some(Ok(_))));
                pane.apply(cx);
                assert_eq!(pane.preview.as_ref().map(Vec::len), Some(1));

                // Cleared again, and it goes back to being a refusal — the ask
                // has not been taken back.
                pane.preview = None;
                pane.renamed(String::new(), cx);
                assert_eq!(pane.plan(), Some(Err(PlanError::NoTableName)));

                // A discard is what takes it back.
                pane.discard(cx);
                pane.renamed("NOTE".to_string(), cx);
                assert_eq!(pane.plan(), None, "no columns, and nothing said about it");
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The constraint dialog is the only place a table gets a key or a reference,
    /// and both reach the statement.
    #[gpui::test]
    fn a_key_and_a_reference_reach_the_create_statement(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-keys");
        let window = create_pane(&connected, false, cx);

        window
            .update(cx, |pane, _window, cx| {
                stage_new_table(pane, cx);

                // Only the columns being defined can be offered, which in create
                // mode is the whole of what the table will have.
                let structure = pane.structure().expect("loaded").clone();
                assert_eq!(pane.constraint_candidates(&structure), ["ID", "BODY"]);

                // A named primary key over ID — the kind a new constraint
                // starts as while the table has no key.
                pane.open_key_editor(KeyList::Constraints, None, cx);
                assert_eq!(
                    pane.editor.as_ref().map(|editor| editor.kind),
                    Some(NewConstraintKind::PrimaryKey)
                );
                pane.cancel_key_editor(cx);
                stage_key(
                    pane,
                    KeyList::Constraints,
                    None,
                    |editor| editor.columns = vec!["ID".to_string()],
                    [Some("NOTE_PK"), None, None],
                    cx,
                );

                // An unnamed foreign key from ID to a table named as free
                // text, with the other side left to that table's own key; a
                // new constraint is now a unique one until told otherwise.
                pane.open_key_editor(KeyList::Constraints, None, cx);
                assert_eq!(
                    pane.editor.as_ref().map(|editor| editor.kind),
                    Some(NewConstraintKind::Unique)
                );
                assert_eq!(
                    pane.key_fields[0].read(cx).content(),
                    "",
                    "a new one starts empty"
                );
                pane.cancel_key_editor(cx);
                stage_key(
                    pane,
                    KeyList::Constraints,
                    None,
                    |editor| {
                        editor.kind = NewConstraintKind::ForeignKey;
                        editor.columns = vec!["ID".to_string()];
                    },
                    [Some(""), Some("APP.TEAM"), Some("")],
                    cx,
                );

                assert_eq!(
                    pane.plan(),
                    Some(Ok(vec![
                        [
                            "CREATE TABLE APP.NOTE (",
                            "  ID integer NOT NULL,",
                            "  BODY varchar(40),",
                            "  CONSTRAINT NOTE_PK PRIMARY KEY (ID),",
                            "  FOREIGN KEY (ID) REFERENCES APP.TEAM",
                            ")",
                        ]
                        .join("\n")
                    ]))
                );
                assert_eq!(
                    pane.edits.pending_count(),
                    5,
                    "a name, two columns, two keys"
                );

                // Taken back off by the toolbar's third button.
                drop_row(pane, KeyList::Constraints, KeyRow::Added(0), cx);
                assert_eq!(pane.edits.added_constraints().len(), 1);
                assert_eq!(
                    pane.edits.added_constraints()[0].kind,
                    NewConstraintKind::ForeignKey
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The create runs against a real server, and the pane then edits the table
    /// it just made (§7.10).
    ///
    /// The most interesting behavior on this path, and the one that proves the
    /// rest: the mode switches, the target takes the name the statement carried,
    /// and the reload that follows shows the columns and the key **the server**
    /// stored — H2's own `CHARACTER VARYING`, which nothing on this side typed.
    #[gpui::test]
    fn a_created_table_becomes_the_table_the_pane_edits(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-apply");
        let window = create_pane(&connected, false, cx);
        let created = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let pane = window.update(cx, |_pane, _window, cx| cx.entity()).unwrap();
        let _subscription = cx.update(|cx| {
            let created = created.clone();
            cx.subscribe(&pane, move |_pane, event, _cx| {
                if let StructPaneEvent::Created(target) = event {
                    created.borrow_mut().push(target.clone());
                }
            })
        });

        window
            .update(cx, |pane, _window, cx| {
                stage_new_table(pane, cx);
                stage_key(
                    pane,
                    KeyList::Constraints,
                    None,
                    |editor| {
                        editor.kind = NewConstraintKind::PrimaryKey;
                        editor.columns = vec!["ID".to_string()];
                    },
                    [Some("NOTE_PK"), None, None],
                    cx,
                );

                pane.apply(cx);
                assert_eq!(
                    pane.preview.as_deref(),
                    Some(
                        &[[
                            "CREATE TABLE APP.NOTE (",
                            "  ID integer NOT NULL,",
                            "  BODY varchar(40),",
                            "  CONSTRAINT NOTE_PK PRIMARY KEY (ID)",
                            ")",
                        ]
                        .join("\n")][..]
                    ),
                    "one statement, and the confirmation is that statement"
                );
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert_eq!(pane.mode, Mode::Alter, "the pane turned into an editor");
                assert_eq!(pane.target().name, "NOTE");
                assert_eq!(pane.title(), "APP.NOTE", "and the tab renamed itself");
                assert_eq!(pane.apply_label(), ts!("struct.apply"));
                assert!(!pane.has_pending_edits());
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("struct.applied", count = 1))
                );
                assert!(pane.apply_error.is_none());

                // The reload is against the table that now exists, and what it
                // shows is the server's own spelling.
                let structure = pane.structure().expect("the reload arrived");
                assert_eq!(structure.table, ["APP", "NOTE"]);
                assert_eq!(
                    columns_named(structure),
                    ["ID INTEGER", "BODY CHARACTER VARYING(40)"]
                );
                assert_eq!(
                    structure.constraints.len(),
                    1,
                    "{:?}",
                    structure.constraints
                );
                assert_eq!(structure.constraints[0].kind, ConstraintKind::PrimaryKey);
                assert_eq!(structure.constraints[0].name, "NOTE_PK");
                assert_eq!(structure.constraints[0].columns, ["ID"]);
                // The name field is a rename field now, pre-filled the way one
                // always is.
                assert_eq!(pane.filled_rename, "NOTE");
            })
            .expect("the window is open");

        // And the table is there for anybody else reading the catalog.
        assert_eq!(*created.borrow(), vec![target("NOTE")]);
        assert_eq!(
            server_columns(&connected, "NOTE"),
            ["ID INTEGER", "BODY CHARACTER VARYING(40)"]
        );
        connected.close().expect("close");
    }

    /// A create the server refuses keeps everything staged, which is the
    /// opposite of what a failed alter does and for the reason that rule was
    /// written: one statement that failed committed nothing, so nothing the
    /// staging describes has moved.
    #[gpui::test]
    fn a_refused_create_keeps_the_table_that_was_typed(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-refused");
        let window = create_pane(&connected, false, cx);
        let created = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let pane = window.update(cx, |_pane, _window, cx| cx.entity()).unwrap();
        let _subscription = cx.update(|cx| {
            let created = created.clone();
            cx.subscribe(&pane, move |_pane, event, _cx| {
                if let StructPaneEvent::Created(target) = event {
                    created.borrow_mut().push(target.clone());
                }
            })
        });

        window
            .update(cx, |pane, _window, cx| {
                stage_new_table(pane, cx);
                // A type no server has heard of, passed through unread (§7.10).
                pane.select(Some(Selection::Added(1)), cx);
                pane.typed(ColumnField::Type, "NOT_A_TYPE".to_string(), cx);
                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, cx| {
                let problem = pane
                    .apply_error
                    .as_ref()
                    .expect("the statement was refused");
                assert!(!problem.error.message.is_empty(), "the driver said nothing");
                assert_eq!(pane.mode, Mode::Create, "nothing was made");
                assert!(
                    created.borrow().is_empty(),
                    "a refused create must not refresh the explorer"
                );
                assert!(
                    pane.has_pending_edits(),
                    "the table definition survived a typo in one type"
                );
                assert_eq!(pane.edits.added().len(), 2);
                assert_eq!(pane.filled_rename, "NOTE");

                // Fixed in place and sent again, which is the whole point of
                // having kept it.
                pane.typed(ColumnField::Type, "varchar(40)".to_string(), cx);
                pane.apply(cx);
                assert_eq!(pane.preview.as_ref().map(Vec::len), Some(1));
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert_eq!(pane.mode, Mode::Alter);
                assert_eq!(
                    columns_named(pane.structure().expect("the reload arrived")),
                    ["ID INTEGER", "BODY CHARACTER VARYING(40)"]
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A create whose table is made and one of whose indexes is refused has
    /// made the table: the pane becomes its editor, as a create that succeeded
    /// does, and says which statement stopped.
    #[gpui::test]
    fn a_create_stopped_at_an_index_has_made_the_table(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-index");
        let window = create_pane(&connected, false, cx);
        let created = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let pane = window.update(cx, |_pane, _window, cx| cx.entity()).unwrap();
        let _subscription = cx.update(|cx| {
            let created = created.clone();
            cx.subscribe(&pane, move |_pane, event, _cx| {
                if let StructPaneEvent::Created(target) = event {
                    created.borrow_mut().push(target.clone());
                }
            })
        });

        window
            .update(cx, |pane, _window, cx| {
                stage_new_table(pane, cx);
                stage_key(
                    pane,
                    KeyList::Indexes,
                    None,
                    |editor| editor.columns = vec!["BODY".to_string()],
                    [Some("IX_NOTE_BODY"), None, None],
                    cx,
                );
                // An index whose name is already taken in the schema: H2
                // refuses the second statement after taking the first.
                stage_key(
                    pane,
                    KeyList::Indexes,
                    None,
                    |editor| editor.columns = vec!["ID".to_string()],
                    [Some("IX_NOTE_BODY"), None, None],
                    cx,
                );
                pane.apply(cx);
                assert_eq!(pane.preview.as_ref().map(Vec::len), Some(3));
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(pane.apply_error.is_some(), "the second index was refused");
                assert_eq!(pane.mode, Mode::Alter, "the table was made");
                assert_eq!(pane.target.name, "NOTE");
                assert_eq!(created.borrow().len(), 1, "the explorer hears of it");
                assert!(!pane.has_pending_edits());
                let structure = pane.structure().expect("the reload arrived");
                assert_eq!(
                    columns_named(structure),
                    ["ID INTEGER", "BODY CHARACTER VARYING(40)"]
                );
                let names: Vec<&str> = structure.indexes.iter().map(|i| i.name.as_str()).collect();
                assert_eq!(names, ["IX_NOTE_BODY"], "the first index was made");
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A read-only profile creates nothing either: the same flag, in the same
    /// words, on the mode that would have written a table rather than changed
    /// one.
    #[gpui::test]
    fn a_read_only_profile_creates_nothing(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-read-only");
        let window = create_pane(&connected, true, cx);

        window
            .update(cx, |pane, _window, cx| {
                assert_eq!(pane.read_only_reason(), Some(ts!("struct.read_only")));
                assert!(pane.structure().is_some(), "the empty pane still draws");

                stage_new_table(pane, cx);
                pane.open_key_editor(KeyList::Constraints, None, cx);
                assert!(pane.editor.is_none(), "a read-only pane opens no dialog");
                pane.editor = Some(KeyEditor {
                    list: KeyList::Constraints,
                    row: None,
                    kind: NewConstraintKind::PrimaryKey,
                    unique: false,
                    columns: vec!["ID".to_string()],
                    on_delete: None,
                    on_update: None,
                    menu: None,
                });
                pane.confirm_key_editor(cx);
                assert!(!pane.has_pending_edits(), "nothing may be staged");

                // And past the form, in case it were ever gone round.
                pane.edits.set_rename(Some("NOTE".to_string()));
                pane.apply(cx);
                assert!(pane.preview.is_none(), "a read-only pane planned a create");
                pane.preview = Some(vec!["CREATE TABLE APP.NOTE (ID integer)".to_string()]);
                pane.confirm_apply(cx);
                assert!(!pane.applying);
            })
            .expect("the window is open");
        cx.run_until_parked();

        // Read straight off the session and not through the pane: a table that
        // was never made answers no columns, which is how the catalog says a
        // table is not there.
        let made = load_structure(connected.session(), &target("NOTE"), &Dialect::H2)
            .map(|structure| !structure.columns.is_empty())
            .unwrap_or(false);
        assert!(!made, "a table was created over a read-only connection");
        connected.close().expect("close");
    }

    /// A pane whose connection has gone keeps what it read and asks for nothing
    /// more.
    #[gpui::test]
    fn a_detached_pane_says_so_rather_than_asking(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-detach");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                pane.detach(cx);
                pane.refresh(cx);
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("explorer.disconnected"))
                );
                assert!(pane.structure().is_some(), "what was read is still there");
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A refresh refuses while anything is staged, for the reason a data pane's
    /// does: the indices the buffer holds are the snapshot's.
    #[gpui::test]
    fn a_reload_refuses_to_take_the_indices_out_from_under_the_staging(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-reload");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                pane.select(Some(Selection::Column(1)), cx);
                pane.typed(ColumnField::Type, "VARCHAR(80)".to_string(), cx);
                assert!(pane.has_pending_edits());

                pane.refresh(cx);
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("struct.discard_first"))
                );
                assert!(pane.structure().is_some(), "nothing was thrown away");
                assert!(pane.has_pending_edits());

                pane.warn_pending(cx);
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("struct.discard_first"))
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The table as the server holds it, read straight off the session and not
    /// through the pane.
    ///
    /// Every apply assertion needs both readings: what the pane shows is one
    /// reading of the catalog, and the question a stopped batch asks is about
    /// the table itself.
    fn server_columns(connected: &Connected, table: &str) -> Vec<String> {
        columns_named(
            &load_structure(connected.session(), &target(table), &Dialect::H2)
                .unwrap_or_else(|error| panic!("{table}: {error}")),
        )
    }

    /// One structure's columns as `NAME TYPE`, which is what an `ALTER` moves.
    fn columns_named(structure: &Structure) -> Vec<String> {
        structure
            .columns
            .iter()
            .map(|column| format!("{} {}", column.name, column.type_sql))
            .collect()
    }

    /// Stages the two edits every apply test below sends: one column added,
    /// one column's type retyped to `type_sql`.
    fn stage_batch(pane: &mut StructPane, type_sql: &str, cx: &mut Context<StructPane>) {
        pane.add_column(cx);
        pane.typed(ColumnField::Name, "MOTTO".to_string(), cx);
        pane.typed(ColumnField::Type, "VARCHAR(40)".to_string(), cx);
        pane.select(Some(Selection::Column(1)), cx);
        pane.typed(ColumnField::Type, type_sql.to_string(), cx);
    }

    /// The confirmation is the batch itself, and turning it down sends nothing.
    #[gpui::test]
    fn the_confirmation_holds_the_whole_batch_and_can_be_turned_down(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-confirm");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                stage_batch(pane, "VARCHAR(80)", cx);
                pane.apply(cx);

                // Exactly the list the block under the tables is showing, in
                // the order the batch will run: adds before changes (§7.10).
                assert_eq!(
                    pane.preview.as_deref(),
                    Some(
                        &[
                            "ALTER TABLE APP.TEAM ADD COLUMN MOTTO VARCHAR(40)".to_string(),
                            "ALTER TABLE APP.TEAM ALTER COLUMN NAME SET DATA TYPE VARCHAR(80)"
                                .to_string(),
                        ][..]
                    )
                );
                // The line the modal draws above them, on every product and not
                // only the ones without transactions.
                assert!(!ts!("struct.apply_no_undo").is_empty());

                // What the modal's Cancel button does...
                pane.preview = None;
                assert!(pane.has_pending_edits(), "the staging went with the modal");

                // ...and what its backdrop does, which is the same thing.
                pane.apply(cx);
                assert!(pane.preview.is_some(), "it can be raised again");
                pane.preview = None;
                assert!(pane.has_pending_edits());
            })
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(
            server_columns(&connected, "TEAM"),
            ["ID INTEGER", "NAME CHARACTER VARYING(40)"],
            "the confirmation sent something"
        );
        connected.close().expect("close");
    }

    /// An `ALTER` batch flips autocommit on, which JDBC defines as a commit, so
    /// it waits for a query editor's open transaction to be settled first.
    #[gpui::test]
    fn an_open_editor_transaction_holds_the_batch_back(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-uncommitted");
        let window = pane(&connected, target("TEAM"), cx);
        let handle = connected.handle();
        handle.mark_uncommitted();

        window
            .update(cx, |pane, _window, cx| {
                stage_batch(pane, "VARCHAR(80)", cx);
                pane.apply(cx);
                assert!(pane.preview.is_none(), "the confirmation was raised");
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("query.uncommitted_pending"))
                );

                handle.clear_uncommitted();
                pane.apply(cx);
                assert!(pane.preview.is_some());

                // Opened again between the confirmation and its answer: the
                // modal stays up and nothing is sent.
                handle.mark_uncommitted();
                pane.confirm_apply(cx);
                assert!(pane.preview.is_some(), "the confirmation went away");
                assert!(!pane.applying);
                pane.preview = None;
            })
            .expect("the window is open");
        cx.run_until_parked();

        assert_eq!(
            server_columns(&connected, "TEAM"),
            ["ID INTEGER", "NAME CHARACTER VARYING(40)"],
            "the batch went out over an open transaction"
        );
        connected.close().expect("close");
    }

    /// A batch that runs all the way through clears the staging and shows what
    /// the server now holds rather than what was asked for.
    #[gpui::test]
    fn an_applied_batch_clears_the_staging_and_reloads(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-apply");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                stage_batch(pane, "VARCHAR(80)", cx);
                pane.apply(cx);
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(!pane.has_pending_edits(), "the buffer outlived the batch");
                assert!(pane.preview.is_none());
                assert!(pane.apply_error.is_none());
                assert_eq!(
                    pane.notice.as_ref().map(|notice| notice.text.clone()),
                    Some(ts!("struct.applied", count = 2))
                );
                // The reload is what makes the server's own spelling visible:
                // H2 answers CHARACTER VARYING, which nothing on this side
                // typed and nothing on this side could have guessed.
                assert_eq!(
                    columns_named(pane.structure().expect("the reload arrived")),
                    [
                        "ID INTEGER",
                        "NAME CHARACTER VARYING(80)",
                        "MOTTO CHARACTER VARYING(40)"
                    ]
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// A statement the server refuses stops the batch where it stands, and the
    /// ones before it stay in the table.
    #[gpui::test]
    fn a_refused_statement_leaves_the_ones_before_it_committed(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-apply-stop");
        let window = pane(&connected, target("TEAM"), cx);

        window
            .update(cx, |pane, _window, cx| {
                // The add is good; the retype names a type no server has heard
                // of, and the generator passes it through unread (§7.10).
                stage_batch(pane, "NOT_A_TYPE", cx);
                pane.apply(cx);
                assert_eq!(pane.preview.as_ref().map(Vec::len), Some(2));
                pane.confirm_apply(cx);
            })
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                let problem = pane.apply_error.as_ref().expect("the batch stopped");
                assert!(!problem.error.message.is_empty(), "the driver said nothing");
                assert_eq!(
                    problem.stopped,
                    ts!("struct.apply_stopped", number = 2, total = 2, committed = 1)
                );
                assert!(pane.notice.is_none(), "a failure is not a passing remark");
                // The staging cannot survive: it is keyed to indices into a
                // reading the committed statement has just invalidated, and
                // replaying it would add MOTTO a second time (§7.10).
                assert!(!pane.has_pending_edits());
                assert_eq!(
                    columns_named(pane.structure().expect("the reload arrived")),
                    [
                        "ID INTEGER",
                        "NAME CHARACTER VARYING(40)",
                        "MOTTO CHARACTER VARYING(40)"
                    ],
                    "the committed half is in and the refused one is not"
                );
            })
            .expect("the window is open");
        connected.close().expect("close");
    }

    /// The batch itself, against a session that was opened inside a
    /// transaction: it forces autocommit on for the run — because two of the
    /// six products commit at every DDL statement whatever the client asked for
    /// — and hands the session back the way it found it (§7.10).
    #[test]
    fn the_batch_forces_autocommit_on_and_hands_the_session_back_as_it_found_it() {
        let connected = crate::explorer::tests::h2_fixture("struct-autocommit");
        let session = connected.session();
        session.set_auto_commit(false).expect("H2 has transactions");

        let applied = apply_alter(
            session,
            &["alter table APP.TEAM add column MOTTO varchar(40)".to_string()],
            false,
        )
        .unwrap_or_else(|failure| panic!("{}", failure.error));
        assert_eq!(applied, 1);

        // Nothing here committed anything of its own, and the column is in.
        session.rollback().expect("the rollback goes out");
        assert!(
            server_columns(&connected, "TEAM")
                .iter()
                .any(|column| column.starts_with("MOTTO ")),
            "the batch ran outside whatever transaction the session was in"
        );

        // And the session is back in the mode it was found in: a row inserted
        // now is one a rollback can still take away, which is only true with
        // autocommit off.
        let insert = StatementSpec::new("insert into APP.TEAM (ID, NAME) values (9, 'nine')");
        session.execute(&insert).expect("the insert runs");
        session.rollback().expect("the rollback goes out");
        session
            .execute(&insert)
            .expect("the row went back, so its key is free again");
        connected.close().expect("close");
    }

    /// A pane that may not be written to raises no confirmation, which is only
    /// reachable by going round the form.
    #[gpui::test]
    fn a_read_only_pane_raises_no_confirmation(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-apply-read-only");
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let session = connected.handle();
        let mut profile = crate::connection::h2::profile("struct-apply-read-only");
        profile.read_only = true;
        let window = cx.add_window(move |_window, cx| {
            StructPane::new(session, ConnectionId(1), target("TEAM"), &profile, "h2", cx)
        });
        window
            .update(cx, |pane, _window, cx| pane.refresh(cx))
            .expect("the window is open");
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, cx| {
                // Past the form, which would refuse: what is under test is the
                // check `apply` makes for itself.
                pane.edits.set_rename(Some("SQUAD".to_string()));
                assert!(pane.has_pending_edits());

                pane.apply(cx);
                assert!(pane.preview.is_none(), "a read-only pane planned a batch");

                // And so does the half that sends, in case the first were ever
                // reached with a plan already in hand.
                pane.preview = Some(vec!["ALTER TABLE APP.TEAM RENAME TO SQUAD".to_string()]);
                pane.confirm_apply(cx);
                assert!(!pane.applying);
            })
            .expect("the window is open");
        cx.run_until_parked();
        assert_eq!(
            server_columns(&connected, "TEAM"),
            ["ID INTEGER", "NAME CHARACTER VARYING(40)"],
            "the table is still there under its own name"
        );
        connected.close().expect("close");
    }

    /// Every state of the pane lays out.
    ///
    /// The one thing a headless test cannot answer on its own: a duplicated
    /// element id or an element the layout cannot place is a panic at paint
    /// time and nothing at all before it, and this pane draws two tables, a
    /// form and a block of statements out of one body.
    #[gpui::test]
    fn every_state_of_the_pane_draws(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-draw");
        let window = pane(&connected, target("PERSON"), cx);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();

        window
            .update(&mut vcx, |pane, _window, cx| {
                // A selected row, a dropped one, an added one, a dropped
                // constraint and a rename: every branch of the body at once.
                pane.select(Some(Selection::Column(1)), cx);
                pane.typed(ColumnField::Type, "BIGINT".to_string(), cx);
                pane.toggle_drop(2, cx);
                drop_row(pane, KeyList::Constraints, KeyRow::Loaded(1), cx);
                drop_row(pane, KeyList::Indexes, KeyRow::Loaded(0), cx);
                stage_key(
                    pane,
                    KeyList::Indexes,
                    None,
                    |editor| {
                        editor.columns = vec!["EMAIL".to_string()];
                        editor.unique = true;
                    },
                    [Some("UX_EMAIL_2"), None, None],
                    cx,
                );
                // A key changed, and the dialog left up over the foreign key
                // once its drop mark is off, so both draw.
                stage_key(
                    pane,
                    KeyList::Constraints,
                    Some(KeyRow::Loaded(0)),
                    |editor| editor.columns.push("EMAIL".to_string()),
                    [None, None, None],
                    cx,
                );
                drop_row(pane, KeyList::Constraints, KeyRow::Loaded(1), cx);
                pane.open_key_editor(KeyList::Constraints, Some(KeyRow::Loaded(1)), cx);
                pane.renamed("HUMAN".to_string(), cx);
                pane.add_column(cx);
                pane.typed(ColumnField::Name, "MEMO".to_string(), cx);
                pane.typed(ColumnField::Type, "VARCHAR(10)".to_string(), cx);
            })
            .expect("the window is open");
        vcx.run_until_parked();

        // The refusal branch of the statements block, which is a different
        // element from the listing.
        window
            .update(&mut vcx, |pane, _window, cx| {
                pane.select(Some(Selection::Column(0)), cx);
                pane.typed(ColumnField::Name, String::new(), cx);
                assert!(matches!(pane.plan(), Some(Err(_))));
            })
            .expect("the window is open");
        vcx.run_until_parked();

        // The confirmation over all of it, and the strip a stopped batch
        // leaves behind — two elements nothing else in the pane draws.
        window
            .update(&mut vcx, |pane, _window, cx| {
                pane.discard(cx);
                pane.renamed("HUMAN".to_string(), cx);
                pane.apply(cx);
                assert!(pane.preview.is_some());
                pane.apply_error = Some(ApplyProblem {
                    error: Box::new(QueryError::new(JdbcError::Protocol("refused".to_string()))),
                    stopped: ts!("struct.apply_stopped", number = 2, total = 3, committed = 1),
                });
                cx.notify();
            })
            .expect("the window is open");
        vcx.run_until_parked();

        // And the two bodies that stand in for a structure.
        window
            .update(&mut vcx, |pane, _window, cx| {
                pane.discard(cx);
                pane.load = Load::Failed("permission denied".into());
                cx.notify();
            })
            .expect("the window is open");
        vcx.run_until_parked();
        window
            .update(&mut vcx, |pane, _window, cx| {
                pane.load = Load::Running;
                cx.notify();
            })
            .expect("the window is open");
        vcx.run_until_parked();
        connected.close().expect("close");
    }

    /// And every state of the create mode draws, which is a different set of
    /// elements: the name block moves to the front, the constraint dialog appears
    /// under a table that may have nothing in it, and its last two fields exist
    /// on one of the three kinds only.
    #[gpui::test]
    fn every_state_of_the_create_mode_draws(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-create-draw");
        let window = create_pane(&connected, false, cx);
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();

        // The pane as it opens, with the dialog over a new foreign key that
        // has no column to offer yet.
        window
            .update(&mut vcx, |pane, _window, cx| {
                pane.open_key_editor(KeyList::Constraints, None, cx);
                pane.edit_key(cx, |editor| {
                    editor.kind = NewConstraintKind::ForeignKey;
                    editor.menu = Some(KeyMenu::OnDelete);
                });
            })
            .expect("the window is open");
        vcx.run_until_parked();
        window
            .update(&mut vcx, |pane, _window, cx| pane.cancel_key_editor(cx))
            .expect("the window is open");
        vcx.run_until_parked();

        window
            .update(&mut vcx, |pane, _window, cx| {
                stage_new_table(pane, cx);
                stage_key(
                    pane,
                    KeyList::Constraints,
                    None,
                    |editor| {
                        editor.kind = NewConstraintKind::Unique;
                        editor.columns = vec!["ID".to_string()];
                    },
                    [None, None, None],
                    cx,
                );
                stage_key(
                    pane,
                    KeyList::Constraints,
                    None,
                    |editor| {
                        editor.kind = NewConstraintKind::ForeignKey;
                        editor.columns = vec!["BODY".to_string()];
                        editor.on_delete = Some(ReferentialAction::Cascade);
                    },
                    [None, Some("APP.TEAM"), Some("NAME")],
                    cx,
                );
                stage_key(
                    pane,
                    KeyList::Indexes,
                    None,
                    |editor| editor.columns = vec!["BODY".to_string()],
                    [Some("IX_BODY"), None, None],
                    cx,
                );
                // The dialog over the index, with the column dropdown open.
                pane.open_key_editor(KeyList::Indexes, Some(KeyRow::Added(0)), cx);
                pane.edit_key(cx, |editor| editor.menu = Some(KeyMenu::Column));
                // The move buttons, which a new table has on every product.
                pane.select(Some(Selection::Added(0)), cx);
                pane.move_selected(Toward::Back, cx);
            })
            .expect("the window is open");
        vcx.run_until_parked();

        // The refusal branch of the statements block, on the create path. Which
        // refusal it is depends on which observation the window has delivered
        // by now — the pane's fields are being driven from the outside here —
        // and the branch under test is the same one either way; the sentence
        // itself is `the_missing_name_is_refused_when_the_apply_is_asked_for`'s.
        window
            .update(&mut vcx, |pane, _window, cx| {
                pane.renamed(String::new(), cx);
                pane.apply(cx);
                assert!(matches!(pane.plan(), Some(Err(_))));
            })
            .expect("the window is open");
        vcx.run_until_parked();
        connected.close().expect("close");
    }

    #[test]
    fn every_label_the_pane_draws_has_a_translation() {
        for label in [
            ts!("struct.loading"),
            ts!("struct.refresh"),
            ts!("struct.discard"),
            ts!("struct.discard_first"),
            ts!("struct.read_only"),
            ts!("struct.pending", count = 2),
            ts!("struct.columns"),
            ts!("struct.column"),
            ts!("struct.type"),
            ts!("struct.nullable"),
            ts!("struct.default"),
            ts!("struct.state"),
            ts!("struct.state_changed"),
            ts!("struct.state_dropped"),
            ts!("struct.state_added"),
            ts!("struct.drop"),
            ts!("struct.keep"),
            ts!("struct.remove"),
            ts!("struct.add_column"),
            ts!("struct.edit_column"),
            ts!("struct.no_selection"),
            ts!("struct.name"),
            ts!("struct.has_default"),
            ts!("struct.move_up"),
            ts!("struct.move_down"),
            ts!("struct.no_column_move", dialect = "PostgreSQL"),
            ts!("struct.no_column_definition"),
            ts!("struct.constraints"),
            ts!("struct.kind"),
            ts!("struct.empty"),
            ts!("struct.no_constraint_drop", dialect = "SQLite"),
            ts!("struct.no_constraint_add", dialect = "SQLite"),
            ts!("struct.constraint_name"),
            ts!("struct.references"),
            ts!("struct.referenced_columns"),
            ts!("struct.add_key"),
            ts!("struct.edit_key"),
            ts!("struct.key_ok"),
            ts!("struct.key_columns"),
            ts!("struct.no_key_columns"),
            ts!("struct.add_key_column"),
            ts!("struct.action_default"),
            ts!("struct.no_action_clause", dialect = "Oracle"),
            ts!("struct.add_constraint_title"),
            ts!("struct.edit_constraint_title"),
            ts!("struct.add_index_title"),
            ts!("struct.edit_index_title"),
            ts!("struct.indexes"),
            ts!("struct.rename_table"),
            ts!("struct.new_name"),
            ts!("struct.new_table"),
            ts!("struct.new_table_in", scope = "APP"),
            ts!("struct.table_name"),
            ts!("struct.statements"),
            ts!("struct.apply"),
            ts!("struct.create"),
            ts!("struct.apply_title", count = 3),
            ts!("struct.apply_no_undo"),
            ts!("struct.applying"),
            ts!("struct.applied", count = 3),
            ts!("struct.apply_stopped", number = 2, total = 3, committed = 1),
            ts!("menu.view_structure"),
            ts!("menu.new_table"),
            ts!("menu.drop_table"),
        ] {
            assert!(!label.is_empty(), "empty label");
            assert!(!label.starts_with("struct."), "untranslated {label:?}");
            assert!(!label.starts_with("menu."), "untranslated {label:?}");
        }
        // The one setting the language changes nothing about: SQL keywords are
        // what the table's own DDL says. That holds for the kinds a constraint
        // is *added* as too, which is why the create form's three buttons carry
        // no keys of their own.
        assert_eq!(kind_name(ConstraintKind::PrimaryKey), "PRIMARY KEY");
        assert_eq!(kind_name(ConstraintKind::ForeignKey), "FOREIGN KEY");
        assert_eq!(kind_name(ConstraintKind::Unique), "UNIQUE");
        assert_eq!(kind_name(ConstraintKind::Check), "CHECK");
        assert_eq!(NewConstraintKind::PrimaryKey.keyword(), "PRIMARY KEY");
        assert_eq!(NewConstraintKind::Unique.keyword(), "UNIQUE");
        assert_eq!(NewConstraintKind::ForeignKey.keyword(), "FOREIGN KEY");
        assert_eq!(index_kind(false), "INDEX");
        assert_eq!(index_kind(true), "UNIQUE INDEX");
        // The scope is named in the create-mode heading, so a language that
        // dropped the placeholder would lose the schema.
        assert!(ts!("struct.new_table_in", scope = "APP").contains("APP"));
        assert!(ts!("struct.no_constraint_add", dialect = "SQLite").contains("SQLite"));
        assert!(ts!("struct.no_column_move", dialect = "PostgreSQL").contains("PostgreSQL"));
    }

    /// Nothing is asked for from the constructor: the host has a tab to open
    /// first, and a fetch started inside `cx.new` would be racing it.
    #[gpui::test]
    fn opening_a_pane_leaves_it_loading_until_the_host_asks(cx: &mut TestAppContext) {
        let connected = crate::explorer::tests::h2_fixture("struct-open");
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let session = connected.handle();
        let profile = crate::connection::h2::profile("struct-open");
        let window = cx.add_window(move |_window, cx| {
            StructPane::new(
                session,
                ConnectionId(1),
                target("PERSON"),
                &profile,
                "h2",
                cx,
            )
        });
        cx.run_until_parked();

        window
            .update(cx, |pane, _window, _cx| {
                assert!(pane.is_loading());
                assert!(pane.structure().is_none());
                assert_eq!(pane.target().name, "PERSON");
                assert_eq!(pane.connection(), ConnectionId(1));
            })
            .expect("the window is open");
        connected.close().expect("close");
    }
}
