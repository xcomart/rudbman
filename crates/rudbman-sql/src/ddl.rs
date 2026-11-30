//! Writing the statements that change a table's shape.
//!
//! The structure pane edits a table the way the grid edits its rows: the user
//! retypes a column's type, ticks `NOT NULL` off, adds a column, drops a
//! constraint, renames the table — and nothing is sent until the whole pile is
//! applied. This module is what turns that pile into SQL. It is a sibling of
//! [`mod@dml`](crate::dml) and answers to the same charter as
//! [`mod@ident`](crate::ident): this crate is the one place that *emits* SQL,
//! and every name it emits goes through [`Dialect::quote_ident`].
//!
//! ```
//! use rudbman_sql::{ColumnDef, Dialect, TableAlter, plan_alter};
//!
//! let mut alter = TableAlter::new(["app", "orders"]);
//! alter.adds.push(ColumnDef::new("note", "varchar(80)"));
//! alter.drops.push("legacy".to_string());
//!
//! assert_eq!(
//!     plan_alter(&alter, &Dialect::POSTGRES).unwrap(),
//!     [
//!         "ALTER TABLE app.orders ADD COLUMN note varchar(80)",
//!         "ALTER TABLE app.orders DROP COLUMN legacy",
//!     ]
//! );
//! ```
//!
//! # A statement is a string, and there are no parameters
//!
//! [`plan_alter`] returns `Vec<String>` where [`plan_edits`](crate::plan_edits)
//! returns SQL plus values, and the difference is not an oversight. No server
//! accepts a `?` in a DDL statement — not for a type, not for a default, not for
//! a name. §7.9's rule that a value is never spliced into statement text does
//! not lapse here so much as it does not apply: there are no values here, only
//! names (through [`Dialect::quote_ident`], as everywhere) and fragments the
//! user wrote.
//!
//! # Types and defaults are the user's own SQL, passed through unread
//!
//! This crate has no type model and is not getting one. `VARCHAR2(30)`,
//! `character varying(30)`, `NVARCHAR(30)` and `TEXT` are four products'
//! answers to one question, and a mapping table between them would be a guess
//! made in the one place that cannot see the server. So
//! [`ColumnDef::type_sql`] is a string the user typed into a field pre-filled
//! from the catalog, [`ColumnDef::default_sql`] is a string in the same shape,
//! and this module's whole contribution is deciding which clause they land in.
//! Neither is parsed, validated or quoted. What makes that safe is what makes
//! the grid's short `WHERE` clause safe — the batch is shown in full before any
//! of it runs, and a type nobody can parse is visible there.
//!
//! # Why a change carries both sides
//!
//! A [`ColumnChange`] is a diff, not a target: it holds the definition that was
//! read *and* the definition that is wanted. Two dialects need the old side.
//! MySQL's `MODIFY COLUMN` and `CHANGE COLUMN` restate the *entire* definition,
//! so a change of type that did not also restate `NOT NULL` would quietly drop
//! it — which is why the restating forms are built from `to` in full rather
//! than from what differs. SQL Server's `ALTER COLUMN` restates the type even
//! when only nullability changed, and — the trap — resets the column to
//! nullable when the clause is omitted, so that clause is written every time.
//! The old side is also what lets a rename be spelled `CHANGE a b <definition>`
//! on MySQL, which is the form that works before 8.0 as well as after, since
//! the client cannot see the server's version.
//!
//! Restating means restating *everything*, and a column is more than the four
//! fields a [`ColumnDef`] edits: an `AUTO_INCREMENT`, an `ON UPDATE`, a comment
//! go too unless they are written again. [`ColumnDef::extra_sql`] carries them,
//! unread, after the rest of every definition this module writes, and
//! [`column_clause`] splits the server's own clause into the four fields and
//! that rest; [`restates_column`] says which changes need it, so that a caller
//! without the server's clause can refuse them rather than send one short.
//!
//! # Statement order
//!
//! Constraint drops, then index drops, then column adds, then column changes,
//! then column drops, then column moves, then index creates, then constraint
//! adds, then the table rename. Constraints are dropped first because one naming a column blocks
//! that column's drop, and an index after them because the MySQL family will
//! not drop the index a foreign key is still using; SQL Server will not drop a
//! column an index covers, which is why both come before any column
//! statement.
//!
//! Indexes and constraints are made once every column is in its final shape:
//! a primary key wants its columns `NOT NULL` already, a key or an index over
//! an added column wants the column there, and one over a renamed column names
//! it by its new name. The indexes go first, so that a foreign key added on the
//! MySQL family uses the index made for it instead of making a second one. On
//! Db2 both also come after the `REORG` a batch may end with (below), since a
//! table in reorg pending refuses an index, including the one a key is built
//! on.
//!
//! The table rename goes last, so that every statement before it names the
//! table the way the catalog still holds it — the rule a column's own rename
//! follows inside a single [`ColumnChange`] that renames *and* retypes, where
//! the attribute statements come first, name the column by
//! [`ColumnChange::from`], and the rename comes last.
//!
//! Within one column's attribute statements the order is type, then default,
//! then nullability. A default that is already in place when the column is made
//! `NOT NULL` is the order with a chance of succeeding; the reverse asks the
//! server to reject every existing NULL first.
//!
//! # Where the products differ is a table
//!
//! `AlterStyle`, private to this module, is a flat record of per-dialect
//! spellings, one static per
//! dialect, in the shape and for the reason [`Syntax`](crate::Syntax) is one:
//! adding a dialect is adding a row rather than editing a dozen `match` arms.
//! Four families of attribute change fall out of it — the standard one
//! (PostgreSQL, H2, generic) with an independent clause per attribute; MySQL,
//! which restates the definition; Oracle's `MODIFY (...)`, which restates *only
//! what changed*, because naming `NOT NULL` on a column that already has it is
//! ORA-01442; and SQL Server, whose `ALTER COLUMN` carries type and nullability
//! together. Even the spellings that look universal are not: `ADD COLUMN` is a
//! syntax error on Oracle and SQL Server, which want a bare `ADD`, and the
//! order of `DEFAULT` and `NOT NULL` inside one definition is a field rather
//! than a constant, since Oracle takes the default first.
//!
//! MariaDB is the row that shows what the shape is for. It is MySQL's row with
//! one word replaced — the fork spells a check-constraint drop
//! `DROP CONSTRAINT c` where MySQL spells it `DROP CHECK c`, and each product
//! answers 1064 for the other's — so the whole of the difference between them
//! is `..Self::MYSQL` and a string, and no emitter below asks which of the two
//! it is writing for.
//!
//! Db2 takes the standard clauses throughout and differs in two places, both
//! found by sending the statements to a Db2 12.1. Its `ALTER TABLE` has no
//! rename clause, and the table is renamed by `RENAME TABLE t TO n`. And a
//! changed type, a changed nullability or a dropped column is applied to the
//! catalog but leaves the rows to be rewritten, with the table in *reorg
//! pending* — readable, but refusing every write with SQL0668N reason code 7 —
//! until a `REORG TABLE` runs. So a Db2 batch that holds one of those ends
//! with `CALL SYSPROC.ADMIN_CMD('REORG TABLE t')`, the only statement this
//! module writes that changes no definition: an apply that left the table
//! unwritable would be one the user has to finish by hand.
//!
//! # A refusal names the product and the reason
//!
//! SQLite can add, drop and rename a column and rename a table, and has no
//! `ALTER` for anything else: a type change there is a table rebuild — new
//! table, copy, drop, rename — which is a data-moving operation wearing a
//! schema operation's clothes, and not what a user who typed a new type asked
//! for. SQL Server keeps a default as a separately named constraint rather than
//! a column attribute, so changing one is a drop and an add of a constraint
//! whose name JDBC's `getColumns` does not report. Neither MySQL nor MariaDB
//! will resolve a foreign key whose referenced columns are left out, which is
//! the third of
//! these and the only one found by sending the statement rather than by
//! reading a manual — see [`Unsupported::ReferenceWithoutColumns`]. All three
//! are [`DdlError::Unsupported`], in a line that says which product and why,
//! before anything is planned. A generated statement that failed on the server
//! would say less: the driver's message names a syntax error, not the fact
//! that the product cannot do this at all.
//!
//! # Creating a table
//!
//! [`plan_create`] is a second entry point rather than a special case of the
//! first: an `ALTER` is a batch of amendments to something that exists and has
//! to be ordered against itself, and a `CREATE` is one sentence. What the two
//! share is [`ColumnDef`], and that is the whole of it — a column definition is
//! the same fragment wherever it is written, down to the `DEFAULT`/`NOT NULL`
//! order Oracle inverts, so both paths write it with the same `column_def`.
//!
//! The table-level clauses a constraint is written as are shared too.
//! [`TableConstraint`] is written inside a `CREATE TABLE` here and after an
//! `ALTER TABLE t ADD` by [`plan_alter`], and it is the same clause both times:
//! unlike the rest of `ALTER`, whose every clause is spelled differently per
//! product, a table-level `PRIMARY KEY`, `UNIQUE` or `FOREIGN KEY` is near
//! enough standard everywhere rudbman speaks, and the clause reads only two
//! rows of `AlterStyle` — `default_first` and `named_reference_columns`. The
//! one product that cannot take it after the fact is SQLite, whose table would
//! have to be rebuilt: [`Unsupported::ConstraintAdd`].
//!
//! A constraint may carry a name or leave one to the server, and both are
//! wanted. A name the user chose is the name they will later have to drop it
//! by — [`ConstraintDrop`] takes nothing else — and a server-chosen one is a
//! string nobody typed that has to be read back out of the catalog first. But
//! naming every constraint is not free either: a name already taken in the
//! schema is a refusal, and a user who does not care should not have to invent
//! six of them. So the name is [`Option`], and `None` writes no `CONSTRAINT`
//! prefix at all.
//!
//! The statement comes back in a `Vec<String>`, not as a `String`, so that it
//! drops into the same batch, the same preview and the same runner as
//! [`plan_alter`]'s — and so that the indexes made with the table follow it in
//! that batch, one `CREATE INDEX` each (see below). It is written across
//! several lines, one column or constraint to a line and the closing
//! parenthesis on its own, where an `ALTER` is written on one: this statement
//! is read before it is run and *is* the confirmation, and a forty-column
//! table on a single line is not something anybody checks.
//!
//! Two things are deliberately absent from it. **Auto-increment is not
//! modeled**: it is spelled at least five ways — `SERIAL`, `AUTO_INCREMENT`
//! after the type, `IDENTITY`, `GENERATED BY DEFAULT AS IDENTITY`,
//! `AUTOINCREMENT` — and some of those are a type, some a column attribute and
//! some a clause. A column's type here is already the user's own SQL passed
//! through unread, so all five reach the server exactly as typed and this
//! module needs to know about none of them; a flag for it would be the type
//! model this module refuses to have, introduced where breaking the rule would
//! have been most tempting. And **there is no `IF NOT EXISTS`**: Oracle has no
//! such form, so it would be a per-product refusal for a clause whose whole
//! purpose is to say nothing when it matters. A table that already exists is a
//! message the server phrases better than a statement that silently did
//! nothing.
//!
//! One check is deliberately not made, either: a constraint's columns are not
//! matched against the table's own column list. The caller builds both lists
//! from one form, so a column in a key that is not in the table is a bug in a
//! single screen rather than a mistake a user can make; the server's answer
//! names the column and is clear; and a check here would have to compare two
//! names for equality, which is the catalog's case folding — the exact question
//! [`Dialect::quote_ident`] exists so that this crate never has to answer.
//!
//! # Indexes
//!
//! A [`TableIndex`] is not a clause of the table: no product but MySQL takes
//! one inside a `CREATE TABLE`, so each is a `CREATE [UNIQUE] INDEX` of its
//! own — after the `CREATE TABLE` in [`plan_create`]'s batch, and in its place
//! in [`plan_alter`]'s. Every product puts the index in the table's schema,
//! and two rows of `AlterStyle` say how that is written. PostgreSQL, SQL
//! Server and the MySQL family take the index's name bare and refuse a
//! qualified one, while Oracle, Db2 and H2 read a bare name as one in the
//! session's current schema, so there the name is qualified with the table's
//! — and SQLite puts that qualifier on the index and refuses it on the table.
//! A drop is `DROP INDEX s.i` where an index is a schema object of its own,
//! and `DROP INDEX i ON t` on SQL Server and the MySQL family, where it is
//! named within its table.
//!
//! An index has a name, its columns in key order and whether it is unique,
//! and nothing else: no sort direction, expression, `WHERE`, method or
//! included columns. Each is spelled differently on every product that has
//! it, and some have none; an index that needs one is a statement for the SQL
//! editor. And unlike a constraint's, its name is required, since every
//! product but PostgreSQL refuses a `CREATE INDEX` without one and a drop has
//! nothing else to go by.
//!
//! # Column order
//!
//! A [`ColumnOrder`] is the order the rest of the batch leaves the columns in
//! and the order they are wanted in, and the moves are the difference: the
//! columns of the longest run already in order stay put, and each of the rest
//! is moved, in wanted order, to just after the column it is wanted after.
//! That is the fewest statements there are, which matters because each one
//! rewrites the table.
//!
//! Only two families have a statement for it. The MySQL family's is
//! `MODIFY COLUMN <definition> FIRST | AFTER p`, which **restates the whole
//! column**, and restating a [`ColumnDef`] would drop all a `ColumnDef` does
//! not hold — an `AUTO_INCREMENT`, a comment, a character set, a generation
//! expression — from a column the user only asked to move. So a column the
//! batch does not otherwise change is restated from
//! [`MovedColumn::definition`], the server's own clause as
//! [`column_definitions`] reads it out of `SHOW CREATE TABLE`. Firebird's is
//! `ALTER COLUMN c POSITION n`, which names only the place. Every other
//! product would have to rebuild the table, and a move there is
//! [`Unsupported::ColumnOrder`]. The moves follow every column statement, so
//! they name the columns as the batch leaves them, and precede the indexes,
//! the constraints and the rename.
//!
//! # What is deliberately not here
//!
//! * **A transaction.** MySQL and Oracle commit implicitly at every DDL
//!   statement, so a batch cannot be rolled back there, and this module says
//!   nothing about how the caller runs one. The batch is a list, it stops at
//!   the first failure, and how many statements were committed before it
//!   stopped is a fact the caller reports rather than a promise made here.
//! * **A foreign key's match rule and deferral.** A foreign key carries its
//!   `ON DELETE` and `ON UPDATE` actions — each product takes a different set,
//!   a row of `AlterStyle` lists them, and [`referential_actions`] answers
//!   from it — but not `MATCH FULL` or `DEFERRABLE`, which half the products
//!   have no word for.
//! * **A position for an added column.** No `ADD ... FIRST`/`AFTER`: an added
//!   column goes at the end, and one wanted elsewhere is moved there by the
//!   column order below, the one way to say it that the products which can
//!   say it at all share.

use std::fmt;

use crate::dialect::Dialect;

/// One column, as the catalog holds it or as the user wants it.
///
/// [`ColumnDef::type_sql`] and [`ColumnDef::default_sql`] are the user's own
/// SQL and never parsed; see the [module documentation](self).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnDef {
    /// The column's name, unquoted, as the catalog spells it.
    pub name: String,
    /// The type, as SQL, exactly as the user wrote it. Never parsed.
    pub type_sql: String,
    /// Whether the column refuses NULL.
    pub not_null: bool,
    /// The default expression, as SQL. `None` is "no default".
    ///
    /// `Some` and `None` are the two states the server distinguishes, so
    /// `Some(x)` against `None` is a default being set or dropped rather than
    /// being changed to nothing.
    pub default_sql: Option<String>,
    /// What else the column is, as the server writes it — `AUTO_INCREMENT`,
    /// `ON UPDATE CURRENT_TIMESTAMP`, `COMMENT 'x'` — or `None` for nothing.
    ///
    /// Written after the rest wherever a whole definition is, which on the
    /// MySQL family includes every change of type, nullability or name: those
    /// restate the column, and a restatement that left these out would take
    /// them off it. [`column_clause`] reads them out of the server's own
    /// clause. Passed through unread, as a type is.
    pub extra_sql: Option<String>,
}

impl ColumnDef {
    /// A nullable column named `name` of type `type_sql`, with no default.
    ///
    /// ```
    /// use rudbman_sql::ColumnDef;
    ///
    /// let c = ColumnDef::new("qty", "integer").with_not_null(true).with_default("0");
    /// assert_eq!(c.default_sql.as_deref(), Some("0"));
    /// ```
    pub fn new(name: impl Into<String>, type_sql: impl Into<String>) -> Self {
        ColumnDef {
            name: name.into(),
            type_sql: type_sql.into(),
            not_null: false,
            default_sql: None,
            extra_sql: None,
        }
    }

    /// Sets whether the column refuses NULL.
    pub fn with_not_null(mut self, not_null: bool) -> Self {
        self.not_null = not_null;
        self
    }

    /// Sets what else the column is, written after its definition; see
    /// [`ColumnDef::extra_sql`].
    pub fn with_extra(mut self, extra_sql: impl Into<String>) -> Self {
        self.extra_sql = Some(extra_sql.into());
        self
    }

    /// Sets the default expression, as SQL.
    pub fn with_default(mut self, default_sql: impl Into<String>) -> Self {
        self.default_sql = Some(default_sql.into());
        self
    }
}

/// One column's before and after.
///
/// Both sides are needed, and not only to tell what changed: the dialects that
/// restate a whole definition build it from [`ColumnChange::to`], and the ones
/// that do not still name the column by [`ColumnChange::from`], because that is
/// the spelling the catalog still holds when the statement arrives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnChange {
    /// The column as it was read from the catalog.
    pub from: ColumnDef,
    /// The column as the user wants it.
    pub to: ColumnDef,
}

/// The order a table's columns are wanted in, and the order the rest of the
/// batch leaves them in.
///
/// Both, for the reason a [`ColumnChange`] carries both sides: the moves are
/// the difference between the two, and only the caller has the whole list — a
/// [`TableAlter`] names the columns it adds, changes and drops, not the ones it
/// leaves alone. [`plan_alter`] moves as few columns as it can: the longest
/// run already in the wanted order stays where it is, and every other column
/// is moved to its place after the column it is wanted after. See the [module
/// documentation](self) for which products can do this at all.
///
/// ```
/// use rudbman_sql::{ColumnDef, ColumnOrder, Dialect, MovedColumn, TableAlter, plan_alter};
///
/// let mut alter = TableAlter::new(["orders"]);
/// alter.order = Some(ColumnOrder {
///     current: vec!["id".into(), "qty".into(), "note".into()],
///     wanted: vec![
///         MovedColumn::new(ColumnDef::new("id", "int")),
///         MovedColumn::new(ColumnDef::new("note", "text")),
///         MovedColumn::new(ColumnDef::new("qty", "int")),
///     ],
/// });
///
/// // Two columns trading places is one statement.
/// assert_eq!(
///     plan_alter(&alter, &Dialect::MYSQL).unwrap(),
///     ["ALTER TABLE orders MODIFY COLUMN note text AFTER id"]
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnOrder {
    /// The columns' names in the order the batch's other statements leave
    /// them: the table's own, without the dropped ones and by their new names,
    /// then the added ones.
    pub current: Vec<String>,
    /// The same columns in the order they are wanted.
    pub wanted: Vec<MovedColumn>,
}

/// One column of a [`ColumnOrder::wanted`] list: its final definition, and,
/// for a column the batch does not otherwise change, its definition as the
/// server writes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MovedColumn {
    /// The column as the batch leaves it.
    pub def: ColumnDef,
    /// The whole column clause, name first, as the server's own DDL writes it
    /// — `` `id` int NOT NULL AUTO_INCREMENT COMMENT 'key' `` — or `None`.
    ///
    /// The MySQL family moves a column only by restating it, and restating a
    /// [`ColumnDef`] would drop everything a `ColumnDef` does not hold: an
    /// `AUTO_INCREMENT`, a comment, a character set, a generation expression.
    /// When this is present it is restated as it stands, which is the server's
    /// text back to the server; [`column_definitions`] reads it out of a
    /// `SHOW CREATE TABLE`. Read on no other product.
    pub definition: Option<String>,
}

impl MovedColumn {
    /// A column known only by its definition.
    pub fn new(def: ColumnDef) -> Self {
        MovedColumn {
            def,
            definition: None,
        }
    }

    /// This column, restated by the server's own text where it has to be.
    pub fn with_definition(mut self, definition: impl Into<String>) -> Self {
        self.definition = Some(definition.into());
        self
    }
}

/// Which kind of constraint a [`ConstraintDrop`] names.
///
/// The kind travels with the name because the MySQL family has no generic
/// `DROP CONSTRAINT` and spells each kind separately. It costs the caller
/// nothing: the detail panel's keys and references tabs already know which is
/// which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConstraintKind {
    /// The table's primary key.
    PrimaryKey,
    /// A foreign key.
    ForeignKey,
    /// A unique constraint — on MySQL, the unique index behind it.
    Unique,
    /// A check constraint.
    Check,
}

/// One constraint to drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstraintDrop {
    /// What kind of constraint it is.
    pub kind: ConstraintKind,
    /// Its name, as the catalog spells it.
    ///
    /// Unused for a primary key on MySQL and MariaDB, whose `DROP PRIMARY KEY`
    /// names no constraint — a table has at most one.
    pub name: String,
}

