//! SQL lexing, dialects, and statement splitting: everything rudbman needs to
//! understand the *shape* of a script without understanding the script.
//!
//! Two things are built on this crate. The editor — `rugpui-editor`, driven
//! through the `Highlighter` that `rudbman-app`'s `sql_highlight` module wraps
//! this lexer in — colors a buffer with it and finds the statement under the
//! cursor with it; the query runner takes the statements it cuts. A future
//! completion engine will take the same tokens. None of them is a UI concern here — this crate takes `&str` and
//! returns spans, it has no dependencies at all, and it does not know that gpui
//! exists.
//!
//! ```
//! use rudbman_sql::{Dialect, TokenKind, lex, split_statements, statement_at};
//!
//! let dialect = Dialect::from_id("postgres");   // the `dialect` of a DriverDef
//! let script = "-- daily counts\nselect count(*) from orders where day = $1;\nvacuum;";
//!
//! // Highlighting: classified spans, tiling the input.
//! let tokens = lex(script, &dialect);
//! assert_eq!(tokens[0].kind, TokenKind::Comment);
//! assert!(tokens.iter().any(|t| t.kind == TokenKind::Parameter));
//!
//! // Execution: byte ranges, semicolon-separated.
//! assert_eq!(split_statements(script, &dialect).len(), 2);
//! let here = statement_at(script, 30, &dialect).unwrap();
//! assert!(here.sql(script).starts_with("-- daily counts"));
//! ```
//!
//! # A lexer, not a parser
//!
//! There is no AST here and there will not be one. Syntax highlighting needs to
//! know that `SELECT` is a keyword and `'x;y'` is a string, and nothing above
//! that; statement splitting needs the same and nothing more. Building a grammar
//! instead would mean building one *per dialect* — every vendor's SQL diverges
//! above the token level, and none of them diverges much below it — for
//! information neither caller has a use for. The architecture document, §7.4,
//! is where that call is recorded, alongside the decision not to bring in
//! tree-sitter.
//!
//! # Incremental by construction
//!
//! A script can be 100MB, and re-lexing all of it on every keystroke is not
//! something to optimize later. The lexer works a line at a time and hands back
//! a [`LineState`] — what the line ended in the middle of, if anything. An
//! editor re-lexes from the edited line downwards and stops at the first line
//! whose end state is unchanged, which for almost every edit is the first line
//! it tries. See [`lex_line`] and the module documentation of [`mod@lexer`].
//!
//! # Dialects
//!
//! [`Dialect::from_id`] takes the `dialect` string of a driver definition
//! (architecture document §8) — `"h2"`, `"postgres"`, `"mysql"`, `"sqlite"`,
//! `"oracle"`, `"mssql"`, `"generic"` — and anything unrecognized is generic
//! SQL rather than an error. What a dialect changes is comments, quoting,
//! parameters and reserved words; [`Syntax`] is the complete list, in one
//! record, and the reserved-word tables are in `src/keywords.rs`.
//!
//! A dialect also knows how to *write* an identifier back out.
//! [`Dialect::quote_ident`] quotes a name only when leaving it bare would
//! change it — a reserved word, a space, a case the server would fold — and
//! [`Dialect::qualify`] joins the parts of a qualified name that way. That is
//! the crate's one output-side API, and [`mod@ident`] explains why it is not
//! simply "quote everything".
//!
//! # Writing DML
//!
//! The other output-side module is [`mod@dml`], which the result grid's editing
//! mode uses: hand it one table's staged changes and [`plan_edits`] answers with
//! the `DELETE`, `UPDATE` and `INSERT` statements that apply them, in the order
//! a transaction can run them. Every value in those statements is a `?` and
//! travels beside the SQL — a literal cannot be undone, and the one component
//! that knows how to format one is on the far side of the bridge. That module
//! documents the reasoning.
//!
//! # Writing DDL
//!
//! [`mod@ddl`] is the same idea one level up, for the structure pane: hand
//! [`plan_alter`] one table's staged structure edits — a column added, another
//! retyped, a constraint dropped, an index made, the table renamed — and it
//! answers with the `ALTER TABLE`, `CREATE INDEX` and `DROP INDEX` statements
//! that apply them, in an order the catalog can survive. Nothing is bound there and nothing can be: no server takes a `?` in
//! DDL, so a statement is a `String`, and a column's type and default are the
//! user's own SQL passed through unread. Where the products disagree they
//! disagree completely — `ADD COLUMN` is a syntax error on two of them — and a
//! change one of them cannot express is refused by name rather than generated
//! and rejected. That module documents the reasoning.
//!
//! The same module writes the statement that makes a table in the first place:
//! [`plan_create`] takes a [`TableCreate`] — a name, its columns and the
//! [`TableConstraint`]s it is born with — and answers with the one
//! `CREATE TABLE` that creates it, across several lines because that statement
//! is read before it is run, followed by a `CREATE INDEX` for each
//! [`TableIndex`] it is given. The constraint clauses it writes are the ones
//! [`plan_alter`] writes after `ALTER TABLE t ADD` for a table that exists,
//! and the index statements are the ones it writes too.
//!
//! # Known limitations
//!
//! Written down rather than half-implemented:
//!
//! * **MySQL `DELIMITER`, SQL\*Plus's `/` and `sqlcmd`'s `GO`** are not
//!   understood by [`split_statements`], which reads SQL and not a client's
//!   lines ([`split_script`] reads them the way each client does). A body —
//!   `BEGIN … END`, a PL/SQL unit, a trigger — is kept whole by both, by
//!   counting its `BEGIN`, `CASE` and `END` rather than by parsing it; see the
//!   [`mod@statement`] module documentation for what that misses.
//! * **Oracle's `q'[...]'` quote operator** is lexed as the identifier `q`
//!   followed by an ordinary string, so a `'` inside the body ends it early.
//! * **Server modes that change the lexer** are assumed to be at their defaults:
//!   MySQL's `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES`, SQL Server's
//!   `QUOTED_IDENTIFIER OFF`. Only a live connection could know better, and only
//!   a color would change.
//! * **Read classification is conservative, not an authorization boundary.**
//!   Vendor-specific executable comments are unknown, and a `SELECT` that calls
//!   a side-effecting user function cannot be recognized without server help.
//! * **A word is a function when `(` follows it** on the same line, which calls
//!   `t (x)` in a join a function. Context enough to do better is a parser.
//!
//! # Layout
//!
//! * [`mod@dialect`] — [`Dialect`], [`DialectId`], and the [`Syntax`] record of
//!   what the vendors disagree about.
//! * [`mod@format`] — [`format_sql`], the editor's "Format SQL": whitespace
//!   between tokens re-laid out, every literal and comment copied unchanged;
//!   and [`format_ddl`], the same terms applied to the `CREATE` text the object
//!   panel shows — a table's columns one to a line, a routine's body indented
//!   by block.
//! * [`mod@ident`] — [`Dialect::quote_ident`] and [`Dialect::qualify`], for the
//!   callers that write SQL rather than read it.
//! * [`mod@ddl`] — [`plan_alter`], [`TableAlter`], [`ColumnDef`],
//!   [`ColumnChange`]: one table's staged structure edits turned into
//!   `ALTER TABLE` statements; and [`plan_create`], [`TableCreate`],
//!   [`TableConstraint`], [`TableIndex`]: a new table turned into the
//!   `CREATE TABLE` that makes it, and the indexes made on either.
//! * [`mod@dml`] — [`plan_edits`], [`TableEdits`], [`DmlStatement`],
//!   [`DmlValue`]: the grid's staged edits turned into parameterized SQL.
//! * [`mod@explain`] — [`explain`], [`Explain`]: the statements that ask a
//!   dialect for a statement's plan without running it.
//! * [`mod@lexer`] — [`Token`], [`TokenKind`], [`LineState`], [`lex_line`],
//!   [`lex`], [`Lexer`].
//! * [`mod@state`] — [`LineStateCodec`], which packs a [`LineState`] into the
//!   `u32` a general-purpose editor widget can carry per line, and unpacks it
//!   again.
//! * [`mod@statement`] — [`StatementSpan`], [`split_statements`],
//!   [`statement_at`], [`holds_procedural_block`].
//! * [`mod@scope`] — [`statement_scope`], [`move_scope`], [`ScopeMove`]:
//!   which schema a statement names, and the same statement with that
//!   schema's names rewritten into another, for a restore into a schema
//!   other than the one a script was written for.
//! * [`mod@script`] — [`ScriptSplitter`], [`split_script`], [`script_units`],
//!   [`has_client_directives`]: a script cut the way each product's own
//!   command-line client cuts it, `DELIMITER`, `GO` and SQL\*Plus's `/`
//!   included, a line at a time.
//! * `keywords` — the reserved-word tables, private.

