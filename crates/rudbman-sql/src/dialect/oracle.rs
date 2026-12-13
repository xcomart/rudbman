//! Oracle Database.

use super::{DialectId, Syntax, Vendor};
use crate::account::{AccountLock, AccountSpelling, ChangePassword, CreateUser, PasswordLiteral};
use crate::block::Family as Block;
use crate::ddl::{AlterStyle, AttrStyle, IndexCreate, ReferentialAction};
use crate::explain::Explain;
use crate::format::ddl::Family as Layout;
use crate::grant::{GrantSpelling, ObjectKeyword};
use crate::ident::Folding;
use crate::keywords::WordTables;
use crate::removal::{DropSpelling, RoutineDrop, SchemaDrop};
use crate::script::Client;

/// Oracle Database.
pub(crate) struct Oracle;

/// Oracle: no hex literals, `#` inside identifiers, `:name` binds.
const SYNTAX: Syntax = Syntax {
    hex_literals: false,
    hash_identifiers: true,
    ..Syntax::BASE
};

/// Oracle keywords, SQL and PL/SQL together.
///
/// The PL/SQL words (`LOOP`, `EXCEPTION`, `PACKAGE`, `ELSIF`) are here even
/// though [`crate::split_statements`] does not understand PL/SQL blocks: the
/// splitter's limitation is about `;`, and someone reading a package body still
/// wants it colored.
const KEYWORDS: &[&str] = &[
    "BODY",
    "BULK",
    "COLLECT",
    "CONNECT",
    "CONNECT_BY_ROOT",
    "DBMS_OUTPUT",
    "ELSIF",
    "EXCEPTION",
    "EXCLUSIVE",
    "EXIT",
    "FORALL",
    "LEVEL",
    "LOOP",
    "MERGE",
    "MINUS",
    "NOCOMPRESS",
    "NOCYCLE",
    "NOWAIT",
    "OUT",
    "PACKAGE",
    "PCTFREE",
    "PIVOT",
    "PRAGMA",
    "PRIOR",
    "PURGE",
    "RAISE",
    "RECORD",
    "REF",
    "ROWNUM",
    "SHARE",
    "SIBLINGS",
    "START",
    "STORAGE",
    "SYSDATE",
    "SYSTIMESTAMP",
    "TABLESPACE",
    "UNPIVOT",
    "VARRAY",
];

/// Oracle type names.
const TYPES: &[&str] = &[
    "BFILE",
    "BINARY_DOUBLE",
    "BINARY_FLOAT",
    "LONG",
    "NCLOB",
    "NUMBER",
    "NVARCHAR2",
    "PLS_INTEGER",
    "RAW",
    "ROWID",
    "SIMPLE_INTEGER",
    "UROWID",
    "VARCHAR2",
    "XMLTYPE",
];

/// Built-ins SQL completion offers beyond the common ones.
// https://docs.oracle.com/en/database/oracle/oracle-database/19/sqlrf/Single-Row-Functions.html
const FUNCTIONS: &[&str] = &[
    "ADD_MONTHS",
    "CEIL",
    "CONCAT",
    "DECODE",
    "FLOOR",
    "GREATEST",
    "INSTR",
    "LAST_DAY",
    "LEAST",
    "LENGTH",
    "LISTAGG",
    "MONTHS_BETWEEN",
    "NVL",
    "NVL2",
    "POWER",
    "SQRT",
    "SUBSTR",
    "TO_CHAR",
    "TO_DATE",
    "TO_NUMBER",
    "TRUNC",
];

/// Oracle: a bare `ADD`, the default ahead of `NOT NULL`, and a `MODIFY`
/// that names only what changed.
const ALTER: AlterStyle = AlterStyle {
    add: "ADD",
    default_first: true,
    attrs: AttrStyle::ModifyChanged,
    // A bare name puts the index in the session's own schema, which is the
    // table's only when the table is the session user's.
    index_create: IndexCreate::Qualified,
    // `ON DELETE CASCADE` and `ON DELETE SET NULL`, and no `ON UPDATE` at all:
    // leaving the clause out is Oracle's one way to say NO ACTION.
    on_delete: &[ReferentialAction::Cascade, ReferentialAction::SetNull],
    on_update: &[],
    ..AlterStyle::STANDARD
};