/// Everything staged against one table's structure, and the input to
/// [`plan_alter`].
///
/// The lists are applied in the order they are declared here — see the [module
/// documentation](self) — and each is independent of the others: a column can
/// be added and another dropped and the table renamed in one apply.
///
/// ```
/// use rudbman_sql::{ColumnChange, ColumnDef, Dialect, TableAlter, plan_alter};
///
/// let mut alter = TableAlter::new(["orders"]);
/// assert!(alter.is_empty());
///
/// alter.changes.push(ColumnChange {
///     from: ColumnDef::new("qty", "integer"),
///     to: ColumnDef::new("qty", "bigint").with_not_null(true),
/// });
/// alter.rename_to = Some("order_lines".to_string());
///
/// assert_eq!(
///     plan_alter(&alter, &Dialect::POSTGRES).unwrap(),
///     [
///         "ALTER TABLE orders ALTER COLUMN qty SET DATA TYPE bigint",
///         "ALTER TABLE orders ALTER COLUMN qty SET NOT NULL",
///         "ALTER TABLE orders RENAME TO order_lines",
///     ]
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableAlter {
    /// The table's name parts, most significant first: catalog, schema, name.
    ///
    /// Parts a driver left null are the caller's to drop before they get here;
    /// an empty part is [`DdlError::NoTable`] rather than an empty quoted name
    /// in the middle of a qualified one.
    pub table: Vec<String>,
    /// The constraints to drop, first, before anything they name is touched.
    pub drop_constraints: Vec<ConstraintDrop>,
    /// The **bare** names of the indexes to drop, once the constraints are
    /// gone and before any column is touched.
    ///
    /// Bare because the index is dropped in the table's own schema, which is
    /// where every product puts one this module makes.
    pub drop_indexes: Vec<String>,
    /// The columns to add.
    pub adds: Vec<ColumnDef>,
    /// The columns to change, each carrying both sides.
    pub changes: Vec<ColumnChange>,
    /// Column names to drop.
    pub drops: Vec<String>,
    /// The order the columns are wanted in, once they have been added, changed
    /// and dropped, or `None` to leave it alone.
    pub order: Option<ColumnOrder>,
    /// The indexes to make, once every column above is in its final shape
    /// and ahead of the constraints.
    ///
    /// Each is a `CREATE INDEX` of its own, the statement [`plan_create`]
    /// writes after a `CREATE TABLE`. A column renamed in
    /// [`TableAlter::changes`] is named by its new name.
    pub add_indexes: Vec<TableIndex>,
    /// The constraints to add, once every column above is in its final shape.
    ///
    /// The clause is the one [`plan_create`] writes inside a `CREATE TABLE`,
    /// after an `ALTER TABLE t ADD`. A key over a column renamed in
    /// [`TableAlter::changes`] names it by its new name.
    pub add_constraints: Vec<TableConstraint>,
    /// The table's new **bare** name.
    ///
    /// Bare because that is what every product takes: a rename moves a table
    /// within its schema, and none of them accepts a qualified target.
    pub rename_to: Option<String>,
}

impl TableAlter {
    /// An empty alter against `table`.
    ///
    /// ```
    /// use rudbman_sql::TableAlter;
    ///
    /// let alter = TableAlter::new(["app", "orders"]);
    /// assert_eq!(alter.table, ["app", "orders"]);
    /// assert!(alter.is_empty());
    /// ```
    pub fn new(table: impl IntoIterator<Item = impl Into<String>>) -> Self {
        TableAlter {
            table: table.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Whether there is nothing to apply.
    pub fn is_empty(&self) -> bool {
        self.drop_constraints.is_empty()
            && self.drop_indexes.is_empty()
            && self.adds.is_empty()
            && self.changes.is_empty()
            && self.drops.is_empty()
            && self.order.is_none()
            && self.add_indexes.is_empty()
            && self.add_constraints.is_empty()
            && self.rename_to.is_none()
    }
}

/// What a foreign key does to the rows that reference a row when that row is
/// deleted or its key updated: `ON DELETE CASCADE` and its kin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReferentialAction {
    /// `NO ACTION`: refuse, at the end of the statement.
    NoAction,
    /// `RESTRICT`: refuse, at once.
    Restrict,
    /// `CASCADE`: delete the referencing rows, or update their keys.
    Cascade,
    /// `SET NULL`: set the referencing columns to NULL.
    SetNull,
    /// `SET DEFAULT`: set the referencing columns to their defaults.
    SetDefault,
}

impl ReferentialAction {
    /// Every action, in the order they are offered.
    pub const ALL: [Self; 5] = [
        Self::NoAction,
        Self::Restrict,
        Self::Cascade,
        Self::SetNull,
        Self::SetDefault,
    ];

    /// The action as SQL spells it after `ON DELETE` or `ON UPDATE`.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::NoAction => "NO ACTION",
            Self::Restrict => "RESTRICT",
            Self::Cascade => "CASCADE",
            Self::SetNull => "SET NULL",
            Self::SetDefault => "SET DEFAULT",
        }
    }

    /// The action a JDBC `DatabaseMetaData` rule code means: `importedKeyCascade`
    /// is 0, `Restrict` 1, `SetNull` 2, `NoAction` 3 and `SetDefault` 4.
    pub fn from_jdbc(code: i64) -> Option<Self> {
        match code {
            0 => Some(Self::Cascade),
            1 => Some(Self::Restrict),
            2 => Some(Self::SetNull),
            3 => Some(Self::NoAction),
            4 => Some(Self::SetDefault),
            _ => None,
        }
    }
}

/// The referential actions a product takes, after `ON DELETE` and after
/// `ON UPDATE`; see [`referential_actions`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionsTaken {
    /// The actions `ON DELETE` takes.
    pub on_delete: &'static [ReferentialAction],
    /// The actions `ON UPDATE` takes. Empty on a product with no `ON UPDATE`
    /// clause at all: Oracle.
    pub on_update: &'static [ReferentialAction],
}

/// The referential actions this dialect writes, for a surface that should
/// offer no others.
///
/// The same table the generator refuses by, so the two cannot disagree.
pub fn referential_actions(dialect: &Dialect) -> ActionsTaken {
    let style = dialect.vendor().alter_style();
    ActionsTaken {
        on_delete: style.on_delete,
        on_update: style.on_update,
    }
}

/// A table-level constraint, written into the `CREATE` that gives it life or
/// added to a table that exists.
///
/// Every variant carries an optional name. A named one is written
/// `CONSTRAINT <name> PRIMARY KEY (...)`; an unnamed one omits the prefix and
/// lets the server choose. Both are wanted, and the [module
/// documentation](self) says why.
///
/// ```
/// use rudbman_sql::TableConstraint;
///
/// let pk = TableConstraint::primary_key(["id"]).with_name("orders_pk");
/// assert_eq!(pk.name(), Some("orders_pk"));
///
/// // A foreign key with no referenced columns means the target's own key.
/// let fk = TableConstraint::foreign_key(["cust_id"], ["app", "customers"]);
/// assert_eq!(fk.name(), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableConstraint {
    /// The table's primary key.
    PrimaryKey {
        /// The constraint's name, or `None` to let the server choose one.
        name: Option<String>,
        /// The columns it covers, in key order.
        columns: Vec<String>,
    },
    /// A uniqueness constraint.
    Unique {
        /// The constraint's name, or `None` to let the server choose one.
        name: Option<String>,
        /// The columns it covers.
        columns: Vec<String>,
    },
    /// A reference to another table.
    ForeignKey {
        /// What deleting a referenced row does, or `None` for the server's own
        /// default, which writes no clause.
        on_delete: Option<ReferentialAction>,
        /// What updating a referenced key does, or `None` for the default.
        on_update: Option<ReferentialAction>,
        /// The constraint's name, or `None` to let the server choose one.
        name: Option<String>,
        /// This table's columns that make up the reference.
        columns: Vec<String>,
        /// The referenced table's name parts, most significant first.
        ///
        /// Qualified exactly as [`TableCreate::table`] is: a reference across
        /// schemas is the ordinary case, and the target is not always in the
        /// one being written into.
        references: Vec<String>,
        /// The referenced columns.
        ///
        /// Empty means "the referenced table's own primary key", which most
        /// products read an omitted list as — and which is the form that stays
        /// correct when that key is later re-ordered. **The MySQL family is
        /// not among them**: MySQL and MariaDB alike resolve no reference on
        /// their own, so an empty list there is
        /// [`Unsupported::ReferenceWithoutColumns`] rather than a statement
        /// they would refuse. A non-empty list has to be exactly as long as
        /// `columns`.
        referenced_columns: Vec<String>,
    },
}

impl TableConstraint {
    /// A primary key over `columns`, unnamed.
    pub fn primary_key(columns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        TableConstraint::PrimaryKey {
            name: None,
            columns: columns.into_iter().map(Into::into).collect(),
        }
    }

    /// A uniqueness constraint over `columns`, unnamed.
    pub fn unique(columns: impl IntoIterator<Item = impl Into<String>>) -> Self {
        TableConstraint::Unique {
            name: None,
            columns: columns.into_iter().map(Into::into).collect(),
        }
    }

    /// A foreign key from `columns` to the primary key of `references`,
    /// unnamed.
    ///
    /// The referenced columns are left out, which is how most products spell
    /// "whatever that table's key is" — but not MySQL or MariaDB, which refuse
    /// the shape outright ([`Unsupported::ReferenceWithoutColumns`]).
    /// [`TableConstraint::foreign_key_to`] names them instead, and is the form
    /// to build when the dialect may be either of those.
    pub fn foreign_key(
        columns: impl IntoIterator<Item = impl Into<String>>,
        references: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self::foreign_key_to(columns, references, std::iter::empty::<String>())
    }

    /// A foreign key from `columns` to named `referenced_columns` of
    /// `references`, unnamed.
    pub fn foreign_key_to(
        columns: impl IntoIterator<Item = impl Into<String>>,
        references: impl IntoIterator<Item = impl Into<String>>,
        referenced_columns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        TableConstraint::ForeignKey {
            on_delete: None,
            on_update: None,
            name: None,
            columns: columns.into_iter().map(Into::into).collect(),
            references: references.into_iter().map(Into::into).collect(),
            referenced_columns: referenced_columns.into_iter().map(Into::into).collect(),
        }
    }

    /// This foreign key with `on_delete` and `on_update` as its actions;
    /// `None` leaves either to the server. Nothing on the other two kinds.
    pub fn with_actions(
        mut self,
        delete: Option<ReferentialAction>,
        update: Option<ReferentialAction>,
    ) -> Self {
        if let TableConstraint::ForeignKey {
            on_delete,
            on_update,
            ..
        } = &mut self
        {
            *on_delete = delete;
            *on_update = update;
        }
        self
    }

    /// Gives the constraint a name, which is the name it will be dropped by.
    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        let slot = match &mut self {
            TableConstraint::PrimaryKey { name, .. }
            | TableConstraint::Unique { name, .. }
            | TableConstraint::ForeignKey { name, .. } => name,
        };
        *slot = Some(name.into());
        self
    }

    /// The constraint's name, where it has one.
    pub fn name(&self) -> Option<&str> {
        match self {
            TableConstraint::PrimaryKey { name, .. }
            | TableConstraint::Unique { name, .. }
            | TableConstraint::ForeignKey { name, .. } => name.as_deref(),
        }
    }

    /// The columns of this table that the constraint covers.
    pub fn columns(&self) -> &[String] {
        match self {
            TableConstraint::PrimaryKey { columns, .. }
            | TableConstraint::Unique { columns, .. }
            | TableConstraint::ForeignKey { columns, .. } => columns,
        }
    }

    /// The SQL keyword that introduces the clause.
    const fn keyword(&self) -> &'static str {
        match self {
            TableConstraint::PrimaryKey { .. } => "PRIMARY KEY",
            TableConstraint::Unique { .. } => "UNIQUE",
            TableConstraint::ForeignKey { .. } => "FOREIGN KEY",
        }
    }
}

/// One index, made by a `CREATE INDEX` of its own on a table that exists or
/// on one being created.
///
/// Not a clause of the table the way a [`TableConstraint`] is: no product but
/// MySQL takes an index inside a `CREATE TABLE`, so it is always a statement
/// of its own, after the table's. Its columns are names, in key order, and
/// nothing else — no sort direction, no expression, no `WHERE`, no method or
/// included columns; see the [module documentation](self).
///
/// ```
/// use rudbman_sql::{Dialect, TableAlter, TableIndex, plan_alter};
///
/// let mut alter = TableAlter::new(["app", "orders"]);
/// alter
///     .add_indexes
///     .push(TableIndex::new("orders_by_customer", ["cust_id", "placed"]).with_unique(true));
///
/// assert_eq!(
///     plan_alter(&alter, &Dialect::POSTGRES).unwrap(),
///     ["CREATE UNIQUE INDEX orders_by_customer ON app.orders (cust_id, placed)"]
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableIndex {
    /// Its **bare** name.
    ///
    /// Required, where a constraint's is optional: every product but
    /// PostgreSQL refuses a `CREATE INDEX` without one, and it is the only
    /// thing a later `DROP INDEX` has to go by. Empty is
    /// [`DdlError::NoIndexName`].
    pub name: String,
    /// The columns it covers, in key order: an index on `(a, b)` answers a
    /// search on `a` and one on `(b, a)` does not.
    pub columns: Vec<String>,
    /// Whether it refuses two rows with the same key: `CREATE UNIQUE INDEX`.
    pub unique: bool,
}

impl TableIndex {
    /// A plain index called `name` over `columns`, in key order.
    pub fn new(
        name: impl Into<String>,
        columns: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        TableIndex {
            name: name.into(),
            columns: columns.into_iter().map(Into::into).collect(),
            unique: false,
        }
    }

    /// This index, `UNIQUE` or not.
    pub fn with_unique(mut self, unique: bool) -> Self {
        self.unique = unique;
        self
    }
}

/// One table to create, and the input to [`plan_create`].
///
/// A table is its name, its columns in the order they are written, and the
/// table-level constraints that come with it. There is nothing else: a
/// column's type and default are the user's own SQL, and auto-increment is
/// part of the type text rather than a field here — see the [module
/// documentation](self).
///
/// ```
/// use rudbman_sql::{ColumnDef, Dialect, TableConstraint, TableCreate, plan_create};
///
/// let mut create = TableCreate::new(["app", "orders"]);
/// assert!(create.is_empty());
///
/// create.columns.push(ColumnDef::new("id", "integer").with_not_null(true));
/// create.constraints.push(TableConstraint::primary_key(["id"]));
///
/// assert_eq!(
///     plan_create(&create, &Dialect::POSTGRES).unwrap(),
///     [["CREATE TABLE app.orders (", "  id integer NOT NULL,", "  PRIMARY KEY (id)", ")"].join("\n")]
/// );
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableCreate {
    /// The table's name parts, most significant first: catalog, schema, name.
    ///
    /// Empty, or holding an empty part, is [`DdlError::NoTable`], exactly as
    /// [`TableAlter::table`] is.
    pub table: Vec<String>,
    /// The columns, in the order they are written into the statement.
    ///
    /// A server is free to store them in another order, which is why the pane
    /// re-reads the catalog after an apply rather than trusting this list.
    pub columns: Vec<ColumnDef>,
    /// The table-level constraints, in the order they are written.
    pub constraints: Vec<TableConstraint>,
    /// The indexes made on it, one `CREATE INDEX` each after the
    /// `CREATE TABLE`, in this order.
    pub indexes: Vec<TableIndex>,
}

impl TableCreate {
    /// An empty create of `table`.
    ///
    /// ```
    /// use rudbman_sql::TableCreate;
    ///
    /// let create = TableCreate::new(["app", "orders"]);
    /// assert_eq!(create.table, ["app", "orders"]);
    /// assert!(create.is_empty());
    /// ```
    pub fn new(table: impl IntoIterator<Item = impl Into<String>>) -> Self {
        TableCreate {
            table: table.into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// Whether nothing has been staged into the table yet.
    ///
    /// The name is not part of it: a pane opens with a name field and no rows,
    /// and that table is empty in every sense a caller cares about. Note that
    /// an empty create is not an empty batch the way an empty [`TableAlter`]
    /// is — [`plan_create`] refuses it, because a `CREATE TABLE` with no
    /// columns is not a statement any server will take.
    pub fn is_empty(&self) -> bool {
        self.columns.is_empty() && self.constraints.is_empty() && self.indexes.is_empty()
    }
}

/// What a dialect cannot express, in [`DdlError::Unsupported`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unsupported {
    /// Changing a column's type.
    ColumnType,
    /// Changing whether a column accepts NULL.
    Nullability,
    /// Setting or dropping a column's default.
    Default,
    /// Dropping a constraint.
    ConstraintDrop,
    /// Adding a constraint to a table that exists.
    ConstraintAdd,
    /// Writing a foreign key that does not name the columns it references.
    ///
    /// The MySQL family's alone, and the one entry in this enum that was found
    /// by sending the statement rather than by reading a manual: the container
    /// tests in
    /// `rudbman-jdbc` ran `FOREIGN KEY (c) REFERENCES parent` against a real
    /// server and got error 1239, *"Incorrect foreign key definition for
    /// 'fk': Key reference and table reference don't match"* — a message that
    /// names neither the omission nor the fix, which is exactly the case this
    /// enum exists to catch first.
    ReferenceWithoutColumns,
    /// Renaming the table, which Firebird has no statement for.
    TableRename,
    /// Moving a column to another place in the table, which only the MySQL
    /// family and Firebird have a statement for.
    ColumnOrder,
    /// A foreign key's `ON DELETE` or `ON UPDATE` action that the product does
    /// not take: Oracle has no `ON UPDATE` at all, and no product but
    /// PostgreSQL, H2, SQLite and CockroachDB takes all five.
    ReferentialAction,
}

impl Unsupported {
    /// Every kind, in declaration order.
    pub const ALL: [Self; 9] = [
        Self::ColumnType,
        Self::Nullability,
        Self::Default,
        Self::ConstraintDrop,
        Self::ConstraintAdd,
        Self::ReferenceWithoutColumns,
        Self::TableRename,
        Self::ColumnOrder,
        Self::ReferentialAction,
    ];
}

/// Why an alter could not be turned into statements.
///
/// Most variants are a caller mistake — a table with no name, a change list
/// holding a row that did not change. [`DdlError::Unsupported`] is the one that
/// is worth showing to the user as it stands: it names the product and the
/// reason, which is more than the server's answer to a statement written
/// anyway would have said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DdlError {
    /// The table has no name, or one of its parts is empty.
    NoTable,
    /// A column was named by the empty string — in an add, a drop, either side
    /// of a change, or a constraint's column list.
    NoColumnName,
    /// A [`TableCreate`] with no columns. `CREATE TABLE t ()` is a syntax
    /// error on every product, and a caller that sends one has not finished
    /// rather than asked for something exotic.
    NoColumns,
    /// A [`TableConstraint`] that covers no columns.
    NoConstraintColumns {
        /// Which constraint, as [`DdlError`] can point at one: its name where
        /// it has one, and otherwise the keyword of its kind, which is all an
        /// unnamed constraint has to be pointed at by.
        constraint: String,
    },
    /// A [`TableConstraint`] whose name is `Some("")`.
    ///
    /// An empty name is not the same as no name: `None` says "let the server
    /// choose", and a caller sending `Some("")` has a blank field it has not
    /// decided about. Refused for the reason [`DdlError::NoNewName`] is.
    NoConstraintName,
    /// A [`TableIndex`] with no name, or an index drop that names none.
    ///
    /// Not [`DdlError::NoConstraintName`]'s case: a constraint may be left for
    /// the server to name, and an index may not — see [`TableIndex::name`].
    NoIndexName,
    /// A [`TableIndex`] that covers no columns.
    NoIndexColumns {
        /// The index, by its name.
        index: String,
    },
    /// A [`TableConstraint::ForeignKey`] that names no table to reference, or
    /// one of whose name parts is empty.
    NoReferencedTable {
        /// Which constraint, named as [`DdlError::NoConstraintColumns`] names
        /// one.
        constraint: String,
    },
    /// A [`TableConstraint::ForeignKey`] whose two column lists are of
    /// different lengths.
    ReferenceArity {
        /// Which constraint, named as [`DdlError::NoConstraintColumns`] names
        /// one.
        constraint: String,
        /// How many columns this table puts into the reference.
        columns: usize,
        /// How many columns it names on the other side.
        referenced: usize,
    },
    /// A statement that has to restate the column's type has none to restate.
    NoTypeSql {
        /// The column's name, for the message shown to the user.
        column: String,
    },
    /// A [`ColumnChange`] whose two sides are equal. A column with nothing
    /// changed does not belong in [`TableAlter::changes`].
    NoChange {
        /// The column's name.
        column: String,
    },
    /// [`TableAlter::rename_to`] is `Some("")`.
    NoNewName,
    /// A [`ColumnOrder`] whose two lists do not name the same columns, or name
    /// one twice. Always a caller's mistake: both lists are built from one
    /// table.
    OrderMismatch,
    /// This dialect has no way to express the change. See the [module
    /// documentation](self).
    Unsupported {
        /// The dialect that cannot express it.
        dialect: Dialect,
        /// What could not be expressed.
        what: Unsupported,
        /// The column it was asked of, where one is involved.
        column: Option<String>,
    },
}

