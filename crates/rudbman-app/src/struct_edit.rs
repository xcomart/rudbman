//! What the structure pane is holding that the server has not seen yet.
//!
//! [`StructEdits`] is to §7.10's `ALTER TABLE` what [`crate::data_edit`]'s
//! `EditSet` is to §7.9's `UPDATE`: a staging buffer kept *beside* what was
//! read rather than written into it, and free of gpui, of the session and of
//! the JVM for the same reason. Everything decided here — whether a field the
//! user typed into still differs from the catalog, what a drop and a change on
//! one column add up to, which of them is refused and by what name — is
//! decidable from a [`Structure`] and a [`Dialect`] alone, and a test that
//! needed a database would be a test nobody runs.
//!
//! # The snapshot and the staging beside it
//!
//! A [`Structure`] is one reading of the catalog: the table's name parts, its
//! columns in the order `DESCRIBE columns` gave them, the constraints
//! `primary_keys`, `imported_keys` and `indexes` reported, and the indexes no
//! constraint owns. It is never modified. Every
//! edit is recorded against it by *index* — a [`BTreeMap`] of changed columns,
//! a [`BTreeSet`] of dropped ones — which is what lets a column be identified
//! while its own name is the thing being retyped, and what makes the plan come
//! out in column order without anything having to sort it.
//!
//! Those indices are only as stable as the snapshot, and that is enough:
//! nothing pages a structure in, and §7.10's rule that a successful apply
//! *reloads* rather than patches means the pane throws the whole pair away and
//! reads again. [`StructEdits::clear`] is what the discard button and that
//! reload both reach for.
//!
//! Added columns are a list of their own, because they have no snapshot row to
//! be indexed against: they are keyed by their position in that list, which is
//! also what a refusal points at when one of them has no name to be pointed at
//! by.
//!
//! # A change equal to the snapshot is not a change
//!
//! The pane stages a draft the moment a field is touched — that is what makes
//! the field editable at all — so a user who types over a type and types it
//! back leaves a draft that differs from the catalog in nothing.
//! [`StructEdits::plan`] drops those before they reach the generator, which is
//! why [`DdlError::NoChange`] cannot come out of this module: the one shape
//! that provokes it is filtered a line earlier.
//!
//! The consequence for the pane is worth stating plainly.
//! [`StructEdits::is_column_changed`] answers "is a draft staged against this
//! row", which is what marks the row the user has been typing in; whether that
//! draft *says* anything is a question the plan answers, and only it has the
//! snapshot in hand to answer it with.
//!
//! # The column order is a list of slots
//!
//! A moved column is not renumbered: the staged order is a list of
//! [`ColumnSlot`]s — a snapshot index or a position among the added columns —
//! and everything else goes on keying to the slot, so a column can be moved,
//! retyped and moved again without anything losing track of it. `None` is the
//! order the columns are in, and a move that makes the order that again puts
//! `None` back, so moving a column and moving it back stages nothing. A move
//! trades places with the nearest column that is not being dropped: a dropped
//! row stays where it is drawn, and is left out of the plan.
//!
//! The plan hands the generator both orders ([`ColumnOrder`]) — the one the
//! other statements leave, which is the snapshot's without the dropped
//! columns and then the added ones, and the one wanted — and the generator
//! writes the fewest moves between them. The added columns are written in the
//! order they are drawn, so ordering them among themselves takes no move, and
//! a table being created is written in that order too. A snapshot column the
//! batch does not otherwise change carries the server's own clause for it,
//! [`LoadedColumn::definition`], which is what the MySQL family restates to
//! move it.
//!
//! # A drop is the later intent
//!
//! Marking a column dropped discards whatever was staged against it. The two
//! cannot both be meant — a column that is going does not need a new type — and
//! of the two the drop is the one the user did last. This is the opposite of
//! `EditSet::toggle_deleted`, which keeps a deleted row's edits so that
//! un-deleting gives them back, and the difference is that a deleted *row* is
//! still drawn with its values in it while a dropped *column* has no cell left
//! to show them in.
//!
//! # A refusal names the thing it refuses
//!
//! Four shapes are refused here rather than passed on: an added column with no
//! name, an added column with no type, an existing column whose name has been
//! emptied, and a rename to the empty string. Each is a [`PlanError`] carrying
//! enough to point at the row it came from — a position for an added column,
//! the catalog's own name for an existing one — for §7.9's reason: by the time
//! a batch has been planned a column is a word inside a string, and "the second
//! statement" is not something to show anybody.
//!
//! What is *not* checked here is anything the generator judges better. A type
//! left empty on an existing column is only a problem on the dialects that
//! restate a whole definition, and [`DdlError::NoTypeSql`] knows which those
//! are; a dialect that cannot express a change at all is
//! [`DdlError::Unsupported`], which already names the product and the reason.
//! Both arrive wrapped in [`PlanError::Ddl`] and are shown as they stand.
//!
//! # Order
//!
//! [`TableAlter`]'s fields are filled in and the generator's own order comes
//! out: constraint drops, index drops, column adds, column changes, column
//! drops, column moves, index creates, constraint adds, the table rename. Within the changes
//! and the drops it is column order, because the staged collections are
//! ordered by the index they are keyed with; the constraints and the indexes
//! come in the order they were added.
//!
//! # A table being created is a table whose current shape is empty
//!
//! [`StructEdits::plan_create`] is the second entry point, and it stages
//! against the same [`Structure`] the first one does — one whose `table` holds
//! the catalog and schema the table is to be made in, whose `columns` are
//! empty and whose `constraints` are empty. Everything that follows from that
//! is already here: an added column is a [`ColumnDraft`] with no snapshot row
//! behind it, which is what every added column already is, and a name typed
//! into [`StructEdits::set_rename`] is the table's name rather than a new one
//! for a table that has one. Nothing is duplicated to say it twice.
//!
//! Two things do differ, and only two:
//!
//! * **The name is required.** A rename left empty is [`PlanError::NoNewName`];
//!   a create with no name is [`PlanError::NoTableName`], which is a different
//!   sentence for a different question.
//! * **Two of the refusals only say "not finished yet".**
//!   [`PlanError::NoTableName`] and [`DdlError::NoColumns`] are what a pane
//!   that has just been opened plans to, and [`PlanError::is_unfinished`] is
//!   how the pane tells them from the refusals that name a row somebody got
//!   wrong. Which of the two it shows when is the pane's business; this module
//!   only says which is which.
//!
//! Constraints are added the same way on both paths: a [`ConstraintDraft`] is
//! the staging for one, and it becomes a clause inside the `CREATE TABLE` here
//! and an `ALTER TABLE … ADD` on the alter path, where the columns it covers
//! are named as the batch leaves them — a column renamed in the same batch by
//! its new name. An [`IndexDraft`] is the same on both paths too, and is a
//! `CREATE INDEX` of its own either way: after the `CREATE TABLE` here, and
//! after every column statement there.
//!
//! On the alter path a constraint or an index the catalog reported can also
//! be *edited*, and an edit is a drop and an add: no product alters one in
//! place. It is staged as the draft that replaces the one read —
//! [`StructEdits::replace_constraint`], [`StructEdits::replace_index`] — in a
//! map beside the drop marks and disjoint from them, as a column's draft is
//! from its drop, and an edit back to what was read stages nothing. The draft
//! it starts from is everything the catalog said ([`ConstraintDraft::of`]):
//! for a foreign key, its other side and its actions, which an edit that
//! started without them would silently take off.
//!
//! What is *not* read on this path is [`StructEdits`]'s four snapshot-keyed
//! collections — the changed columns, the dropped ones, the dropped
//! constraints and the dropped indexes. There is no snapshot to change or drop against, and an empty
//! one keeps them empty by construction: [`StructEdits::set_column`] stages
//! nothing for an index the structure does not have.
//!
//! # Check constraints
//!
//! In practice a [`Structure`] never holds a [`ConstraintKind::Check`]: it is
//! built from JDBC's `DatabaseMetaData`, which reports primary keys, foreign
//! keys and indexes and has no call for check constraints at all. Nothing here
//! special-cases that. The generator spells all four kinds, and a structure
//! read from native DDL rather than from the metadata API could supply one
//! later; a module that refused the kind it happens not to receive today would
//! only have to be edited then.
//!
//! Nothing here sends anything.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rudbman_sql::{
    ColumnChange, ColumnDef, ColumnOrder, ConstraintDrop, ConstraintKind, DdlError, Dialect,
    MovedColumn, ReferentialAction, TableAlter, TableConstraint, TableCreate, TableIndex,
    plan_alter, plan_create, restates_column,
};

/// One column as the catalog reported it.
///
/// The four fields the editor offers, and no more: a column's size and scale
/// are folded into [`LoadedColumn::type_sql`] by whoever read it, because that
/// is the form the user retypes and the only form the generator passes on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedColumn {
    /// The column's name, unquoted, as the catalog spells it.
    pub name: String,
    /// The type, as SQL — `varchar(80)` rather than a type and a length.
    pub type_sql: String,
    /// Whether the column refuses NULL.
    pub not_null: bool,
    /// The default expression, as SQL. `None` is "no default".
    pub default_sql: Option<String>,
    /// What else the column is, as the server writes it — `AUTO_INCREMENT`,
    /// `COMMENT '...'` — carried into every restatement of it; see
    /// [`ColumnDef::extra_sql`]. Read where [`LoadedColumn::definition`] is.
    pub extra_sql: Option<String>,
    /// The whole column clause as the server's own DDL writes it, where it was
    /// read: on the MySQL family, which restates a column to move, retype or
    /// rename it, so that those keep what the four fields above do not hold.
    /// See [`MovedColumn::definition`].
    pub definition: Option<String>,
}

/// One constraint the catalog reported, and can therefore be dropped.
///
/// The kind travels with the name because MySQL has no generic
/// `DROP CONSTRAINT`; see [`ConstraintKind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConstraint {
    /// What kind of constraint it is.
    pub kind: ConstraintKind,
    /// Its name, as the catalog spells it.
    pub name: String,
    /// The columns it covers, in key order.
    ///
    /// Nothing in a drop reads this — a drop names the constraint and not its
    /// columns — but the pane lists it, it is the whole of why a user can tell
    /// two foreign keys apart, and an edit starts from it.
    pub columns: Vec<String>,
    /// What a foreign key points at, as `imported_keys` reported it, so that
    /// an edit of one starts from all of it — its actions included, which an
    /// edit that started without them would silently take off. `None` on the
    /// other kinds.
    pub reference: Option<LoadedReference>,
}

/// The other side of a foreign key the catalog reported.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoadedReference {
    /// The referenced table's name parts, as the batch would qualify them.
    pub table: Vec<String>,
    /// The referenced columns, in key order.
    pub columns: Vec<String>,
    /// What deleting a referenced row does; `None` for the server's default.
    pub on_delete: Option<ReferentialAction>,
    /// What updating a referenced key does; `None` for the default.
    pub on_update: Option<ReferentialAction>,
}

/// One index the catalog reported that no constraint owns, and that a
/// `DROP INDEX` can therefore drop.
///
/// The indexes a key, a unique constraint or — on the products that make one
/// for it — a foreign key is built on are not here: they go with the
/// constraint, and the products refuse to drop them on their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedIndex {
    /// Its name, as the catalog spells it.
    pub name: String,
    /// The columns it covers, in key order — or, for an index over an
    /// expression, whatever the driver reports in the column's place.
    pub columns: Vec<String>,
    /// Whether it is a unique index.
    pub unique: bool,
}