#![warn(missing_docs)]

pub mod access;
pub mod account;
mod block;
pub mod completion;
pub mod ddl;
pub mod dialect;
pub mod dml;
pub mod explain;
pub mod format;
pub mod grant;
pub mod ident;
pub mod lexer;
pub mod removal;
pub mod scope;
pub mod script;
pub mod state;
pub mod statement;

mod keywords;

pub use access::{StatementAccess, ends_transaction, statement_access};
pub use account::{
    AccountLock, AccountRefusal, AccountSpelling, ChangePassword, CreateUser, PasswordLiteral,
    can_lock, change_password, create_role, create_user, drop_principal, set_locked,
};
pub use ddl::{
    ActionsTaken, ColumnChange, ColumnClause, ColumnDef, ColumnOrder, ConstraintDrop,
    ConstraintKind, DdlError, MovedColumn, ReferentialAction, TableAlter, TableConstraint,
    TableCreate, TableIndex, Unsupported, column_clause, column_definitions, plan_alter,
    plan_create, referential_actions, restates_column,
};
pub use dialect::{Dialect, DialectId, Syntax};
pub use dml::{
    DmlError, DmlKind, DmlStatement, DmlValue, InsertCell, RowUpdate, TableEdits, plan_edits,
};
pub use explain::{Explain, explain};
pub use format::{format_ddl, format_sql};
pub use grant::{
    DatabaseGrant, Grant, GrantLevel, GrantSpelling, GrantableRevoke, GranteeSpelling,
    ObjectKeyword, Principal, PrincipalKind, RoleGrant, SchemaGrant, SystemGrant, grant_statements,
    member_revoke_statement, member_statement, revoke_statements,
};
pub use lexer::{Lexer, LineState, Token, TokenKind, lex, lex_line};
pub use removal::{DropSpelling, RoutineDrop, SchemaDrop, TableTruncate, TriggerDrop};
pub use scope::{ScopeMove, ScopeName, creates_scope, move_scope, same_name, statement_scope};
pub use script::{
    ScriptError, ScriptErrorKind, ScriptSplitter, ScriptStatement, ScriptUnit,
    has_client_directives, script_units, split_script,
};
pub use state::LineStateCodec;
pub use statement::{StatementSpan, holds_procedural_block, split_statements, statement_at};