impl fmt::Display for DdlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DdlError::NoTable => f.write_str("the table has no usable name"),
            DdlError::NoColumnName => f.write_str("a column in the alter has no name"),
            DdlError::NoTypeSql { column } => write!(
                f,
                "column `{column}` has no type text, and the statement to be written has to \
                 restate it: an added column names its type, and MySQL and SQL Server restate \
                 the whole definition on a change"
            ),
            DdlError::NoColumns => f.write_str(
                "the table has no columns, and a CREATE TABLE with an empty column list is a \
                 syntax error on every product",
            ),
            DdlError::NoConstraintColumns { constraint } => write!(
                f,
                "constraint `{constraint}` names no columns, and a key over nothing is not a key"
            ),
            DdlError::NoConstraintName => f.write_str(
                "a constraint's name is empty: leave it unset to let the server name the \
                 constraint, which is not the same as naming it nothing",
            ),
            DdlError::NoIndexName => f.write_str(
                "an index has no name, and it needs one: every product but PostgreSQL refuses a \
                 CREATE INDEX without one, and a DROP INDEX has nothing else to go by",
            ),
            DdlError::NoIndexColumns { index } => write!(
                f,
                "index `{index}` names no columns, and an index over nothing is not an index"
            ),
            DdlError::NoReferencedTable { constraint } => write!(
                f,
                "foreign key `{constraint}` has no usable name for the table it references"
            ),
            DdlError::ReferenceArity {
                constraint,
                columns,
                referenced,
            } => write!(
                f,
                "foreign key `{constraint}` names {columns} columns on this side and {referenced} \
                 on the other, and a reference whose two sides are of different lengths is \
                 rejected by every server"
            ),
            DdlError::NoChange { column } => write!(
                f,
                "column `{column}` is unchanged, so it does not belong in the change list"
            ),
            DdlError::NoNewName => f.write_str("the table's new name is empty"),
            DdlError::OrderMismatch => f.write_str(
                "the wanted column order does not name the columns the table has, once each",
            ),
            DdlError::Unsupported {
                dialect,
                what,
                column,
            } => {
                let action = match what {
                    Unsupported::ColumnType => "change the type",
                    Unsupported::Nullability => "change whether NULL is accepted",
                    Unsupported::Default => "change the default",
                    Unsupported::ConstraintDrop => "drop a constraint",
                    Unsupported::ConstraintAdd => "add a constraint to a table that exists",
                    Unsupported::ReferenceWithoutColumns => {
                        "write a foreign key that does not name the columns it references"
                    }
                    Unsupported::TableRename => "rename a table",
                    Unsupported::ColumnOrder => "move a column",
                    Unsupported::ReferentialAction => {
                        "write a foreign key with that ON DELETE or ON UPDATE action"
                    }
                };
                let vendor = dialect.vendor();
                let reason = vendor
                    .unsupported_reason(*what)
                    .unwrap_or("this product has no ALTER TABLE form for it");
                write!(f, "{} cannot {action}", vendor.product())?;
                if let Some(column) = column {
                    write!(f, " of column `{column}`")?;
                }
                write!(f, ": {reason}")
            }
        }
    }
}

impl std::error::Error for DdlError {}

/// How a column rename is spelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColumnRename {
    /// `ALTER TABLE t RENAME COLUMN a TO b`: PostgreSQL, Oracle, SQLite,
    /// generic.
    RenameColumn,
    /// `ALTER TABLE t ALTER COLUMN a RENAME TO b`: H2.
    AlterRenameTo,
    /// `ALTER TABLE t CHANGE COLUMN a <definition of b>`: MySQL, which had no
    /// `RENAME COLUMN` before 8.0 and whose version this client cannot see.
    /// The form restates the definition, so it carries the attribute changes
    /// too and a rename-and-retype is one statement.
    Change,
    /// `EXEC sp_rename '<table>.<column>', '<new name>', 'COLUMN'`: SQL
    /// Server, which has no `ALTER` form at all.
    SpRename,
    /// `ALTER TABLE t ALTER COLUMN a TO b`: Firebird, which takes neither
    /// `RENAME COLUMN` nor H2's `RENAME TO`.
    AlterTo,
}

/// How a column's type, nullability and default are changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrStyle {
    /// One independent clause per attribute, one statement each: PostgreSQL,
    /// H2, generic.
    Clauses,
    /// One statement restating the whole definition: MySQL's `MODIFY COLUMN`.
    Restate,
    /// One statement restating only what changed: Oracle's `MODIFY (...)`.
    ModifyChanged,
    /// One statement carrying type and nullability together, and no way to
    /// change a default: SQL Server's `ALTER COLUMN`.
    TypeWithNull,
    /// No statement at all: SQLite, where the table would have to be rebuilt.
    Rebuild,
}

/// How a constraint is dropped — and whether one can be added to a table that
/// exists, which every product that drops one by statement can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropStyle {
    /// `DROP CONSTRAINT n`, whatever the kind.
    Named,
    /// One spelling per kind: the MySQL family, which has no generic form for
    /// a key or an index.
    ///
    /// The check constraint is the one the two members disagree about, so it
    /// is carried rather than written: `DROP CHECK n` on MySQL, which is the
    /// only spelling it has had since 8.0.16 and would answer 1064 for the
    /// other, and `DROP CONSTRAINT n` on MariaDB, which is the only spelling
    /// *it* has had since 10.2.22 and answers 1064 for MySQL's. A field is how
    /// that fits the record: the difference between the two products is a
    /// string in one row, not a branch in this emitter.
    PerKind {
        /// The word `DROP` takes for a check constraint: `CHECK` or
        /// `CONSTRAINT`.
        check: &'static str,
    },
    /// Not at all, and none can be added either: SQLite, whose `ALTER TABLE`
    /// has no constraint clause in either direction. Both are
    /// [`Unsupported`] — [`Unsupported::ConstraintDrop`] and
    /// [`Unsupported::ConstraintAdd`].
    Rebuild,
}

/// How the table itself is renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TableRename {
    /// `ALTER TABLE t RENAME TO n`.
    RenameTo,
    /// `RENAME TABLE t TO n`: Db2, whose `ALTER TABLE` has no rename clause.
    RenameTable,
    /// `EXEC sp_rename '<table>', '<new name>'`: SQL Server.
    SpRename,
    /// Not at all: Firebird, which has no way to rename a table. A rename is
    /// [`Unsupported::TableRename`].
    None,
}

/// How a column is moved to another place in its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColumnMove {
    /// Not at all: the standard has no column order to change, and nearly
    /// every product would have to rebuild the table. A move is
    /// [`Unsupported::ColumnOrder`].
    None,
    /// `ALTER TABLE t MODIFY COLUMN <definition> FIRST | AFTER p`: the MySQL
    /// family, which restates the whole column to move it — from
    /// [`MovedColumn::definition`] where the caller has the server's text.
    Restate,
    /// `ALTER TABLE t ALTER COLUMN c POSITION n`: Firebird, by a one-based
    /// position that shifts the columns after it.
    Position,
}

/// How a `CREATE INDEX` names the index and the table it is on.
///
/// The index goes in the table's own schema on every product, and the products
/// disagree about which of the two names says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexCreate {
    /// `CREATE INDEX i ON s.t`: the index takes the table's schema by itself,
    /// and a qualified name is a syntax error. PostgreSQL, SQL Server, the
    /// MySQL family, generic.
    Bare,
    /// `CREATE INDEX s.i ON s.t`: Oracle, Db2 and H2, where a bare name puts
    /// the index in the session's current schema — not the table's, and not
    /// where the drop below looks for it.
    Qualified,
    /// `CREATE INDEX s.i ON t`: SQLite, whose grammar takes the schema on the
    /// index and refuses it on the table.
    QualifiedOnBare,
}

/// How an index is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IndexDrop {
    /// `DROP INDEX s.i`: an index is a schema object of its own. PostgreSQL,
    /// Oracle, Db2, H2, SQLite, generic.
    Qualified,
    /// `DROP INDEX i ON s.t`: SQL Server and the MySQL family, where an index
    /// is named within its table and two tables may each have an `ix`.
    OnTable,
}

/// The per-dialect spellings of one `ALTER TABLE`, and the two disagreements a
/// `CREATE TABLE` runs into.
///
/// A flat record, one row per dialect in that dialect's own file, in the shape
/// and for the reason [`Syntax`](crate::Syntax) is one: every place the
/// products disagree is listed once, so adding a dialect is adding a row
/// rather than editing a branch in each emitter. That is why
/// [`named_reference_columns`](AlterStyle::named_reference_columns) is a field
/// here rather than a `DialectId::MySql` test at the one site that reads it —
/// a reader looking for "where do the products differ" should find all of it
/// in one record, including the rows a `CREATE` cares about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AlterStyle {
    /// The keyword that adds a column: `ADD COLUMN`, or the bare `ADD` that
    /// Oracle and SQL Server require.
    pub(crate) add: &'static str,
    /// The keyword that drops a column: `DROP COLUMN`, or the bare `DROP`
    /// Firebird requires.
    pub(crate) drop: &'static str,
    /// What `ALTER COLUMN c` takes ahead of a new type in the
    /// [`AttrStyle::Clauses`] style: the standard's `SET DATA TYPE`, or the
    /// bare `TYPE` of Firebird, which takes no other.
    pub(crate) retype: &'static str,
    /// The statement a unique constraint is dropped by, for a product that
    /// drops one as the index it is rather than as a constraint: CockroachDB's
    /// `DROP INDEX {table}@{constraint} CASCADE`. `{table}` is the table as
    /// the rest of the batch names it, `{constraint}` the constraint, quoted.
    /// `None` is [`Self::constraints`]' spelling.
    pub(crate) unique_drop: Option<&'static str>,
    /// `DEFAULT` precedes `NOT NULL` inside a column definition.
    ///
    /// Oracle, whose grammar puts the default in the datatype clause, ahead of
    /// the inline constraints. Everyone else documents the reverse. One of the
    /// two fields [`plan_create`] reads: a column definition is the same
    /// fragment inside a `CREATE TABLE` as it is after an `ADD`.
    pub(crate) default_first: bool,
    /// A `REFERENCES` clause has to name the columns it references.
    ///
    /// MySQL and MariaDB, which resolve no reference on their own and answer
    /// error 1239 for a `FOREIGN KEY (c) REFERENCES parent` that every other
    /// product reads as the parent's own primary key. The other field
    /// [`plan_create`] reads, and the one that turns into
    /// [`Unsupported::ReferenceWithoutColumns`].
    pub(crate) named_reference_columns: bool,
    /// How a column rename is spelled.
    pub(crate) column_rename: ColumnRename,
    /// How a column's attributes are changed.
    pub(crate) attrs: AttrStyle,
    /// How a constraint is dropped.
    pub(crate) constraints: DropStyle,
    /// How the table is renamed.
    pub(crate) table_rename: TableRename,
    /// How a column is moved to another place.
    pub(crate) column_move: ColumnMove,
    /// The actions a foreign key's `ON DELETE` takes here.
    pub(crate) on_delete: &'static [ReferentialAction],
    /// The actions its `ON UPDATE` takes here; empty for none at all.
    pub(crate) on_update: &'static [ReferentialAction],
    /// How a `CREATE INDEX` names the index and its table.
    pub(crate) index_create: IndexCreate,
    /// How an index is dropped.
    pub(crate) index_drop: IndexDrop,
    /// A changed type, a changed nullability or a dropped column leaves the
    /// table in *reorg pending*, and the batch ends with the `REORG` that
    /// clears it.
    ///
    /// Db2 only. Its catalog takes the `ALTER` at once, but the rows are not
    /// rewritten, and until a `REORG TABLE` rewrites them every `INSERT`,
    /// `UPDATE` and `DELETE` on the table answers SQL0668N reason code 7 — a
    /// structure edit that left the table unwritable would be a half-applied
    /// one. `REORG` is a command rather than SQL, so it goes through
    /// `SYSPROC.ADMIN_CMD`. A widened `VARCHAR` is one type change that does
    /// not need it, but telling that apart would mean reading the type text
    /// this module passes through unread, and an unneeded `REORG` costs time
    /// where a missing one costs the table.
    pub(crate) reorg: bool,
}

impl AlterStyle {
    /// Standard SQL, and what each product's row starts from.
    pub(crate) const STANDARD: Self = Self {
        add: "ADD COLUMN",
        drop: "DROP COLUMN",
        retype: "SET DATA TYPE",
        unique_drop: None,
        default_first: false,
        named_reference_columns: false,
        column_rename: ColumnRename::RenameColumn,
        attrs: AttrStyle::Clauses,
        constraints: DropStyle::Named,
        table_rename: TableRename::RenameTo,
        column_move: ColumnMove::None,
        on_delete: &ReferentialAction::ALL,
        on_update: &ReferentialAction::ALL,
        index_create: IndexCreate::Bare,
        index_drop: IndexDrop::Qualified,
        reorg: false,
    };
}

/// Turns one table's staged structure edits into the statements that apply
/// them.
///
/// The batch is ordered constraint drops, index drops, column adds, column
/// changes, column drops, column moves, index creates, constraint adds, table
/// rename; see the [module documentation](self)
/// for why, and for why a statement is a string with nothing bound to it.
///
/// A dialect that cannot express one of the changes is
/// [`DdlError::Unsupported`] rather than a statement it would reject — SQLite
/// has no `ALTER` for a column's type, nullability or default, and SQL Server
/// none for a default:
///
/// ```
/// use rudbman_sql::{ColumnDef, Dialect, TableAlter, plan_alter};
///
/// let mut alter = TableAlter::new(["orders"]);
/// alter.adds.push(ColumnDef::new("qty", "NUMBER").with_not_null(true).with_default("0"));
///
/// // Oracle wants a bare `ADD`, and the default ahead of `NOT NULL`.
/// assert_eq!(
///     plan_alter(&alter, &Dialect::ORACLE).unwrap(),
///     [r#"ALTER TABLE "orders" ADD "qty" NUMBER DEFAULT 0 NOT NULL"#]
/// );
/// // PostgreSQL takes the standard spelling.
/// assert_eq!(
///     plan_alter(&alter, &Dialect::POSTGRES).unwrap(),
///     ["ALTER TABLE orders ADD COLUMN qty NUMBER NOT NULL DEFAULT 0"]
/// );
/// ```
pub fn plan_alter(alter: &TableAlter, dialect: &Dialect) -> Result<Vec<String>, DdlError> {
    if alter.is_empty() {
        return Ok(Vec::new());
    }
    if alter.table.is_empty() || alter.table.iter().any(|part| part.is_empty()) {
        return Err(DdlError::NoTable);
    }
    let table = dialect.qualify(alter.table.iter().map(String::as_str));
    let style = dialect.vendor().alter_style();

    let mut batch = Vec::new();
    for constraint in &alter.drop_constraints {
        batch.push(drop_constraint(&table, constraint, style, dialect)?);
    }
    for name in &alter.drop_indexes {
        batch.push(drop_index(&alter.table, name, style, dialect)?);
    }
    for column in &alter.adds {
        batch.push(format!(
            "ALTER TABLE {table} {} {}",
            style.add,
            column_def(column, style, dialect)?
        ));
    }
    for change in &alter.changes {
        change_column(&mut batch, &table, change, style, dialect)?;
    }
    for name in &alter.drops {
        let name = named(name)?;
        batch.push(format!(
            "ALTER TABLE {table} {} {}",
            style.drop,
            dialect.quote_ident(name)
        ));
    }
    if let Some(order) = &alter.order {
        move_columns(&mut batch, &table, order, style, dialect)?;
    }
    // Before the table rename, so the command names the table the way every
    // statement above it did; Db2 renames a table in reorg pending as readily
    // as any other.
    if style.reorg && needs_reorg(alter) {
        batch.push(format!(
            "CALL SYSPROC.ADMIN_CMD('REORG TABLE {}')",
            quote_literal(&table)
        ));
    }
    for index in &alter.add_indexes {
        batch.push(create_index(&alter.table, index, style, dialect)?);
    }
    for constraint in &alter.add_constraints {
        if style.constraints == DropStyle::Rebuild {
            return Err(DdlError::Unsupported {
                dialect: *dialect,
                what: Unsupported::ConstraintAdd,
                column: None,
            });
        }
        batch.push(format!(
            "ALTER TABLE {table} ADD {}",
            table_constraint(constraint, style, dialect)?
        ));
    }
    if let Some(new_name) = &alter.rename_to {
        if new_name.is_empty() {
            return Err(DdlError::NoNewName);
        }
        batch.push(rename_table(&table, new_name, style, dialect)?);
    }
    Ok(batch)
}

/// Turns one table's definition into the statements that create it.
///
/// The `CREATE TABLE`, and after it one `CREATE INDEX` for each of
/// [`TableCreate::indexes`]. The first is written across several lines: it is
/// the confirmation the user reads before it runs, and the [module
/// documentation](self) says why that and the rest of the shape are what they
/// are.
///
/// Unlike [`plan_alter`], an empty input is an error rather than an empty
/// batch — `CREATE TABLE t ()` is a syntax error everywhere, so a
/// [`TableCreate`] with no columns is [`DdlError::NoColumns`].
///
/// ```
/// use rudbman_sql::{ColumnDef, Dialect, TableConstraint, TableCreate, plan_create};
///
/// let mut create = TableCreate::new(["app", "orders"]);
/// create.columns.push(ColumnDef::new("id", "integer").with_not_null(true));
/// create.columns.push(ColumnDef::new("cust_id", "integer"));
/// create.columns.push(ColumnDef::new("note", "varchar(80)").with_default("''"));
/// create.constraints.push(TableConstraint::primary_key(["id"]).with_name("orders_pk"));
/// create
///     .constraints
///     .push(TableConstraint::foreign_key(["cust_id"], ["app", "customers"]));
///
/// assert_eq!(
///     plan_create(&create, &Dialect::POSTGRES).unwrap(),
///     [[
///         "CREATE TABLE app.orders (",
///         "  id integer NOT NULL,",
///         "  cust_id integer,",
///         "  note varchar(80) DEFAULT '',",
///         "  CONSTRAINT orders_pk PRIMARY KEY (id),",
///         "  FOREIGN KEY (cust_id) REFERENCES app.customers",
///         ")",
///     ]
///     .join("\n")]
/// );
/// ```
pub fn plan_create(create: &TableCreate, dialect: &Dialect) -> Result<Vec<String>, DdlError> {
    if create.table.is_empty() || create.table.iter().any(|part| part.is_empty()) {
        return Err(DdlError::NoTable);
    }
    if create.columns.is_empty() {
        return Err(DdlError::NoColumns);
    }
    let table = dialect.qualify(create.table.iter().map(String::as_str));
    let style = dialect.vendor().alter_style();

    let mut items = Vec::with_capacity(create.columns.len() + create.constraints.len());
    for column in &create.columns {
        items.push(column_def(column, style, dialect)?);
    }
    for constraint in &create.constraints {
        items.push(table_constraint(constraint, style, dialect)?);
    }

    let body = items
        .iter()
        .map(|item| format!("{CREATE_INDENT}{item}"))
        .collect::<Vec<_>>()
        .join(",\n");
    let mut batch = vec![format!("CREATE TABLE {table} (\n{body}\n)")];
    for index in &create.indexes {
        batch.push(create_index(&create.table, index, style, dialect)?);
    }
    Ok(batch)
}

/// What one line of a `CREATE TABLE` body is indented by.
///
/// Two spaces, because the statement is shown in a preview whose width is the
/// pane's rather than a terminal's, and a deeper indent buys nothing that a
/// wrapped line does not take back.
const CREATE_INDENT: &str = "  ";

/// One table-level constraint clause, with the `CONSTRAINT <name>` prefix that
/// a named one takes and an unnamed one does not.
fn table_constraint(
    constraint: &TableConstraint,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    let label = || match constraint.name() {
        Some(name) => name.to_string(),
        None => constraint.keyword().to_string(),
    };
    let prefix = match constraint.name() {
        Some("") => return Err(DdlError::NoConstraintName),
        Some(name) => format!("CONSTRAINT {} ", dialect.quote_ident(name)),
        None => String::new(),
    };
    if constraint.columns().is_empty() {
        return Err(DdlError::NoConstraintColumns {
            constraint: label(),
        });
    }
    let columns = column_list(constraint.columns(), dialect)?;
    let keyword = constraint.keyword();

    Ok(match constraint {
        TableConstraint::PrimaryKey { .. } | TableConstraint::Unique { .. } => {
            format!("{prefix}{keyword} ({columns})")
        }
        TableConstraint::ForeignKey {
            references,
            referenced_columns,
            on_delete,
            on_update,
            ..
        } => {
            if references.is_empty() || references.iter().any(|part| part.is_empty()) {
                return Err(DdlError::NoReferencedTable {
                    constraint: label(),
                });
            }
            if referenced_columns.is_empty() && style.named_reference_columns {
                return Err(DdlError::Unsupported {
                    dialect: *dialect,
                    what: Unsupported::ReferenceWithoutColumns,
                    // No column: the clause is refused as a whole, and naming
                    // one of the several it may cover would point at the wrong
                    // half of it.
                    column: None,
                });
            }
            if !referenced_columns.is_empty()
                && referenced_columns.len() != constraint.columns().len()
            {
                return Err(DdlError::ReferenceArity {
                    constraint: label(),
                    columns: constraint.columns().len(),
                    referenced: referenced_columns.len(),
                });
            }
            let target = dialect.qualify(references.iter().map(String::as_str));
            // An omitted list is how the products that resolve one spell "that
            // table's own primary key", so an empty one is written by writing
            // nothing. MySQL, which resolves none, was refused above.
            let referenced = if referenced_columns.is_empty() {
                String::new()
            } else {
                format!(" ({})", column_list(referenced_columns, dialect)?)
            };
            let mut actions = String::new();
            for (event, action, taken) in [
                ("DELETE", on_delete, style.on_delete),
                ("UPDATE", on_update, style.on_update),
            ] {
                let Some(action) = action else {
                    continue;
                };
                if !taken.contains(action) {
                    return Err(DdlError::Unsupported {
                        dialect: *dialect,
                        what: Unsupported::ReferentialAction,
                        column: None,
                    });
                }
                actions.push_str(&format!(" ON {event} {}", action.keyword()));
            }
            format!("{prefix}{keyword} ({columns}) REFERENCES {target}{referenced}{actions}")
        }
    })
}