/// A table's structure as it was read: the snapshot every edit is staged
/// against.
///
/// Never modified. A successful apply throws it away and reads again (§7.10),
/// because what a server did with a DDL statement is not always what it was
/// asked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Structure {
    /// The table's name parts, most significant first: catalog, schema, name.
    ///
    /// Already filtered of the parts the driver reported as absent by whoever
    /// built this. Nothing here filters them again: an empty part that reached
    /// this far is [`DdlError::NoTable`], which is the generator's to report.
    pub table: Vec<String>,
    /// The columns, in the order the catalog gave them.
    pub columns: Vec<LoadedColumn>,
    /// The constraints that can be dropped.
    pub constraints: Vec<LoadedConstraint>,
    /// The indexes that can be dropped by name, which are the ones no
    /// constraint owns.
    pub indexes: Vec<LoadedIndex>,
}

/// A column row, wherever it is drawn: one of the snapshot's, by index into
/// [`Structure::columns`], or one being added, by position in
/// [`StructEdits::added`].
///
/// What the staged column order is a list of. A column keeps its slot when it
/// is moved, so a selection or a staged edit keyed to it is not disturbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnSlot {
    /// A column the catalog reported.
    Existing(usize),
    /// A column being added.
    Added(usize),
}

/// Which way a column is moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    /// Toward the first column.
    Front,
    /// Toward the last.
    Back,
}

/// One column's editable text, staged beside the snapshot rather than written
/// into it.
///
/// The same four fields [`LoadedColumn`] has, because it starts as a copy of
/// one — or, for a column being added, as four empty fields the user fills in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnDraft {
    /// The name, as the field holds it.
    pub name: String,
    /// The type, as SQL, exactly as the user wrote it. Never parsed (§7.10).
    pub type_sql: String,
    /// Whether the column should refuse NULL.
    pub not_null: bool,
    /// The default expression, as SQL. `None` is "no default".
    pub default_sql: Option<String>,
    /// What else the column is, carried from the snapshot and never edited
    /// here; see [`LoadedColumn::extra_sql`].
    pub extra_sql: Option<String>,
}

impl From<&LoadedColumn> for ColumnDraft {
    fn from(column: &LoadedColumn) -> Self {
        ColumnDraft {
            name: column.name.clone(),
            type_sql: column.type_sql.clone(),
            not_null: column.not_null,
            default_sql: column.default_sql.clone(),
            extra_sql: column.extra_sql.clone(),
        }
    }
}

/// Which field of a draft an edit lands on.
///
/// The pane's four editors per row, named. A [`DraftValue`] answers with the
/// one it carries, which is how a caller that took the value from a widget can
/// still say which widget it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColumnField {
    /// [`ColumnDraft::name`].
    Name,
    /// [`ColumnDraft::type_sql`].
    Type,
    /// [`ColumnDraft::not_null`].
    NotNull,
    /// [`ColumnDraft::default_sql`].
    Default,
}

/// One field of a draft, and what to put in it.
///
/// The field and the value travel together rather than as two arguments, and
/// the reason is [`DraftValue::Default`]. "No default" and "a default of the
/// empty string" are two states the server distinguishes and a setter taking a
/// `&str` per field could not: a caller that meant to drop a default would be
/// spelling it the same way as one that meant to set it to `''`. Carrying an
/// `Option` in the one variant that needs one makes the two unconfusable at
/// the call site, and costs the other three nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftValue {
    /// A new name for the column.
    Name(String),
    /// A new type, as SQL.
    Type(String),
    /// Whether the column should refuse NULL.
    NotNull(bool),
    /// A default expression, or `None` for no default at all.
    Default(Option<String>),
}

impl DraftValue {
    /// Which field this lands on.
    pub fn field(&self) -> ColumnField {
        match self {
            DraftValue::Name(_) => ColumnField::Name,
            DraftValue::Type(_) => ColumnField::Type,
            DraftValue::NotNull(_) => ColumnField::NotNull,
            DraftValue::Default(_) => ColumnField::Default,
        }
    }

    /// Writes this into `draft`, leaving its other three fields alone.
    fn apply(self, draft: &mut ColumnDraft) {
        match self {
            DraftValue::Name(name) => draft.name = name,
            DraftValue::Type(type_sql) => draft.type_sql = type_sql,
            DraftValue::NotNull(not_null) => draft.not_null = not_null,
            DraftValue::Default(default_sql) => draft.default_sql = default_sql,
        }
    }
}

/// Which of the three table-level constraints a new one is.
///
/// Three and not [`ConstraintKind`]'s four: `CHECK` is a predicate the user
/// would have to write, and a field holding one would be a second place where
/// SQL is typed and passed through unread. The three that are here are the
/// three §7.10 names, and they are the ones a table needs in order to have a
/// key and a reference at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewConstraintKind {
    /// `PRIMARY KEY`.
    #[default]
    PrimaryKey,
    /// `UNIQUE`.
    Unique,
    /// `FOREIGN KEY`.
    ForeignKey,
}

impl NewConstraintKind {
    /// The SQL keyword that introduces the clause.
    ///
    /// Untranslated, exactly as `NOT NULL` is: it is what the statement below
    /// the form says, and a localized `PRIMARY KEY` would stop matching it.
    pub fn keyword(self) -> &'static str {
        match self {
            NewConstraintKind::PrimaryKey => "PRIMARY KEY",
            NewConstraintKind::Unique => "UNIQUE",
            NewConstraintKind::ForeignKey => "FOREIGN KEY",
        }
    }

    /// The three, in the order they are offered.
    pub const ALL: [NewConstraintKind; 3] = [
        NewConstraintKind::PrimaryKey,
        NewConstraintKind::Unique,
        NewConstraintKind::ForeignKey,
    ];
}

/// One constraint a table is being created with, or given after the fact.
///
/// The columns are chosen from the columns being defined, and everything on the
/// other side of a foreign key is text the user wrote: the pane has no
/// catalog browser, and §7.10's create path does not want one. Both halves
/// reach the server as they stand, which is the rule a column's type already
/// follows — and what makes it safe is the same thing: the statement is shown
/// in full before any of it runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConstraintDraft {
    /// Which of the three it is.
    pub kind: NewConstraintKind,
    /// The constraint's name, or empty for none.
    ///
    /// Empty is not refused and is not passed on as `Some("")` either: an
    /// unnamed constraint is ordinary — the server names it — and
    /// [`DdlError::NoConstraintName`] is therefore unreachable from here, in
    /// the way [`DdlError::NoChange`] is unreachable from [`StructEdits::plan`].
    pub name: String,
    /// The columns it covers, in the order they were chosen.
    ///
    /// The order is the key's own: `PRIMARY KEY (a, b)` and
    /// `PRIMARY KEY (b, a)` are two different indexes.
    pub columns: Vec<String>,
    /// The table a foreign key points at, as the user wrote it: dotted parts,
    /// `customers` or `app.customers`. Read on no other kind.
    pub references: String,
    /// The columns on the other side, comma-separated.
    ///
    /// Empty means the referenced table's own primary key, which every product
    /// accepts as an omitted list and which stays correct when that key is
    /// later re-ordered.
    pub referenced_columns: String,
    /// A foreign key's `ON DELETE` action, or `None` for the server's default.
    pub on_delete: Option<ReferentialAction>,
    /// Its `ON UPDATE` action, or `None` for the default.
    pub on_update: Option<ReferentialAction>,
}

impl ConstraintDraft {
    /// The draft an edit of `loaded` starts from: everything the catalog said
    /// of it, in the fields the dialog shows. `None` for a check constraint,
    /// which is not one of the three a dialog makes.
    pub fn of(loaded: &LoadedConstraint) -> Option<Self> {
        let kind = match loaded.kind {
            ConstraintKind::PrimaryKey => NewConstraintKind::PrimaryKey,
            ConstraintKind::Unique => NewConstraintKind::Unique,
            ConstraintKind::ForeignKey => NewConstraintKind::ForeignKey,
            ConstraintKind::Check => return None,
        };
        let reference = loaded.reference.clone().unwrap_or_default();
        Some(ConstraintDraft {
            kind,
            name: loaded.name.clone(),
            columns: loaded.columns.clone(),
            references: reference.table.join("."),
            referenced_columns: reference.columns.join(", "),
            on_delete: reference.on_delete,
            on_update: reference.on_update,
        })
    }

    /// This draft as the generator's own record of a table-level constraint.
    fn constraint(&self) -> TableConstraint {
        let columns = self.columns.clone();
        let made = match self.kind {
            NewConstraintKind::PrimaryKey => TableConstraint::primary_key(columns),
            NewConstraintKind::Unique => TableConstraint::unique(columns),
            NewConstraintKind::ForeignKey => TableConstraint::foreign_key_to(
                columns,
                name_parts(&self.references),
                comma_list(&self.referenced_columns),
            )
            .with_actions(self.on_delete, self.on_update),
        };
        match self.name.is_empty() {
            true => made,
            false => made.with_name(self.name.clone()),
        }
    }
}

/// One index a table is being created with, or given after the fact.
///
/// Its columns are chosen from the columns the table will have, as a
/// constraint's are. A name is required, where a constraint's is not, and the
/// generator says so — see [`TableIndex::name`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexDraft {
    /// The index's name, as the field holds it.
    pub name: String,
    /// The columns it covers, in the order they were chosen, which is the
    /// key's own order.
    pub columns: Vec<String>,
    /// Whether it is `UNIQUE`.
    pub unique: bool,
}

impl IndexDraft {
    /// The draft an edit of `loaded` starts from.
    pub fn of(loaded: &LoadedIndex) -> Self {
        IndexDraft {
            name: loaded.name.clone(),
            columns: loaded.columns.clone(),
            unique: loaded.unique,
        }
    }

    /// This draft as the generator's own record of an index.
    fn index(&self) -> TableIndex {
        TableIndex::new(self.name.clone(), self.columns.clone()).with_unique(self.unique)
    }
}

/// One dotted name as its parts.
///
/// A blank field answers no parts at all rather than one empty part, so that
/// the generator's refusal is [`DdlError::NoReferencedTable`] — "no usable
/// name" — which is what a field nobody filled in means. Nothing is trimmed
/// away in the middle: `app..customers` is a name with a hole in it, and
/// saying so is better than guessing which half was meant.
fn name_parts(text: &str) -> Vec<String> {
    if text.trim().is_empty() {
        return Vec::new();
    }
    text.split('.')
        .map(|part| part.trim().to_string())
        .collect()
}

/// One comma-separated list as its members, with the empty ones dropped.
///
/// Unlike [`name_parts`], a trailing comma here is a typing artifact and not a
/// hole: the list is optional in the first place, and refusing one because it
/// ends in a separator would be inventing a rule the server does not have.
fn comma_list(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect()
}

/// Everything staged against one table's structure, and nothing else.
///
/// Deliberately ignorant of the structure itself: it holds indices, drafts and
/// one optional name, and the snapshot they mean anything against is passed in
/// by the caller that has it. That is what keeps this testable in a dozen lines
/// per case, and it is why the same [`StructEdits`] cannot be read against a
/// structure it was not staged against — reloading the catalog is a
/// [`StructEdits::clear`] as well.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StructEdits {
    /// Drafts by index into [`Structure::columns`].
    ///
    /// A [`BTreeMap`] rather than a hash map so that the statements come out in
    /// column order and in the same order twice: a preview the user checked has
    /// to be the batch that runs.
    changed: BTreeMap<usize, ColumnDraft>,
    /// Indices of the columns staged to be dropped. Disjoint from `changed` by
    /// construction — see [`StructEdits::toggle_column_drop`].
    dropped: BTreeSet<usize>,
    /// The columns being added, in the order they were added.
    added: Vec<ColumnDraft>,
    /// Indices into [`Structure::constraints`] of the constraints to drop.
    dropped_constraints: BTreeSet<usize>,
    /// The constraints being added, in the order they were added: clauses of
    /// the `CREATE` on the create path, and `ADD` statements after every
    /// column statement on the alter path.
    added_constraints: Vec<ConstraintDraft>,
    /// Constraints read from the catalog that are being edited, by index into
    /// [`Structure::constraints`]: each one a drop of the old and an add of
    /// the new, since no product alters a constraint in place. Disjoint from
    /// `dropped_constraints`, as a column's draft is from its drop.
    replaced_constraints: BTreeMap<usize, ConstraintDraft>,
    /// Indices into [`Structure::indexes`] of the indexes to drop.
    dropped_indexes: BTreeSet<usize>,
    /// Indexes read from the catalog that are being edited: a drop and a
    /// create each, and disjoint from `dropped_indexes`.
    replaced_indexes: BTreeMap<usize, IndexDraft>,
    /// The indexes being made, in the order they were added: one
    /// `CREATE INDEX` each, after the `CREATE TABLE` or after every column
    /// statement.
    added_indexes: Vec<IndexDraft>,
    /// The order the columns are wanted in, every slot once, or `None` for the
    /// order they are in: the snapshot's, then the added ones.
    ///
    /// Put back to `None` whenever a move makes it that order again, so that
    /// moving a column and moving it back stages nothing.
    order: Option<Vec<ColumnSlot>>,
    /// The table's new bare name, if it is being renamed — or, on the create
    /// path, its name, which is the same field for the same reason: there is
    /// one name being typed and one slot to type it into.
    rename_to: Option<String>,
}