/// A schema is a user, and a packaged routine belongs to its package.
const DROPS: DropSpelling = DropSpelling {
    schema: SchemaDrop::User,
    routines: RoutineDrop::Packaged,
    ..DropSpelling::STANDARD
};

/// An object takes no keyword; a system privilege is passed on with the
/// admin option.
const GRANTS: GrantSpelling = GrantSpelling {
    objects: ObjectKeyword::Bare,
    // `REVOKE UPDATE (c) ON t` is refused: a column's privilege goes with the
    // table's.
    column_revoke: false,
    ..GrantSpelling::STANDARD
};

/// Oracle's: `IDENTIFIED BY "p"`, which a new user needs, and an account
/// lock.
const ACCOUNTS: AccountSpelling = AccountSpelling {
    create_user: CreateUser::IdentifiedBy,
    change_password: ChangePassword::IdentifiedBy,
    password: PasswordLiteral::Quoted,
    lock: AccountLock::AccountLock,
    ..AccountSpelling::STANDARD
};

impl Vendor for Oracle {
    fn id(&self) -> DialectId {
        DialectId::Oracle
    }

    fn name(&self) -> &'static str {
        "oracle"
    }

    fn product(&self) -> &'static str {
        "Oracle"
    }

    fn syntax(&self) -> &'static Syntax {
        &SYNTAX
    }

    fn words(&self) -> WordTables {
        WordTables {
            keywords: KEYWORDS,
            types: TYPES,
        }
    }

    fn functions(&self) -> &'static [&'static str] {
        FUNCTIONS
    }

    fn folding(&self) -> Folding {
        Folding::Upper
    }

    fn case_insensitive_names(&self) -> bool {
        false
    }

    fn catalog_first(&self) -> bool {
        false
    }

    fn uses_catalogs(&self) -> bool {
        false
    }

    /// PL/SQL.
    fn block_family(&self) -> Block {
        Block::Oracle
    }

    fn routine_layout(&self) -> Layout {
        Layout::Oracle
    }

    fn client(&self) -> Client {
        Client::SqlPlus
    }

    /// Refused: Oracle has `OFFSET … FETCH` only from 12c on and `ROWNUM`
    /// before it.
    fn page_clause(&self, _limit: u64, _offset: u64) -> Option<String> {
        None
    }

    /// Oracle's cursors are server-side already.
    fn reads_by_server_cursor(&self) -> bool {
        false
    }

    /// `EXPLAIN PLAN FOR <sql>`, then the rows `DBMS_XPLAN.DISPLAY()` formats
    /// out of `PLAN_TABLE`. The first statement writes the plan into that
    /// table, which every Oracle since 10g provides as a temporary table
    /// private to the session.
    fn explain(&self, sql: &str) -> Option<Explain> {
        let write = format!("EXPLAIN PLAN FOR {sql}");
        Some(Explain {
            before: vec![write.clone()],
            plan: "SELECT PLAN_TABLE_OUTPUT FROM TABLE(DBMS_XPLAN.DISPLAY())".to_string(),
            after: Vec::new(),
            shown: write,
        })
    }

    /// Oracle has neither form. Its `INSERT INTO t VALUES (DEFAULT, ...)`
    /// needs one `DEFAULT` per column, and a column without a default is a
    /// different statement again — a shape only the catalog could build, and
    /// wrongly at that, since a NOT NULL column with no default has no valid
    /// row to insert here at all.
    fn empty_insert(&self, _table: &str, _first_column: Option<&str>) -> Option<String> {
        None
    }

    fn alter_style(&self) -> &'static AlterStyle {
        &ALTER
    }

    fn drop_spelling(&self) -> &'static DropSpelling {
        &DROPS
    }

    fn account_spelling(&self) -> &'static AccountSpelling {
        &ACCOUNTS
    }

    fn grant_spelling(&self) -> &'static GrantSpelling {
        &GRANTS
    }

    fn enter_scope(&self, _catalog: Option<&str>, schema: Option<&str>) -> Option<String> {
        schema.map(|schema| format!("ALTER SESSION SET CURRENT_SCHEMA = {schema}"))
    }

    /// The thin driver ignores `loginTimeout`.
    fn connect_timeout_property(&self) -> Option<&'static str> {
        Some("oracle.net.CONNECT_TIMEOUT")
    }
}