/// A comma-separated list of quoted column names, for the inside of a
/// constraint's parentheses.
fn column_list(columns: &[String], dialect: &Dialect) -> Result<String, DdlError> {
    let mut out = String::new();
    for column in columns {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&dialect.quote_ident(named(column)?));
    }
    Ok(out)
}

/// `<name> <type>[ NOT NULL][ DEFAULT <x>]`, with the two trailing clauses in
/// the order this dialect's grammar takes them.
fn column_def(
    column: &ColumnDef,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    let name = named(&column.name)?;
    if column.type_sql.is_empty() {
        return Err(DdlError::NoTypeSql {
            column: name.to_string(),
        });
    }
    let not_null = if column.not_null { " NOT NULL" } else { "" };
    let default = match &column.default_sql {
        Some(default) => format!(" DEFAULT {default}"),
        None => String::new(),
    };
    let mut out = format!("{} {}", dialect.quote_ident(name), column.type_sql);
    if style.default_first {
        out.push_str(&default);
        out.push_str(not_null);
    } else {
        out.push_str(not_null);
        out.push_str(&default);
    }
    if let Some(extra) = column.extra_sql.as_deref().map(str::trim)
        && !extra.is_empty()
    {
        out.push(' ');
        out.push_str(extra);
    }
    Ok(out)
}

/// The statements for one changed column: its attributes first, its rename
/// last, so every one of them names the column the way the catalog still holds
/// it.
fn change_column(
    batch: &mut Vec<String>,
    table: &str,
    change: &ColumnChange,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<(), DdlError> {
    named(&change.from.name)?;
    named(&change.to.name)?;
    if change.from == change.to {
        return Err(DdlError::NoChange {
            column: change.from.name.clone(),
        });
    }

    let renamed = change.from.name != change.to.name;
    // MySQL's `CHANGE COLUMN` restates the definition, so the rename statement
    // *is* the attribute statement and a second one would only undo it.
    let absorbed = renamed && style.column_rename == ColumnRename::Change;
    if !absorbed {
        change_attributes(batch, table, change, style, dialect)?;
    }
    if renamed {
        batch.push(rename_column(table, change, style, dialect)?);
    }
    Ok(())
}

/// The statements for a column's type, default and nullability, in that order,
/// and only for what actually differs.
fn change_attributes(
    batch: &mut Vec<String>,
    table: &str,
    change: &ColumnChange,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<(), DdlError> {
    let (from, to) = (&change.from, &change.to);
    let retyped = from.type_sql != to.type_sql;
    let redefaulted = from.default_sql != to.default_sql;
    let renullabled = from.not_null != to.not_null;
    if !(retyped || redefaulted || renullabled) {
        return Ok(());
    }
    // The catalog's spelling, which is what every statement here names: a
    // rename, if there is one, comes after all of them.
    let column = dialect.quote_ident(&from.name);
    let unsupported = |what| DdlError::Unsupported {
        dialect: *dialect,
        what,
        column: Some(from.name.clone()),
    };
    let type_sql = || {
        if to.type_sql.is_empty() {
            return Err(DdlError::NoTypeSql {
                column: from.name.clone(),
            });
        }
        Ok(&to.type_sql)
    };
    let nullability = if to.not_null { "NOT NULL" } else { "NULL" };

    match style.attrs {
        AttrStyle::Clauses => {
            if retyped {
                batch.push(format!(
                    "ALTER TABLE {table} ALTER COLUMN {column} {} {}",
                    style.retype,
                    type_sql()?
                ));
            }
            if redefaulted {
                batch.push(default_clause(table, &column, to));
            }
            if renullabled {
                let verb = if to.not_null { "SET" } else { "DROP" };
                batch.push(format!(
                    "ALTER TABLE {table} ALTER COLUMN {column} {verb} NOT NULL"
                ));
            }
        }
        // MySQL restates everything, which is the point: a `MODIFY` that named
        // only the new type would drop the column's `NOT NULL` and its default
        // along with the old type. The exception is a change to the default
        // alone, which `ALTER COLUMN` does as metadata where `MODIFY` rewrites
        // the table.
        AttrStyle::Restate => {
            if redefaulted && !retyped && !renullabled {
                batch.push(default_clause(table, &column, to));
            } else {
                batch.push(format!(
                    "ALTER TABLE {table} MODIFY COLUMN {}",
                    column_def(to, style, dialect)?
                ));
            }
        }
        // Oracle names only what changed, and not as an optimization: naming
        // `NOT NULL` on a column that already has it is ORA-01442. A dropped
        // default is spelled `DEFAULT NULL`, which is Oracle's way of removing
        // one rather than a default of NULL.
        AttrStyle::ModifyChanged => {
            let mut parts = Vec::new();
            if retyped {
                parts.push(type_sql()?.clone());
            }
            if redefaulted {
                parts.push(match &to.default_sql {
                    Some(default) => format!("DEFAULT {default}"),
                    None => "DEFAULT NULL".to_string(),
                });
            }
            if renullabled {
                parts.push(nullability.to_string());
            }
            batch.push(format!(
                "ALTER TABLE {table} MODIFY ({column} {})",
                parts.join(" ")
            ));
        }
        // SQL Server's nullability clause is written every time, changed or
        // not: omitting it resets the column to nullable. The type comes from
        // `to` for the same reason — the statement restates both or neither.
        AttrStyle::TypeWithNull => {
            if redefaulted {
                return Err(unsupported(Unsupported::Default));
            }
            batch.push(format!(
                "ALTER TABLE {table} ALTER COLUMN {column} {} {nullability}",
                type_sql()?
            ));
        }
        AttrStyle::Rebuild => {
            return Err(unsupported(if retyped {
                Unsupported::ColumnType
            } else if renullabled {
                Unsupported::Nullability
            } else {
                Unsupported::Default
            }));
        }
    }
    Ok(())
}

/// `ALTER TABLE t ALTER COLUMN c SET DEFAULT <x>`, or `DROP DEFAULT` when the
/// default is gone.
fn default_clause(table: &str, column: &str, to: &ColumnDef) -> String {
    match &to.default_sql {
        Some(default) => format!("ALTER TABLE {table} ALTER COLUMN {column} SET DEFAULT {default}"),
        None => format!("ALTER TABLE {table} ALTER COLUMN {column} DROP DEFAULT"),
    }
}

/// One column rename, in the four spellings the products have for it.
fn rename_column(
    table: &str,
    change: &ColumnChange,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    let old = dialect.quote_ident(&change.from.name);
    let new = dialect.quote_ident(&change.to.name);
    Ok(match style.column_rename {
        ColumnRename::RenameColumn => format!("ALTER TABLE {table} RENAME COLUMN {old} TO {new}"),
        ColumnRename::AlterRenameTo => {
            format!("ALTER TABLE {table} ALTER COLUMN {old} RENAME TO {new}")
        }
        ColumnRename::Change => format!(
            "ALTER TABLE {table} CHANGE COLUMN {old} {}",
            column_def(&change.to, style, dialect)?
        ),
        // The one place this module writes a string literal. The old column is
        // named through the table, the new one is bare — a name, not an
        // identifier, so it is not quoted as one.
        ColumnRename::SpRename => format!(
            "EXEC sp_rename '{}', '{}', 'COLUMN'",
            quote_literal(&format!("{table}.{old}")),
            quote_literal(&change.to.name)
        ),
        ColumnRename::AlterTo => format!("ALTER TABLE {table} ALTER COLUMN {old} TO {new}"),
    })
}

/// Whether `alter` holds a change that leaves a Db2 table in reorg pending:
/// a type, a nullability, or a dropped column. Adds, defaults, renames and
/// constraint drops are catalog changes only.
fn needs_reorg(alter: &TableAlter) -> bool {
    !alter.drops.is_empty()
        || alter.changes.iter().any(|change| {
            change.from.type_sql != change.to.type_sql || change.from.not_null != change.to.not_null
        })
}

/// The table rename, which is an `ALTER TABLE` everywhere but Db2 and SQL
/// Server, and nothing at all on Firebird.
fn rename_table(
    table: &str,
    new_name: &str,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    Ok(match style.table_rename {
        TableRename::RenameTo => format!(
            "ALTER TABLE {table} RENAME TO {}",
            dialect.quote_ident(new_name)
        ),
        // The new name is unqualified: a table stays in its schema.
        TableRename::RenameTable => {
            format!("RENAME TABLE {table} TO {}", dialect.quote_ident(new_name))
        }
        TableRename::SpRename => format!(
            "EXEC sp_rename '{}', '{}'",
            quote_literal(table),
            quote_literal(new_name)
        ),
        TableRename::None => {
            return Err(DdlError::Unsupported {
                dialect: *dialect,
                what: Unsupported::TableRename,
                column: None,
            });
        }
    })
}

/// One constraint drop: `DROP CONSTRAINT n` everywhere but the MySQL family,
/// which spells each kind separately, and SQLite, which cannot.
fn drop_constraint(
    table: &str,
    constraint: &ConstraintDrop,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    let name = dialect.quote_ident(&constraint.name);
    if let (ConstraintKind::Unique, Some(template)) = (constraint.kind, style.unique_drop) {
        return Ok(fill(template, &[("table", table), ("constraint", &name)]));
    }
    Ok(match style.constraints {
        DropStyle::Named => format!("ALTER TABLE {table} DROP CONSTRAINT {name}"),
        DropStyle::PerKind { check } => match constraint.kind {
            // A table has one primary key, and the family's form names no
            // constraint because there is nothing to disambiguate.
            ConstraintKind::PrimaryKey => format!("ALTER TABLE {table} DROP PRIMARY KEY"),
            ConstraintKind::ForeignKey => format!("ALTER TABLE {table} DROP FOREIGN KEY {name}"),
            // A unique constraint here *is* its index, and that is the word
            // the `DROP` takes.
            ConstraintKind::Unique => format!("ALTER TABLE {table} DROP INDEX {name}"),
            // The one word MySQL and MariaDB disagree about, which is why it
            // comes from the row rather than from here.
            ConstraintKind::Check => format!("ALTER TABLE {table} DROP {check} {name}"),
        },
        DropStyle::Rebuild => {
            return Err(DdlError::Unsupported {
                dialect: *dialect,
                what: Unsupported::ConstraintDrop,
                column: None,
            });
        }
    })
}

/// The statements that take the columns from [`ColumnOrder::current`] to
/// [`ColumnOrder::wanted`], fewest first.
///
/// The columns of the longest run that is already in the wanted order stay
/// where they are, and every other one is moved, in wanted order, to just
/// after the column it is wanted after — or to the front. Moving them in that
/// order is what makes each placement final: a column is only ever put after
/// one that is already in its place.
fn move_columns(
    batch: &mut Vec<String>,
    table: &str,
    order: &ColumnOrder,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<(), DdlError> {
    let wanted: Vec<&str> = order
        .wanted
        .iter()
        .map(|column| named(&column.def.name))
        .collect::<Result<_, _>>()?;
    for name in &order.current {
        named(name)?;
    }
    let mut current: Vec<&str> = order.current.iter().map(String::as_str).collect();
    let mut sorted = current.clone();
    sorted.sort_unstable();
    let mut wanted_sorted = wanted.clone();
    wanted_sorted.sort_unstable();
    if sorted != wanted_sorted || sorted.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(DdlError::OrderMismatch);
    }

    let places: Vec<usize> = wanted
        .iter()
        .map(|name| current.iter().position(|held| held == name).unwrap_or(0))
        .collect();
    let stays = longest_rising(&places);
    if stays.iter().all(|stays| *stays) {
        return Ok(());
    }
    if style.column_move == ColumnMove::None {
        return Err(DdlError::Unsupported {
            dialect: *dialect,
            what: Unsupported::ColumnOrder,
            column: None,
        });
    }

    for (at, column) in order.wanted.iter().enumerate() {
        if stays[at] {
            continue;
        }
        let name = wanted[at];
        let after = at.checked_sub(1).map(|before| wanted[before]);
        // Where it lands, for the product that says so by number.
        current.retain(|held| *held != name);
        let landing = after.map_or(0, |after| {
            current.iter().position(|held| *held == after).unwrap_or(0) + 1
        });
        current.insert(landing, name);
        batch.push(match style.column_move {
            ColumnMove::Restate => {
                let clause = match column.definition.as_deref() {
                    Some(definition) if !definition.trim().is_empty() => {
                        definition.trim().to_string()
                    }
                    _ => column_def(&column.def, style, dialect)?,
                };
                let place = match after {
                    Some(after) => format!("AFTER {}", dialect.quote_ident(after)),
                    None => "FIRST".to_string(),
                };
                format!("ALTER TABLE {table} MODIFY COLUMN {clause} {place}")
            }
            ColumnMove::Position => format!(
                "ALTER TABLE {table} ALTER COLUMN {} POSITION {}",
                dialect.quote_ident(name),
                landing + 1
            ),
            ColumnMove::None => unreachable!("refused above"),
        });
    }
    Ok(())
}

/// Which of `places` belong to one longest strictly rising run, as a mask.
///
/// The patience-sort form, `O(n log n)`: a table of a few hundred columns is
/// nothing to the quadratic one, but the quadratic one is no simpler.
fn longest_rising(places: &[usize]) -> Vec<bool> {
    // `tails[k]` is the index into `places` of the smallest tail of a rising
    // run of length `k + 1`; `back[i]` the index before `i` in its run.
    let mut tails: Vec<usize> = Vec::new();
    let mut back: Vec<Option<usize>> = vec![None; places.len()];
    for (at, place) in places.iter().enumerate() {
        let length = tails.partition_point(|tail| places[*tail] < *place);
        back[at] = length.checked_sub(1).map(|before| tails[before]);
        if length == tails.len() {
            tails.push(at);
        } else {
            tails[length] = at;
        }
    }
    let mut mask = vec![false; places.len()];
    let mut at = tails.last().copied();
    while let Some(index) = at {
        mask[index] = true;
        at = back[index];
    }
    mask
}

/// The column clauses of a MySQL-family `SHOW CREATE TABLE`, by name: each
/// column's whole definition, name first, exactly as the server wrote it.
///
/// What [`MovedColumn::definition`] wants. The server writes one column to a
/// line, its name in backticks and nothing after it but a comma — a newline
/// inside a comment or a default is written as `\n` — so a line of the body
/// that starts with a backtick is a column and every other line (the keys, the
/// indexes, the checks) is not. A name with a backtick in it is written with
/// the backtick doubled.
///
/// ```
/// use rudbman_sql::column_definitions;
///
/// let ddl = "CREATE TABLE `t` (\n  `id` int NOT NULL AUTO_INCREMENT,\n  \
///            `note` varchar(10) DEFAULT NULL COMMENT 'a, b',\n  PRIMARY KEY (`id`)\n) ENGINE=InnoDB";
/// assert_eq!(
///     column_definitions(ddl),
///     [
///         ("id".to_string(), "`id` int NOT NULL AUTO_INCREMENT".to_string()),
///         ("note".to_string(), "`note` varchar(10) DEFAULT NULL COMMENT 'a, b'".to_string()),
///     ]
/// );
/// ```
pub fn column_definitions(create_table: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in create_table.lines().skip(1) {
        let clause = line.trim();
        if clause.starts_with(')') {
            break;
        }
        let Some(rest) = clause.strip_prefix('`') else {
            continue;
        };
        let mut name = String::new();
        let mut chars = rest.chars().peekable();
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '`' {
                if chars.peek() == Some(&'`') {
                    chars.next();
                    name.push('`');
                    continue;
                }
                closed = true;
                break;
            }
            name.push(c);
        }
        if !closed {
            continue;
        }
        let definition = clause.strip_suffix(',').unwrap_or(clause).trim_end();
        out.push((name, definition.to_string()));
    }
    out
}

/// One MySQL-family column clause, split into the parts the structure pane
/// edits and the rest, which it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnClause {
    /// The column's name, unquoted.
    pub name: String,
    /// The type as the server writes it, with what belongs to the type:
    /// `varchar(10) CHARACTER SET latin1 COLLATE latin1_bin`,
    /// `enum('a','b')`, `int unsigned`, and a generated column's
    /// `GENERATED ALWAYS AS (...) VIRTUAL`.
    pub type_sql: String,
    /// `NOT NULL`.
    pub not_null: bool,
    /// The default as the server writes it — `'abc'`, `'0'`,
    /// `CURRENT_TIMESTAMP` — or `None` for none, which `DEFAULT NULL` is too.
    pub default_sql: Option<String>,
    /// Everything else, in the server's order: `AUTO_INCREMENT`,
    /// `ON UPDATE ...`, `COMMENT '...'`, `/*!80023 INVISIBLE */` and its
    /// kin. `None` when there is nothing.
    pub extra_sql: Option<String>,
}

impl ColumnClause {
    /// This clause as a column definition, extras and all.
    pub fn def(&self) -> ColumnDef {
        ColumnDef {
            name: self.name.clone(),
            type_sql: self.type_sql.clone(),
            not_null: self.not_null,
            default_sql: self.default_sql.clone(),
            extra_sql: self.extra_sql.clone(),
        }
    }
}

/// Splits one of [`column_definitions`]' clauses into a [`ColumnClause`], or
/// `None` when it does not start with a quoted name and a type.
///
/// The server writes a clause in one order — name, type, `NOT NULL`,
/// `DEFAULT`, then the rest — so this reads it as words, where a quoted string,
/// a backquoted name, a parenthesized group and a `/* */` comment are each one
/// word however many spaces are in them. The type runs until the first word
/// that starts an attribute; `NOT NULL` and `DEFAULT <word>` are taken out;
/// a bare `NULL` is the nullability the absence of `NOT NULL` already says;
/// and the rest is kept as it stands.
///
/// ```
/// use rudbman_sql::column_clause;
///
/// let clause = column_clause("`id` int unsigned NOT NULL AUTO_INCREMENT COMMENT 'the key'").unwrap();
/// assert_eq!(clause.type_sql, "int unsigned");
/// assert!(clause.not_null);
/// assert_eq!(clause.default_sql, None);
/// assert_eq!(clause.extra_sql.as_deref(), Some("AUTO_INCREMENT COMMENT 'the key'"));
/// ```
pub fn column_clause(clause: &str) -> Option<ColumnClause> {
    /// The words an attribute starts with, which end the type.
    const ATTRIBUTES: [&str; 17] = [
        "NOT",
        "NULL",
        "DEFAULT",
        "ON",
        "AUTO_INCREMENT",
        "COMMENT",
        "INVISIBLE",
        "VISIBLE",
        "COLUMN_FORMAT",
        "STORAGE",
        "SRID",
        "PRIMARY",
        "UNIQUE",
        "KEY",
        "CHECK",
        "ENGINE_ATTRIBUTE",
        "SECONDARY_ENGINE_ATTRIBUTE",
    ];
    let words = clause_words(clause);
    let (first, rest) = words.split_first()?;
    let name = first
        .strip_prefix('`')?
        .strip_suffix('`')?
        .replace("``", "`");
    let starts_attribute = |word: &str| {
        word.starts_with("/*") || ATTRIBUTES.iter().any(|a| word.eq_ignore_ascii_case(a))
    };
    let typed = rest
        .iter()
        .position(|word| starts_attribute(word))
        .unwrap_or(rest.len());
    if typed == 0 {
        return None;
    }
    let type_sql = rest[..typed].join(" ");

    let mut not_null = false;
    let mut default_sql = None;
    let mut extra = Vec::new();
    let mut at = typed;
    while at < rest.len() {
        let word = rest[at];
        let next = rest.get(at + 1).copied();
        if word.eq_ignore_ascii_case("NOT") && next.is_some_and(|n| n.eq_ignore_ascii_case("NULL"))
        {
            not_null = true;
            at += 2;
        } else if word.eq_ignore_ascii_case("NULL") {
            at += 1;
        } else if word.eq_ignore_ascii_case("DEFAULT")
            && let Some(value) = next
        {
            default_sql = (!value.eq_ignore_ascii_case("NULL")).then(|| value.to_string());
            at += 2;
        } else {
            extra.push(word);
            at += 1;
        }
    }
    Some(ColumnClause {
        name,
        type_sql,
        not_null,
        default_sql,
        extra_sql: (!extra.is_empty()).then(|| extra.join(" ")),
    })
}