impl StructEdits {
    /// Nothing staged.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an apply would send nothing.
    ///
    /// Answered from what is staged, without the snapshot, so a draft that was
    /// typed over and typed back still counts here while planning to nothing.
    /// The pane's Apply button being enabled for a batch that turns out empty
    /// is the harmless direction of that, and the alternative — a button that
    /// grays itself out while the user is still in the field — is not.
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty()
            && self.dropped.is_empty()
            && self.added.is_empty()
            && self.dropped_constraints.is_empty()
            && self.added_constraints.is_empty()
            && self.replaced_constraints.is_empty()
            && self.dropped_indexes.is_empty()
            && self.added_indexes.is_empty()
            && self.replaced_indexes.is_empty()
            && self.order.is_none()
            && self.rename_to.is_none()
    }

    /// How many things are staged, for the pane's "N pending changes" line.
    ///
    /// One per changed column, added column, dropped column, dropped or added
    /// constraint and dropped or added index, plus one for a new column order
    /// and one for the rename. Not one per statement: a change of
    /// three attributes is one row the user edited and three statements on
    /// PostgreSQL, and the line is about the former. Counted the way
    /// [`StructEdits::is_empty`] is, and with the same caveat.
    pub fn pending_count(&self) -> usize {
        self.changed.len()
            + self.dropped.len()
            + self.added.len()
            + self.dropped_constraints.len()
            + self.added_constraints.len()
            + self.replaced_constraints.len()
            + self.dropped_indexes.len()
            + self.added_indexes.len()
            + self.replaced_indexes.len()
            + usize::from(self.order.is_some())
            + usize::from(self.rename_to.is_some())
    }

    /// Discards everything staged.
    ///
    /// The discard button, and also what a reload runs: a snapshot read again
    /// is a new set of indices, and edits carried across would be pointing at
    /// rows that have moved.
    pub fn clear(&mut self) {
        self.changed.clear();
        self.dropped.clear();
        self.added.clear();
        self.dropped_constraints.clear();
        self.added_constraints.clear();
        self.replaced_constraints.clear();
        self.dropped_indexes.clear();
        self.added_indexes.clear();
        self.replaced_indexes.clear();
        self.order = None;
        self.rename_to = None;
    }

    /// The column's effective current value: what the pane renders.
    ///
    /// The staged draft if there is one, and the snapshot's own values if there
    /// is not, so the fields of an untouched row are pre-filled from the
    /// catalog without anything having been staged to fill them. An index the
    /// structure does not have answers an empty draft rather than panicking —
    /// the pane can ask about a row between a layout and a paint.
    pub fn draft(&self, structure: &Structure, index: usize) -> ColumnDraft {
        if let Some(draft) = self.changed.get(&index) {
            return draft.clone();
        }
        structure
            .columns
            .get(index)
            .map(ColumnDraft::from)
            .unwrap_or_default()
    }

    /// Stages an edit to an existing column.
    ///
    /// On the first touch the draft is taken from the snapshot and then written
    /// into, so a row whose type was retyped still carries its own name and
    /// nullability — which the restating dialects need and would otherwise
    /// silently drop (§7.10).
    ///
    /// Nothing is staged for an index the structure does not have: an edit that
    /// could never reach a statement is not worth keeping, and dropping it here
    /// keeps [`StructEdits::plan`] from having to explain a row that is not
    /// there.
    pub fn set_column(&mut self, structure: &Structure, index: usize, value: DraftValue) {
        if index >= structure.columns.len() {
            return;
        }
        let mut draft = self.draft(structure, index);
        value.apply(&mut draft);
        self.changed.insert(index, draft);
    }

    /// Marks a column to be dropped, or takes the mark off, and says which it
    /// did.
    ///
    /// Marking one **discards whatever was staged against it**: the two cannot
    /// both be meant, and the drop is the later intent. Unmarking does not give
    /// the draft back, for the same reason — there is nothing left that said it
    /// was wanted.
    pub fn toggle_column_drop(&mut self, index: usize) -> bool {
        if self.dropped.remove(&index) {
            return false;
        }
        self.changed.remove(&index);
        self.dropped.insert(index);
        true
    }

    /// Appends an empty column and answers its position in the added list.
    ///
    /// Empty and not pre-filled with a plausible type: a column added with a
    /// type nobody chose is a column added wrong, and the refusal an empty one
    /// earns names the row it came from.
    pub fn add_column(&mut self) -> usize {
        self.added.push(ColumnDraft::default());
        let position = self.added.len() - 1;
        if let Some(order) = &mut self.order {
            order.push(ColumnSlot::Added(position));
        }
        position
    }

    /// Takes an added column back off the list, and says whether there was one.
    ///
    /// The ones after it move up, which is why nothing outside holds a position
    /// across this.
    pub fn remove_added(&mut self, position: usize) -> bool {
        if position >= self.added.len() {
            return false;
        }
        self.added.remove(position);
        if let Some(order) = &mut self.order {
            order.retain(|slot| *slot != ColumnSlot::Added(position));
            for slot in order.iter_mut() {
                if let ColumnSlot::Added(later) = slot
                    && *later > position
                {
                    *later -= 1;
                }
            }
        }
        true
    }

    /// The columns in the order the pane draws them and the batch leaves
    /// them: the staged order, or the snapshot's followed by the added ones.
    ///
    /// Dropped columns keep their place in it — a dropped row is drawn struck
    /// through where it was — and are left out of the plan.
    pub fn column_order(&self, structure: &Structure) -> Vec<ColumnSlot> {
        match &self.order {
            Some(order) => order.clone(),
            None => natural_order(structure, self.added.len()),
        }
    }

    /// The slot a column would trade places with if it were moved, which is
    /// the nearest one that way that is not being dropped; `None` at the end
    /// of the table, and for a dropped column, which goes nowhere.
    fn neighbour(&self, structure: &Structure, slot: ColumnSlot, toward: Toward) -> Option<usize> {
        let order = self.column_order(structure);
        let at = order.iter().position(|held| *held == slot)?;
        if self.is_slot_dropped(slot) {
            return None;
        }
        let kept = |index: &usize| !self.is_slot_dropped(order[*index]);
        match toward {
            Toward::Front => (0..at).rev().find(kept),
            Toward::Back => (at + 1..order.len()).find(kept),
        }
    }

    /// Whether a column can be moved one place `toward` either end.
    pub fn can_move(&self, structure: &Structure, slot: ColumnSlot, toward: Toward) -> bool {
        self.neighbour(structure, slot, toward).is_some()
    }

    /// Moves a column one place `toward` either end, trading places with the
    /// nearest column that is not being dropped, and says whether it moved. A
    /// dropped column in between stays where it is drawn.
    ///
    /// The order goes back to `None` when the move makes it the table's own
    /// again. Nothing here asks whether the product can move a column: on the
    /// create path every product can, since the order is just the order of
    /// the `CREATE TABLE`, and on the alter path the generator refuses by
    /// name a product that cannot.
    pub fn move_column(&mut self, structure: &Structure, slot: ColumnSlot, toward: Toward) -> bool {
        let Some(other) = self.neighbour(structure, slot, toward) else {
            return false;
        };
        let mut order = self.column_order(structure);
        let Some(at) = order.iter().position(|held| *held == slot) else {
            return false;
        };
        order.swap(at, other);
        self.order = (order != natural_order(structure, self.added.len())).then_some(order);
        true
    }

    /// Whether the column in `slot` is staged to be dropped.
    fn is_slot_dropped(&self, slot: ColumnSlot) -> bool {
        matches!(slot, ColumnSlot::Existing(index) if self.dropped.contains(&index))
    }

    /// The positions of the added columns, in the order the pane draws them.
    fn added_in_order(&self, structure: &Structure) -> Vec<usize> {
        self.column_order(structure)
            .into_iter()
            .filter_map(|slot| match slot {
                ColumnSlot::Added(position) if position < self.added.len() => Some(position),
                _ => None,
            })
            .collect()
    }

    /// Stages an edit to an added column.
    ///
    /// No snapshot to start from, so nothing is copied and every field is the
    /// user's from the beginning. A position past the end is ignored, as in
    /// [`StructEdits::set_column`].
    pub fn set_added(&mut self, position: usize, value: DraftValue) {
        if let Some(draft) = self.added.get_mut(position) {
            value.apply(draft);
        }
    }

    /// Marks a constraint to be dropped, or takes the mark off, and says which
    /// it did.
    ///
    /// Marking one discards an edit staged against it, as a column's drop
    /// discards its draft: the drop is the later intent.
    pub fn toggle_constraint_drop(&mut self, index: usize) -> bool {
        if self.dropped_constraints.remove(&index) {
            return false;
        }
        self.replaced_constraints.remove(&index);
        self.dropped_constraints.insert(index);
        true
    }

    /// The constraint as the pane shows it and an edit starts from: the edit
    /// staged against it, or what the catalog read. `None` for an index the
    /// structure does not have, and for a check constraint.
    pub fn constraint_draft(&self, structure: &Structure, index: usize) -> Option<ConstraintDraft> {
        if let Some(draft) = self.replaced_constraints.get(&index) {
            return Some(draft.clone());
        }
        structure
            .constraints
            .get(index)
            .and_then(ConstraintDraft::of)
    }

    /// Stages an edit of a constraint the catalog reported — a drop of it and
    /// an add of `draft` — or takes the edit back when `draft` is what was
    /// read. An edit takes a drop mark off: the edit is the later intent.
    pub fn replace_constraint(
        &mut self,
        structure: &Structure,
        index: usize,
        draft: ConstraintDraft,
    ) {
        let Some(loaded) = structure.constraints.get(index) else {
            return;
        };
        self.dropped_constraints.remove(&index);
        if ConstraintDraft::of(loaded).as_ref() == Some(&draft) {
            self.replaced_constraints.remove(&index);
        } else {
            self.replaced_constraints.insert(index, draft);
        }
    }

    /// Whether an edit is staged against a constraint the catalog reported.
    pub fn is_constraint_replaced(&self, index: usize) -> bool {
        self.replaced_constraints.contains_key(&index)
    }

    /// Puts `draft` in place of a constraint being added. A position past the
    /// end is ignored, as in [`StructEdits::set_added`].
    pub fn set_added_constraint(&mut self, position: usize, draft: ConstraintDraft) {
        if let Some(held) = self.added_constraints.get_mut(position) {
            *held = draft;
        }
    }

    /// Appends a constraint to add, and answers its position.
    ///
    /// Whole rather than a field at a time, which is why there is no
    /// `set_added_constraint` beside [`StructEdits::set_added`]: a constraint
    /// is a kind, a name, a column list and — on one of the three kinds — two
    /// text fields, and it is filled in on a form and added when it is
    /// finished. What is *not* checked here is whether it says anything usable:
    /// a key over no columns is [`DdlError::NoConstraintColumns`], which names
    /// the constraint and is the generator's to say.
    pub fn add_constraint(&mut self, draft: ConstraintDraft) -> usize {
        self.added_constraints.push(draft);
        self.added_constraints.len() - 1
    }

    /// Takes an added constraint back off the list, and says whether there was
    /// one.
    ///
    /// The ones after it move up, as in [`StructEdits::remove_added`].
    pub fn remove_added_constraint(&mut self, position: usize) -> bool {
        if position >= self.added_constraints.len() {
            return false;
        }
        self.added_constraints.remove(position);
        true
    }

    /// The constraints being added, in the order the pane draws them.
    pub fn added_constraints(&self) -> &[ConstraintDraft] {
        &self.added_constraints
    }

    /// Marks an index to be dropped, or takes the mark off, and says which it
    /// did.
    ///
    /// Marking one discards an edit staged against it.
    pub fn toggle_index_drop(&mut self, index: usize) -> bool {
        if self.dropped_indexes.remove(&index) {
            return false;
        }
        self.replaced_indexes.remove(&index);
        self.dropped_indexes.insert(index);
        true
    }

    /// The index as the pane shows it and an edit starts from.
    pub fn index_draft(&self, structure: &Structure, index: usize) -> Option<IndexDraft> {
        if let Some(draft) = self.replaced_indexes.get(&index) {
            return Some(draft.clone());
        }
        structure.indexes.get(index).map(IndexDraft::of)
    }

    /// Stages an edit of an index the catalog reported — a drop and a create
    /// — or takes it back when `draft` is what was read.
    pub fn replace_index(&mut self, structure: &Structure, index: usize, draft: IndexDraft) {
        let Some(loaded) = structure.indexes.get(index) else {
            return;
        };
        self.dropped_indexes.remove(&index);
        if IndexDraft::of(loaded) == draft {
            self.replaced_indexes.remove(&index);
        } else {
            self.replaced_indexes.insert(index, draft);
        }
    }

    /// Whether an edit is staged against an index the catalog reported.
    pub fn is_index_replaced(&self, index: usize) -> bool {
        self.replaced_indexes.contains_key(&index)
    }

    /// Puts `draft` in place of an index being added.
    pub fn set_added_index(&mut self, position: usize, draft: IndexDraft) {
        if let Some(held) = self.added_indexes.get_mut(position) {
            *held = draft;
        }
    }

    /// Appends an index to make, and answers its position.
    ///
    /// Whole, as a constraint is added, and for the same reason: it is filled
    /// in on a form and added when it is finished. A name left empty or no
    /// column chosen is the generator's to refuse, in a sentence that says
    /// which.
    pub fn add_index(&mut self, draft: IndexDraft) -> usize {
        self.added_indexes.push(draft);
        self.added_indexes.len() - 1
    }

    /// Takes an added index back off the list, and says whether there was
    /// one. The ones after it move up.
    pub fn remove_added_index(&mut self, position: usize) -> bool {
        if position >= self.added_indexes.len() {
            return false;
        }
        self.added_indexes.remove(position);
        true
    }

    /// The indexes being made, in the order the pane draws them.
    pub fn added_indexes(&self) -> &[IndexDraft] {
        &self.added_indexes
    }

    /// Whether an index is staged to be dropped.
    pub fn is_index_dropped(&self, index: usize) -> bool {
        self.dropped_indexes.contains(&index)
    }

    /// Sets the table's new **bare** name, or `None` to leave it alone.
    ///
    /// Bare because that is what every product takes: a rename moves a table
    /// within its schema, and none of them accepts a qualified target.
    pub fn set_rename(&mut self, rename_to: Option<String>) {
        self.rename_to = rename_to;
    }

    /// Whether a column is staged to be dropped.
    pub fn is_column_dropped(&self, index: usize) -> bool {
        self.dropped.contains(&index)
    }

    /// Whether a draft is staged against a column.
    ///
    /// What marks the row the user has typed in. A draft that walked back to
    /// the snapshot still reads as changed here and still plans to nothing; see
    /// the [module documentation](self).
    pub fn is_column_changed(&self, index: usize) -> bool {
        self.changed.contains_key(&index)
    }

    /// Whether a constraint is staged to be dropped.
    pub fn is_constraint_dropped(&self, index: usize) -> bool {
        self.dropped_constraints.contains(&index)
    }

    /// The columns being added, in the order the pane draws them.
    pub fn added(&self) -> &[ColumnDraft] {
        &self.added
    }

    /// The table's new name, if it is being renamed.
    pub fn rename_to(&self) -> Option<&str> {
        self.rename_to.as_deref()
    }

    /// Turns everything staged against `structure` into the statements that
    /// apply it.
    ///
    /// The four refusals this makes on its own are the ones that can name a row
    /// the user can go and look at; everything else is the generator's
    /// judgment, wrapped in [`PlanError::Ddl`] and shown as it stands. See the
    /// [module documentation](self) for both, and for why a change equal to the
    /// snapshot is dropped rather than refused.
    pub fn plan(&self, structure: &Structure, dialect: &Dialect) -> Result<Vec<String>, PlanError> {
        let mut alter = TableAlter::new(structure.table.iter().cloned());

        // A constraint naming a column blocks that column's drop, so these go
        // first — which is `plan_alter`'s own order, and all this has to do is
        // fill the fields in.
        // An edited constraint or index is the old one dropped here and the new
        // one made with the others, after every column statement.
        let dropped_constraints = self
            .dropped_constraints
            .iter()
            .chain(self.replaced_constraints.keys())
            .collect::<BTreeSet<_>>();
        for index in dropped_constraints {
            let Some(constraint) = structure.constraints.get(*index) else {
                continue;
            };
            alter.drop_constraints.push(ConstraintDrop {
                kind: constraint.kind,
                name: constraint.name.clone(),
            });
        }
        let dropped_indexes = self
            .dropped_indexes
            .iter()
            .chain(self.replaced_indexes.keys())
            .collect::<BTreeSet<_>>();
        for index in dropped_indexes {
            let Some(loaded) = structure.indexes.get(*index) else {
                continue;
            };
            alter.drop_indexes.push(loaded.name.clone());
        }

        // In the order they are drawn, so that a batch that only orders the
        // added columns among themselves needs no move to do it.
        let added = self.added_in_order(structure);
        for (position, draft) in added.iter().map(|at| &self.added[*at]).enumerate() {
            if draft.name.is_empty() {
                return Err(PlanError::AddedHasNoName { position });
            }
            if draft.type_sql.is_empty() {
                return Err(PlanError::AddedHasNoType { position });
            }
            alter.adds.push(draft.def());
        }

        for (index, draft) in &self.changed {
            // A column that is going does not also get a new type. The two are
            // disjoint as `toggle_column_drop` keeps them, and this is the
            // second half of that promise rather than a second rule.
            if self.dropped.contains(index) {
                continue;
            }
            let Some(column) = structure.columns.get(*index) else {
                continue;
            };
            if draft.name.is_empty() {
                return Err(PlanError::ColumnHasNoName {
                    column: column.name.clone(),
                });
            }
            let change = ColumnChange {
                from: column.def(),
                to: draft.def(),
            };
            // Typed over and typed back. Dropping it here is what keeps
            // `DdlError::NoChange` out of reach.
            if change.from == change.to {
                continue;
            }
            // A restatement made without the server's own clause would take
            // off the column what the four fields do not hold, and say nothing.
            if column.definition.is_none() && restates_column(&change, dialect) {
                return Err(PlanError::NoServerDefinition {
                    column: column.name.clone(),
                });
            }
            alter.changes.push(change);
        }

        for index in &self.dropped {
            let Some(column) = structure.columns.get(*index) else {
                continue;
            };
            alter.drops.push(column.name.clone());
        }

        if self.order.is_some() {
            alter.order = Some(self.column_moves(structure, &added));
        }

        // After every column statement, which is the generator's order: a key
        // and an index want their columns in their final shape, and name them
        // that way.
        alter.add_indexes = self
            .replaced_indexes
            .values()
            .chain(&self.added_indexes)
            .map(IndexDraft::index)
            .collect();
        alter.add_constraints = self
            .replaced_constraints
            .values()
            .chain(&self.added_constraints)
            .map(ConstraintDraft::constraint)
            .collect();

        if let Some(new_name) = &self.rename_to {
            if new_name.is_empty() {
                return Err(PlanError::NoNewName);
            }
            // A table renamed to the name it already has is not a rename, for
            // the reason a column retyped to its own type is not a change: the
            // field was pre-filled from the catalog, and leaving it alone is
            // the commonest thing to do with it.
            if structure.table.last() != Some(new_name) {
                alter.rename_to = Some(new_name.clone());
            }
        }

        // Every identifier from here on is `rudbman-sql`'s to spell; none is
        // written above.
        plan_alter(&alter, dialect).map_err(PlanError::Ddl)
    }

    /// Turns everything staged against an **empty** `structure` into the
    /// `CREATE TABLE` that makes it.
    ///
    /// [`StructEdits::plan`]'s sibling rather than a mode of it, exactly as
    /// [`plan_create`] is [`plan_alter`]'s: an alter is a batch of amendments
    /// to something that exists and has to be ordered against itself, and a
    /// create is one sentence. `structure.table` is the catalog and schema
    /// the table goes in, and the name staged through
    /// [`StructEdits::set_rename`] is appended to it — the one field, used for
    /// the one name there is on this path.
    ///
    /// The two refusals it makes before the generator are the two that can
    /// name a row: an added column with no name and one with no type. The name
    /// is checked after them so that a mistake the user can go and look at is
    /// reported ahead of a field they have not reached yet — see
    /// [`PlanError::is_unfinished`].
    pub fn plan_create(
        &self,
        structure: &Structure,
        dialect: &Dialect,
    ) -> Result<Vec<String>, PlanError> {
        let mut columns = Vec::with_capacity(self.added.len());
        let added = self.added_in_order(structure);
        for (position, draft) in added.iter().map(|at| &self.added[*at]).enumerate() {
            if draft.name.is_empty() {
                return Err(PlanError::AddedHasNoName { position });
            }
            if draft.type_sql.is_empty() {
                return Err(PlanError::AddedHasNoType { position });
            }
            columns.push(draft.def());
        }

        let Some(name) = self.rename_to.as_deref().filter(|name| !name.is_empty()) else {
            return Err(PlanError::NoTableName);
        };

        let mut create = TableCreate::new(
            structure
                .table
                .iter()
                .cloned()
                .chain(std::iter::once(name.to_string())),
        );
        create.columns = columns;
        create.constraints = self
            .added_constraints
            .iter()
            .map(ConstraintDraft::constraint)
            .collect();
        create.indexes = self.added_indexes.iter().map(IndexDraft::index).collect();

        plan_create(&create, dialect).map_err(PlanError::Ddl)
    }
}

impl StructEdits {
    /// The column order a batch leaves and the one wanted, for the generator.
    ///
    /// `current` is what the other statements leave: the snapshot's columns
    /// in their order, without the dropped ones and by their new names, then
    /// the added ones in `added`'s order, which is the order they are written
    /// in. `wanted` is the staged order without the dropped ones, each column
    /// by its final definition — and a snapshot column the batch does not
    /// otherwise change by the server's own clause as well, which is what the
    /// MySQL family restates to move it.
    fn column_moves(&self, structure: &Structure, added: &[usize]) -> ColumnOrder {
        let kept =
            |index: &usize| *index < structure.columns.len() && !self.dropped.contains(index);
        let mut current: Vec<String> = (0..structure.columns.len())
            .filter(kept)
            .map(|index| self.draft(structure, index).name)
            .collect();
        current.extend(added.iter().map(|at| self.added[*at].name.clone()));

        let wanted = self
            .column_order(structure)
            .into_iter()
            .filter_map(|slot| match slot {
                ColumnSlot::Existing(index) if kept(&index) => {
                    let draft = self.draft(structure, index);
                    let column = &structure.columns[index];
                    let moved = MovedColumn::new(draft.def());
                    // The server's text is the column only while nothing in
                    // the batch has changed it.
                    Some(match &column.definition {
                        Some(definition) if draft == ColumnDraft::from(column) => {
                            moved.with_definition(definition.clone())
                        }
                        _ => moved,
                    })
                }
                ColumnSlot::Added(position) => self
                    .added
                    .get(position)
                    .map(|draft| MovedColumn::new(draft.def())),
                ColumnSlot::Existing(_) => None,
            })
            .collect();
        ColumnOrder { current, wanted }
    }
}