/// A clause as words: whitespace apart, except inside quotes, backquotes,
/// parentheses and comments, which a word swallows whole.
fn clause_words(clause: &str) -> Vec<&str> {
    let bytes = clause.as_bytes();
    let mut words = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_whitespace() {
            at += 1;
            continue;
        }
        let start = at;
        let mut depth = 0usize;
        while at < bytes.len() {
            match bytes[at] {
                b'\'' | b'"' | b'`' => {
                    let quote = bytes[at];
                    at += 1;
                    while at < bytes.len() {
                        if bytes[at] == b'\\' && quote != b'`' {
                            at += 2;
                            continue;
                        }
                        if bytes[at] == quote {
                            // A doubled quote is one quote of the text.
                            if bytes.get(at + 1) == Some(&quote) {
                                at += 2;
                                continue;
                            }
                            break;
                        }
                        at += 1;
                    }
                    at += 1;
                }
                b'/' if bytes.get(at + 1) == Some(&b'*') => {
                    at = clause[at + 2..]
                        .find("*/")
                        .map_or(bytes.len(), |end| at + 2 + end + 2);
                }
                b'(' => {
                    depth += 1;
                    at += 1;
                }
                b')' => {
                    depth = depth.saturating_sub(1);
                    at += 1;
                }
                byte if byte.is_ascii_whitespace() && depth == 0 => break,
                _ => at += 1,
            }
        }
        words.push(&clause[start..at.min(bytes.len())]);
    }
    words
}

/// Whether `change` is written, on this dialect, by restating the whole
/// column — and so needs everything the column is in [`ColumnChange::to`],
/// [`ColumnDef::extra_sql`] included, or loses what is left out.
///
/// The MySQL family's, for a change of type, nullability or name; a change of
/// the default alone is `ALTER COLUMN ... SET DEFAULT` there and restates
/// nothing. Every other product changes an attribute by a clause of its own.
pub fn restates_column(change: &ColumnChange, dialect: &Dialect) -> bool {
    let style = dialect.vendor().alter_style();
    let (from, to) = (&change.from, &change.to);
    let renamed = from.name != to.name && style.column_rename == ColumnRename::Change;
    let rewritten = style.attrs == AttrStyle::Restate
        && (from.type_sql != to.type_sql || from.not_null != to.not_null);
    renamed || rewritten
}

/// One `CREATE [UNIQUE] INDEX`, on the table whose name parts are `table`.
///
/// `table` has been checked by the caller: at least one part, none empty.
fn create_index(
    table: &[String],
    index: &TableIndex,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    if index.name.is_empty() {
        return Err(DdlError::NoIndexName);
    }
    if index.columns.is_empty() {
        return Err(DdlError::NoIndexColumns {
            index: index.name.clone(),
        });
    }
    let columns = column_list(&index.columns, dialect)?;
    let (name, on) = match style.index_create {
        IndexCreate::Bare => (
            dialect.quote_ident(&index.name).into_owned(),
            qualified(table, dialect),
        ),
        IndexCreate::Qualified => (
            in_schema_of(table, &index.name, dialect),
            qualified(table, dialect),
        ),
        IndexCreate::QualifiedOnBare => (
            in_schema_of(table, &index.name, dialect),
            dialect
                .quote_ident(table.last().map(String::as_str).unwrap_or_default())
                .into_owned(),
        ),
    };
    let unique = if index.unique { "UNIQUE " } else { "" };
    Ok(format!("CREATE {unique}INDEX {name} ON {on} ({columns})"))
}

/// One `DROP INDEX`, of an index of the table whose name parts are `table`.
fn drop_index(
    table: &[String],
    name: &str,
    style: &AlterStyle,
    dialect: &Dialect,
) -> Result<String, DdlError> {
    if name.is_empty() {
        return Err(DdlError::NoIndexName);
    }
    Ok(match style.index_drop {
        IndexDrop::Qualified => format!("DROP INDEX {}", in_schema_of(table, name, dialect)),
        IndexDrop::OnTable => format!(
            "DROP INDEX {} ON {}",
            dialect.quote_ident(name),
            qualified(table, dialect)
        ),
    })
}

/// The table's name parts, quoted and joined.
fn qualified(table: &[String], dialect: &Dialect) -> String {
    dialect.qualify(table.iter().map(String::as_str))
}

/// `name` qualified as a sibling of the table: the table's own qualifier,
/// then `name` where the table's name was.
fn in_schema_of(table: &[String], name: &str, dialect: &Dialect) -> String {
    let qualifier = &table[..table.len().saturating_sub(1)];
    dialect.qualify(
        qualifier
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(name)),
    )
}