/// The order a table's columns are in before anything moves them: the
/// snapshot's, then the `added` ones.
fn natural_order(structure: &Structure, added: usize) -> Vec<ColumnSlot> {
    (0..structure.columns.len())
        .map(ColumnSlot::Existing)
        .chain((0..added).map(ColumnSlot::Added))
        .collect()
}

impl LoadedColumn {
    /// This column as the generator's own record of one.
    fn def(&self) -> ColumnDef {
        ColumnDef {
            name: self.name.clone(),
            type_sql: self.type_sql.clone(),
            not_null: self.not_null,
            default_sql: self.default_sql.clone(),
            extra_sql: self.extra_sql.clone(),
        }
    }
}

impl ColumnDraft {
    /// This draft as the generator's own record of a column.
    fn def(&self) -> ColumnDef {
        ColumnDef {
            name: self.name.clone(),
            type_sql: self.type_sql.clone(),
            not_null: self.not_null,
            default_sql: self.default_sql.clone(),
            extra_sql: self.extra_sql.clone(),
        }
    }
}

/// Why a staged structure could not be turned into statements.
///
/// All but the last are about one row the user can go and look at, and each
/// carries what points at it. The last is `rudbman-sql`'s own refusal, kept
/// whole: [`DdlError::Unsupported`] already names the product and the reason it
/// cannot do this, which is more than anything written here would have said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// A column being added has no name.
    AddedHasNoName {
        /// Its place among the added columns as the pane draws them, which is
        /// the row to point at — it has no name to be pointed at by.
        position: usize,
    },
    /// A column being added has no type, and a column cannot be added without
    /// one on any product.
    AddedHasNoType {
        /// Its position in the added list.
        position: usize,
    },
    /// An existing column's name has been emptied.
    ColumnHasNoName {
        /// The name the catalog gave it, which is what the row still reads as
        /// everywhere but the field that was cleared.
        column: String,
    },
    /// The table's new name is the empty string.
    NoNewName,
    /// An existing column would be restated — the MySQL family's way to
    /// retype or rename one — and its clause could not be read from the
    /// server, so the restatement would drop what the pane does not show: an
    /// `AUTO_INCREMENT`, a comment, a character set.
    NoServerDefinition {
        /// The column, by the name the catalog gave it.
        column: String,
    },
    /// A table being created has not been given a name.
    ///
    /// Separate from [`PlanError::NoNewName`] because it is a different
    /// question: there a field pre-filled from the catalog was cleared, and
    /// here a field that started empty has not been filled in yet. Only the
    /// second is [`PlanError::is_unfinished`].
    NoTableName,
    /// `rudbman-sql` refused the alter.
    Ddl(DdlError),
}