/// A profile's template with its holes filled: each `{hole}` of `holes` by
/// its value, and `{{` and `}}` as the braces they stand for. The profile's
/// load has checked that it names no other hole.
fn fill(template: &str, holes: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        if let Some(close) = tail.find('}').filter(|_| tail.starts_with('{'))
            && let Some((_, value)) = holes.iter().find(|(hole, _)| *hole == &tail[1..close])
        {
            out.push_str(value);
            rest = &tail[close + 1..];
            continue;
        }
        out.push_str(&tail[..1]);
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

/// `name`, or [`DdlError::NoColumnName`] if it is empty.
fn named(name: &str) -> Result<&str, DdlError> {
    if name.is_empty() {
        return Err(DdlError::NoColumnName);
    }
    Ok(name)
}

/// `text` as the body of a SQL string literal: every `'` doubled.
///
/// Only `sp_rename`'s arguments need this. Everything else this module writes
/// is an identifier or a fragment the user typed.
fn quote_literal(text: &str) -> String {
    text.replace('\'', "''")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::DialectId;

    /// Every dialect, so a test can say what each of them makes of one input.
    const ALL: &[Dialect] = Dialect::ALL;

    /// An alter against `orders`, whose name needs no quoting anywhere but
    /// Oracle-style dialects — so tests that are not about quoting use a table
    /// of one part and check a single dialect.
    fn orders() -> TableAlter {
        TableAlter::new(["orders"])
    }

    /// A change of `qty` from `from` to `to`.
    fn change(from: ColumnDef, to: ColumnDef) -> ColumnChange {
        ColumnChange { from, to }
    }

    /// The batch, or a panic naming the dialect that failed.
    fn sql(alter: &TableAlter, dialect: &Dialect) -> Vec<String> {
        plan_alter(alter, dialect).unwrap_or_else(|e| panic!("{}: {e}", dialect.name()))
    }

    /// Db2 takes the standard clauses, renames a table by a statement of its
    /// own, and ends a batch that rewrote a type, a nullability or dropped a
    /// column with the `REORG` that lets the table be written again — ahead
    /// of the rename, so it names the table as everything before it did.
    #[test]
    fn db2_renames_by_statement_and_reorganizes_after_a_rewrite() {
        let mut alter = TableAlter::new(["APP", "ORDERS"]);
        alter.changes.push(ColumnChange {
            from: ColumnDef::new("QTY", "integer"),
            to: ColumnDef::new("QTY", "bigint").with_not_null(true),
        });
        alter.rename_to = Some("ORDERS_OLD".to_string());
        assert_eq!(
            sql(&alter, &Dialect::DB2),
            [
                "ALTER TABLE APP.ORDERS ALTER COLUMN QTY SET DATA TYPE bigint",
                "ALTER TABLE APP.ORDERS ALTER COLUMN QTY SET NOT NULL",
                "CALL SYSPROC.ADMIN_CMD('REORG TABLE APP.ORDERS')",
                "RENAME TABLE APP.ORDERS TO ORDERS_OLD",
            ]
        );

        // A default, an add and a rename are catalog changes only.
        let mut alter = TableAlter::new(["ORDERS"]);
        alter.adds.push(ColumnDef::new("NOTE", "varchar(10)"));
        alter.changes.push(ColumnChange {
            from: ColumnDef::new("QTY", "integer"),
            to: ColumnDef::new("AMOUNT", "integer").with_default("0"),
        });
        assert_eq!(
            sql(&alter, &Dialect::DB2),
            [
                "ALTER TABLE ORDERS ADD COLUMN NOTE varchar(10)",
                "ALTER TABLE ORDERS ALTER COLUMN QTY SET DEFAULT 0",
                "ALTER TABLE ORDERS RENAME COLUMN QTY TO AMOUNT",
            ]
        );

        // The command names its table inside a string literal, so a quote in
        // the name is doubled there and the identifier's own quotes survive.
        let mut alter = TableAlter::new(["it's"]);
        alter.drops.push("X".to_string());
        assert_eq!(
            sql(&alter, &Dialect::DB2),
            [
                r#"ALTER TABLE "it's" DROP COLUMN X"#,
                r#"CALL SYSPROC.ADMIN_CMD('REORG TABLE "it''s"')"#,
            ]
        );
    }

    /// The five groups run in the order the catalog can survive: constraints,
    /// adds, changes, drops, and the table rename last.
    #[test]
    fn batch_is_ordered_by_group() {
        let mut alter = orders();
        alter.rename_to = Some("order_lines".to_string());
        alter.drops.push("legacy".to_string());
        alter.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("qty", "bigint"),
        ));
        alter.adds.push(ColumnDef::new("note", "varchar(80)"));
        alter.drop_constraints.push(ConstraintDrop {
            kind: ConstraintKind::Check,
            name: "qty_positive".to_string(),
        });

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                "ALTER TABLE orders DROP CONSTRAINT qty_positive",
                "ALTER TABLE orders ADD COLUMN note varchar(80)",
                "ALTER TABLE orders ALTER COLUMN qty SET DATA TYPE bigint",
                "ALTER TABLE orders DROP COLUMN legacy",
                "ALTER TABLE orders RENAME TO order_lines",
            ]
        );
    }

    /// Within one column, the attribute statements come first and the rename
    /// last, so each of them names the column the way the catalog holds it.
    #[test]
    fn attributes_precede_a_columns_rename() {
        let mut alter = orders();
        alter.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("quantity", "bigint").with_not_null(true),
        ));

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                "ALTER TABLE orders ALTER COLUMN qty SET DATA TYPE bigint",
                "ALTER TABLE orders ALTER COLUMN qty SET NOT NULL",
                "ALTER TABLE orders RENAME COLUMN qty TO quantity",
            ]
        );
    }

    /// Type, then default, then nullability: the default is in place before the
    /// column is asked to refuse NULL.
    #[test]
    fn one_columns_clauses_are_type_default_nullability() {
        let mut alter = orders();
        alter.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("qty", "bigint")
                .with_not_null(true)
                .with_default("0"),
        ));

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                "ALTER TABLE orders ALTER COLUMN qty SET DATA TYPE bigint",
                "ALTER TABLE orders ALTER COLUMN qty SET DEFAULT 0",
                "ALTER TABLE orders ALTER COLUMN qty SET NOT NULL",
            ]
        );
    }

    /// `ADD COLUMN` everywhere but Oracle and SQL Server, which want a bare
    /// `ADD` — and Oracle takes the default ahead of `NOT NULL`.
    #[test]
    fn add_is_spelled_per_dialect() {
        let mut alter = orders();
        alter.adds.push(
            ColumnDef::new("qty", "integer")
                .with_not_null(true)
                .with_default("0"),
        );

        for dialect in [
            Dialect::GENERIC,
            Dialect::H2,
            Dialect::POSTGRES,
            Dialect::MYSQL,
            Dialect::SQLITE,
        ] {
            let table = dialect.qualify(["orders"]);
            let column = dialect.quote_ident("qty");
            assert_eq!(
                sql(&alter, &dialect),
                [format!(
                    "ALTER TABLE {table} ADD COLUMN {column} integer NOT NULL DEFAULT 0"
                )],
                "{}",
                dialect.name()
            );
        }

        assert_eq!(
            sql(&alter, &Dialect::ORACLE),
            [r#"ALTER TABLE "orders" ADD "qty" integer DEFAULT 0 NOT NULL"#]
        );
        assert_eq!(
            sql(&alter, &Dialect::MSSQL),
            ["ALTER TABLE orders ADD qty integer NOT NULL DEFAULT 0"]
        );
    }

    /// A column with neither flag is name and type and nothing else.
    #[test]
    fn add_writes_only_the_clauses_it_has() {
        let mut alter = orders();
        alter.adds.push(ColumnDef::new("note", "text"));
        alter
            .adds
            .push(ColumnDef::new("ts", "timestamp").with_default("now()"));

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                "ALTER TABLE orders ADD COLUMN note text",
                "ALTER TABLE orders ADD COLUMN ts timestamp DEFAULT now()",
            ]
        );
    }

    /// Dropping a column is the one statement every product spells alike;
    /// Db2 follows it with the `REORG` a dropped column leaves pending.
    #[test]
    fn drop_column_is_universal() {
        let mut alter = orders();
        alter.drops.push("legacy".to_string());

        for &dialect in ALL {
            let table = dialect.qualify(["orders"]);
            let mut expected = vec![format!(
                "ALTER TABLE {table} DROP COLUMN {}",
                dialect.quote_ident("legacy")
            )];
            if dialect == Dialect::DB2 {
                expected.push(format!("CALL SYSPROC.ADMIN_CMD('REORG TABLE {table}')"));
            }
            assert_eq!(sql(&alter, &dialect), expected, "{}", dialect.name());
        }
    }

    /// A rename alone, in the six shapes the products have for it.
    #[test]
    fn column_rename_is_spelled_per_dialect() {
        let mut alter = orders();
        alter.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("quantity", "integer"),
        ));

        for dialect in [Dialect::GENERIC, Dialect::POSTGRES, Dialect::SQLITE] {
            let table = dialect.qualify(["orders"]);
            assert_eq!(
                sql(&alter, &dialect),
                [format!(
                    "ALTER TABLE {table} RENAME COLUMN {} TO {}",
                    dialect.quote_ident("qty"),
                    dialect.quote_ident("quantity")
                )],
                "{}",
                dialect.name()
            );
        }
        assert_eq!(
            sql(&alter, &Dialect::ORACLE),
            [r#"ALTER TABLE "orders" RENAME COLUMN "qty" TO "quantity""#]
        );
        assert_eq!(
            sql(&alter, &Dialect::H2),
            [r#"ALTER TABLE "orders" ALTER COLUMN "qty" RENAME TO "quantity""#]
        );
        // MySQL restates the definition, because `RENAME COLUMN` arrived in
        // 8.0 and this client cannot see the server's version.
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            ["ALTER TABLE orders CHANGE COLUMN qty quantity integer"]
        );
        assert_eq!(
            sql(&alter, &Dialect::MSSQL),
            ["EXEC sp_rename 'orders.qty', 'quantity', 'COLUMN'"]
        );
    }

    /// `sp_rename` takes names as string literals, so a quote in one is
    /// doubled — and the new name is bare, not an identifier.
    #[test]
    fn sp_rename_doubles_quotes_in_a_name() {
        let mut alter = TableAlter::new(["dbo", "orders"]);
        alter.changes.push(change(
            ColumnDef::new("it's", "integer"),
            ColumnDef::new("o'clock", "integer"),
        ));

        assert_eq!(
            sql(&alter, &Dialect::MSSQL),
            [r#"EXEC sp_rename 'dbo.orders."it''s"', 'o''clock', 'COLUMN'"#]
        );
    }

    /// The standard family emits one independent statement per attribute.
    #[test]
    fn each_attribute_alone_on_the_standard_family() {
        let base = ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("0");

        for dialect in [Dialect::GENERIC, Dialect::POSTGRES, Dialect::H2] {
            let table = dialect.qualify(["orders"]);
            let column = dialect.quote_ident("qty");

            let mut retype = orders();
            retype.changes.push(change(
                base.clone(),
                ColumnDef {
                    type_sql: "bigint".to_string(),
                    ..base.clone()
                },
            ));
            assert_eq!(
                sql(&retype, &dialect),
                [format!(
                    "ALTER TABLE {table} ALTER COLUMN {column} SET DATA TYPE bigint"
                )],
                "{}",
                dialect.name()
            );

            let mut nullable = orders();
            nullable
                .changes
                .push(change(base.clone(), base.clone().with_not_null(false)));
            assert_eq!(
                sql(&nullable, &dialect),
                [format!(
                    "ALTER TABLE {table} ALTER COLUMN {column} DROP NOT NULL"
                )],
                "{}",
                dialect.name()
            );

            let mut default = orders();
            default
                .changes
                .push(change(base.clone(), base.clone().with_default("1")));
            assert_eq!(
                sql(&default, &dialect),
                [format!(
                    "ALTER TABLE {table} ALTER COLUMN {column} SET DEFAULT 1"
                )],
                "{}",
                dialect.name()
            );

            let mut dropped = orders();
            dropped.changes.push(change(
                base.clone(),
                ColumnDef {
                    default_sql: None,
                    ..base.clone()
                },
            ));
            assert_eq!(
                sql(&dropped, &dialect),
                [format!(
                    "ALTER TABLE {table} ALTER COLUMN {column} DROP DEFAULT"
                )],
                "{}",
                dialect.name()
            );
        }
    }

    /// MySQL restates the whole definition on any change but a default, which
    /// is why `from` is carried: a `MODIFY` that named only the new type would
    /// drop `NOT NULL` with it.
    #[test]
    fn mysql_restates_the_definition() {
        let base = ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("0");

        let mut retype = orders();
        retype.changes.push(change(
            base.clone(),
            ColumnDef {
                type_sql: "bigint".to_string(),
                ..base.clone()
            },
        ));
        assert_eq!(
            sql(&retype, &Dialect::MYSQL),
            ["ALTER TABLE orders MODIFY COLUMN qty bigint NOT NULL DEFAULT 0"]
        );

        let mut nullable = orders();
        nullable
            .changes
            .push(change(base.clone(), base.clone().with_not_null(false)));
        assert_eq!(
            sql(&nullable, &Dialect::MYSQL),
            ["ALTER TABLE orders MODIFY COLUMN qty integer DEFAULT 0"]
        );
    }

    /// A default is the exception: `ALTER COLUMN` changes metadata where
    /// `MODIFY` rewrites the table.
    #[test]
    fn mysql_changes_a_default_without_rewriting() {
        let base = ColumnDef::new("qty", "integer").with_not_null(true);

        let mut set = orders();
        set.changes
            .push(change(base.clone(), base.clone().with_default("0")));
        assert_eq!(
            sql(&set, &Dialect::MYSQL),
            ["ALTER TABLE orders ALTER COLUMN qty SET DEFAULT 0"]
        );

        let mut dropped = orders();
        dropped
            .changes
            .push(change(base.clone().with_default("0"), base.clone()));
        assert_eq!(
            sql(&dropped, &Dialect::MYSQL),
            ["ALTER TABLE orders ALTER COLUMN qty DROP DEFAULT"]
        );

        // With anything else in the same change, it is a `MODIFY` again.
        let mut both = orders();
        both.changes.push(change(
            base.clone(),
            ColumnDef {
                type_sql: "bigint".to_string(),
                default_sql: Some("0".to_string()),
                ..base.clone()
            },
        ));
        assert_eq!(
            sql(&both, &Dialect::MYSQL),
            ["ALTER TABLE orders MODIFY COLUMN qty bigint NOT NULL DEFAULT 0"]
        );
    }

    /// A MySQL rename and retype is one statement, not two: `CHANGE COLUMN`
    /// restates the definition, so a `MODIFY` beside it would be redundant.
    #[test]
    fn mysql_change_absorbs_a_rename_and_a_retype() {
        let mut alter = orders();
        alter.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("quantity", "bigint")
                .with_not_null(true)
                .with_default("0"),
        ));

        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            ["ALTER TABLE orders CHANGE COLUMN qty quantity bigint NOT NULL DEFAULT 0"]
        );
    }

    /// Oracle names only what changed — naming `NOT NULL` on a column that has
    /// it is ORA-01442 — and spells a dropped default `DEFAULT NULL`.
    #[test]
    fn oracle_modifies_only_what_changed() {
        let base = ColumnDef::new("QTY", "NUMBER")
            .with_not_null(true)
            .with_default("0");

        let mut retype = orders();
        retype.changes.push(change(
            base.clone(),
            ColumnDef {
                type_sql: "NUMBER(10)".to_string(),
                ..base.clone()
            },
        ));
        assert_eq!(
            sql(&retype, &Dialect::ORACLE),
            [r#"ALTER TABLE "orders" MODIFY (QTY NUMBER(10))"#]
        );

        let mut nullable = orders();
        nullable
            .changes
            .push(change(base.clone(), base.clone().with_not_null(false)));
        assert_eq!(
            sql(&nullable, &Dialect::ORACLE),
            [r#"ALTER TABLE "orders" MODIFY (QTY NULL)"#]
        );

        let mut dropped = orders();
        dropped.changes.push(change(
            base.clone(),
            ColumnDef {
                default_sql: None,
                ..base.clone()
            },
        ));
        assert_eq!(
            sql(&dropped, &Dialect::ORACLE),
            [r#"ALTER TABLE "orders" MODIFY (QTY DEFAULT NULL)"#]
        );

        // All three at once, in the order type, default, nullability.
        let mut all = orders();
        all.changes.push(change(
            base.clone(),
            ColumnDef {
                type_sql: "NUMBER(10)".to_string(),
                not_null: false,
                default_sql: Some("1".to_string()),
                ..base.clone()
            },
        ));
        assert_eq!(
            sql(&all, &Dialect::ORACLE),
            [r#"ALTER TABLE "orders" MODIFY (QTY NUMBER(10) DEFAULT 1 NULL)"#]
        );
    }

    /// SQL Server carries type and nullability in one statement, and writes the
    /// nullability every time: omitting it resets the column to nullable.
    #[test]
    fn mssql_always_writes_the_nullability() {
        let base = ColumnDef::new("qty", "int").with_not_null(true);

        let mut retype = orders();
        retype.changes.push(change(
            base.clone(),
            ColumnDef {
                type_sql: "bigint".to_string(),
                ..base.clone()
            },
        ));
        assert_eq!(
            sql(&retype, &Dialect::MSSQL),
            ["ALTER TABLE orders ALTER COLUMN qty bigint NOT NULL"]
        );

        // Only the nullability changed, and the type is restated anyway.
        let mut nullable = orders();
        nullable
            .changes
            .push(change(base.clone(), base.clone().with_not_null(false)));
        assert_eq!(
            sql(&nullable, &Dialect::MSSQL),
            ["ALTER TABLE orders ALTER COLUMN qty int NULL"]
        );
    }

    /// SQL Server has no statement for a default: the name of the constraint
    /// that holds it is not in the catalog, so there is nothing to drop.
    #[test]
    fn mssql_cannot_change_a_default() {
        let base = ColumnDef::new("qty", "int");
        let mut alter = orders();
        alter
            .changes
            .push(change(base.clone(), base.with_default("0")));

        let error = plan_alter(&alter, &Dialect::MSSQL).unwrap_err();
        assert_eq!(
            error,
            DdlError::Unsupported {
                dialect: Dialect::MSSQL,
                what: Unsupported::Default,
                column: Some("qty".to_string()),
            }
        );
        let message = error.to_string();
        assert!(message.contains("SQL Server"), "{message}");
        assert!(message.contains("constraint"), "{message}");
    }

    /// SQLite refuses every attribute change, naming the one it was asked for,
    /// and still does the renames and the add and drop.
    #[test]
    fn sqlite_refuses_attribute_changes() {
        let base = ColumnDef::new("qty", "integer");
        for (to, what) in [
            (ColumnDef::new("qty", "bigint"), Unsupported::ColumnType),
            (base.clone().with_not_null(true), Unsupported::Nullability),
            (base.clone().with_default("0"), Unsupported::Default),
        ] {
            let mut alter = orders();
            alter.changes.push(change(base.clone(), to));
            assert_eq!(
                plan_alter(&alter, &Dialect::SQLITE),
                Err(DdlError::Unsupported {
                    dialect: Dialect::SQLITE,
                    what,
                    column: Some("qty".to_string()),
                })
            );
        }

        let message = DdlError::Unsupported {
            dialect: Dialect::SQLITE,
            what: Unsupported::ColumnType,
            column: Some("qty".to_string()),
        }
        .to_string();
        assert!(message.contains("SQLite"), "{message}");
        assert!(message.contains("rebuilt"), "{message}");
        // The product is named the way a person writes it, not the way
        // `drivers.json` spells it.
        assert!(!message.contains("sqlite"), "{message}");

        // What SQLite *can* do still works.
        let mut fine = orders();
        fine.adds.push(ColumnDef::new("note", "text"));
        fine.drops.push("legacy".to_string());
        fine.rename_to = Some("order_lines".to_string());
        assert_eq!(
            sql(&fine, &Dialect::SQLITE),
            [
                "ALTER TABLE orders ADD COLUMN note text",
                "ALTER TABLE orders DROP COLUMN legacy",
                "ALTER TABLE orders RENAME TO order_lines",
            ]
        );
    }

    /// Dropping a constraint: one generic form, the MySQL family's four,
    /// SQLite's refusal.
    #[test]
    fn constraint_drops_are_spelled_per_dialect() {
        let kinds = [
            ConstraintKind::PrimaryKey,
            ConstraintKind::ForeignKey,
            ConstraintKind::Unique,
            ConstraintKind::Check,
        ];
        let mut alter = orders();
        for kind in kinds {
            alter.drop_constraints.push(ConstraintDrop {
                kind,
                name: "c1".to_string(),
            });
        }

        for dialect in [
            Dialect::GENERIC,
            Dialect::H2,
            Dialect::POSTGRES,
            Dialect::ORACLE,
            Dialect::MSSQL,
        ] {
            let expected = format!(
                "ALTER TABLE {} DROP CONSTRAINT {}",
                dialect.qualify(["orders"]),
                dialect.quote_ident("c1")
            );
            assert_eq!(
                sql(&alter, &dialect),
                [
                    expected.clone(),
                    expected.clone(),
                    expected.clone(),
                    expected.clone()
                ],
                "{}",
                dialect.name()
            );
        }

        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            [
                "ALTER TABLE orders DROP PRIMARY KEY",
                "ALTER TABLE orders DROP FOREIGN KEY c1",
                "ALTER TABLE orders DROP INDEX c1",
                "ALTER TABLE orders DROP CHECK c1",
            ]
        );

        // MariaDB writes three of those four, and its own fourth: a real
        // MariaDB 11 answers SQLSTATE 42000 to `DROP CHECK` and takes
        // `DROP CONSTRAINT`, which it has had since 10.2.22. MySQL keeps
        // `DROP CHECK` because 8.0.16 through 8.0.18 have nothing else.
        assert_eq!(
            sql(&alter, &Dialect::MARIADB),
            [
                "ALTER TABLE orders DROP PRIMARY KEY",
                "ALTER TABLE orders DROP FOREIGN KEY c1",
                "ALTER TABLE orders DROP INDEX c1",
                "ALTER TABLE orders DROP CONSTRAINT c1",
            ]
        );

        assert_eq!(
            plan_alter(&alter, &Dialect::SQLITE),
            Err(DdlError::Unsupported {
                dialect: Dialect::SQLITE,
                what: Unsupported::ConstraintDrop,
                column: None,
            })
        );
    }

    /// A constraint added to a table that exists is the `CREATE TABLE` clause
    /// after an `ALTER TABLE t ADD`, on every product that has one: named or
    /// left to the server, and on the MySQL family a reference that names its
    /// columns.
    #[test]
    fn constraint_adds_are_the_create_clause_after_add() {
        let mut alter = orders();
        alter
            .add_constraints
            .push(TableConstraint::primary_key(["id"]).with_name("orders_pk"));
        alter
            .add_constraints
            .push(TableConstraint::unique(["code", "region"]));
        alter.add_constraints.push(TableConstraint::foreign_key_to(
            ["cust_id"],
            ["app", "customers"],
            ["id"],
        ));

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                "ALTER TABLE orders ADD CONSTRAINT orders_pk PRIMARY KEY (id)",
                "ALTER TABLE orders ADD UNIQUE (code, region)",
                "ALTER TABLE orders ADD FOREIGN KEY (cust_id) REFERENCES app.customers (id)",
            ]
        );
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            [
                "ALTER TABLE orders ADD CONSTRAINT orders_pk PRIMARY KEY (id)",
                "ALTER TABLE orders ADD UNIQUE (code, region)",
                "ALTER TABLE orders ADD FOREIGN KEY (cust_id) REFERENCES app.customers (id)",
            ]
        );
        // The same three clauses everywhere else, quoted as each product
        // quotes: the bare `ADD` is not `style.add`, which is a column's.
        for dialect in [
            Dialect::GENERIC,
            Dialect::H2,
            Dialect::ORACLE,
            Dialect::MSSQL,
            Dialect::DB2,
            Dialect::MARIADB,
        ] {
            let q = |name: &str| dialect.quote_ident(name).into_owned();
            let table = dialect.qualify(["orders"]);
            assert_eq!(
                sql(&alter, &dialect),
                [
                    format!(
                        "ALTER TABLE {table} ADD CONSTRAINT {} PRIMARY KEY ({})",
                        q("orders_pk"),
                        q("id")
                    ),
                    format!(
                        "ALTER TABLE {table} ADD UNIQUE ({}, {})",
                        q("code"),
                        q("region")
                    ),
                    format!(
                        "ALTER TABLE {table} ADD FOREIGN KEY ({}) REFERENCES {} ({})",
                        q("cust_id"),
                        dialect.qualify(["app", "customers"]),
                        q("id")
                    ),
                ],
                "{}",
                dialect.name()
            );
        }
    }

    /// The adds come after every column statement, so a key can cover a column
    /// the batch adds, makes `NOT NULL` or renames, and before the table
    /// rename, so they name the table the way the catalog still does.
    #[test]
    fn constraint_adds_follow_the_columns_and_precede_the_rename() {
        // Spelled in the case the product folds to, so nothing is quoted.
        let batch = |name: fn(&str) -> String| {
            let mut alter = TableAlter::new([name("orders")]);
            alter.drop_constraints.push(ConstraintDrop {
                kind: ConstraintKind::PrimaryKey,
                name: name("old_pk"),
            });
            alter.adds.push(ColumnDef::new(name("code"), "text"));
            alter.changes.push(change(
                ColumnDef::new(name("num"), "integer"),
                ColumnDef::new(name("id"), "integer").with_not_null(true),
            ));
            alter.drops.push(name("legacy"));
            alter
                .add_constraints
                .push(TableConstraint::primary_key([name("id")]));
            alter
                .add_constraints
                .push(TableConstraint::unique([name("code")]));
            alter.rename_to = Some(name("order_lines"));
            alter
        };

        assert_eq!(
            sql(&batch(str::to_string), &Dialect::POSTGRES),
            [
                "ALTER TABLE orders DROP CONSTRAINT old_pk",
                "ALTER TABLE orders ADD COLUMN code text",
                "ALTER TABLE orders ALTER COLUMN num SET NOT NULL",
                "ALTER TABLE orders RENAME COLUMN num TO id",
                "ALTER TABLE orders DROP COLUMN legacy",
                "ALTER TABLE orders ADD PRIMARY KEY (id)",
                "ALTER TABLE orders ADD UNIQUE (code)",
                "ALTER TABLE orders RENAME TO order_lines",
            ]
        );

        // On Db2 they wait for the `REORG` too: a table in reorg pending
        // refuses the index a key is built on.
        assert_eq!(
            sql(&batch(str::to_uppercase), &Dialect::DB2),
            [
                "ALTER TABLE ORDERS DROP CONSTRAINT OLD_PK",
                "ALTER TABLE ORDERS ADD COLUMN CODE text",
                "ALTER TABLE ORDERS ALTER COLUMN NUM SET NOT NULL",
                "ALTER TABLE ORDERS RENAME COLUMN NUM TO ID",
                "ALTER TABLE ORDERS DROP COLUMN LEGACY",
                "CALL SYSPROC.ADMIN_CMD('REORG TABLE ORDERS')",
                "ALTER TABLE ORDERS ADD PRIMARY KEY (ID)",
                "ALTER TABLE ORDERS ADD UNIQUE (CODE)",
                "RENAME TABLE ORDERS TO ORDER_LINES",
            ]
        );
    }

    /// What a `CREATE` refuses in a constraint is refused in an `ADD` too, and
    /// SQLite, which has no clause for either direction, refuses the add as a
    /// whole.
    #[test]
    fn a_constraint_add_is_refused_as_the_create_refuses_it() {
        let only = |constraint: TableConstraint, dialect: &Dialect| {
            let mut alter = orders();
            alter.add_constraints.push(constraint);
            plan_alter(&alter, dialect)
        };

        assert_eq!(
            only(TableConstraint::unique(["code"]), &Dialect::SQLITE),
            Err(DdlError::Unsupported {
                dialect: Dialect::SQLITE,
                what: Unsupported::ConstraintAdd,
                column: None,
            })
        );
        let refusal = only(TableConstraint::unique(["code"]), &Dialect::SQLITE)
            .unwrap_err()
            .to_string();
        assert!(
            refusal.starts_with("SQLite cannot add a constraint to a table that exists: "),
            "{refusal}"
        );

        assert_eq!(
            only(
                TableConstraint::foreign_key(["cust_id"], ["customers"]),
                &Dialect::MYSQL
            ),
            Err(DdlError::Unsupported {
                dialect: Dialect::MYSQL,
                what: Unsupported::ReferenceWithoutColumns,
                column: None,
            })
        );
        assert_eq!(
            only(
                TableConstraint::foreign_key(["cust_id"], ["customers"]),
                &Dialect::POSTGRES
            ),
            Ok(vec![
                "ALTER TABLE orders ADD FOREIGN KEY (cust_id) REFERENCES customers".to_string()
            ])
        );
        assert_eq!(
            only(
                TableConstraint::primary_key(Vec::<String>::new()),
                &Dialect::POSTGRES
            ),
            Err(DdlError::NoConstraintColumns {
                constraint: "PRIMARY KEY".to_string(),
            })
        );
        assert_eq!(
            only(
                TableConstraint::unique(["code"]).with_name(""),
                &Dialect::POSTGRES
            ),
            Err(DdlError::NoConstraintName)
        );
    }

    /// `current` and `wanted` over four `int` columns named by one letter each.
    fn reorder(current: &str, wanted: &str) -> TableAlter {
        let mut alter = orders();
        alter.order = Some(ColumnOrder {
            current: current.chars().map(String::from).collect(),
            wanted: wanted
                .chars()
                .map(|name| MovedColumn::new(ColumnDef::new(name.to_string(), "int")))
                .collect(),
        });
        alter
    }

    /// The columns outside the longest run already in order are moved, and
    /// nothing else: a column taken from one end to the other is one
    /// statement, not three.
    #[test]
    fn columns_are_moved_by_as_few_statements_as_there_are() {
        assert_eq!(
            sql(&reorder("abcd", "bcda"), &Dialect::MYSQL),
            ["ALTER TABLE orders MODIFY COLUMN a int AFTER d"]
        );
        assert_eq!(
            sql(&reorder("abcd", "dabc"), &Dialect::MYSQL),
            ["ALTER TABLE orders MODIFY COLUMN d int FIRST"]
        );
        assert_eq!(
            sql(&reorder("abcd", "badc"), &Dialect::MYSQL),
            [
                "ALTER TABLE orders MODIFY COLUMN b int FIRST",
                "ALTER TABLE orders MODIFY COLUMN d int AFTER a",
            ]
        );
        assert_eq!(
            sql(&reorder("abcd", "dcba"), &Dialect::MYSQL).len(),
            3,
            "reversed, one column stays"
        );
        // An order the batch already leaves is no statement at all, on a
        // product that could not move a column either.
        assert!(sql(&reorder("abcd", "abcd"), &Dialect::POSTGRES).is_empty());
        assert_eq!(
            sql(&reorder("abcd", "abcd"), &Dialect::MARIADB),
            Vec::<String>::new()
        );
    }

    /// The MySQL family restates a moved column, and restates the server's own
    /// clause where it has one — which is how an `AUTO_INCREMENT` or a comment
    /// survives the move.
    #[test]
    fn a_moved_column_is_restated_by_the_servers_own_text() {
        let mut alter = orders();
        alter.order = Some(ColumnOrder {
            current: vec!["id".into(), "note".into()],
            wanted: vec![
                MovedColumn::new(ColumnDef::new("note", "varchar(10)"))
                    .with_definition("`note` varchar(10) DEFAULT NULL COMMENT 'kept'"),
                MovedColumn::new(ColumnDef::new("id", "int").with_not_null(true)),
            ],
        });
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            [
                "ALTER TABLE orders MODIFY COLUMN `note` varchar(10) DEFAULT NULL COMMENT 'kept' FIRST"
            ]
        );
        // Without it, the definition the batch holds; and that one has to
        // have a type.
        let mut alter = reorder("ab", "ba");
        if let Some(order) = &mut alter.order {
            order.wanted[0].def.type_sql.clear();
        }
        assert_eq!(
            plan_alter(&alter, &Dialect::MYSQL),
            Err(DdlError::NoTypeSql {
                column: "b".to_string()
            })
        );
    }

    /// Every other built-in product has no statement for it, and says so by
    /// name.
    #[test]
    fn a_move_is_refused_where_there_is_no_statement_for_it() {
        for dialect in [
            Dialect::GENERIC,
            Dialect::H2,
            Dialect::POSTGRES,
            Dialect::SQLITE,
            Dialect::ORACLE,
            Dialect::MSSQL,
            Dialect::DB2,
        ] {
            assert_eq!(
                plan_alter(&reorder("ab", "ba"), &dialect),
                Err(DdlError::Unsupported {
                    dialect,
                    what: Unsupported::ColumnOrder,
                    column: None,
                }),
                "{}",
                dialect.name()
            );
        }
        assert!(
            DdlError::Unsupported {
                dialect: Dialect::POSTGRES,
                what: Unsupported::ColumnOrder,
                column: None,
            }
            .to_string()
            .contains("cannot move a column")
        );
    }

    /// Two lists that do not name the same columns once each are the caller's
    /// mistake, and nothing is written for them.
    #[test]
    fn an_order_over_other_columns_is_rejected() {
        for (current, wanted) in [("abc", "ab"), ("abc", "abd"), ("aab", "aba")] {
            assert_eq!(
                plan_alter(&reorder(current, wanted), &Dialect::MYSQL),
                Err(DdlError::OrderMismatch),
                "{current} -> {wanted}"
            );
        }
        let mut alter = reorder("ab", "ba");
        if let Some(order) = &mut alter.order {
            order.current[0].clear();
        }
        assert_eq!(
            plan_alter(&alter, &Dialect::MYSQL),
            Err(DdlError::NoColumnName)
        );
    }

    /// The moves follow every column statement, so a column is moved by the
    /// name the batch has given it and after one by its new name, and precede
    /// the indexes and the rename.
    #[test]
    fn moves_follow_the_column_statements_and_precede_the_rest() {
        let mut alter = orders();
        alter.adds.push(ColumnDef::new("code", "text"));
        alter.changes.push(change(
            ColumnDef::new("num", "int"),
            ColumnDef::new("qty", "int"),
        ));
        alter.drops.push("legacy".to_string());
        alter.order = Some(ColumnOrder {
            current: vec!["id".into(), "qty".into(), "code".into()],
            wanted: vec![
                MovedColumn::new(ColumnDef::new("id", "int")),
                MovedColumn::new(ColumnDef::new("code", "text")),
                MovedColumn::new(ColumnDef::new("qty", "int")),
            ],
        });
        alter.add_indexes.push(TableIndex::new("by_code", ["code"]));
        alter.rename_to = Some("order_lines".to_string());
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            [
                "ALTER TABLE orders ADD COLUMN code text",
                "ALTER TABLE orders CHANGE COLUMN num qty int",
                "ALTER TABLE orders DROP COLUMN legacy",
                // One column out of place either way; the added one is it.
                "ALTER TABLE orders MODIFY COLUMN code text AFTER id",
                "CREATE INDEX by_code ON orders (code)",
                "ALTER TABLE orders RENAME TO order_lines",
            ]
        );
    }

    /// A `SHOW CREATE TABLE` yields its columns' clauses and none of its keys,
    /// a doubled backtick is one backtick of the name, and the table options
    /// after the body are not read.
    #[test]
    fn column_clauses_are_read_from_show_create_table() {
        let ddl = [
            "CREATE TABLE `t` (",
            "  `id` int NOT NULL AUTO_INCREMENT,",
            "  `we``ird` varchar(10) COLLATE utf8mb4_bin DEFAULT NULL COMMENT 'a,\\n b',",
            "  `total` int GENERATED ALWAYS AS ((`id` * 2)) VIRTUAL",
            "  PRIMARY KEY (`id`),",
            "  KEY `ix` (`total`),",
            "  CONSTRAINT `fk` FOREIGN KEY (`id`) REFERENCES `p` (`id`)",
            ") ENGINE=InnoDB AUTO_INCREMENT=3 COMMENT='`x` int'",
        ]
        .join("\n");
        assert_eq!(
            column_definitions(&ddl),
            [
                (
                    "id".to_string(),
                    "`id` int NOT NULL AUTO_INCREMENT".to_string()
                ),
                (
                    "we`ird".to_string(),
                    "`we``ird` varchar(10) COLLATE utf8mb4_bin DEFAULT NULL COMMENT 'a,\\n b'"
                        .to_string()
                ),
                (
                    "total".to_string(),
                    "`total` int GENERATED ALWAYS AS ((`id` * 2)) VIRTUAL".to_string()
                ),
            ]
        );
        assert!(column_definitions("").is_empty());
    }

    /// A clause splits into the four parts the pane edits and the rest, with
    /// quoted text, parentheses and comments kept whole however many spaces
    /// are in them.
    #[test]
    fn a_column_clause_splits_into_what_is_edited_and_what_is_carried() {
        let clause = |text: &str| column_clause(text).unwrap_or_else(|| panic!("{text}"));

        let key = clause("`id` int unsigned NOT NULL AUTO_INCREMENT");
        assert_eq!(
            (key.name.as_str(), key.type_sql.as_str(), key.not_null),
            ("id", "int unsigned", true)
        );
        assert_eq!(key.default_sql, None);
        assert_eq!(key.extra_sql.as_deref(), Some("AUTO_INCREMENT"));

        let note = clause(
            "`no te` varchar(10) CHARACTER SET latin1 COLLATE latin1_bin \
             DEFAULT 'a b' COMMENT 'it''s, (kept)'",
        );
        assert_eq!(note.name, "no te");
        assert_eq!(
            note.type_sql,
            "varchar(10) CHARACTER SET latin1 COLLATE latin1_bin"
        );
        assert!(!note.not_null);
        assert_eq!(note.default_sql.as_deref(), Some("'a b'"));
        assert_eq!(note.extra_sql.as_deref(), Some("COMMENT 'it''s, (kept)'"));

        let kind = clause("`kind` enum('a b','c') DEFAULT NULL");
        assert_eq!(kind.type_sql, "enum('a b','c')");
        assert_eq!(kind.default_sql, None, "DEFAULT NULL is no default");
        assert_eq!(kind.extra_sql, None);

        let stamp = clause(
            "`at` timestamp(3) NULL DEFAULT CURRENT_TIMESTAMP(3) \
             ON UPDATE CURRENT_TIMESTAMP(3) /*!80023 INVISIBLE */",
        );
        assert_eq!(stamp.type_sql, "timestamp(3)");
        assert!(!stamp.not_null, "an explicit NULL is the nullable default");
        assert_eq!(stamp.default_sql.as_deref(), Some("CURRENT_TIMESTAMP(3)"));
        assert_eq!(
            stamp.extra_sql.as_deref(),
            Some("ON UPDATE CURRENT_TIMESTAMP(3) /*!80023 INVISIBLE */")
        );

        let total = clause("`total` int GENERATED ALWAYS AS ((`a` + `b`)) VIRTUAL NOT NULL");
        assert_eq!(
            total.type_sql,
            "int GENERATED ALWAYS AS ((`a` + `b`)) VIRTUAL"
        );
        assert!(total.not_null);

        let escaped = clause("`we``ird` text DEFAULT (_utf8mb4'x y')");
        assert_eq!(escaped.name, "we`ird");
        assert_eq!(escaped.default_sql.as_deref(), Some("(_utf8mb4'x y')"));

        assert_eq!(column_clause("PRIMARY KEY (`id`)"), None);
        assert_eq!(column_clause("`bare`"), None, "no type");
        assert_eq!(column_clause("`id` NOT NULL"), None);
    }

    /// The MySQL family restates a column to retype or rename it, and what
    /// the clause carries goes with it; a default alone is not a restatement.
    #[test]
    fn a_restated_column_keeps_what_it_carries() {
        let from = ColumnDef::new("id", "int")
            .with_not_null(true)
            .with_extra("AUTO_INCREMENT COMMENT 'key'");
        let retyped = ColumnChange {
            from: from.clone(),
            to: ColumnDef {
                type_sql: "bigint".to_string(),
                ..from.clone()
            },
        };
        let renamed = ColumnChange {
            from: from.clone(),
            to: ColumnDef {
                name: "order_id".to_string(),
                ..from.clone()
            },
        };
        let redefaulted = ColumnChange {
            from: from.clone(),
            to: from.clone().with_default("'0'"),
        };
        let batch = |change: &ColumnChange| {
            let mut alter = orders();
            alter.changes.push(change.clone());
            sql(&alter, &Dialect::MYSQL)
        };
        assert_eq!(
            batch(&retyped),
            ["ALTER TABLE orders MODIFY COLUMN id bigint NOT NULL AUTO_INCREMENT COMMENT 'key'"]
        );
        assert_eq!(
            batch(&renamed),
            [
                "ALTER TABLE orders CHANGE COLUMN id order_id int NOT NULL AUTO_INCREMENT \
                 COMMENT 'key'"
            ]
        );
        assert_eq!(
            batch(&redefaulted),
            ["ALTER TABLE orders ALTER COLUMN id SET DEFAULT '0'"]
        );

        for dialect in [Dialect::MYSQL, Dialect::MARIADB] {
            assert!(restates_column(&retyped, &dialect));
            assert!(restates_column(&renamed, &dialect));
            assert!(!restates_column(&redefaulted, &dialect));
        }
        for dialect in [
            Dialect::POSTGRES,
            Dialect::ORACLE,
            Dialect::MSSQL,
            Dialect::H2,
        ] {
            assert!(!restates_column(&retyped, &dialect), "{}", dialect.name());
            assert!(!restates_column(&renamed, &dialect), "{}", dialect.name());
        }

        // An added column writes them too, which is what a create would.
        let mut alter = orders();
        alter
            .adds
            .push(ColumnDef::new("n", "int").with_extra("COMMENT 'x'"));
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            ["ALTER TABLE orders ADD COLUMN n int COMMENT 'x'"]
        );
    }

    /// A foreign key's actions follow its `REFERENCES`, `ON DELETE` first, and a
    /// product that does not take one refuses it by name.
    #[test]
    fn a_foreign_key_writes_the_actions_its_product_takes() {
        let reference = |delete, update| {
            let mut alter = orders();
            alter.add_constraints.push(
                TableConstraint::foreign_key_to(["cust"], ["customers"], ["id"])
                    .with_actions(delete, update),
            );
            alter
        };
        use ReferentialAction::{Cascade, NoAction, Restrict, SetDefault, SetNull};
        assert_eq!(
            sql(&reference(Some(Cascade), Some(SetNull)), &Dialect::POSTGRES),
            [
                "ALTER TABLE orders ADD FOREIGN KEY (cust) REFERENCES customers (id) \
                 ON DELETE CASCADE ON UPDATE SET NULL"
            ]
        );
        assert_eq!(
            sql(&reference(None, Some(Restrict)), &Dialect::MYSQL),
            [
                "ALTER TABLE orders ADD FOREIGN KEY (cust) REFERENCES customers (id) ON UPDATE RESTRICT"
            ]
        );
        assert_eq!(
            sql(&reference(Some(SetNull), None), &Dialect::ORACLE),
            [
                r#"ALTER TABLE "orders" ADD FOREIGN KEY ("cust") REFERENCES "customers" ("id") ON DELETE SET NULL"#
            ]
        );
        for (delete, update, dialect) in [
            (None, Some(Cascade), Dialect::ORACLE),
            (Some(NoAction), None, Dialect::ORACLE),
            (Some(SetDefault), None, Dialect::MYSQL),
            (Some(Restrict), None, Dialect::MSSQL),
            (None, Some(SetNull), Dialect::DB2),
        ] {
            assert_eq!(
                plan_alter(&reference(delete, update), &dialect),
                Err(DdlError::Unsupported {
                    dialect,
                    what: Unsupported::ReferentialAction,
                    column: None,
                }),
                "{} {delete:?} {update:?}",
                dialect.name()
            );
        }

        // What a surface offers is the same table.
        assert_eq!(
            referential_actions(&Dialect::POSTGRES).on_delete,
            ReferentialAction::ALL
        );
        assert!(referential_actions(&Dialect::ORACLE).on_update.is_empty());
        assert!(
            !referential_actions(&Dialect::MYSQL)
                .on_delete
                .contains(&SetDefault)
        );

        // And a create writes them in the same place.
        let mut create = new_orders();
        create.columns.push(ColumnDef::new("cust", "integer"));
        create.constraints.push(
            TableConstraint::foreign_key_to(["cust"], ["customers"], ["id"])
                .with_actions(Some(Cascade), None),
        );
        assert!(
            create_sql(&create, &Dialect::POSTGRES)
                .contains("FOREIGN KEY (cust) REFERENCES customers (id) ON DELETE CASCADE")
        );
    }

    /// JDBC's rule codes are the five actions, and nothing else is one.
    #[test]
    fn a_jdbc_rule_code_is_an_action() {
        let codes: Vec<_> = (0..=5).map(ReferentialAction::from_jdbc).collect();
        assert_eq!(
            codes,
            [
                Some(ReferentialAction::Cascade),
                Some(ReferentialAction::Restrict),
                Some(ReferentialAction::SetNull),
                Some(ReferentialAction::NoAction),
                Some(ReferentialAction::SetDefault),
                None,
            ]
        );
    }

    /// An index is a statement of its own, and the products disagree about two
    /// names in it: whether the index's own is qualified, and whether a drop
    /// names the table. Every one of them puts it in the table's schema.
    #[test]
    fn index_creates_and_drops_are_spelled_per_dialect() {
        let mut alter = TableAlter::new(["app", "orders"]);
        alter.drop_indexes.push("old_ix".to_string());
        alter
            .add_indexes
            .push(TableIndex::new("by_cust", ["cust_id", "placed"]));
        alter
            .add_indexes
            .push(TableIndex::new("one_ref", ["ref"]).with_unique(true));

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                "DROP INDEX app.old_ix",
                "CREATE INDEX by_cust ON app.orders (cust_id, placed)",
                "CREATE UNIQUE INDEX one_ref ON app.orders (ref)",
            ]
        );
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            [
                "DROP INDEX old_ix ON app.orders",
                "CREATE INDEX by_cust ON app.orders (cust_id, placed)",
                "CREATE UNIQUE INDEX one_ref ON app.orders (ref)",
            ]
        );
        assert_eq!(sql(&alter, &Dialect::MARIADB), sql(&alter, &Dialect::MYSQL));
        assert_eq!(
            sql(&alter, &Dialect::MSSQL),
            [
                "DROP INDEX old_ix ON app.orders",
                "CREATE INDEX by_cust ON app.orders (cust_id, placed)",
                "CREATE UNIQUE INDEX one_ref ON app.orders (ref)",
            ]
        );
        assert_eq!(
            sql(&alter, &Dialect::ORACLE),
            [
                r#"DROP INDEX "app"."old_ix""#,
                r#"CREATE INDEX "app"."by_cust" ON "app"."orders" ("cust_id", "placed")"#,
                r#"CREATE UNIQUE INDEX "app"."one_ref" ON "app"."orders" ("ref")"#,
            ]
        );
        for dialect in [Dialect::H2, Dialect::DB2] {
            let q = |name: &str| dialect.qualify(["app", name]);
            let c = |name: &str| dialect.quote_ident(name).into_owned();
            assert_eq!(
                sql(&alter, &dialect),
                [
                    format!("DROP INDEX {}", q("old_ix")),
                    format!(
                        "CREATE INDEX {} ON {} ({}, {})",
                        q("by_cust"),
                        q("orders"),
                        c("cust_id"),
                        c("placed")
                    ),
                    format!(
                        "CREATE UNIQUE INDEX {} ON {} ({})",
                        q("one_ref"),
                        q("orders"),
                        c("ref")
                    ),
                ],
                "{}",
                dialect.name()
            );
        }
        // The schema goes on the index and not on the table; and SQLite,
        // which has no `ALTER` for a constraint, has these.
        assert_eq!(
            sql(&alter, &Dialect::SQLITE),
            [
                "DROP INDEX app.old_ix",
                "CREATE INDEX app.by_cust ON orders (cust_id, placed)",
                "CREATE UNIQUE INDEX app.one_ref ON orders (ref)",
            ]
        );

        // A table with no qualifier gives the index none.
        let mut bare = orders();
        bare.drop_indexes.push("old_ix".to_string());
        bare.add_indexes
            .push(TableIndex::new("by_cust", ["cust_id"]));
        assert_eq!(
            sql(&bare, &Dialect::ORACLE),
            [
                r#"DROP INDEX "old_ix""#,
                r#"CREATE INDEX "by_cust" ON "orders" ("cust_id")"#,
            ]
        );
        assert_eq!(
            sql(&bare, &Dialect::SQLITE),
            [
                "DROP INDEX old_ix",
                "CREATE INDEX by_cust ON orders (cust_id)"
            ]
        );
    }

    /// Index drops follow the constraint drops and precede every column
    /// statement; index creates follow the `REORG` and precede the constraint
    /// adds, and the rename is still last.
    #[test]
    fn index_statements_take_their_place_in_the_batch() {
        // Spelled in the case the product folds to, so nothing is quoted.
        let batch = |name: fn(&str) -> String| {
            let mut alter = TableAlter::new([name("orders")]);
            alter.drop_constraints.push(ConstraintDrop {
                kind: ConstraintKind::ForeignKey,
                name: name("old_fk"),
            });
            alter.drop_indexes.push(name("old_ix"));
            alter.adds.push(ColumnDef::new(name("code"), "text"));
            alter.changes.push(change(
                ColumnDef::new(name("num"), "integer"),
                ColumnDef::new(name("id"), "integer").with_not_null(true),
            ));
            alter.drops.push(name("legacy"));
            alter
                .add_indexes
                .push(TableIndex::new(name("by_code"), [name("code"), name("id")]));
            alter
                .add_constraints
                .push(TableConstraint::primary_key([name("id")]));
            alter.rename_to = Some(name("order_lines"));
            alter
        };

        assert_eq!(
            sql(&batch(str::to_string), &Dialect::POSTGRES),
            [
                "ALTER TABLE orders DROP CONSTRAINT old_fk",
                "DROP INDEX old_ix",
                "ALTER TABLE orders ADD COLUMN code text",
                "ALTER TABLE orders ALTER COLUMN num SET NOT NULL",
                "ALTER TABLE orders RENAME COLUMN num TO id",
                "ALTER TABLE orders DROP COLUMN legacy",
                "CREATE INDEX by_code ON orders (code, id)",
                "ALTER TABLE orders ADD PRIMARY KEY (id)",
                "ALTER TABLE orders RENAME TO order_lines",
            ]
        );

        // Db2 refuses an index on a table in reorg pending, as it refuses the
        // index a key is built on.
        assert_eq!(
            sql(&batch(str::to_uppercase), &Dialect::DB2),
            [
                "ALTER TABLE ORDERS DROP CONSTRAINT OLD_FK",
                "DROP INDEX OLD_IX",
                "ALTER TABLE ORDERS ADD COLUMN CODE text",
                "ALTER TABLE ORDERS ALTER COLUMN NUM SET NOT NULL",
                "ALTER TABLE ORDERS RENAME COLUMN NUM TO ID",
                "ALTER TABLE ORDERS DROP COLUMN LEGACY",
                "CALL SYSPROC.ADMIN_CMD('REORG TABLE ORDERS')",
                "CREATE INDEX BY_CODE ON ORDERS (CODE, ID)",
                "ALTER TABLE ORDERS ADD PRIMARY KEY (ID)",
                "RENAME TABLE ORDERS TO ORDER_LINES",
            ]
        );
    }

    /// An index needs a name and a column, and a drop needs the name: each
    /// refused before anything is written, on every product.
    #[test]
    fn a_malformed_index_is_rejected() {
        let add = |index: TableIndex| {
            let mut alter = orders();
            alter.add_indexes.push(index);
            alter
        };
        for dialect in ALL {
            assert_eq!(
                plan_alter(&add(TableIndex::new("", ["code"])), dialect),
                Err(DdlError::NoIndexName),
                "{}",
                dialect.name()
            );
            assert_eq!(
                plan_alter(&add(TableIndex::new("ix", Vec::<String>::new())), dialect),
                Err(DdlError::NoIndexColumns {
                    index: "ix".to_string()
                }),
                "{}",
                dialect.name()
            );
            assert_eq!(
                plan_alter(&add(TableIndex::new("ix", ["code", ""])), dialect),
                Err(DdlError::NoColumnName),
                "{}",
                dialect.name()
            );

            let mut drop = orders();
            drop.drop_indexes.push(String::new());
            assert_eq!(
                plan_alter(&drop, dialect),
                Err(DdlError::NoIndexName),
                "{}",
                dialect.name()
            );
        }

        let mut create = new_orders();
        create.indexes.push(TableIndex::new("", ["id"]));
        assert_eq!(
            plan_create(&create, &Dialect::POSTGRES),
            Err(DdlError::NoIndexName)
        );
    }

    /// A table is created with its indexes as one statement each after the
    /// `CREATE TABLE`, named in its schema as an alter names them.
    #[test]
    fn create_writes_its_indexes_after_the_table() {
        let mut create = TableCreate::new(["app", "orders"]);
        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        create.columns.push(ColumnDef::new("ref", "integer"));
        create
            .indexes
            .push(TableIndex::new("one_ref", ["ref"]).with_unique(true));
        create
            .indexes
            .push(TableIndex::new("by_both", ["ref", "id"]));

        assert_eq!(
            plan_create(&create, &Dialect::POSTGRES).unwrap(),
            [
                [
                    "CREATE TABLE app.orders (",
                    "  id integer NOT NULL,",
                    "  ref integer",
                    ")"
                ]
                .join("\n"),
                "CREATE UNIQUE INDEX one_ref ON app.orders (ref)".to_string(),
                "CREATE INDEX by_both ON app.orders (ref, id)".to_string(),
            ]
        );
        assert_eq!(
            plan_create(&create, &Dialect::ORACLE).unwrap()[1..],
            [
                r#"CREATE UNIQUE INDEX "app"."one_ref" ON "app"."orders" ("ref")"#,
                r#"CREATE INDEX "app"."by_both" ON "app"."orders" ("ref", "id")"#,
            ]
        );

        // An index alone is something staged: the create is not empty, and
        // it is still refused for want of a column.
        let mut indexed = TableCreate::new(["orders"]);
        indexed.indexes.push(TableIndex::new("ix", ["id"]));
        assert!(!indexed.is_empty());
        assert_eq!(
            plan_create(&indexed, &Dialect::POSTGRES),
            Err(DdlError::NoColumns)
        );
    }

    /// MariaDB's row is MySQL's with one word replaced, and this test says
    /// both halves of that: one alter touching every spelling the two share
    /// plans identically for them, and the spelling they disagree about
    /// disagrees on its own.
    #[test]
    fn mariadb_is_mysql_but_for_the_check_drop() {
        let mut alter = TableAlter::new(["app", "Orders"]);
        for kind in [
            ConstraintKind::PrimaryKey,
            ConstraintKind::ForeignKey,
            ConstraintKind::Unique,
        ] {
            alter.drop_constraints.push(ConstraintDrop {
                kind,
                name: "c1".to_string(),
            });
        }
        alter
            .adds
            .push(ColumnDef::new("note", "varchar(80)").with_default("'x'"));
        // A rename and a retype at once, which is where `CHANGE COLUMN`
        // restating the whole definition shows.
        alter.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("quantity", "bigint").with_not_null(true),
        ));
        alter.drops.push("unit price".to_string());
        alter.rename_to = Some("order lines".to_string());

        // Down to the backticks and the preserved case, which MariaDB borrows
        // from MySQL's `Syntax` row rather than copying.
        assert_eq!(
            sql(&alter, &Dialect::MARIADB),
            [
                "ALTER TABLE app.Orders DROP PRIMARY KEY",
                "ALTER TABLE app.Orders DROP FOREIGN KEY c1",
                "ALTER TABLE app.Orders DROP INDEX c1",
                "ALTER TABLE app.Orders ADD COLUMN note varchar(80) DEFAULT 'x'",
                "ALTER TABLE app.Orders CHANGE COLUMN qty quantity bigint NOT NULL",
                "ALTER TABLE app.Orders DROP COLUMN `unit price`",
                "ALTER TABLE app.Orders RENAME TO `order lines`",
            ]
        );
        assert_eq!(sql(&alter, &Dialect::MARIADB), sql(&alter, &Dialect::MYSQL));

        // The check drop is the whole of the difference.
        let mut check = orders();
        check.drop_constraints.push(ConstraintDrop {
            kind: ConstraintKind::Check,
            name: "qty_positive".to_string(),
        });
        assert_eq!(
            sql(&check, &Dialect::MARIADB),
            ["ALTER TABLE orders DROP CONSTRAINT qty_positive"]
        );
        assert_eq!(
            sql(&check, &Dialect::MYSQL),
            ["ALTER TABLE orders DROP CHECK qty_positive"]
        );

        // A `CREATE` reads the same two rows for both, so the reference the
        // family will not resolve is refused for MariaDB too — under its own
        // name, since the message is the only place the two dialects were ever
        // distinguishable to a user.
        let mut create = TableCreate::new(["order_lines"]);
        create.columns.push(ColumnDef::new("order_id", "integer"));
        create
            .constraints
            .push(TableConstraint::foreign_key(["order_id"], ["orders"]));
        let error = plan_create(&create, &Dialect::MARIADB).unwrap_err();
        assert_eq!(
            error,
            DdlError::Unsupported {
                dialect: Dialect::MARIADB,
                what: Unsupported::ReferenceWithoutColumns,
                column: None,
            }
        );
        let message = error.to_string();
        assert!(message.contains("MariaDB"), "{message}");
        assert!(message.contains("spelled out"), "{message}");
        assert!(!message.contains("MySQL"), "{message}");
    }

    /// The table's new name is bare everywhere, and SQL Server's rename is a
    /// procedure call rather than a statement.
    #[test]
    fn table_rename_is_bare_and_sp_rename_on_mssql() {
        let mut alter = TableAlter::new(["app", "orders"]);
        alter.rename_to = Some("order lines".to_string());

        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [r#"ALTER TABLE app.orders RENAME TO "order lines""#]
        );
        assert_eq!(
            sql(&alter, &Dialect::ORACLE),
            [r#"ALTER TABLE "app"."orders" RENAME TO "order lines""#]
        );
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            ["ALTER TABLE app.orders RENAME TO `order lines`"]
        );
        assert_eq!(
            sql(&alter, &Dialect::MSSQL),
            [r#"EXEC sp_rename 'app.orders', 'order lines'"#]
        );
    }

    /// Every name goes through `quote_ident`, so the same alter reads
    /// differently per dialect — and correctly in each.
    #[test]
    fn identifiers_are_quoted_per_dialect() {
        let mut alter = TableAlter::new(["app", "Orders"]);
        alter.adds.push(ColumnDef::new("order", "integer"));
        alter.drops.push("unit price".to_string());

        // PostgreSQL folds down, so a capital is quoted; `order` is reserved.
        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            [
                r#"ALTER TABLE app."Orders" ADD COLUMN "order" integer"#,
                r#"ALTER TABLE app."Orders" DROP COLUMN "unit price""#,
            ]
        );
        // MySQL preserves case and quotes with backticks.
        assert_eq!(
            sql(&alter, &Dialect::MYSQL),
            [
                "ALTER TABLE app.Orders ADD COLUMN `order` integer",
                "ALTER TABLE app.Orders DROP COLUMN `unit price`",
            ]
        );
        // Oracle folds up, so every lower-case name is quoted — and its `ADD`
        // takes no `COLUMN`.
        assert_eq!(
            sql(&alter, &Dialect::ORACLE),
            [
                r#"ALTER TABLE "app"."Orders" ADD "order" integer"#,
                r#"ALTER TABLE "app"."Orders" DROP COLUMN "unit price""#,
            ]
        );
    }

    /// A column that did not change does not belong in the change list.
    #[test]
    fn an_unchanged_column_is_rejected() {
        let mut alter = orders();
        let column = ColumnDef::new("qty", "integer").with_not_null(true);
        alter.changes.push(change(column.clone(), column));

        assert_eq!(
            plan_alter(&alter, &Dialect::POSTGRES),
            Err(DdlError::NoChange {
                column: "qty".to_string()
            })
        );
        assert!(
            plan_alter(&alter, &Dialect::POSTGRES)
                .unwrap_err()
                .to_string()
                .contains("qty")
        );
    }

    /// The rest of the input errors, each with the shape that provokes it.
    #[test]
    fn malformed_input_is_rejected() {
        assert_eq!(plan_alter(&orders(), &Dialect::POSTGRES), Ok(Vec::new()));

        let mut no_table = TableAlter::new(Vec::<String>::new());
        no_table.drops.push("legacy".to_string());
        assert_eq!(
            plan_alter(&no_table, &Dialect::POSTGRES),
            Err(DdlError::NoTable)
        );

        let mut blank_part = TableAlter::new(["", "orders"]);
        blank_part.drops.push("legacy".to_string());
        assert_eq!(
            plan_alter(&blank_part, &Dialect::POSTGRES),
            Err(DdlError::NoTable)
        );

        let mut nameless_drop = orders();
        nameless_drop.drops.push(String::new());
        assert_eq!(
            plan_alter(&nameless_drop, &Dialect::POSTGRES),
            Err(DdlError::NoColumnName)
        );

        let mut nameless_add = orders();
        nameless_add.adds.push(ColumnDef::new("", "integer"));
        assert_eq!(
            plan_alter(&nameless_add, &Dialect::POSTGRES),
            Err(DdlError::NoColumnName)
        );

        let mut nameless_change = orders();
        nameless_change.changes.push(change(
            ColumnDef::new("qty", "integer"),
            ColumnDef::new("", "bigint"),
        ));
        assert_eq!(
            plan_alter(&nameless_change, &Dialect::POSTGRES),
            Err(DdlError::NoColumnName)
        );

        let mut typeless_add = orders();
        typeless_add.adds.push(ColumnDef::new("qty", ""));
        assert_eq!(
            plan_alter(&typeless_add, &Dialect::POSTGRES),
            Err(DdlError::NoTypeSql {
                column: "qty".to_string()
            })
        );

        let mut empty_name = orders();
        empty_name.rename_to = Some(String::new());
        assert_eq!(
            plan_alter(&empty_name, &Dialect::POSTGRES),
            Err(DdlError::NoNewName)
        );
    }

    /// The restating dialects need a type even when only the nullability
    /// changed, and say so; PostgreSQL, which restates nothing, does not.
    #[test]
    fn a_restating_dialect_needs_a_type() {
        let mut alter = orders();
        alter.changes.push(change(
            ColumnDef::new("qty", ""),
            ColumnDef::new("qty", "").with_not_null(true),
        ));

        for dialect in [Dialect::MYSQL, Dialect::MSSQL] {
            assert_eq!(
                plan_alter(&alter, &dialect),
                Err(DdlError::NoTypeSql {
                    column: "qty".to_string()
                }),
                "{}",
                dialect.name()
            );
        }
        assert_eq!(
            sql(&alter, &Dialect::POSTGRES),
            ["ALTER TABLE orders ALTER COLUMN qty SET NOT NULL"]
        );

        let message = DdlError::NoTypeSql {
            column: "qty".to_string(),
        }
        .to_string();
        assert!(message.contains("restate"), "{message}");
    }

    /// A create of `orders` with `id` in it, which is the smallest table worth
    /// writing and the base every create test below starts from.
    fn new_orders() -> TableCreate {
        let mut create = TableCreate::new(["orders"]);
        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        create
    }

    /// The statement, or a panic naming the dialect that failed.
    fn create_sql(create: &TableCreate, dialect: &Dialect) -> String {
        let mut batch =
            plan_create(create, dialect).unwrap_or_else(|e| panic!("{}: {e}", dialect.name()));
        assert_eq!(batch.len(), 1, "{}", dialect.name());
        batch.remove(0)
    }

    /// One statement, in a batch of one, laid out a line to an item: two spaces
    /// of indent, a comma at the end of every line but the last, and the
    /// closing parenthesis on a line of its own.
    #[test]
    fn create_is_one_multi_line_statement() {
        let mut create = TableCreate::new(["app", "orders"]);
        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        create.columns.push(ColumnDef::new("note", "varchar(80)"));
        create
            .constraints
            .push(TableConstraint::primary_key(["id"]));

        assert_eq!(
            plan_create(&create, &Dialect::POSTGRES),
            Ok(vec![
                [
                    "CREATE TABLE app.orders (",
                    "  id integer NOT NULL,",
                    "  note varchar(80),",
                    "  PRIMARY KEY (id)",
                    ")",
                ]
                .join("\n")
            ])
        );
    }

    /// A column carries its `NOT NULL` and its `DEFAULT` in the create exactly
    /// as it carries them in an add — all four combinations of the two.
    #[test]
    fn create_writes_the_clauses_a_column_has() {
        let mut create = TableCreate::new(["orders"]);
        create.columns.push(ColumnDef::new("plain", "text"));
        create
            .columns
            .push(ColumnDef::new("required", "text").with_not_null(true));
        create
            .columns
            .push(ColumnDef::new("defaulted", "text").with_default("'x'"));
        create.columns.push(
            ColumnDef::new("required_and_defaulted", "text")
                .with_not_null(true)
                .with_default("'x'"),
        );

        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE orders (",
                "  plain text,",
                "  required text NOT NULL,",
                "  defaulted text DEFAULT 'x',",
                "  required_and_defaulted text NOT NULL DEFAULT 'x'",
                ")",
            ]
            .join("\n")
        );
    }

    /// Oracle's grammar puts the default in the datatype clause, ahead of the
    /// inline constraints, and `column_def` is shared with the alter path so
    /// the inversion holds here too.
    #[test]
    fn create_writes_oracles_default_before_not_null() {
        let mut create = TableCreate::new(["orders"]);
        create.columns.push(
            ColumnDef::new("QTY", "NUMBER")
                .with_not_null(true)
                .with_default("0"),
        );

        assert_eq!(
            create_sql(&create, &Dialect::ORACLE),
            [
                "CREATE TABLE \"orders\" (",
                "  QTY NUMBER DEFAULT 0 NOT NULL",
                ")"
            ]
            .join("\n")
        );
        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE orders (",
                "  \"QTY\" NUMBER NOT NULL DEFAULT 0",
                ")",
            ]
            .join("\n")
        );
    }

    /// A named constraint takes the `CONSTRAINT <name>` prefix and an unnamed
    /// one does not — for each of the three kinds.
    #[test]
    fn constraints_are_named_or_left_to_the_server() {
        let mut create = new_orders();
        create.columns.push(ColumnDef::new("code", "text"));
        create.columns.push(ColumnDef::new("cust_id", "integer"));
        create
            .constraints
            .push(TableConstraint::primary_key(["id"]));
        create.constraints.push(TableConstraint::unique(["code"]));
        create
            .constraints
            .push(TableConstraint::foreign_key(["cust_id"], ["customers"]));

        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE orders (",
                "  id integer NOT NULL,",
                "  code text,",
                "  cust_id integer,",
                "  PRIMARY KEY (id),",
                "  UNIQUE (code),",
                "  FOREIGN KEY (cust_id) REFERENCES customers",
                ")",
            ]
            .join("\n")
        );

        for constraint in &mut create.constraints {
            let named = constraint.clone().with_name(match constraint {
                TableConstraint::PrimaryKey { .. } => "orders_pk",
                TableConstraint::Unique { .. } => "orders_code",
                TableConstraint::ForeignKey { .. } => "orders_cust",
            });
            *constraint = named;
        }

        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE orders (",
                "  id integer NOT NULL,",
                "  code text,",
                "  cust_id integer,",
                "  CONSTRAINT orders_pk PRIMARY KEY (id),",
                "  CONSTRAINT orders_code UNIQUE (code),",
                "  CONSTRAINT orders_cust FOREIGN KEY (cust_id) REFERENCES customers",
                ")",
            ]
            .join("\n")
        );
    }

    /// A key over more than one column lists them in the order it was given,
    /// which for a primary key is the key order the server will store.
    #[test]
    fn a_composite_key_keeps_its_column_order() {
        let mut create = TableCreate::new(["order_lines"]);
        create.columns.push(ColumnDef::new("order_id", "integer"));
        create.columns.push(ColumnDef::new("line_no", "integer"));
        create
            .constraints
            .push(TableConstraint::primary_key(["order_id", "line_no"]));

        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE order_lines (",
                "  order_id integer,",
                "  line_no integer,",
                "  PRIMARY KEY (order_id, line_no)",
                ")",
            ]
            .join("\n")
        );
    }

    /// A foreign key writes the referenced columns when it has them and writes
    /// nothing at all when it does not, which is how the products that resolve
    /// a reference on their own spell "the referenced table's own primary key".
    /// MySQL, which does not, is `mysql_refuses_a_reference_with_no_columns`
    /// below. The target is qualified the same way the created table is.
    #[test]
    fn a_foreign_key_omits_an_empty_referenced_list() {
        let mut create = TableCreate::new(["app", "order_lines"]);
        create.columns.push(ColumnDef::new("order_id", "integer"));
        create.columns.push(ColumnDef::new("line_no", "integer"));
        create.constraints.push(TableConstraint::foreign_key(
            ["order_id"],
            ["app", "orders"],
        ));
        create.constraints.push(TableConstraint::foreign_key_to(
            ["order_id", "line_no"],
            ["archive", "old_lines"],
            ["order_id", "line_no"],
        ));

        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE app.order_lines (",
                "  order_id integer,",
                "  line_no integer,",
                "  FOREIGN KEY (order_id) REFERENCES app.orders,",
                "  FOREIGN KEY (order_id, line_no) REFERENCES archive.old_lines (order_id, \
                 line_no)",
                ")",
            ]
            .join("\n")
        );
    }

    /// MySQL refuses a reference whose columns are not named, and every other
    /// dialect still writes the bare `REFERENCES <t>`.
    ///
    /// This is the one refusal in this module that was not read out of a
    /// manual. The container tests in `rudbman-jdbc` sent
    /// `FOREIGN KEY (c) REFERENCES parent` to a real MySQL 8.4 and got error
    /// 1239 — *"Incorrect foreign key definition for 'fk': Key reference and
    /// table reference don't match"* — a message that names neither the
    /// omission nor the fix. Which is what [`DdlError::Unsupported`] is for:
    /// the refusal here says both, and says them before anything is sent.
    #[test]
    fn mysql_refuses_a_reference_with_no_columns() {
        let mut create = TableCreate::new(["order_lines"]);
        create.columns.push(ColumnDef::new("order_id", "integer"));
        create
            .constraints
            .push(TableConstraint::foreign_key(["order_id"], ["orders"]));

        let error = plan_create(&create, &Dialect::MYSQL).unwrap_err();
        assert_eq!(
            error,
            DdlError::Unsupported {
                dialect: Dialect::MYSQL,
                what: Unsupported::ReferenceWithoutColumns,
                // The clause is refused whole: it may cover several columns,
                // and naming one of them would point at the wrong half of it.
                column: None,
            }
        );
        let message = error.to_string();
        assert!(message.contains("MySQL"), "{message}");
        assert!(message.contains("spelled out"), "{message}");
        // The product is named the way a person writes it, not the way
        // `drivers.json` spells it.
        assert!(!message.contains("mysql"), "{message}");

        // Everyone else resolves the omitted list, and goes on writing the
        // bare clause. Everyone else is not MariaDB, which inherited the
        // refusal along with the grammar.
        for &dialect in ALL {
            if matches!(dialect.id(), DialectId::MySql | DialectId::MariaDb) {
                continue;
            }
            assert!(
                create_sql(&create, &dialect).contains("REFERENCES"),
                "{}",
                dialect.name()
            );
        }

        // And MySQL with the columns named is untouched by any of this.
        create.constraints.clear();
        create.constraints.push(TableConstraint::foreign_key_to(
            ["order_id"],
            ["orders"],
            ["id"],
        ));
        assert_eq!(
            create_sql(&create, &Dialect::MYSQL),
            [
                "CREATE TABLE order_lines (",
                "  order_id integer,",
                "  FOREIGN KEY (order_id) REFERENCES orders (id)",
                ")",
            ]
            .join("\n")
        );
    }

    /// Every name in the statement — the table, its columns, the constraint,
    /// the referenced table and its columns — goes through `quote_ident`, so
    /// one create reads differently per dialect and correctly in each.
    #[test]
    fn create_quotes_identifiers_per_dialect() {
        let mut create = TableCreate::new(["app", "Orders"]);
        create.columns.push(ColumnDef::new("order", "integer"));
        create.columns.push(ColumnDef::new("unit price", "numeric"));
        create.constraints.push(
            TableConstraint::foreign_key_to(["order"], ["app", "Customers"], ["Id"])
                .with_name("fk one"),
        );

        // PostgreSQL folds down, so a capital is quoted; `order` is reserved.
        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                r#"CREATE TABLE app."Orders" ("#,
                r#"  "order" integer,"#,
                r#"  "unit price" numeric,"#,
                r#"  CONSTRAINT "fk one" FOREIGN KEY ("order") REFERENCES app."Customers" ("Id")"#,
                ")",
            ]
            .join("\n")
        );
        // MySQL preserves case and quotes with backticks.
        assert_eq!(
            create_sql(&create, &Dialect::MYSQL),
            [
                "CREATE TABLE app.Orders (",
                "  `order` integer,",
                "  `unit price` numeric,",
                "  CONSTRAINT `fk one` FOREIGN KEY (`order`) REFERENCES app.Customers (Id)",
                ")",
            ]
            .join("\n")
        );
        // Oracle folds up, so every lower-case name is quoted.
        assert_eq!(
            create_sql(&create, &Dialect::ORACLE),
            [
                r#"CREATE TABLE "app"."Orders" ("#,
                r#"  "order" integer,"#,
                r#"  "unit price" numeric,"#,
                r#"  CONSTRAINT "fk one" FOREIGN KEY ("order") REFERENCES "app"."Customers" ("Id")"#,
                ")",
            ]
            .join("\n")
        );
    }

    /// A table-level constraint is standard everywhere rudbman speaks, so one
    /// create differs across the products only where a name needed quoting.
    #[test]
    fn create_is_the_same_statement_on_every_product() {
        let mut create = new_orders();
        create
            .constraints
            .push(TableConstraint::primary_key(["id"]));

        for &dialect in ALL {
            assert_eq!(
                create_sql(&create, &dialect),
                [
                    format!("CREATE TABLE {} (", dialect.qualify(["orders"])),
                    format!("  {} integer NOT NULL,", dialect.quote_ident("id")),
                    format!("  PRIMARY KEY ({})", dialect.quote_ident("id")),
                    ")".to_string(),
                ]
                .join("\n"),
                "{}",
                dialect.name()
            );
        }
    }

    /// A create is empty until a column or a constraint is staged into it. The
    /// name is not part of that, and an empty one is refused rather than
    /// planned as an empty batch.
    #[test]
    fn a_create_is_empty_until_something_is_staged() {
        let mut create = TableCreate::new(["orders"]);
        assert!(create.is_empty());
        assert_eq!(
            plan_create(&create, &Dialect::POSTGRES),
            Err(DdlError::NoColumns)
        );

        create
            .constraints
            .push(TableConstraint::primary_key(["id"]));
        assert!(!create.is_empty());
        // Still no columns, and still not a statement.
        assert_eq!(
            plan_create(&create, &Dialect::POSTGRES),
            Err(DdlError::NoColumns)
        );

        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        assert!(!create.is_empty());
        assert!(plan_create(&create, &Dialect::POSTGRES).is_ok());
    }

    /// The table's own name, and the columns inside it, are refused for the
    /// same reasons and with the same errors an alter refuses them by.
    #[test]
    fn a_malformed_create_table_or_column_is_rejected() {
        let mut no_table = TableCreate::new(Vec::<String>::new());
        no_table.columns.push(ColumnDef::new("id", "integer"));
        assert_eq!(
            plan_create(&no_table, &Dialect::POSTGRES),
            Err(DdlError::NoTable)
        );

        let mut blank_part = TableCreate::new(["", "orders"]);
        blank_part.columns.push(ColumnDef::new("id", "integer"));
        assert_eq!(
            plan_create(&blank_part, &Dialect::POSTGRES),
            Err(DdlError::NoTable)
        );

        let mut nameless = TableCreate::new(["orders"]);
        nameless.columns.push(ColumnDef::new("", "integer"));
        assert_eq!(
            plan_create(&nameless, &Dialect::POSTGRES),
            Err(DdlError::NoColumnName)
        );

        let mut typeless = TableCreate::new(["orders"]);
        typeless.columns.push(ColumnDef::new("id", ""));
        assert_eq!(
            plan_create(&typeless, &Dialect::POSTGRES),
            Err(DdlError::NoTypeSql {
                column: "id".to_string()
            })
        );

        let message = DdlError::NoColumns.to_string();
        assert!(message.contains("no columns"), "{message}");
    }

    /// A constraint over nothing is not a constraint, and the refusal points at
    /// it by name where it has one and by its keyword where it does not.
    #[test]
    fn a_constraint_over_no_columns_is_rejected() {
        let mut unnamed = new_orders();
        unnamed
            .constraints
            .push(TableConstraint::primary_key(Vec::<String>::new()));
        assert_eq!(
            plan_create(&unnamed, &Dialect::POSTGRES),
            Err(DdlError::NoConstraintColumns {
                constraint: "PRIMARY KEY".to_string()
            })
        );

        let mut named = new_orders();
        named
            .constraints
            .push(TableConstraint::unique(Vec::<String>::new()).with_name("orders_code"));
        let error = plan_create(&named, &Dialect::POSTGRES).unwrap_err();
        assert_eq!(
            error,
            DdlError::NoConstraintColumns {
                constraint: "orders_code".to_string()
            }
        );
        assert!(error.to_string().contains("orders_code"), "{error}");

        // An empty name in a constraint's column list is the same mistake a
        // nameless added column is.
        let mut blank = new_orders();
        blank
            .constraints
            .push(TableConstraint::primary_key([String::new()]));
        assert_eq!(
            plan_create(&blank, &Dialect::POSTGRES),
            Err(DdlError::NoColumnName)
        );
    }

    /// A name of `Some("")` is a blank field, not a request for a server-chosen
    /// name — that is what `None` says.
    #[test]
    fn an_empty_constraint_name_is_rejected() {
        let mut create = new_orders();
        create
            .constraints
            .push(TableConstraint::primary_key(["id"]).with_name(""));

        assert_eq!(
            plan_create(&create, &Dialect::POSTGRES),
            Err(DdlError::NoConstraintName)
        );
        let message = DdlError::NoConstraintName.to_string();
        assert!(message.contains("server"), "{message}");
    }

    /// A foreign key needs a table to point at, and its two column lists have
    /// to agree in length when both are given.
    #[test]
    fn a_malformed_foreign_key_is_rejected() {
        let mut no_target = new_orders();
        no_target.constraints.push(
            TableConstraint::foreign_key(["id"], Vec::<String>::new()).with_name("orders_cust"),
        );
        let error = plan_create(&no_target, &Dialect::POSTGRES).unwrap_err();
        assert_eq!(
            error,
            DdlError::NoReferencedTable {
                constraint: "orders_cust".to_string()
            }
        );
        assert!(error.to_string().contains("orders_cust"), "{error}");

        let mut blank_part = new_orders();
        blank_part
            .constraints
            .push(TableConstraint::foreign_key(["id"], ["", "customers"]));
        assert_eq!(
            plan_create(&blank_part, &Dialect::POSTGRES),
            Err(DdlError::NoReferencedTable {
                constraint: "FOREIGN KEY".to_string()
            })
        );

        let mut mismatched = new_orders();
        mismatched
            .columns
            .push(ColumnDef::new("line_no", "integer"));
        mismatched.constraints.push(TableConstraint::foreign_key_to(
            ["id", "line_no"],
            ["archive", "old_lines"],
            ["id"],
        ));
        let error = plan_create(&mismatched, &Dialect::POSTGRES).unwrap_err();
        assert_eq!(
            error,
            DdlError::ReferenceArity {
                constraint: "FOREIGN KEY".to_string(),
                columns: 2,
                referenced: 1,
            }
        );
        let message = error.to_string();
        assert!(message.contains('2') && message.contains('1'), "{message}");
    }

    /// The referenced columns are not matched against the referenced table, and
    /// a constraint's columns are not matched against the table's own: both are
    /// the server's answer to give, and the second would be a guess about the
    /// catalog's case folding.
    #[test]
    fn a_constraint_may_name_a_column_the_table_does_not_have() {
        let mut create = new_orders();
        create
            .constraints
            .push(TableConstraint::primary_key(["ID", "missing"]));

        assert_eq!(
            create_sql(&create, &Dialect::POSTGRES),
            [
                "CREATE TABLE orders (",
                "  id integer NOT NULL,",
                r#"  PRIMARY KEY ("ID", missing)"#,
                ")",
            ]
            .join("\n")
        );
    }
}