impl PlanError {
    /// Whether this refusal says only that a table being created is not
    /// finished yet.
    ///
    /// Two shapes, and both of them describe a pane that has just been opened:
    /// no name typed, and no column added. Neither is a mistake somebody made —
    /// they are the state everybody starts in — so a surface showing them
    /// beside the statements would be telling the user off for not having
    /// finished typing. Every other refusal names a row that can be gone and
    /// looked at, and those are shown as they arise.
    ///
    /// Nothing on the alter path answers `true`: [`PlanError::NoTableName`] is
    /// raised only by [`StructEdits::plan_create`], and a
    /// [`DdlError::NoColumns`] can only come out of `plan_create` too.
    pub fn is_unfinished(&self) -> bool {
        matches!(
            self,
            PlanError::NoTableName | PlanError::Ddl(DdlError::NoColumns)
        )
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // One-based, because the number is read by a person counting rows
            // down a pane and not by anything that indexes with it.
            PlanError::AddedHasNoName { position } => {
                write!(f, "added column #{} has no name", position + 1)
            }
            PlanError::AddedHasNoType { position } => write!(
                f,
                "added column #{} has no type, and a column cannot be added without one",
                position + 1
            ),
            PlanError::ColumnHasNoName { column } => {
                write!(f, "column `{column}` has been left without a name")
            }
            PlanError::NoNewName => f.write_str("the table's new name is empty"),
            PlanError::NoServerDefinition { column } => write!(
                f,
                "column `{column}` cannot be changed this way: the product restates the whole \
                 column to do it, and its definition could not be read from the server, so \
                 what this pane does not show would be lost"
            ),
            PlanError::NoTableName => {
                f.write_str("the table being created has not been given a name")
            }
            PlanError::Ddl(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PlanError {}

#[cfg(test)]
mod tests {
    use rudbman_sql::Unsupported;

    use super::*;

    /// `app.orders(id, qty, note, legacy)` with a primary key and a foreign
    /// key.
    ///
    /// Every name is lower case and unreserved, so PostgreSQL quotes none of
    /// them and the expected statements below read as SQL rather than as a
    /// quoting test — which `rudbman-sql` has its own.
    fn structure() -> Structure {
        Structure {
            table: vec!["app".to_string(), "orders".to_string()],
            columns: vec![
                LoadedColumn {
                    name: "id".to_string(),
                    type_sql: "integer".to_string(),
                    not_null: true,
                    default_sql: None,
                    extra_sql: None,
                    definition: None,
                },
                LoadedColumn {
                    name: "qty".to_string(),
                    type_sql: "integer".to_string(),
                    not_null: false,
                    default_sql: Some("0".to_string()),
                    extra_sql: None,
                    definition: None,
                },
                LoadedColumn {
                    name: "note".to_string(),
                    type_sql: "varchar(80)".to_string(),
                    not_null: false,
                    default_sql: None,
                    extra_sql: None,
                    definition: None,
                },
                LoadedColumn {
                    name: "legacy".to_string(),
                    type_sql: "integer".to_string(),
                    not_null: false,
                    default_sql: None,
                    extra_sql: None,
                    definition: None,
                },
            ],
            constraints: vec![
                LoadedConstraint {
                    kind: ConstraintKind::PrimaryKey,
                    name: "orders_pk".to_string(),
                    columns: vec!["id".to_string()],
                    reference: None,
                },
                LoadedConstraint {
                    kind: ConstraintKind::ForeignKey,
                    name: "orders_note_fk".to_string(),
                    columns: vec!["note".to_string()],
                    reference: None,
                },
            ],
            indexes: vec![
                LoadedIndex {
                    name: "orders_by_note".to_string(),
                    columns: vec!["note".to_string(), "id".to_string()],
                    unique: false,
                },
                LoadedIndex {
                    name: "orders_one_qty".to_string(),
                    columns: vec!["qty".to_string()],
                    unique: true,
                },
            ],
        }
    }

    /// `structure` as it reads on the MySQL family: every column with a clause
    /// of the server's own, made up here from its fields.
    fn read_back(mut structure: Structure) -> Structure {
        for column in &mut structure.columns {
            column.definition = Some(format!("`{}` {}", column.name, column.type_sql));
        }
        structure
    }

    /// The statements on `dialect`, or a panic carrying the refusal.
    fn sql_on(edits: &StructEdits, structure: &Structure, dialect: &Dialect) -> Vec<String> {
        edits
            .plan(structure, dialect)
            .unwrap_or_else(|error| panic!("{error}"))
    }

    /// The statements, or a panic carrying the refusal.
    fn sql(edits: &StructEdits, structure: &Structure) -> Vec<String> {
        edits
            .plan(structure, &Dialect::POSTGRES)
            .unwrap_or_else(|e| panic!("the edits should plan: {e}"))
    }

    /// An untouched row reads the catalog's own values, and the first edit to
    /// it keeps the three fields it did not touch.
    #[test]
    fn a_draft_starts_from_the_snapshot_and_keeps_the_rest_of_it() {
        let structure = structure();
        let mut edits = StructEdits::new();

        assert_eq!(
            edits.draft(&structure, 1),
            ColumnDraft {
                name: "qty".to_string(),
                type_sql: "integer".to_string(),
                not_null: false,
                default_sql: Some("0".to_string()),
                extra_sql: None,
            },
            "nothing staged reads through to the snapshot"
        );
        assert!(!edits.is_column_changed(1));

        edits.set_column(&structure, 1, DraftValue::Type("bigint".to_string()));
        assert_eq!(
            edits.draft(&structure, 1),
            ColumnDraft {
                name: "qty".to_string(),
                type_sql: "bigint".to_string(),
                not_null: false,
                default_sql: Some("0".to_string()),
                extra_sql: None,
            },
            "the untouched fields came from the snapshot"
        );
        assert!(edits.is_column_changed(1));
        assert!(!edits.is_column_changed(0), "and only that column");
    }

    /// NULL-the-absence and the empty string stay two things: dropping a
    /// default and setting one to `''` are different statements.
    #[test]
    fn a_default_can_be_dropped_or_set_to_nothing() {
        let structure = structure();
        let mut edits = StructEdits::new();

        edits.set_column(&structure, 1, DraftValue::Default(None));
        assert_eq!(
            sql(&edits, &structure),
            ["ALTER TABLE app.orders ALTER COLUMN qty DROP DEFAULT"]
        );

        edits.set_column(&structure, 1, DraftValue::Default(Some("''".to_string())));
        assert_eq!(
            sql(&edits, &structure),
            ["ALTER TABLE app.orders ALTER COLUMN qty SET DEFAULT ''"]
        );

        // And the field an edit lands on is answerable from the value itself.
        assert_eq!(DraftValue::Default(None).field(), ColumnField::Default);
        assert_eq!(DraftValue::Name("x".to_string()).field(), ColumnField::Name);
        assert_eq!(DraftValue::Type("x".to_string()).field(), ColumnField::Type);
        assert_eq!(DraftValue::NotNull(true).field(), ColumnField::NotNull);
    }

    /// A field typed over and typed back plans nothing, on every field there
    /// is — so `DdlError::NoChange` is unreachable from here.
    #[test]
    fn a_draft_equal_to_the_snapshot_is_not_a_change() {
        let structure = structure();
        let mut edits = StructEdits::new();

        edits.set_column(&structure, 1, DraftValue::Type("bigint".to_string()));
        edits.set_column(&structure, 1, DraftValue::Type("integer".to_string()));
        edits.set_column(&structure, 1, DraftValue::NotNull(true));
        edits.set_column(&structure, 1, DraftValue::NotNull(false));
        edits.set_column(&structure, 1, DraftValue::Default(None));
        edits.set_column(&structure, 1, DraftValue::Default(Some("0".to_string())));
        edits.set_column(&structure, 1, DraftValue::Name("quantity".to_string()));
        edits.set_column(&structure, 1, DraftValue::Name("qty".to_string()));

        assert!(
            edits.is_column_changed(1),
            "the row was typed in, and the pane marks it"
        );
        assert!(!edits.is_empty());
        assert_eq!(edits.pending_count(), 1);
        assert_eq!(
            edits.plan(&structure, &Dialect::POSTGRES),
            Ok(Vec::new()),
            "but it says nothing the catalog does not already"
        );
    }

    /// A dropped column contributes a drop and never also a change, and the
    /// mark takes the staged draft with it.
    #[test]
    fn a_dropped_column_contributes_a_drop_and_nothing_else() {
        let structure = structure();
        let mut edits = StructEdits::new();
        edits.set_column(&structure, 2, DraftValue::Type("text".to_string()));
        assert!(edits.is_column_changed(2));

        assert!(edits.toggle_column_drop(2), "marked");
        assert!(edits.is_column_dropped(2));
        assert!(!edits.is_column_changed(2), "the draft went with it");
        assert_eq!(edits.pending_count(), 1);
        assert_eq!(
            sql(&edits, &structure),
            ["ALTER TABLE app.orders DROP COLUMN note"]
        );

        // Unmarking does not give the draft back: nothing is left that said it
        // was wanted.
        assert!(!edits.toggle_column_drop(2), "unmarked");
        assert!(!edits.is_column_dropped(2));
        assert!(!edits.is_column_changed(2));
        assert!(edits.is_empty());
    }

    /// The five groups come out in the generator's order, and the changes and
    /// drops inside them in column order however they were staged.
    #[test]
    fn the_plan_is_ordered_by_group_and_then_by_column() {
        let structure = structure();
        let mut edits = StructEdits::new();
        edits.set_rename(Some("order_lines".to_string()));
        edits.toggle_column_drop(3);
        edits.toggle_column_drop(2);
        edits.set_column(&structure, 1, DraftValue::Type("bigint".to_string()));
        edits.set_column(&structure, 0, DraftValue::NotNull(false));
        let added = edits.add_column();
        edits.set_added(added, DraftValue::Name("memo".to_string()));
        edits.set_added(added, DraftValue::Type("text".to_string()));
        edits.toggle_constraint_drop(0);

        assert_eq!(
            sql(&edits, &structure),
            [
                "ALTER TABLE app.orders DROP CONSTRAINT orders_pk",
                "ALTER TABLE app.orders ADD COLUMN memo text",
                "ALTER TABLE app.orders ALTER COLUMN id DROP NOT NULL",
                "ALTER TABLE app.orders ALTER COLUMN qty SET DATA TYPE bigint",
                "ALTER TABLE app.orders DROP COLUMN note",
                "ALTER TABLE app.orders DROP COLUMN legacy",
                "ALTER TABLE app.orders RENAME TO order_lines",
            ]
        );
        assert_eq!(edits.pending_count(), 7);
    }

    /// A constraint is dropped by its kind and its name, and which of the two
    /// spellings that is remains the generator's business.
    #[test]
    fn a_dropped_constraint_carries_its_kind() {
        let structure = structure();
        let mut edits = StructEdits::new();
        assert!(edits.toggle_constraint_drop(1));
        assert!(edits.is_constraint_dropped(1));
        assert!(!edits.is_constraint_dropped(0));

        assert_eq!(
            sql(&edits, &structure),
            ["ALTER TABLE app.orders DROP CONSTRAINT orders_note_fk"]
        );
        // MySQL has no generic form, which is the whole reason the kind is
        // carried rather than looked up.
        assert_eq!(
            edits.plan(&structure, &Dialect::MYSQL),
            Ok(vec![
                "ALTER TABLE app.orders DROP FOREIGN KEY orders_note_fk".to_string()
            ])
        );

        assert!(!edits.toggle_constraint_drop(1));
        assert!(edits.is_empty());
    }

    /// An added column is the user's from the first field, and can be taken
    /// back off the list.
    #[test]
    fn an_added_column_is_typed_from_nothing() {
        let structure = structure();
        let mut edits = StructEdits::new();
        let first = edits.add_column();
        let second = edits.add_column();
        assert_eq!((first, second), (0, 1));

        edits.set_added(first, DraftValue::Name("memo".to_string()));
        edits.set_added(first, DraftValue::Type("text".to_string()));
        edits.set_added(second, DraftValue::Name("ts".to_string()));
        edits.set_added(second, DraftValue::Type("timestamp".to_string()));
        edits.set_added(second, DraftValue::NotNull(true));
        edits.set_added(second, DraftValue::Default(Some("now()".to_string())));

        assert_eq!(edits.added().len(), 2);
        assert_eq!(
            edits.added()[1],
            ColumnDraft {
                name: "ts".to_string(),
                type_sql: "timestamp".to_string(),
                not_null: true,
                default_sql: Some("now()".to_string()),
                extra_sql: None,
            }
        );
        assert_eq!(
            sql(&edits, &structure),
            [
                "ALTER TABLE app.orders ADD COLUMN memo text",
                "ALTER TABLE app.orders ADD COLUMN ts timestamp NOT NULL DEFAULT now()",
            ]
        );

        assert!(edits.remove_added(0));
        assert_eq!(edits.added().len(), 1);
        assert_eq!(
            sql(&edits, &structure),
            ["ALTER TABLE app.orders ADD COLUMN ts timestamp NOT NULL DEFAULT now()"]
        );
        assert!(!edits.remove_added(9), "past the end takes nothing");
    }

    /// The four refusals this module makes on its own, each naming the row it
    /// came from and each made before any SQL exists.
    #[test]
    fn a_refusal_names_the_row_it_came_from() {
        let structure = structure();

        let mut nameless = StructEdits::new();
        nameless.add_column();
        let added = nameless.add_column();
        nameless.set_added(added, DraftValue::Type("text".to_string()));
        assert_eq!(
            nameless.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::AddedHasNoName { position: 0 })
        );
        // One-based in the message, and zero-based in the value.
        assert!(
            PlanError::AddedHasNoName { position: 1 }
                .to_string()
                .contains("#2")
        );

        let mut typeless = StructEdits::new();
        let added = typeless.add_column();
        typeless.set_added(added, DraftValue::Name("memo".to_string()));
        assert_eq!(
            typeless.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::AddedHasNoType { position: 0 })
        );

        let mut emptied = StructEdits::new();
        emptied.set_column(&structure, 2, DraftValue::Name(String::new()));
        assert_eq!(
            emptied.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::ColumnHasNoName {
                column: "note".to_string()
            }),
            "named by what the catalog still calls it"
        );
        assert!(
            emptied
                .plan(&structure, &Dialect::POSTGRES)
                .unwrap_err()
                .to_string()
                .contains("note")
        );

        let mut renamed = StructEdits::new();
        renamed.set_rename(Some(String::new()));
        assert_eq!(
            renamed.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::NoNewName)
        );
    }

    /// A rename to the name the table already has is not a rename — the field
    /// is pre-filled from the catalog, and leaving it alone is the commonest
    /// thing to do with it.
    #[test]
    fn a_rename_to_the_current_name_is_not_a_rename() {
        let structure = structure();
        let mut edits = StructEdits::new();

        edits.set_rename(Some("orders".to_string()));
        assert_eq!(edits.rename_to(), Some("orders"));
        assert!(!edits.is_empty(), "the field is still filled in");
        assert_eq!(edits.plan(&structure, &Dialect::POSTGRES), Ok(Vec::new()));

        // The schema is not what a rename compares against: only the bare name.
        edits.set_rename(Some("app".to_string()));
        assert_eq!(
            sql(&edits, &structure),
            ["ALTER TABLE app.orders RENAME TO app"]
        );

        edits.set_rename(None);
        assert_eq!(edits.rename_to(), None);
        assert!(edits.is_empty());
    }

    /// What the generator refuses arrives whole, so the pane can show the line
    /// that names the product and the reason.
    #[test]
    fn the_generators_refusal_is_wrapped_and_not_swallowed() {
        let structure = structure();
        let mut edits = StructEdits::new();
        edits.set_column(&structure, 1, DraftValue::Type("bigint".to_string()));

        let error = edits
            .plan(&structure, &Dialect::SQLITE)
            .expect_err("SQLite has no ALTER for a column's type");
        assert_eq!(
            error,
            PlanError::Ddl(DdlError::Unsupported {
                dialect: Dialect::SQLITE,
                what: Unsupported::ColumnType,
                column: Some("qty".to_string()),
            })
        );
        // And `Display` delegates, rather than saying "the generator refused".
        assert_eq!(
            error.to_string(),
            DdlError::Unsupported {
                dialect: Dialect::SQLITE,
                what: Unsupported::ColumnType,
                column: Some("qty".to_string()),
            }
            .to_string()
        );
        assert!(error.to_string().contains("SQLite"));
    }

    /// A type emptied on an existing column is not one of this module's four
    /// refusals: the generator already knows which statements have to restate a
    /// type, and its answer names the column.
    #[test]
    fn an_emptied_type_is_left_to_the_generator() {
        // Read as the pane reads a MySQL table, with each column's own clause.
        let structure = read_back(structure());
        let mut edits = StructEdits::new();
        edits.set_column(&structure, 1, DraftValue::Type(String::new()));

        for dialect in [Dialect::POSTGRES, Dialect::MYSQL] {
            assert_eq!(
                edits.plan(&structure, &dialect),
                Err(PlanError::Ddl(DdlError::NoTypeSql {
                    column: "qty".to_string()
                })),
                "{}",
                dialect.name()
            );
        }

        // A type left alone is not a type change, so a column whose *other*
        // fields were touched plans on the dialects that restate nothing.
        let mut untyped = structure.clone();
        untyped.columns[1].type_sql = String::new();
        let mut edits = StructEdits::new();
        edits.set_column(&untyped, 1, DraftValue::NotNull(true));
        assert_eq!(
            sql(&edits, &untyped),
            ["ALTER TABLE app.orders ALTER COLUMN qty SET NOT NULL"],
            "PostgreSQL restates nothing, so it needs nothing"
        );
        assert_eq!(
            edits.plan(&untyped, &Dialect::MYSQL),
            Err(PlanError::Ddl(DdlError::NoTypeSql {
                column: "qty".to_string()
            })),
            "MySQL restates the whole definition"
        );
    }

    /// A table whose name parts did not survive the catalog is the generator's
    /// refusal too, and nothing here re-filters them.
    #[test]
    fn an_unusable_table_name_is_the_generators_to_refuse() {
        let mut structure = structure();
        structure.table = vec![String::new(), "orders".to_string()];
        let mut edits = StructEdits::new();
        edits.toggle_column_drop(3);

        assert_eq!(
            edits.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::Ddl(DdlError::NoTable))
        );
    }

    /// Nothing staged is nothing to send, and a discard puts it back there.
    #[test]
    fn an_empty_buffer_plans_nothing_and_a_discard_empties_it() {
        let structure = structure();
        let edits = StructEdits::new();
        assert!(edits.is_empty());
        assert_eq!(edits.pending_count(), 0);
        assert_eq!(edits.plan(&structure, &Dialect::POSTGRES), Ok(Vec::new()));

        let mut edits = StructEdits::new();
        edits.set_column(&structure, 0, DraftValue::Type("bigint".to_string()));
        edits.toggle_column_drop(3);
        edits.toggle_constraint_drop(0);
        edits.add_column();
        edits.set_rename(Some("order_lines".to_string()));
        assert_eq!(edits.pending_count(), 5);

        edits.clear();
        assert!(edits.is_empty());
        assert!(edits.added().is_empty());
        assert_eq!(edits.rename_to(), None);
        assert_eq!(edits.plan(&structure, &Dialect::POSTGRES), Ok(Vec::new()));
    }

    /// The empty snapshot a table being created is staged against: the schema
    /// it goes in, and nothing else.
    fn blank() -> Structure {
        Structure {
            table: vec!["app".to_string()],
            columns: Vec::new(),
            constraints: Vec::new(),
            indexes: Vec::new(),
        }
    }

    /// Stages `app.orders(id integer NOT NULL, note varchar(80))`.
    fn two_columns(edits: &mut StructEdits) {
        edits.set_rename(Some("orders".to_string()));
        let id = edits.add_column();
        edits.set_added(id, DraftValue::Name("id".to_string()));
        edits.set_added(id, DraftValue::Type("integer".to_string()));
        edits.set_added(id, DraftValue::NotNull(true));
        let note = edits.add_column();
        edits.set_added(note, DraftValue::Name("note".to_string()));
        edits.set_added(note, DraftValue::Type("varchar(80)".to_string()));
    }

    /// A pane that has just been opened plans to the two refusals that say
    /// only "not finished yet", and to nothing else.
    #[test]
    fn an_unfinished_create_is_a_state_and_not_a_mistake() {
        let blank = blank();
        let mut edits = StructEdits::new();

        // Nothing at all: no name first, because that is the field the pane
        // opens focused on.
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::NoTableName)
        );
        assert!(PlanError::NoTableName.is_unfinished());

        // A name and no columns: the generator's own refusal, and the second
        // half of the same state.
        edits.set_rename(Some("orders".to_string()));
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::Ddl(DdlError::NoColumns))
        );
        assert!(PlanError::Ddl(DdlError::NoColumns).is_unfinished());

        // And a column the user did get wrong, which is not one of the two:
        // it names a row, and it is reported ahead of the missing name.
        let added = edits.add_column();
        edits.set_added(added, DraftValue::Type("integer".to_string()));
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::AddedHasNoName { position: 0 })
        );
        assert!(!PlanError::AddedHasNoName { position: 0 }.is_unfinished());

        edits.set_rename(None);
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::AddedHasNoName { position: 0 }),
            "the row the user can go and look at comes first"
        );
        assert!(
            !PlanError::NoNewName.is_unfinished(),
            "a rename is not this"
        );
    }

    /// The name is the same slot a rename uses, and it is required.
    #[test]
    fn the_create_takes_its_name_from_the_one_name_field_there_is() {
        let blank = blank();
        let mut edits = StructEdits::new();
        two_columns(&mut edits);

        assert_eq!(edits.rename_to(), Some("orders"));
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Ok(vec![
                [
                    "CREATE TABLE app.orders (",
                    "  id integer NOT NULL,",
                    "  note varchar(80)",
                    ")",
                ]
                .join("\n")
            ])
        );

        // Cleared, which is what the field being emptied stages: the create is
        // unfinished again rather than refused for a name of nothing.
        edits.set_rename(None);
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::NoTableName)
        );
        edits.set_rename(Some(String::new()));
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::NoTableName),
            "an empty field is an unfilled field"
        );
    }

    /// The three kinds reach the statement, named or not, and a foreign key
    /// carries the other side as the user wrote it.
    #[test]
    fn the_three_constraints_are_written_into_the_create() {
        let blank = blank();
        let mut edits = StructEdits::new();
        two_columns(&mut edits);

        let key = ConstraintDraft {
            kind: NewConstraintKind::PrimaryKey,
            name: "orders_pk".to_string(),
            columns: vec!["id".to_string()],
            ..ConstraintDraft::default()
        };
        assert_eq!(edits.add_constraint(key), 0);
        let unique = ConstraintDraft {
            columns: vec!["note".to_string()],
            kind: NewConstraintKind::Unique,
            ..ConstraintDraft::default()
        };
        assert_eq!(edits.add_constraint(unique), 1);
        let reference = ConstraintDraft {
            columns: vec!["id".to_string()],
            references: " app . customers ".to_string(),
            referenced_columns: "cust_id, ".to_string(),
            kind: NewConstraintKind::ForeignKey,
            ..ConstraintDraft::default()
        };
        edits.add_constraint(reference);

        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Ok(vec![
                [
                    "CREATE TABLE app.orders (",
                    "  id integer NOT NULL,",
                    "  note varchar(80),",
                    // Named, and so carrying the CONSTRAINT prefix...
                    "  CONSTRAINT orders_pk PRIMARY KEY (id),",
                    // ...where an unnamed one does not: the server names it.
                    "  UNIQUE (note),",
                    // The reference's parts trimmed, and the trailing comma of
                    // its column list dropped.
                    "  FOREIGN KEY (id) REFERENCES app.customers (cust_id)",
                    ")",
                ]
                .join("\n")
            ])
        );
        assert_eq!(
            edits.pending_count(),
            6,
            "two columns, three keys, the name"
        );

        // Taken back off, which is the only edit a staged constraint has.
        assert!(edits.remove_added_constraint(1));
        assert_eq!(edits.added_constraints().len(), 2);
        assert_eq!(
            edits.added_constraints()[1].kind,
            NewConstraintKind::ForeignKey,
            "the one after it moved up"
        );
        assert!(
            !edits.remove_added_constraint(9),
            "past the end takes nothing"
        );
    }

    /// On an existing table the same drafts become `ADD` statements, after
    /// every column statement: the key below covers a column the batch adds
    /// and one it renames, by the name the batch leaves it with.
    #[test]
    fn a_constraint_is_added_to_an_existing_table_after_its_columns() {
        let structure = structure();
        let mut edits = StructEdits::new();
        edits.toggle_constraint_drop(0);
        let added = edits.add_column();
        edits.set_added(added, DraftValue::Name("code".to_string()));
        edits.set_added(added, DraftValue::Type("text".to_string()));
        edits.set_column(&structure, 1, DraftValue::Name("amount".to_string()));
        edits.toggle_column_drop(3);
        edits.add_constraint(ConstraintDraft {
            kind: NewConstraintKind::PrimaryKey,
            name: "orders_pk2".to_string(),
            columns: vec!["id".to_string(), "amount".to_string()],
            ..ConstraintDraft::default()
        });
        edits.add_constraint(ConstraintDraft {
            kind: NewConstraintKind::ForeignKey,
            columns: vec!["code".to_string()],
            references: "app.codes".to_string(),
            ..ConstraintDraft::default()
        });

        assert_eq!(
            sql(&edits, &structure),
            [
                "ALTER TABLE app.orders DROP CONSTRAINT orders_pk",
                "ALTER TABLE app.orders ADD COLUMN code text",
                "ALTER TABLE app.orders RENAME COLUMN qty TO amount",
                "ALTER TABLE app.orders DROP COLUMN legacy",
                "ALTER TABLE app.orders ADD CONSTRAINT orders_pk2 PRIMARY KEY (id, amount)",
                "ALTER TABLE app.orders ADD FOREIGN KEY (code) REFERENCES app.codes",
            ]
        );
        assert_eq!(
            edits.pending_count(),
            6,
            "a drop, an add, a change, a drop and two keys"
        );

        // The generator's refusals arrive as they stand: SQLite has no clause
        // for it, and the MySQL family wants the other side's columns named.
        assert_eq!(
            edits.plan(&structure, &Dialect::SQLITE),
            Err(PlanError::Ddl(DdlError::Unsupported {
                dialect: Dialect::SQLITE,
                what: Unsupported::ConstraintDrop,
                column: None,
            }))
        );
        let mut keys_only = StructEdits::new();
        keys_only.add_constraint(ConstraintDraft {
            kind: NewConstraintKind::Unique,
            columns: vec!["note".to_string()],
            ..ConstraintDraft::default()
        });
        assert_eq!(
            keys_only.plan(&structure, &Dialect::SQLITE),
            Err(PlanError::Ddl(DdlError::Unsupported {
                dialect: Dialect::SQLITE,
                what: Unsupported::ConstraintAdd,
                column: None,
            }))
        );
        assert_eq!(
            keys_only.plan(&structure, &Dialect::MYSQL),
            Ok(vec!["ALTER TABLE app.orders ADD UNIQUE (note)".to_string()])
        );
    }

    /// A foreign key with no other side, and a key over no columns, are the
    /// generator's to refuse — and its sentences name the constraint.
    #[test]
    fn a_half_filled_constraint_is_the_generators_to_refuse() {
        let blank = blank();
        let mut edits = StructEdits::new();
        two_columns(&mut edits);
        edits.add_constraint(ConstraintDraft::default());

        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::Ddl(DdlError::NoConstraintColumns {
                constraint: "PRIMARY KEY".to_string()
            })),
            "an unnamed constraint is pointed at by its keyword"
        );
        assert!(
            !edits
                .plan_create(&blank, &Dialect::POSTGRES)
                .unwrap_err()
                .is_unfinished(),
            "a key over nothing is a mistake and is shown as one"
        );

        let mut edits = StructEdits::new();
        two_columns(&mut edits);
        edits.add_constraint(ConstraintDraft {
            columns: vec!["id".to_string()],
            kind: NewConstraintKind::ForeignKey,
            ..ConstraintDraft::default()
        });
        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Err(PlanError::Ddl(DdlError::NoReferencedTable {
                constraint: "FOREIGN KEY".to_string()
            }))
        );
    }

    /// The create path reads the added columns, the added constraints and the
    /// name, and nothing keyed to a snapshot it does not have.
    #[test]
    fn the_create_path_reads_nothing_keyed_to_a_snapshot() {
        let blank = blank();
        let mut edits = StructEdits::new();
        two_columns(&mut edits);

        // Marks against rows an empty structure does not have. They are kept —
        // they are sets of indices — and read by neither plan.
        edits.toggle_column_drop(0);
        edits.toggle_constraint_drop(0);
        // And an edit to a snapshot column stages nothing at all, because there
        // is no such column.
        edits.set_column(&blank, 0, DraftValue::Type("bigint".to_string()));

        assert_eq!(
            edits.plan_create(&blank, &Dialect::POSTGRES),
            Ok(vec![
                [
                    "CREATE TABLE app.orders (",
                    "  id integer NOT NULL,",
                    "  note varchar(80)",
                    ")",
                ]
                .join("\n")
            ])
        );
        // A discard empties the constraints with everything else.
        edits.clear();
        assert!(edits.is_empty());
        assert!(edits.added_constraints().is_empty());
    }

    /// A row the structure does not have answers quietly rather than panicking
    /// or staging something no statement could carry.
    #[test]
    fn an_index_the_structure_does_not_have_stages_nothing() {
        let structure = structure();
        let mut edits = StructEdits::new();

        assert_eq!(edits.draft(&structure, 9), ColumnDraft::default());
        edits.set_column(&structure, 9, DraftValue::Name("x".to_string()));
        assert!(edits.is_empty(), "an edit that could never be sent");
        edits.set_added(9, DraftValue::Name("x".to_string()));
        assert!(edits.is_empty());

        // A mark against a row that is not there is kept — it is a set of
        // indices and nothing reads it against the structure until the plan —
        // and planned as nothing.
        edits.toggle_column_drop(9);
        edits.toggle_constraint_drop(9);
        edits.toggle_index_drop(9);
        assert!(!edits.is_empty());
        assert_eq!(edits.plan(&structure, &Dialect::POSTGRES), Ok(Vec::new()));
    }

    /// An index is dropped by the name the catalog gave it once the
    /// constraints are gone, and made after every column statement by the
    /// names the batch leaves its columns with.
    #[test]
    fn an_index_is_dropped_and_made_in_its_place_in_the_batch() {
        let structure = structure();
        let mut edits = StructEdits::new();
        edits.toggle_constraint_drop(1);
        assert!(edits.toggle_index_drop(0));
        edits.set_column(&structure, 1, DraftValue::Name("amount".to_string()));
        edits.toggle_column_drop(3);
        edits.add_index(IndexDraft {
            name: "orders_by_amount".to_string(),
            columns: vec!["amount".to_string(), "id".to_string()],
            unique: true,
        });
        edits.add_constraint(ConstraintDraft {
            kind: NewConstraintKind::Unique,
            columns: vec!["note".to_string()],
            ..ConstraintDraft::default()
        });

        assert!(edits.is_index_dropped(0));
        assert!(!edits.is_index_dropped(1));
        assert_eq!(edits.pending_count(), 6);
        assert_eq!(
            sql(&edits, &structure),
            [
                "ALTER TABLE app.orders DROP CONSTRAINT orders_note_fk",
                "DROP INDEX app.orders_by_note",
                "ALTER TABLE app.orders RENAME COLUMN qty TO amount",
                "ALTER TABLE app.orders DROP COLUMN legacy",
                "CREATE UNIQUE INDEX orders_by_amount ON app.orders (amount, id)",
                "ALTER TABLE app.orders ADD UNIQUE (note)",
            ]
        );

        // Taken back, the two plan to nothing; a discard empties the rest.
        assert!(!edits.toggle_index_drop(0));
        assert!(edits.remove_added_index(0));
        assert!(!edits.remove_added_index(0));
        assert!(edits.added_indexes().is_empty());
        edits.toggle_index_drop(1);
        edits.add_index(IndexDraft::default());
        edits.clear();
        assert!(edits.is_empty());
        assert!(!edits.is_index_dropped(1));
        assert!(edits.added_indexes().is_empty());
    }

    /// A column moves one place at a time, trading places with the nearest
    /// column that is not being dropped — a dropped one stays where it is
    /// drawn — and moving it back is no change at all.
    #[test]
    fn a_column_moves_past_a_dropped_one_and_back_to_nothing() {
        use ColumnSlot::{Added, Existing};
        let structure = structure();
        let mut edits = StructEdits::new();
        edits.toggle_column_drop(2);

        assert!(!edits.can_move(&structure, Existing(0), Toward::Front));
        assert!(
            !edits.can_move(&structure, Existing(2), Toward::Back),
            "a dropped one stays"
        );
        assert!(edits.move_column(&structure, Existing(1), Toward::Back));
        assert_eq!(
            edits.column_order(&structure),
            [Existing(0), Existing(3), Existing(2), Existing(1)],
            "traded with `legacy`, over `note`, which is going and stays put"
        );
        assert!(!edits.can_move(&structure, Existing(1), Toward::Back));
        assert_eq!(edits.pending_count(), 2);

        assert!(edits.move_column(&structure, Existing(1), Toward::Front));
        assert_eq!(edits.pending_count(), 1, "back where it was: only the drop");
        assert_eq!(edits.plan(&structure, &Dialect::POSTGRES).unwrap().len(), 1);

        // An added column joins a staged order at its end, and one taken off
        // the list takes its slot with it.
        edits.move_column(&structure, Existing(3), Toward::Front);
        let first = edits.add_column();
        let second = edits.add_column();
        assert_eq!(
            edits.column_order(&structure),
            [
                Existing(0),
                Existing(3),
                Existing(2),
                Existing(1),
                Added(first),
                Added(second)
            ]
        );
        edits.remove_added(first);
        assert_eq!(
            edits.column_order(&structure),
            [Existing(0), Existing(3), Existing(2), Existing(1), Added(0)]
        );
        edits.clear();
        assert!(edits.is_empty());
        assert_eq!(edits.column_order(&structure), natural_order(&structure, 0));
    }

    /// On the MySQL family a moved column the batch leaves alone is restated
    /// by the server's own clause, and one it changes by its new definition.
    #[test]
    fn a_moved_column_is_restated_by_the_servers_clause_while_it_is_unchanged() {
        let mut structure = structure();
        structure.table = vec!["shop".to_string(), "orders".to_string()];
        structure.columns[0].definition = Some("`id` int NOT NULL AUTO_INCREMENT".to_string());
        structure.columns[3].definition =
            Some("`legacy` int DEFAULT NULL COMMENT 'old'".to_string());
        let mut edits = StructEdits::new();
        // `id` to the back: one move.
        for _ in 0..3 {
            edits.move_column(&structure, ColumnSlot::Existing(0), Toward::Back);
        }
        assert_eq!(
            sql_on(&edits, &structure, &Dialect::MYSQL),
            ["ALTER TABLE shop.orders MODIFY COLUMN `id` int NOT NULL AUTO_INCREMENT AFTER legacy"]
        );

        // Retyped as well, it is restated as the batch leaves it.
        edits.set_column(&structure, 0, DraftValue::Type("bigint".to_string()));
        assert_eq!(
            sql_on(&edits, &structure, &Dialect::MYSQL)[1],
            "ALTER TABLE shop.orders MODIFY COLUMN id bigint NOT NULL AFTER legacy"
        );

        // And the products with no statement for it say so.
        edits.clear();
        edits.move_column(&structure, ColumnSlot::Existing(1), Toward::Back);
        assert!(matches!(
            edits.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::Ddl(DdlError::Unsupported {
                what: rudbman_sql::Unsupported::ColumnOrder,
                ..
            }))
        ));
    }

    /// Added columns are written in the order they are drawn in, so ordering
    /// them among themselves moves nothing — on any product — and a refusal
    /// counts them the way they are drawn.
    #[test]
    fn the_added_columns_are_written_in_the_order_they_are_drawn_in() {
        let structure = structure();
        let mut edits = StructEdits::new();
        for name in ["a", "b"] {
            let at = edits.add_column();
            edits.set_added(at, DraftValue::Name(name.to_string()));
            edits.set_added(at, DraftValue::Type("int".to_string()));
        }
        edits.move_column(&structure, ColumnSlot::Added(1), Toward::Front);
        assert_eq!(
            sql(&edits, &structure),
            [
                "ALTER TABLE app.orders ADD COLUMN b int",
                "ALTER TABLE app.orders ADD COLUMN a int",
            ]
        );
        edits.set_added(1, DraftValue::Name(String::new()));
        assert_eq!(
            edits.plan(&structure, &Dialect::POSTGRES),
            Err(PlanError::AddedHasNoName { position: 0 }),
            "the first one drawn"
        );

        // A table being created is written in that order too.
        let mut edits = StructEdits::new();
        two_columns(&mut edits);
        edits.move_column(&blank(), ColumnSlot::Added(1), Toward::Front);
        let batch = edits.plan_create(&blank(), &Dialect::POSTGRES).unwrap();
        assert_eq!(
            batch[0],
            [
                "CREATE TABLE app.orders (",
                "  note varchar(80),",
                "  id integer NOT NULL",
                ")"
            ]
            .join("\n")
        );
    }

    /// On the MySQL family a retype or a rename restates the column, so it
    /// carries what the server's clause held beyond the four fields — and
    /// without that clause it is refused rather than written short. A default
    /// changed alone restates nothing, and no other product restates at all.
    #[test]
    fn a_mysql_column_is_restated_whole_or_not_at_all() {
        let mut structure = read_back(structure());
        structure.columns[0].extra_sql = Some("AUTO_INCREMENT COMMENT 'key'".to_string());
        let mut edits = StructEdits::new();
        edits.set_column(&structure, 0, DraftValue::Name("order_id".to_string()));
        assert_eq!(
            sql_on(&edits, &structure, &Dialect::MYSQL),
            [
                "ALTER TABLE app.orders CHANGE COLUMN id order_id integer NOT NULL \
                 AUTO_INCREMENT COMMENT 'key'"
            ]
        );

        // Unread, the same edit is refused by name — and on PostgreSQL, which
        // restates nothing, it is the rename it always was.
        structure.columns[0].definition = None;
        assert_eq!(
            edits.plan(&structure, &Dialect::MYSQL),
            Err(PlanError::NoServerDefinition {
                column: "id".to_string()
            })
        );
        assert!(
            PlanError::NoServerDefinition {
                column: "id".to_string()
            }
            .to_string()
            .contains("`id`")
        );
        assert_eq!(
            sql_on(&edits, &structure, &Dialect::POSTGRES),
            ["ALTER TABLE app.orders RENAME COLUMN id TO order_id"]
        );

        let mut edits = StructEdits::new();
        edits.set_column(&structure, 0, DraftValue::Default(Some("'7'".to_string())));
        assert_eq!(
            sql_on(&edits, &structure, &Dialect::MYSQL),
            ["ALTER TABLE app.orders ALTER COLUMN id SET DEFAULT '7'"]
        );
    }

    /// An edit of a constraint or an index the catalog reported is its drop
    /// and the add of the edit, each in the batch's own place for it; an edit
    /// back to what was read is nothing, and a drop mark discards an edit.
    #[test]
    fn an_edited_key_is_dropped_and_made_again() {
        let mut structure = structure();
        structure.constraints[1].reference = Some(LoadedReference {
            table: vec!["app".to_string(), "notes".to_string()],
            columns: vec!["body".to_string()],
            on_delete: Some(ReferentialAction::Cascade),
            on_update: None,
        });
        let mut edits = StructEdits::new();

        // The foreign key as an edit starts from it: its other side and its
        // action included.
        let mut reference = edits
            .constraint_draft(&structure, 1)
            .expect("a foreign key");
        assert_eq!(reference.references, "app.notes");
        assert_eq!(reference.referenced_columns, "body");
        assert_eq!(reference.on_delete, Some(ReferentialAction::Cascade));
        reference.name = "orders_note_fk2".to_string();
        edits.replace_constraint(&structure, 1, reference);

        let mut index = edits.index_draft(&structure, 0).expect("an index");
        index.columns.reverse();
        edits.replace_index(&structure, 0, index);

        assert!(edits.is_constraint_replaced(1));
        assert!(edits.is_index_replaced(0));
        assert_eq!(edits.pending_count(), 2);
        assert_eq!(
            sql(&edits, &structure),
            [
                "ALTER TABLE app.orders DROP CONSTRAINT orders_note_fk",
                "DROP INDEX app.orders_by_note",
                "CREATE INDEX orders_by_note ON app.orders (id, note)",
                "ALTER TABLE app.orders ADD CONSTRAINT orders_note_fk2 FOREIGN KEY (note) \
                 REFERENCES app.notes (body) ON DELETE CASCADE",
            ]
        );

        // Edited back to what was read, it is no edit.
        let read = ConstraintDraft::of(&structure.constraints[1]).expect("a foreign key");
        edits.replace_constraint(&structure, 1, read);
        assert!(!edits.is_constraint_replaced(1));

        // A drop is the later intent, and an edit after it takes the mark off.
        edits.toggle_index_drop(0);
        assert!(!edits.is_index_replaced(0));
        assert_eq!(sql(&edits, &structure), ["DROP INDEX app.orders_by_note"]);
        let mut unique = edits.index_draft(&structure, 0).expect("an index");
        unique.unique = true;
        edits.replace_index(&structure, 0, unique);
        assert!(!edits.is_index_dropped(0));
        assert_eq!(
            sql(&edits, &structure)[1],
            "CREATE UNIQUE INDEX orders_by_note ON app.orders (note, id)"
        );

        // A row being added is edited in place.
        let position = edits.add_index(IndexDraft {
            name: "ix".to_string(),
            columns: vec!["qty".to_string()],
            unique: false,
        });
        edits.set_added_index(
            position,
            IndexDraft {
                name: "ix2".to_string(),
                columns: vec!["qty".to_string()],
                unique: false,
            },
        );
        assert_eq!(edits.added_indexes()[0].name, "ix2");

        edits.clear();
        assert!(edits.is_empty());
        assert!(!edits.is_index_replaced(0));
    }

    /// A table being created is followed by its indexes, one statement each,
    /// and an index without a name is the generator's to refuse.
    #[test]
    fn a_created_table_is_followed_by_its_indexes() {
        let mut edits = StructEdits::new();
        two_columns(&mut edits);
        edits.add_index(IndexDraft {
            name: "orders_by_note".to_string(),
            columns: vec!["note".to_string()],
            unique: false,
        });

        let batch = edits.plan_create(&blank(), &Dialect::POSTGRES).unwrap();
        assert_eq!(batch.len(), 2);
        assert!(batch[0].starts_with("CREATE TABLE app.orders ("));
        assert_eq!(batch[1], "CREATE INDEX orders_by_note ON app.orders (note)");

        edits.add_index(IndexDraft {
            columns: vec!["id".to_string()],
            ..IndexDraft::default()
        });
        let refused = edits.plan_create(&blank(), &Dialect::POSTGRES);
        assert_eq!(refused, Err(PlanError::Ddl(DdlError::NoIndexName)));
        assert!(!refused.unwrap_err().is_unfinished());
    }
}
