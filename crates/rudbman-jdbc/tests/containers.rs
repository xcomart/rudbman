//! Opt-in end-to-end tests against real PostgreSQL, MySQL, MariaDB, SQL Server,
//! Oracle and Db2 servers, and TiDB, CockroachDB and Firebird through the
//! profiles the application ships, rudbkit's `dialects/`.
//!
//! `tests/h2.rs` proves that Rust reads what Java wrote, and its editing
//! section proves that the `UPDATE`s `rudbman-sql` plans and the parameters
//! this crate binds fit together against a real driver. This file is that
//! second sentence applied to **DDL**: `rudbman-sql::ddl` writes `CREATE TABLE`
//! and `ALTER TABLE` for six products, and until this file existed every one of
//! those statements had only ever been compared against a string somebody
//! reasoned out from documentation. A statement nobody has sent is a claim, not
//! a fact.
//!
//! So each test here drives `plan_create`/`plan_alter`, runs what comes back
//! through a real `Session`, and then **reads the catalog back** with
//! `DescribeRequest`. The reading back is the point. A server that accepted a
//! statement has not thereby done what §7.10 says it did — MySQL's
//! `MODIFY COLUMN` accepts a definition that silently drops a `NOT NULL` just
//! as happily as one that keeps it, which is exactly what
//! [`mysql_modify_column_restates_the_whole_definition`] demonstrates by
//! sending both.
//!
//! Five of the six products are reachable from here, which is to say all of
//! them but SQLite, whose `ALTER` the generator refuses outright and whose
//! refusals the unit tests already fix. The sixth has a file of its own,
//! `tests/sqlite.rs`, which needs no container and asks the one question only a
//! product with no comments can answer. So all four of §7.10's attribute-change
//! families are settled against a server: the standard independent clauses
//! (PostgreSQL), MySQL's restating (MySQL and MariaDB), Oracle's
//! `MODIFY (...)` of only what changed, and SQL Server's `ALTER COLUMN`
//! carrying type and nullability together. So are the two constraint-drop
//! styles, the four column-rename spellings, and both table renames.
//!
//! # Opt-in, and silent when it is out
//!
//! Every test here passes by doing nothing when its server's URL is unset, and
//! says so in one line. That is deliberately *not* what `h2_jar()` does: H2 is
//! a dependency the repository guarantees, so a missing H2 is a broken
//! checkout and a panic; a database server is a container the developer chose
//! to start, and CI has none. `cargo test --workspace` must stay green on a
//! machine with no Docker — and a developer who started one container out of
//! five gets that container's tests and four skips.
//!
//! ```text
//! docker compose -f docker/compose.yml up -d      # then wait for "healthy"
//! export RUDBMAN_TEST_PG_URL='jdbc:postgresql://127.0.0.1:55432/rudbman'
//! export RUDBMAN_TEST_MYSQL_URL='jdbc:mysql://127.0.0.1:33306/rudbman?allowPublicKeyRetrieval=true&useSSL=false'
//! export RUDBMAN_TEST_MARIADB_URL='jdbc:mariadb://127.0.0.1:53306/rudbman'
//! export RUDBMAN_TEST_MSSQL_URL='jdbc:sqlserver://127.0.0.1:51433;encrypt=false'
//! export RUDBMAN_TEST_ORACLE_URL='jdbc:oracle:thin:@//127.0.0.1:51521/FREEPDB1'
//! export RUDBMAN_TEST_DB2_URL='jdbc:db2://127.0.0.1:55000/RUDBMAN'
//! export RUDBMAN_TEST_TIDB_URL='jdbc:mysql://127.0.0.1:54000/test?useSSL=false'
//! export RUDBMAN_TEST_COCKROACH_URL='jdbc:postgresql://127.0.0.1:56257/defaultdb?sslmode=disable'
//! export RUDBMAN_TEST_FIREBIRD_URL='jdbc:firebird://127.0.0.1:53050//var/lib/firebird/data/rudbman.fdb?encoding=UTF8'
//! cargo test -p rudbman-jdbc --test containers
//! ```
//!
//! TiDB, CockroachDB and Firebird have no built-in: their rows load the
//! shipped profiles the way the application does (`sync_shipped` into a
//! folder of the test's own) and open their sessions with them. TiDB and
//! CockroachDB log in as `root` with no password, and their
//! `RUDBMAN_TEST_TIDB_USER`-style variables override that. TiDB takes MySQL's
//! driver JAR, and CockroachDB PostgreSQL's at the version its profile names;
//! `RUDBMAN_TEST_COCKROACH_JAR` and `RUDBMAN_TEST_FIREBIRD_JAR` override the
//! search for that and for Jaybird.
//!
//! The user and password default to `rudbman`/`rudbman`, which is what
//! `docker/compose.yml` sets up for five of the six; `RUDBMAN_TEST_PG_USER`,
//! `RUDBMAN_TEST_PG_PASSWORD` and their `MYSQL`, `MARIADB`, `MSSQL`, `ORACLE`
//! and `DB2` counterparts override them. SQL Server is the exception, and not by
//! choice: its `sa` password has a complexity rule that `rudbman` fails, so the
//! default there is `sa`/`Rudbman!Passw0rd` and the URL names no database at
//! all — the image ships none but `master`, and every table here is named
//! uniquely enough to live in it.
//!
//! # The driver JARs
//!
//! Found the way `tests/h2.rs` finds H2's, and for the same reason — the
//! Gradle cache is already the one place in this checkout where a driver
//! lives. What fills it is `cd bridge && ./gradlew drivers`, a task whose only
//! job is to resolve the five drivers; they are *not* `testImplementation`,
//! because no Java test in this project loads any of them.
//! `RUDBMAN_TEST_PG_JAR` and its four counterparts override the search.
//!
//! A missing JAR **is** a panic, unlike a missing server: by the time one is
//! looked for the developer has already set a URL and asked for the test to
//! run, and a test that passes because it could not find its driver is the
//! thing this file exists to avoid.
//!
//! # Case folding, and why Oracle's and Db2's tables are shouted at
//!
//! [`Dialect::quote_ident`](rudbman_sql::Dialect::quote_ident) quotes a name
//! the server would otherwise change, so on Oracle a lower-case `note` is
//! emitted as `"note"` and stored in that case. That is the right behavior and
//! these tests keep it — every **column** below is named in lower case on every
//! product, so Oracle's generated DDL really does go out quoted and the
//! catalog really is read back at `note` rather than `NOTE`.
//!
//! The **table** names are the exception: [`Server::table`] shouts them on
//! Oracle, and on Db2, which folds the same way. A table name is the one identifier this file also has to write into
//! raw SQL of its own — the `insert` that proves a foreign key bites, the
//! `DROP TABLE IF EXISTS` that cleans up — and hand-written SQL is unquoted, so
//! a lower-case table would be looked up folded and never found. Shouting it
//! makes the two spellings agree without any quoting on either side, and takes
//! the constraint names with it, since every one of them is built from the
//! table's. The few places that do have to name a *column* in raw SQL go
//! through [`Server::col`], which quotes it on Oracle and nowhere else.
//!
//! # Cleaning up
//!
//! Every table is named `rb_<what>_<pid>_<n>`, so two runs — or two developers
//! against one server — cannot collide, and every one of them is registered
//! with the [`Server`] that drops it however the test ends. Tables go in
//! reverse order of creation, so a child goes before the parent it references.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use rudbman_jdbc::{
    Batch, ConnectionSpec, DdlSource, DescribeRequest, JobState, Jvm, JvmConfig, ObjectKind,
    ObjectRef, Session, StatementSpec, TransferMode, TransferSpec, Value, default_bridge_jar,
};
// The generator under test. `rudbman-sql` is already a dev-dependency of this
// crate for the editing tests in `h2.rs`, and for the same reason: writing the
// `ALTER TABLE`s out by hand here would prove something about a different
// string than the one the application sends.
use rudbman_sql::{
    ColumnChange, ColumnDef, ColumnOrder, ConstraintDrop, ConstraintKind, Dialect, InsertCell,
    MovedColumn, ReferentialAction, TableAlter, TableConstraint, TableCreate, TableEdits,
    TableIndex, column_clause, column_definitions, format_ddl, plan_alter, plan_create, plan_edits,
    referential_actions,
};

/// The process-wide JVM, started by whichever test needs it first.
fn jvm() -> &'static Jvm {
    Jvm::start(&JvmConfig::new(default_bridge_jar()).with_heap_mb(256))
        .expect("the JVM must start; build the bridge with `cd bridge && ./gradlew jar`")
}

// --- finding the two drivers -----------------------------------------------

/// Locates a driver JAR, or fails with instructions.
///
/// Only ever called once a server URL has been set, so a JAR that is not there
/// is a panic rather than a skip — see the module documentation.
fn driver_jar(env: &str, group: &str, artifact: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(env) {
        let path = PathBuf::from(path);
        assert!(
            path.is_file(),
            "{env} points at {}, which is not a file",
            path.display()
        );
        return path;
    }
    find_in_gradle_cache(group, artifact).unwrap_or_else(|| {
        panic!(
            "the {group}:{artifact} driver JAR was not found.\n\
             \n\
             A server URL is set, so this test was asked to run, and it needs a driver.\n\
             Fetch both drivers into the Gradle cache with:\n\
             \n    cd bridge && ./gradlew drivers\n\
             \n\
             or point {env} at a JAR you already have."
        )
    })
}

/// The JAR a shipped dialect profile names for its product, at the version it
/// names: a product need not take its driver's newest release.
fn profile_jar(env: &str, driver: &rudbman_core::DriverDef) -> PathBuf {
    if std::env::var_os(env).is_some() {
        return driver_jar(env, "", "");
    }
    let maven = driver.maven.as_deref().expect("a coordinate");
    let [group, artifact, version] = maven.split(':').collect::<Vec<_>>()[..] else {
        panic!("{maven} is no group:artifact:version");
    };
    find_version_in_gradle_cache(group, artifact, Some(version)).unwrap_or_else(|| {
        panic!(
            "the {maven} driver JAR was not found.\n\
             \n\
             Fetch the drivers into the Gradle cache with:\n\
             \n    cd bridge && ./gradlew drivers\n\
             \n\
             or point {env} at a JAR you already have."
        )
    })
}

/// Walks `<gradle home>/caches/modules-2/files-2.1/<group>/<artifact>/*/*/<artifact>-<version>.jar`.
///
/// The same two-level walk `tests/h2.rs` does, with the coordinates as
/// arguments rather than baked in: the shape of the cache is fixed, and one
/// crate with three copies of it would be three places for the same mistake.
fn find_in_gradle_cache(group: &str, artifact: &str) -> Option<PathBuf> {
    find_version_in_gradle_cache(group, artifact, None)
}

/// [`find_in_gradle_cache`], for one version rather than the newest.
fn find_version_in_gradle_cache(
    group: &str,
    artifact: &str,
    only: Option<&str>,
) -> Option<PathBuf> {
    let gradle_home = std::env::var_os("GRADLE_USER_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".gradle")))?;
    let root = gradle_home
        .join("caches/modules-2/files-2.1")
        .join(group)
        .join(artifact);

    let mut newest: Option<(String, PathBuf)> = None;
    for version in std::fs::read_dir(&root).ok()?.flatten() {
        let number = version.file_name().to_string_lossy().into_owned();
        if only.is_some_and(|only| only != number) {
            continue;
        }
        // Only the binary artifact. The same directory also holds
        // `-javadoc.jar` and `-sources.jar`, and picking one of those gets a
        // class loader with no classes in it — a ClassNotFoundException a long
        // way from its cause.
        let wanted = format!("{artifact}-{number}.jar");
        for hash in std::fs::read_dir(version.path()).ok()?.flatten() {
            for file in std::fs::read_dir(hash.path()).ok()?.flatten() {
                if file.file_name().to_string_lossy() == wanted
                    && newest
                        .as_ref()
                        .is_none_or(|(best, _)| best.as_str() < number.as_str())
                {
                    newest = Some((number.clone(), file.path()));
                }
            }
        }
    }
    newest.map(|(_, path)| path)
}

// --- the five products -----------------------------------------------------

/// Which server a test wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Product {
    Postgres,
    MySql,
    /// MariaDB, which `rudbman-sql` wrote the MySQL dialect for until this
    /// file asked a server and got a syntax error back. It has a dialect of
    /// its own now, and the tests below are what keeps the two rows honest
    /// about which spellings they still share.
    MariaDb,
    MsSql,
    Oracle,
    /// Db2 for Linux, UNIX and Windows. The newest of the six, and the one
    /// whose `ALTER` leaves work behind: see
    /// [`db2_reorganizes_after_a_change_that_leaves_the_table_pending`].
    Db2,
    /// TiDB, on MySQL's wire protocol, through the shipped profile
    /// `dialects/tidb.yml` on `mysql`.
    TiDb,
    /// CockroachDB, on PostgreSQL's wire protocol, through the shipped
    /// profile `dialects/cockroachdb.yml` on `postgres`.
    Cockroach,
    /// Firebird, through the shipped profile `dialects/firebird.yml` on
    /// `generic` and its script.
    Firebird,
}

impl Product {
    /// The environment variable that both enables the product and says where
    /// it is.
    fn url_var(self) -> &'static str {
        match self {
            Product::Postgres => "RUDBMAN_TEST_PG_URL",
            Product::MySql => "RUDBMAN_TEST_MYSQL_URL",
            Product::MariaDb => "RUDBMAN_TEST_MARIADB_URL",
            Product::MsSql => "RUDBMAN_TEST_MSSQL_URL",
            Product::Oracle => "RUDBMAN_TEST_ORACLE_URL",
            Product::Db2 => "RUDBMAN_TEST_DB2_URL",
            Product::TiDb => "RUDBMAN_TEST_TIDB_URL",
            Product::Cockroach => "RUDBMAN_TEST_COCKROACH_URL",
            Product::Firebird => "RUDBMAN_TEST_FIREBIRD_URL",
        }
    }

    fn driver_class(self) -> &'static str {
        match self {
            Product::Postgres => "org.postgresql.Driver",
            Product::MySql => "com.mysql.cj.jdbc.Driver",
            Product::MariaDb => "org.mariadb.jdbc.Driver",
            Product::MsSql => "com.microsoft.sqlserver.jdbc.SQLServerDriver",
            Product::Oracle => "oracle.jdbc.OracleDriver",
            Product::Db2 => "com.ibm.db2.jcc.DB2Driver",
            Product::TiDb => "com.mysql.cj.jdbc.Driver",
            Product::Cockroach => "org.postgresql.Driver",
            Product::Firebird => "org.firebirdsql.jdbc.FBDriver",
        }
    }

    fn jar(self) -> PathBuf {
        match self {
            Product::Postgres => driver_jar("RUDBMAN_TEST_PG_JAR", "org.postgresql", "postgresql"),
            Product::MySql => {
                driver_jar("RUDBMAN_TEST_MYSQL_JAR", "com.mysql", "mysql-connector-j")
            }
            Product::MariaDb => driver_jar(
                "RUDBMAN_TEST_MARIADB_JAR",
                "org.mariadb.jdbc",
                "mariadb-java-client",
            ),
            Product::MsSql => driver_jar(
                "RUDBMAN_TEST_MSSQL_JAR",
                "com.microsoft.sqlserver",
                "mssql-jdbc",
            ),
            Product::Oracle => driver_jar(
                "RUDBMAN_TEST_ORACLE_JAR",
                "com.oracle.database.jdbc",
                "ojdbc11",
            ),
            Product::Db2 => driver_jar("RUDBMAN_TEST_DB2_JAR", "com.ibm.db2", "jcc"),
            Product::TiDb => Product::MySql.jar(),
            Product::Cockroach => {
                let entry = registry().report.entry_for("cockroachdb");
                let driver = entry.and_then(|entry| entry.driver.as_ref());
                profile_jar(
                    "RUDBMAN_TEST_COCKROACH_JAR",
                    driver.expect("the profile brings a driver"),
                )
            }
            Product::Firebird => driver_jar(
                "RUDBMAN_TEST_FIREBIRD_JAR",
                "org.firebirdsql.jdbc",
                "jaybird",
            ),
        }
    }

    /// The dialect `rudbman-sql` writes for this product.
    fn dialect(self) -> &'static Dialect {
        match self {
            Product::Postgres => &Dialect::POSTGRES,
            // Two rows for two servers. They were one until the check-drop
            // test below sent MySQL's spelling to MariaDB and got 1064; what
            // separates them now is that one word, and every other assertion
            // in this file still expects the two to answer alike.
            Product::MySql => &Dialect::MYSQL,
            Product::MariaDb => &Dialect::MARIADB,
            Product::MsSql => &Dialect::MSSQL,
            Product::Oracle => &Dialect::ORACLE,
            Product::Db2 => &Dialect::DB2,
            Product::TiDb | Product::Cockroach | Product::Firebird => {
                self.shipped().expect("a shipped profile").dialect
            }
        }
    }

    /// The id of the shipped dialect profile a product is supported through.
    fn profile_id(self) -> Option<&'static str> {
        match self {
            Product::TiDb => Some("tidb"),
            Product::Cockroach => Some("cockroachdb"),
            Product::Firebird => Some("firebird"),
            _ => None,
        }
    }

    /// The shipped profile a product is supported through, as a session
    /// opens with it.
    fn shipped(self) -> Option<Profiled> {
        let id = self.profile_id()?;
        let registry = registry();
        Some(Profiled {
            dialect: registry.dialects[id],
            session: registry
                .report
                .session_profile(id)
                .unwrap_or_else(|| panic!("the shipped profile {id} has no session")),
        })
    }

    /// Whether this product folds an unquoted identifier to upper case, and so
    /// wants its table names shouted — see the module documentation.
    fn folds_upper(self) -> bool {
        matches!(self, Product::Oracle | Product::Db2 | Product::Firebird)
    }

    /// `(user, password)`, from the environment or the compose file's defaults.
    fn credentials(self) -> (String, String) {
        let (user_var, password_var) = match self {
            Product::Postgres => ("RUDBMAN_TEST_PG_USER", "RUDBMAN_TEST_PG_PASSWORD"),
            Product::MySql => ("RUDBMAN_TEST_MYSQL_USER", "RUDBMAN_TEST_MYSQL_PASSWORD"),
            Product::MariaDb => ("RUDBMAN_TEST_MARIADB_USER", "RUDBMAN_TEST_MARIADB_PASSWORD"),
            Product::MsSql => ("RUDBMAN_TEST_MSSQL_USER", "RUDBMAN_TEST_MSSQL_PASSWORD"),
            Product::Oracle => ("RUDBMAN_TEST_ORACLE_USER", "RUDBMAN_TEST_ORACLE_PASSWORD"),
            Product::Db2 => ("RUDBMAN_TEST_DB2_USER", "RUDBMAN_TEST_DB2_PASSWORD"),
            Product::TiDb => ("RUDBMAN_TEST_TIDB_USER", "RUDBMAN_TEST_TIDB_PASSWORD"),
            Product::Cockroach => (
                "RUDBMAN_TEST_COCKROACH_USER",
                "RUDBMAN_TEST_COCKROACH_PASSWORD",
            ),
            Product::Firebird => (
                "RUDBMAN_TEST_FIREBIRD_USER",
                "RUDBMAN_TEST_FIREBIRD_PASSWORD",
            ),
        };
        // SQL Server's `sa` password has a complexity rule `rudbman` fails, so
        // that one image gets a login of its own; `docker/compose.yml` says the
        // same thing in its header.
        // TiDB's and CockroachDB's images come with `root` and no password.
        let (user, password) = match self {
            Product::MsSql => ("sa", "Rudbman!Passw0rd"),
            Product::TiDb | Product::Cockroach => ("root", ""),
            _ => ("rudbman", "rudbman"),
        };
        (
            std::env::var(user_var).unwrap_or_else(|_| user.to_string()),
            std::env::var(password_var).unwrap_or_else(|_| password.to_string()),
        )
    }

    /// The type a retyping test changes a column *to*, and what the catalog
    /// calls it afterwards.
    ///
    /// Four products take `bigint` and answer three different names for it,
    /// which is the whole reason `ddl` has no type model: the string a user
    /// types and the string the catalog reports it back as are not even the
    /// same on one product.
    ///
    /// Oracle has no `bigint` at all, and the obvious substitute is worse than
    /// no test: `integer` and `number(19)` are both `NUMBER` to
    /// `getColumns`, so a retype between them would be a green assertion about
    /// a statement that could have done nothing. The retype there is to
    /// `varchar(30)` — a change the catalog cannot fail to show — and the
    /// answer is `VARCHAR2`, Oracle's own name for the type it was asked for by
    /// a synonym.
    fn widened(self) -> (&'static str, &'static str) {
        match self {
            Product::Postgres | Product::Cockroach => ("bigint", "int8"),
            Product::MySql
            | Product::MariaDb
            | Product::MsSql
            | Product::Db2
            | Product::TiDb
            | Product::Firebird => ("bigint", "bigint"),
            Product::Oracle => ("varchar(30)", "varchar2"),
        }
    }
}

/// The type text the MySQL-family retyping tests ask for. `bigint` happens to
/// be spelled the same on every product that has it; what it comes back as
/// does not.
const WIDER_INT: &str = "bigint";

/// A connected server, with the two names a `DescribeRequest` has to be
/// narrowed by.
///
/// The products disagree about which of the two a database even is. PostgreSQL
/// and SQL Server put a table in a *schema* of a catalog; MySQL's and
/// MariaDB's drivers report the database as the *catalog* and no schema at all;
/// Oracle has no catalog and calls the owning user the schema. Every describe
/// below goes through [`Server::describe`] so that difference is written once.
struct Server {
    /// Held for the server's life where its product takes one DDL session at a
    /// time; see [`Server::open_as`].
    _serial: Option<std::sync::MutexGuard<'static, ()>>,
    product: Product,
    /// The SQL it is written: its product's, or a profile's.
    dialect: &'static Dialect,
    session: Session,
    catalog: Option<String>,
    schema: Option<String>,
    /// Tables to drop when the test ends, in creation order.
    tables: RefCell<Vec<String>>,
    /// Views to drop when the test ends, in creation order. A separate list
    /// because a view has to go before every table, whenever it was made: it
    /// is a reader of tables and never a table itself.
    views: RefCell<Vec<String>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Views first, then tables in reverse order, so a child that references
        // a parent goes first. Every drop is `IF EXISTS` and every failure is
        // ignored: this runs on the way out of a panicking test too, and a
        // cleanup that panicked would replace the real failure with its own.
        // Db2 takes `IF EXISTS` on a table and answers SQL0104N for it on a
        // view, so its views are dropped bare; the error a missing one raises
        // is ignored like every other here.
        let if_exists = if self.product == Product::Db2 {
            ""
        } else {
            "IF EXISTS "
        };
        for view in self.views.borrow().iter().rev() {
            let _ = self
                .session
                .execute(&StatementSpec::new(format!("DROP VIEW {if_exists}{view}")));
        }
        // Firebird 5 takes no `IF EXISTS` at all.
        let table_if_exists = if self.product == Product::Firebird {
            ""
        } else {
            "IF EXISTS "
        };
        for table in self.tables.borrow().iter().rev() {
            let _ = self.session.execute(&StatementSpec::new(format!(
                "DROP TABLE {table_if_exists}{table}"
            )));
        }
    }
}

impl Server {
    /// Opens the product's server, or answers `None` and says how to get one.
    fn open(product: Product) -> Option<Server> {
        Server::open_as(product, product.shipped())
    }

    /// [`Server::open`], its SQL and its session a profile's where there is one.
    fn open_as(product: Product, profile: Option<Profiled>) -> Option<Server> {
        // Firebird answers a `CREATE` that runs beside another session's DDL
        // with "update conflicts with concurrent update": its catalog takes
        // one writer at a time. Db2 rolls back one of two sessions whose DDL
        // or grants meet on its catalog as a deadlock (SQL0911N, reason code
        // 2). Each product's tests take turns, on a lock of its own.
        static FIREBIRD: std::sync::Mutex<()> = std::sync::Mutex::new(());
        static DB2: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let turns = match product {
            Product::Firebird => Some(&FIREBIRD),
            Product::Db2 => Some(&DB2),
            _ => None,
        };
        let serial = turns
            .filter(|_| std::env::var(product.url_var()).is_ok())
            .map(|lock| lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        let Ok(url) = std::env::var(product.url_var()) else {
            println!(
                "skipped: no {product:?} server. Start one with \
                 `docker compose -f docker/compose.yml up -d` and set {} \
                 (the URL is in that file's header).",
                product.url_var()
            );
            return None;
        };
        let dialect = profile
            .as_ref()
            .map_or_else(|| product.dialect(), |profiled| profiled.dialect);
        let session = connect_as(product, &url, profile.map(|profiled| profiled.session));

        // Asked of the server rather than parsed out of the URL: the URL may
        // leave the database to the driver's default, and a catalog request
        // has to name the one the session really landed in.
        let (catalog, schema) = match product {
            Product::Postgres | Product::Cockroach => {
                (None, Some(scalar(&session, "select current_schema()")))
            }
            Product::MySql | Product::MariaDb | Product::TiDb => {
                (Some(scalar(&session, "select database()")), None)
            }
            // A Firebird database has neither: every name is a table's own.
            Product::Firebird => (None, None),
            // The one product here that has both, and the only URL that names
            // no database: `master` is where a session with nothing else asked
            // for lands, and `db_name()` is how it says so.
            Product::MsSql => (
                Some(scalar(&session, "select db_name()")),
                Some(scalar(&session, "select schema_name()")),
            ),
            // Oracle's `getTables` takes no catalog at all, and the schema is
            // the connected user's — asked of the session rather than assumed
            // from the credentials, since `ALTER SESSION` can move it.
            Product::Oracle => (
                None,
                Some(scalar(
                    &session,
                    "select sys_context('userenv', 'current_schema') from dual",
                )),
            ),
            // Db2's JCC reports no catalog, and the schema is the session's
            // `CURRENT SCHEMA` — the connecting user's name until a
            // `SET SCHEMA` moves it.
            Product::Db2 => (
                None,
                Some(
                    scalar(&session, "values current schema")
                        .trim_end()
                        .to_string(),
                ),
            ),
        };
        // TiDB parses a `CHECK` and drops it unless told to keep it, a
        // server-wide switch an administrator sets.
        if product == Product::TiDb {
            scalar(&session, "select 1");
            session
                .execute(&StatementSpec::new(
                    "set global tidb_enable_check_constraint = on".to_string(),
                ))
                .expect("TiDB keeps CHECK constraints");
        }
        Some(Server {
            _serial: serial,
            product,
            dialect,
            session,
            catalog,
            schema,
            tables: RefCell::new(Vec::new()),
            views: RefCell::new(Vec::new()),
        })
    }

    fn dialect(&self) -> &'static Dialect {
        self.dialect
    }

    /// Runs a statement that returns no rows.
    fn exec(&self, sql: &str) {
        self.session
            .execute(&StatementSpec::new(sql.to_string()))
            .unwrap_or_else(|error| panic!("{:?}: {sql}: {error}", self.product));
    }

    /// Runs a planned batch in order, the way the structure pane does: under
    /// autocommit, stopping at the first failure (§7.10).
    fn run(&self, batch: &[String]) {
        for (index, sql) in batch.iter().enumerate() {
            self.session
                .execute(&StatementSpec::new(sql.clone()))
                .unwrap_or_else(|error| {
                    panic!(
                        "{:?}: statement {index} of the batch was refused.\n{sql}\n{error}",
                        self.product
                    )
                });
        }
    }

    /// A name no other test and no other run of this one uses, registered for
    /// cleanup.
    ///
    /// Shouted on a product that folds unquoted names up, so that the generated
    /// DDL and this file's own hand-written SQL spell the table the same way
    /// without either of them quoting it — see the module documentation.
    fn table(&self, what: &str) -> String {
        let name = self.fresh(what);
        self.tables.borrow_mut().push(name.clone());
        name
    }

    /// The same, for a view: a name nothing else uses, registered for the
    /// cleanup that takes views before any table they read.
    fn view(&self, what: &str) -> String {
        let name = self.fresh(what);
        self.views.borrow_mut().push(name.clone());
        name
    }

    /// The unregistered half of [`Server::table`] and [`Server::view`]: one
    /// name no other test and no other run of this one uses.
    fn fresh(&self, what: &str) -> String {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        self.name(&format!(
            "rb_{what}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ))
    }

    /// A table-shaped name in the case this product's catalog will hold it,
    /// for the one name a test derives rather than asks for: a rename's target.
    fn name(&self, name: &str) -> String {
        if self.product.folds_upper() {
            name.to_uppercase()
        } else {
            name.to_string()
        }
    }

    /// A column named inside SQL this file wrote by hand, rather than inside
    /// SQL the generator wrote.
    ///
    /// Columns keep their lower-case names on every product, so on Oracle the
    /// generator quotes them and the catalog holds them lower-cased. An
    /// unquoted `qty` in a hand-written `CHECK` would then be looked up as
    /// `QTY` and not found; this is the one place that has to say so.
    fn col(&self, name: &str) -> String {
        if self.product.folds_upper() {
            format!("\"{name}\"")
        } else {
            name.to_string()
        }
    }

    /// A constraint name built from `table`'s, in the case this product's
    /// catalog will hold it.
    ///
    /// The suffix has to be shouted along with the table on Oracle, and not for
    /// tidiness: a mixed-case `RB_CHILD_1_2_ck` would be quoted by the
    /// generator and stored mixed, while the same name in the hand-written
    /// `ADD CONSTRAINT` that puts the check constraint there would be folded to
    /// `..._CK`, and the drop would then be looking for a constraint nobody
    /// created. Two spellings of one name is exactly the failure
    /// [`Dialect::quote_ident`](rudbman_sql::Dialect::quote_ident) exists to
    /// prevent, reintroduced by a test that quoted half its names.
    fn constraint(&self, table: &str, suffix: &str) -> String {
        self.name(&format!("{table}{suffix}"))
    }

    /// Registers a name the test creates out of band — the target of a table
    /// rename, which the fixture would otherwise never hear about.
    fn also_drop(&self, name: &str) {
        self.tables.borrow_mut().push(name.to_string());
    }

    /// A describe request for `table`, narrowed the way this product needs.
    fn describe(&self, kind: &str, table: &str) -> Vec<serde_json::Map<String, serde_json::Value>> {
        let mut request = DescribeRequest::new(kind).with_table(table);
        if let Some(catalog) = &self.catalog {
            request = request.with_catalog(catalog);
        }
        if let Some(schema) = &self.schema {
            request = request.with_schema(schema);
        }
        self.session
            .describe(&request)
            .unwrap_or_else(|error| {
                panic!("{:?}: describe {kind} of {table}: {error}", self.product)
            })
            .items
    }

    /// One table's columns, as the catalog holds them.
    ///
    /// All five products answer this through `DescribeRequest`. Oracle used to
    /// need a detour around it — see
    /// [`oracle_describe_columns_survives_a_column_default`] for the bug that
    /// forced that and the fix that retired it.
    fn columns(&self, table: &str) -> Vec<CatalogColumn> {
        self.describe("columns", table)
            .iter()
            .map(|item| CatalogColumn {
                name: string(item, "name"),
                type_name: string(item, "type_name").to_lowercase(),
                nullable: item.get("is_nullable").and_then(serde_json::Value::as_bool),
                default: item
                    .get("default")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                remarks: remarks(item),
            })
            .collect()
    }

    /// One table's own `REMARKS`, out of the rows `describe tables` answers.
    ///
    /// The row has to be picked out by name rather than taken as the only one:
    /// `getTables` takes its table argument as a `LIKE` pattern, and every name
    /// this file makes has underscores in it — each of which matches any single
    /// character, so a request for `rb_comment_9_0` can quite legitimately come
    /// back with somebody else's table beside it.
    fn table_remarks(&self, table: &str) -> Option<String> {
        remarks(&self.table_item(table))
    }

    /// The `describe tables` row for exactly `table`, or a panic naming what
    /// came back instead.
    fn table_item(&self, table: &str) -> serde_json::Map<String, serde_json::Value> {
        let items = self.describe("tables", table);
        let item = items
            .iter()
            .find(|item| string(item, "name") == table)
            .unwrap_or_else(|| {
                panic!(
                    "{:?}: describe tables did not list {table}: {items:?}",
                    self.product
                )
            });
        // The wire contract, asserted where every reader of it passes: the key
        // is always there, carrying a string or a JSON null. A driver that
        // simply has no REMARKS column would otherwise read as "no comment".
        assert!(
            item.contains_key("remarks"),
            "{:?}: no `remarks` in a tables item: {item:?}",
            self.product
        );
        item.clone()
    }

    /// The one column named `name`, or a panic naming what was there instead.
    fn column(&self, table: &str, name: &str) -> CatalogColumn {
        let columns = self.columns(table);
        columns
            .iter()
            .find(|column| column.name == name)
            .cloned()
            .unwrap_or_else(|| panic!("{table} has no column {name}: {columns:?}"))
    }

    /// Just the column names, in the order the catalog lists them.
    fn column_names(&self, table: &str) -> Vec<String> {
        self.columns(table)
            .into_iter()
            .map(|column| column.name)
            .collect()
    }

    /// The primary key's columns, in key order.
    fn primary_key(&self, table: &str) -> Vec<String> {
        let mut rows: Vec<(i64, String)> = self
            .describe("primary_keys", table)
            .iter()
            .map(|item| {
                (
                    item.get("seq")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0),
                    string(item, "column"),
                )
            })
            .collect();
        rows.sort();
        rows.into_iter().map(|(_, column)| column).collect()
    }

    /// The primary key's name as the server holds it, which is not always the
    /// name it was given.
    fn primary_key_name(&self, table: &str) -> Option<String> {
        self.describe("primary_keys", table)
            .first()
            .map(|item| string(item, "name"))
    }

    /// Every foreign key of `table`, as `(this column, referenced table,
    /// referenced column)`, sorted.
    fn references(&self, table: &str) -> Vec<(String, String, String)> {
        let mut rows: Vec<_> = self
            .describe("imported_keys", table)
            .iter()
            .map(|item| {
                (
                    string(item, "fk_column"),
                    string(item, "pk_table"),
                    string(item, "pk_column"),
                )
            })
            .collect();
        rows.sort();
        rows
    }

    /// Whether `table` carries a unique index called `name`.
    /// `table`'s name parts as the structure pane writes them: the schema, or
    /// the catalog where there is no schema, and then the table.
    fn parts(&self, table: &str) -> Vec<String> {
        self.schema
            .iter()
            .chain(self.catalog.iter())
            .take(1)
            .cloned()
            .chain(std::iter::once(table.to_string()))
            .collect()
    }

    fn has_unique_index(&self, table: &str, name: &str) -> bool {
        self.describe("indexes", table).iter().any(|item| {
            item.get("name").and_then(serde_json::Value::as_str) == Some(name)
                && item.get("non_unique").and_then(serde_json::Value::as_bool) == Some(false)
        })
    }

    /// How many check constraints called `name` the server holds.
    ///
    /// The one thing here that JDBC cannot answer: `DatabaseMetaData` has no
    /// accessor for check constraints at all, which is also why §7.10 has the
    /// kind travel with the name rather than looking it up. Four of the five
    /// products carry the SQL-standard `information_schema.check_constraints` —
    /// MySQL since 8.0.16 and MariaDB since 10.2, the versions that introduced
    /// the `DROP CHECK` these tests are here to confirm. Oracle has no
    /// `information_schema` at all and answers from `user_constraints`, where a
    /// check is `constraint_type = 'C'`.
    fn check_constraints(&self, name: &str) -> i64 {
        let sql = match self.product {
            Product::Oracle => format!(
                "select count(*) from user_constraints \
                 where constraint_type = 'C' and constraint_name = '{name}'"
            ),
            // Nor has Db2: its catalog views are `SYSCAT`'s.
            Product::Db2 => {
                format!("select count(*) from syscat.checks where constname = '{name}'")
            }
            // Nor has Firebird: a constraint is a row of RDB$RELATION_CONSTRAINTS.
            Product::Firebird => format!(
                "select count(*) from rdb$relation_constraints \
                 where rdb$constraint_type = 'CHECK' and rdb$constraint_name = '{name}'"
            ),
            _ => format!(
                "select count(*) from information_schema.check_constraints \
                 where constraint_name = '{name}'"
            ),
        };
        scalar(&self.session, &sql)
            .parse()
            .expect("count(*) is a number")
    }
}

/// Opens one connection to `product` at `url`: through its shipped profile
/// where it has one.
fn connect(product: Product, url: &str) -> Session {
    connect_as(
        product,
        url,
        product.shipped().map(|shipped| shipped.session),
    )
}

/// Opens one connection to `product` at `url`, answered by `profile` where
/// there is one, the Groovy runtime with it when it has a script.
fn connect_as(product: Product, url: &str, profile: Option<serde_json::Value>) -> Session {
    let (user, password) = product.credentials();
    let mut spec = ConnectionSpec::new(url.to_string(), product.driver_class())
        .with_credentials(user, password)
        .with_jars([product.jar()]);
    if let Some(profile) = profile {
        if profile.get("script").is_some() {
            spec.groovy = vec![groovy_jar()];
        }
        spec.profile = Some(profile);
    }
    Session::open(jvm(), &spec).unwrap_or_else(|error| {
        panic!("{} is set but does not connect: {error}", product.url_var())
    })
}

/// The Groovy runtime a profile's script runs on, from the Gradle cache the
/// bridge's own tests fill (`cd bridge && ./gradlew drivers`), or
/// `RUDBMAN_TEST_GROOVY_JAR`.
fn groovy_jar() -> PathBuf {
    driver_jar("RUDBMAN_TEST_GROOVY_JAR", "org.apache.groovy", "groovy")
}

/// The dialect profiles the suites run products through, registered once
/// for the process: every profile of rudbkit's `dialects/`, and
/// [`mariadb_on_mysql`]'s `sql` half.
struct Registry {
    /// The shipped profiles, as the application reads them.
    report: rudbman_core::dialects::Report,
    /// Each shipped profile's dialect, by id.
    dialects: std::collections::HashMap<String, &'static Dialect>,
    /// MariaDB's SQL described on `mysql`.
    mariadb_on_mysql: &'static Dialect,
}

/// The profiles, brought from rudbkit's `dialects/` into a folder of
/// their own the way the application brings them into its configuration
/// folder — its shipped scripts allowed as written (§12) — and loaded from
/// there: a shipped profile is tested as the application reads it.
fn registry() -> &'static Registry {
    static REGISTRY: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| {
        use rudbman_sql::dialect::profile::{self, BlockBegin, BlockRoutines, ProfileSpec};
        let dir = tempfile::tempdir()
            .expect("a folder for the profiles")
            .keep();
        rudbman_core::dialects::sync_shipped(&dir, rudbman_core::dialects::SHIPPED)
            .expect("the shipped profiles are written");
        let report = rudbman_core::dialects::load_from(&dir);
        let mut dialects = std::collections::HashMap::new();
        for entry in &report.entries {
            let dialect = entry
                .dialect()
                .unwrap_or_else(|| panic!("{} does not load: {:?}", entry.id, entry.state));
            dialects.insert(entry.id.clone(), &*Box::leak(Box::new(dialect)));
        }

        let mut spec = ProfileSpec {
            name: "MariaDB".to_string(),
            base: "mysql".to_string(),
            ..ProfileSpec::default()
        };
        spec.alter.check_drop = Some("CONSTRAINT".to_string());
        spec.blocks.begin = Some(BlockBegin::NotAtomic);
        spec.blocks.routines = Some(BlockRoutines::PlSql);
        let (_, resolved) = profile::resolve(vec![("mariadb-on-mysql".to_string(), spec)])
            .pop()
            .expect("one profile in, one out");
        let mariadb = resolved.unwrap_or_else(|error| panic!("the profile resolves: {error}"));

        let mut installed = report.loaded();
        installed.push(mariadb);
        profile::install(installed);
        Registry {
            report,
            dialects,
            mariadb_on_mysql: Box::leak(Box::new(mariadb)),
        }
    })
}

/// A product described by a dialect profile: the SQL its half writes, and
/// what a session opened with it hands the bridge.
struct Profiled {
    /// The `sql` half, resolved and registered.
    dialect: &'static Dialect,
    /// `OPEN_SESSION`'s `profile`: the `bridge` half and its script.
    session: serde_json::Value,
}

/// MariaDB described as a dialect profile on `mysql`, as a product supported
/// from now on would be (`docs/dialect-profiles.md`, §9 and §12). The SQL is
/// MySQL's with MariaDB's `DROP CONSTRAINT` for a check and its
/// `BEGIN NOT ATOMIC`; the bridge's is MySQL's with the text of a sequence
/// as data, and the sequences, their resumption and the backup's counters as
/// the hooks of `tests/profiles/mariadb-on-mysql.groovy`. The shared suites
/// run through it against the MariaDB server as they run through the
/// built-in.
fn mariadb_on_mysql() -> Profiled {
    let dialect = registry().mariadb_on_mysql;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/profiles/mariadb-on-mysql.groovy");
    Profiled {
        dialect,
        session: serde_json::json!({
            "id": "mariadb-on-mysql",
            "base": "mysql",
            "bridge": {
                "texts": { "sequence": { "sql": "SHOW CREATE SEQUENCE {qualified}", "column": 2 } },
            },
            "script": {
                "path": path.display().to_string(),
                "text": include_str!("profiles/mariadb-on-mysql.groovy"),
            },
        }),
    }
}

/// A column as the catalog reports it, which is the only reading these tests
/// trust.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CatalogColumn {
    name: String,
    /// Lower-cased: PostgreSQL says `int4` and MySQL says `INT`, and the case
    /// is the driver's habit rather than anything worth asserting.
    type_name: String,
    /// `IS_NULLABLE`, as JDBC's tri-state. `None` is "the driver does not
    /// know", which neither of these two ever answers.
    nullable: Option<bool>,
    /// `COLUMN_DEF`, verbatim. The products disagree about how to spell one
    /// back — PostgreSQL answers `'x'::character varying` where MySQL answers
    /// `x` — so tests ask whether what they wrote survived rather than what it
    /// now looks like.
    default: Option<String>,
    /// `REMARKS` — the column's comment — as [`remarks`] normalizes it.
    remarks: Option<String>,
}

impl CatalogColumn {
    /// Whether the reported default mentions `wanted`.
    fn defaults_to(&self, wanted: &str) -> bool {
        self.default
            .as_deref()
            .is_some_and(|text| text.contains(wanted))
    }

    /// Whether no default is in force.
    ///
    /// Four products answer `COLUMN_DEF` as NULL once a default is dropped.
    /// Oracle spells the removal `DEFAULT NULL` — it has no `DROP DEFAULT` —
    /// and stores that expression, so `getColumns` hands back the text `NULL`
    /// for a column that has no default just as surely as the others hand back
    /// nothing. The two are the same fact spelled twice, so both are accepted.
    fn has_no_default(&self) -> bool {
        match self.default.as_deref() {
            None => true,
            Some(text) => text.trim().eq_ignore_ascii_case("null"),
        }
    }
}

/// A string field of a describe item, or a panic.
fn string(item: &serde_json::Map<String, serde_json::Value>, key: &str) -> String {
    item.get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| panic!("no `{key}` in {item:?}"))
        .to_string()
}

/// A describe item's `REMARKS`, with the several spellings of *no comment*
/// read as one.
///
/// Every `tables` and `columns` item carries the key, and what it carries for a
/// thing nobody commented is not one value but three: PostgreSQL and Oracle
/// answer SQL NULL, the MySQL family answers the empty string, and a column
/// SQL Server has no extended property for arrives as either depending on how
/// the enrichment reached it. None of the three is a comment, so all three
/// arrive here as `None` — the distinction between them is a driver's habit,
/// and a test that asserted one of them would be asserting the habit.
fn remarks(item: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    item.get("remarks")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The first column of the first row of `sql`, as text.
fn scalar(session: &Session, sql: &str) -> String {
    let batch = fetch(session, sql);
    text(&batch, 0, 0).unwrap_or_else(|| panic!("{sql} answered NULL"))
}

/// Runs a query and reads one batch of up to 200 rows.
fn fetch(session: &Session, sql: &str) -> Batch {
    session
        .execute(&StatementSpec::new(sql.to_string()))
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
        .fetch(200)
        .expect("the batch decodes")
}

/// One cell, as text.
fn text(batch: &Batch, row: usize, column: usize) -> Option<String> {
    match batch.value(row, column)? {
        Value::Null => None,
        Value::Str(text) => Some(text.to_string()),
        Value::I64(value) => Some(value.to_string()),
        other => Some(format!("{other:?}")),
    }
}

/// Opens the product's server, or returns from the test having said why not.
///
/// A macro rather than a function because the `return` has to happen in the
/// test body: a skipped test is one that passed by doing nothing, and that is
/// what keeps this file out of the way of a checkout with no Docker.
macro_rules! server {
    ($product:expr) => {
        match Server::open($product) {
            Some(server) => server,
            None => return,
        }
    };
    ($product:expr, $profile:expr) => {
        match Server::open_as($product, Some($profile)) {
            Some(server) => server,
            None => return,
        }
    };
}

/// One test per product for a suite that runs against each of them, named
/// `<name>::<product>`, so that a filter on the product's name still selects
/// every test of its server, the way CI runs Db2's on their own.
///
/// The list here is the one list of products a shared suite runs on: a
/// product added to [`Product`] is added here, and every shared suite then
/// runs against it. So is a product a shipped dialect profile describes: its
/// row names the server and the profile its session answers with —
/// `mariadb_profile` is MariaDB through [`mariadb_on_mysql`].
macro_rules! on_every_product {
    ($name:ident => $suite:ident) => {
        on_products!($name => $suite:
            postgres Postgres,
            mysql MySql,
            mariadb MariaDb,
            mssql MsSql,
            oracle Oracle,
            db2 Db2,
            tidb TiDb,
            cockroach Cockroach,
            firebird Firebird;
            mariadb_profile MariaDb mariadb_on_mysql,
        );
    };
}

/// [`on_every_product`] for a suite only some products run: the ones listed,
/// and after a `;` the ones through a profile.
macro_rules! on_products {
    ($name:ident => $suite:ident: $($test:ident $product:ident),+
        $(; $($profiled:ident $on:ident $profile:ident),+)? $(,)?) => {
        mod $name {
            use super::*;
            $(
                #[test]
                fn $test() {
                    let server = server!(Product::$product);
                    $suite(&server);
                }
            )+
            $($(
                #[test]
                fn $profiled() {
                    let server = server!(Product::$on, $profile());
                    $suite(&server);
                }
            )+)?
        }
    };
}

// --- users, roles and their grants ------------------------------------------

on_products!(lists_users_roles_and_their_grants => principals:
    postgres Postgres,
    mysql MySql,
    mariadb MariaDb,
    mssql MsSql,
    oracle Oracle,
    db2 Db2,
    tidb TiDb,
    cockroach Cockroach,
    firebird Firebird,
);

/// `(user, password)` of an account that may make users and roles, from
/// `RUDBMAN_TEST_PG_ADMIN_USER`-style variables or the compose file's: the
/// test's own login is that on PostgreSQL and Db2 (the instance owner), on
/// SQL Server, TiDB and CockroachDB, and not on the rest, whose images make
/// it an ordinary user.
fn admin_credentials(product: Product) -> (String, String) {
    let (user, password) = match product {
        Product::Postgres | Product::Db2 => ("rudbman", "rudbman"),
        Product::MySql | Product::MariaDb => ("root", "rudbman"),
        Product::MsSql => ("sa", "Rudbman!Passw0rd"),
        Product::Oracle => ("system", "rudbman"),
        Product::TiDb | Product::Cockroach => ("root", ""),
        Product::Firebird => ("SYSDBA", "rudbman"),
    };
    let prefix = product.url_var().trim_end_matches("_URL");
    (
        std::env::var(format!("{prefix}_ADMIN_USER")).unwrap_or_else(|_| user.to_string()),
        std::env::var(format!("{prefix}_ADMIN_PASSWORD")).unwrap_or_else(|_| password.to_string()),
    )
}

/// A second session on `product`'s server, as its administrator.
fn connect_admin(product: Product, url: &str) -> Session {
    let (user, password) = admin_credentials(product);
    let mut spec = ConnectionSpec::new(url.to_string(), product.driver_class())
        .with_credentials(user, password)
        .with_jars([product.jar()]);
    if let Some(shipped) = product.shipped() {
        if shipped.session.get("script").is_some() {
            spec.groovy = vec![groovy_jar()];
        }
        spec.profile = Some(shipped.session);
    }
    Session::open(jvm(), &spec)
        .unwrap_or_else(|error| panic!("{product:?}: the administrator does not connect: {error}"))
}

/// Runs each statement, and lets each fail: a cleanup.
fn run_quietly(session: &Session, statements: &[String]) {
    for sql in statements {
        let _ = session.execute(&StatementSpec::new(sql.clone()));
    }
}

/// The statements that take a test's user and role away again, run when it
/// ends however it ends.
struct Principals<'a> {
    session: &'a Session,
    drop: Vec<String>,
}

impl Drop for Principals<'_> {
    fn drop(&mut self) {
        run_quietly(self.session, &self.drop);
    }
}

/// One grant as the comparison of two readings sees it: everything but who
/// granted it, which is whoever ran the statement.
type Held = (String, String, Option<String>, Option<String>, bool, bool);

/// What the security node reads, against a server.
///
/// A user and a role made for the test, a grant on a table to each and the
/// role to the user, read back through the four `DESCRIBE` kinds — and then
/// the `GRANT` statements `rudbman-sql` writes from those rows, run against
/// the same two principals made bare again, which have to give back exactly
/// what was read. A script that only reads right is a claim; this one is
/// sent.
fn principals(server: &Server) {
    use rudbman_sql::{
        Grant, GrantLevel, Principal, PrincipalKind, grant_statements, member_statement,
    };

    let product = server.product;
    let url = std::env::var(product.url_var()).expect("the server is up");

    // Whatever reads a catalog has to read something as an ordinary login
    // too: a reader with no rights to the administrator's views falls back
    // to the ones it has, and at worst to itself.
    let own = server
        .session
        .describe(&DescribeRequest::new("users"))
        .unwrap_or_else(|error| panic!("{product:?}: users, as the test's login: {error}"))
        .items;
    assert!(!own.is_empty(), "{product:?}: a login sees at least itself");

    let admin = connect_admin(product, &url);
    let user = server.fresh("u");
    let role = server.fresh("r");
    let table = server.table("held");
    server.exec(&format!(
        "CREATE TABLE {table} (id int not null primary key)"
    ));
    let qualified = match server.schema.as_deref().or(server.catalog.as_deref()) {
        Some(owner) => format!("{owner}.{table}"),
        None => table.clone(),
    };

    // How each product names the two, makes them, grants to them and takes
    // them away. Db2 has no users of its own to make: a grant to a name is
    // all a Db2 user is to the catalog.
    let hosted = |name: &str| format!("'{name}'@'%'");
    let (to_user, to_role, role_held) = match product {
        Product::MySql | Product::TiDb => (hosted(&user), format!("'{role}'"), format!("'{role}'")),
        Product::MariaDb => (hosted(&user), role.clone(), role.clone()),
        Product::Db2 => (
            format!("USER {user}"),
            format!("ROLE {role}"),
            format!("ROLE {role}"),
        ),
        Product::Firebird => (format!("USER {user}"), format!("ROLE {role}"), role.clone()),
        _ => (user.clone(), role.clone(), role.clone()),
    };
    let create: Vec<String> = match product {
        Product::Postgres | Product::Cockroach => {
            vec![format!("CREATE ROLE {role}"), format!("CREATE USER {user}")]
        }
        Product::MySql | Product::TiDb => vec![
            format!("CREATE ROLE '{role}'"),
            format!("CREATE USER {} IDENTIFIED BY 'Rb_x12345'", hosted(&user)),
        ],
        Product::MariaDb => vec![
            format!("CREATE ROLE {role}"),
            format!("CREATE USER {} IDENTIFIED BY 'Rb_x12345'", hosted(&user)),
        ],
        Product::MsSql => vec![
            format!("CREATE LOGIN {user}_login WITH PASSWORD = 'Rb!x12345pw'"),
            format!("CREATE USER {user} FOR LOGIN {user}_login"),
            format!("CREATE ROLE {role}"),
        ],
        Product::Oracle => vec![
            format!("CREATE ROLE {role}"),
            format!("CREATE USER {user} IDENTIFIED BY \"Rb_x12345\""),
        ],
        Product::Db2 => vec![format!("CREATE ROLE {role}")],
        Product::Firebird => vec![
            format!("CREATE USER {user} PASSWORD 'Rbx12345'"),
            format!("CREATE ROLE {role}"),
        ],
    };
    let drop: Vec<String> = match product {
        Product::Postgres | Product::Cockroach => vec![
            format!("REVOKE ALL ON {qualified} FROM {user}"),
            format!("REVOKE ALL ON {qualified} FROM {role}"),
            format!("DROP USER IF EXISTS {user}"),
            format!("DROP ROLE IF EXISTS {role}"),
        ],
        Product::MySql | Product::TiDb => vec![
            format!("DROP USER IF EXISTS {}", hosted(&user)),
            format!("DROP ROLE IF EXISTS '{role}'"),
        ],
        Product::MariaDb => vec![
            format!("DROP USER IF EXISTS {}", hosted(&user)),
            format!("DROP ROLE IF EXISTS {role}"),
        ],
        Product::MsSql => vec![
            format!("DROP USER IF EXISTS {user}"),
            format!("DROP ROLE IF EXISTS {role}"),
            format!("DROP LOGIN {user}_login"),
        ],
        Product::Oracle => vec![
            format!("DROP USER {user} CASCADE"),
            format!("DROP ROLE {role}"),
        ],
        Product::Db2 => vec![
            format!("REVOKE ALL ON {qualified} FROM USER {user}"),
            format!("REVOKE ROLE {role} FROM USER {user}"),
            format!("DROP ROLE {role}"),
        ],
        Product::Firebird => vec![
            format!("REVOKE ALL ON {qualified} FROM USER {user}"),
            format!("REVOKE {role} FROM USER {user}"),
            format!("REVOKE ALL ON {qualified} FROM ROLE {role}"),
            format!("DROP ROLE {role}"),
            format!("DROP USER {user}"),
        ],
    };
    let mut grants = vec![
        format!("GRANT SELECT, INSERT ON {qualified} TO {to_role}"),
        format!("GRANT UPDATE ON {qualified} TO {to_user}"),
        match product {
            Product::MsSql => format!("ALTER ROLE {role} ADD MEMBER {user}"),
            Product::Db2 => format!("GRANT ROLE {role} TO {to_user}"),
            _ => format!("GRANT {role_held} TO {to_user}"),
        },
    ];
    if product == Product::MsSql {
        grants.push(format!("DENY DELETE ON {qualified} TO {user}"));
    }

    let _cleanup = Principals {
        session: &admin,
        drop: drop.clone(),
    };
    let exec = |sql: &str| {
        admin
            .execute(&StatementSpec::new(sql.to_string()))
            .unwrap_or_else(|error| panic!("{product:?}: {sql}: {error}"));
    };
    for sql in create.iter().chain(&grants) {
        exec(sql);
    }

    // The names the catalog lists them by: `user@host` on the MySQL family,
    // where a MariaDB role has no host.
    let user_name = match product {
        Product::MySql | Product::MariaDb | Product::TiDb => format!("{user}@%"),
        _ => user.clone(),
    };
    let role_name = match product {
        Product::MySql | Product::TiDb => format!("{role}@%"),
        _ => role.clone(),
    };
    let read = |kind: &str, name: Option<&str>, principal: Option<&str>| {
        let mut request = DescribeRequest::new(kind);
        if let Some(name) = name {
            request = request.with_name(name);
        }
        request.principal = principal.map(str::to_owned);
        admin
            .describe(&request)
            .unwrap_or_else(|error| panic!("{product:?}: describe {kind} {name:?}: {error}"))
            .items
    };
    let names = |items: &[serde_json::Map<String, serde_json::Value>]| -> Vec<String> {
        items.iter().map(|item| string(item, "name")).collect()
    };
    let held = |items: &[serde_json::Map<String, serde_json::Value>]| -> BTreeSet<Held> {
        items
            .iter()
            .map(|item| {
                let optional = |key: &str| {
                    item.get(key)
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                };
                let flag =
                    |key: &str| item.get(key).and_then(serde_json::Value::as_bool) == Some(true);
                (
                    string(item, "level"),
                    string(item, "privilege"),
                    optional("object"),
                    optional("column"),
                    flag("grantable"),
                    flag("denied"),
                )
            })
            .collect()
    };

    let users = names(&read("users", None, None));
    assert!(
        users.contains(&user_name),
        "{product:?}: {user_name} in {users:?}"
    );
    let roles = names(&read("roles", None, None));
    assert!(
        roles.contains(&role_name),
        "{product:?}: {role_name} in {roles:?}"
    );

    let user_rows = read("privileges", Some(&user_name), Some("user"));
    let user_held = held(&user_rows);
    let on_table = |privilege: &str, denied: bool| -> Held {
        (
            "object".to_string(),
            privilege.to_string(),
            Some(table.clone()),
            None,
            false,
            denied,
        )
    };
    assert!(
        user_held.contains(&(
            "role".to_string(),
            role_name.clone(),
            None,
            None,
            false,
            false
        )),
        "{product:?}: {user_name} holds {role_name}: {user_held:?}"
    );
    assert!(
        user_held.contains(&on_table("UPDATE", false)),
        "{product:?}: {user_name} may update {table}: {user_held:?}"
    );
    if product == Product::MsSql {
        assert!(
            user_held.contains(&on_table("DELETE", true)),
            "{user_held:?}"
        );
    }
    let role_rows = read("privileges", Some(&role_name), Some("role"));
    let role_held_now = held(&role_rows);
    for privilege in ["SELECT", "INSERT"] {
        assert!(
            role_held_now.contains(&on_table(privilege, false)),
            "{product:?}: {role_name} may {privilege} {table}: {role_held_now:?}"
        );
    }
    let member_rows = read("role_members", Some(&role_name), None);
    // MariaDB and Oracle make a role's creator a member of it, with the admin
    // option: the administrator is in the list too, and rightly.
    let members = names(&member_rows);
    assert!(
        members.contains(&user_name),
        "{product:?}: {user_name} holds {role_name}: {members:?}"
    );

    // The script, from those rows: the role's grants and its members, then
    // the user's own grants less the role it holds, which the role's members
    // already give it back.
    fn as_grant(item: &serde_json::Map<String, serde_json::Value>) -> Option<Grant<'_>> {
        let text = |key: &str| item.get(key).and_then(serde_json::Value::as_str);
        Some(Grant {
            level: GrantLevel::parse(text("level")?)?,
            privilege: text("privilege")?,
            catalog: text("catalog"),
            schema: text("schema"),
            object_type: text("object_type"),
            object: text("object"),
            column: text("column"),
            grantable: item.get("grantable").and_then(serde_json::Value::as_bool) == Some(true),
            denied: item.get("denied").and_then(serde_json::Value::as_bool) == Some(true),
        })
    }
    let dialect = server.dialect();
    let role_grants: Vec<Grant<'_>> = role_rows.iter().filter_map(as_grant).collect();
    let user_grants: Vec<Grant<'_>> = user_rows
        .iter()
        .filter_map(as_grant)
        .filter(|grant| grant.level != GrantLevel::Role)
        .collect();
    let mut script = grant_statements(
        dialect,
        Principal {
            name: &role_name,
            kind: PrincipalKind::Role,
        },
        &role_grants,
    );
    script.extend(member_rows.iter().map(|member| {
        member_statement(
            dialect,
            &role_name,
            Principal {
                name: member
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default(),
                kind: match member.get("kind").and_then(serde_json::Value::as_str) {
                    Some("ROLE") => PrincipalKind::Role,
                    Some("GROUP") => PrincipalKind::Group,
                    _ => PrincipalKind::User,
                },
            },
            member.get("admin").and_then(serde_json::Value::as_bool) == Some(true),
        )
    }));
    script.extend(grant_statements(
        dialect,
        Principal {
            name: &user_name,
            kind: PrincipalKind::User,
        },
        &user_grants,
    ));

    run_quietly(&admin, &drop);
    for sql in &create {
        exec(sql);
    }
    for statement in &script {
        exec(statement.trim_end_matches(';'));
    }
    assert_eq!(
        held(&read("privileges", Some(&user_name), Some("user"))),
        user_held,
        "{product:?}: the user's grants, after\n{}",
        script.join("\n")
    );
    assert_eq!(
        held(&read("privileges", Some(&role_name), Some("role"))),
        role_held_now,
        "{product:?}: the role's grants, after\n{}",
        script.join("\n")
    );
}

on_products!(manages_users_roles_and_grants => account_lifecycle:
    postgres Postgres,
    mysql MySql,
    mariadb MariaDb,
    mssql MsSql,
    oracle Oracle,
    db2 Db2,
    tidb TiDb,
    cockroach Cockroach,
    firebird Firebird,
);

/// The `(label, value)` properties of the `users` item named `name`.
fn user_properties(admin: &Session, name: &str) -> Option<Vec<(String, serde_json::Value)>> {
    let items = admin
        .describe(&DescribeRequest::new("users"))
        .expect("users")
        .items;
    let item = items.iter().find(|item| string(item, "name") == name)?;
    Some(
        item.get("properties")
            .and_then(serde_json::Value::as_array)
            .map(|pairs| {
                pairs
                    .iter()
                    .filter_map(|pair| {
                        let pair = pair.as_array()?;
                        Some((pair.first()?.as_str()?.to_string(), pair.get(1)?.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default(),
    )
}

/// Whether the properties say the account is locked, read the way the users
/// and roles dialog reads them.
fn says_locked(properties: &[(String, serde_json::Value)]) -> bool {
    properties
        .iter()
        .any(|(key, value)| match (key.as_str(), value) {
            ("locked", serde_json::Value::Bool(locked)) => *locked,
            ("locked", serde_json::Value::String(text)) => {
                matches!(text.trim(), "Y" | "y" | "YES" | "yes" | "1")
            }
            ("account_status", serde_json::Value::String(status)) => {
                status.to_ascii_uppercase().contains("LOCKED")
            }
            _ => false,
        })
}

/// What the users and roles dialog runs, against a server: every statement
/// here is one `rudbman-sql` writes for it — create a user and a role, grant
/// to each and the role to the user, revoke, change the password and log in
/// with it, lock, and drop — read back through `DESCRIBE` after each step.
fn account_lifecycle(server: &Server) {
    use rudbman_sql::{
        AccountRefusal, Grant, GrantLevel, Principal, PrincipalKind, can_lock, change_password,
        create_role, create_user, drop_principal, grant_statements, member_revoke_statement,
        member_statement, revoke_statements, set_locked,
    };

    let product = server.product;
    let dialect = server.dialect();
    let url = std::env::var(product.url_var()).expect("the server is up");
    let admin = connect_admin(product, &url);
    let user = server.fresh("au");
    let role = server.fresh("ar");
    let table = server.table("acct");
    server.exec(&format!(
        "CREATE TABLE {table} (id int not null primary key)"
    ));
    let owner = server.schema.as_deref().or(server.catalog.as_deref());

    // The names the dialog keys them by: `user@host` on the MySQL family.
    let hosted = matches!(product, Product::MySql | Product::MariaDb | Product::TiDb);
    let user_name = if hosted {
        format!("{user}@%")
    } else {
        user.clone()
    };
    let role_name = match product {
        Product::MySql | Product::TiDb => format!("{role}@%"),
        _ => role.clone(),
    };
    let as_user = Principal {
        name: &user_name,
        kind: PrincipalKind::User,
    };
    let as_role = Principal {
        name: &role_name,
        kind: PrincipalKind::Role,
    };

    // Insecure CockroachDB takes no password at all, and Db2's users are the
    // operating system's: the one is made without, the other not made.
    let password = (product != Product::Cockroach).then_some("Rb_x1!pw2345");
    let made = create_user(dialect, &user_name, password);
    let cleanup: Vec<String> = match product {
        Product::MsSql => vec![
            format!("DROP USER IF EXISTS {user}"),
            format!("DROP ROLE IF EXISTS {role}"),
            format!("IF SUSER_ID('{user}') IS NOT NULL DROP LOGIN {user}"),
        ],
        Product::Db2 => vec![
            format!("REVOKE ROLE {role} FROM USER {user}"),
            format!("DROP ROLE {role}"),
        ],
        Product::Oracle => vec![
            format!("DROP USER {user} CASCADE"),
            format!("DROP ROLE {role}"),
        ],
        Product::Postgres | Product::Cockroach => vec![
            format!("DROP OWNED BY {user}"),
            format!("DROP OWNED BY {role}"),
            format!("DROP USER IF EXISTS {user}"),
            format!("DROP ROLE IF EXISTS {role}"),
        ],
        _ => drop_principal(dialect, as_user)
            .into_iter()
            .chain(drop_principal(dialect, as_role))
            .map(|sql| sql.trim_end_matches(';').to_string())
            .collect(),
    };
    // On SQL Server the login a user is made with is the server's, and stays
    // when the user is dropped; the cleanup takes it too.
    let _cleanup = Principals {
        session: &admin,
        drop: cleanup,
    };
    let exec = |sql: &str| {
        let sql = sql.trim_end_matches(';');
        admin
            .execute(&StatementSpec::new(sql.to_string()))
            .unwrap_or_else(|error| panic!("{product:?}: {sql}: {error}"));
    };
    match (product, made) {
        (Product::Db2, made) => {
            assert_eq!(made, Err(AccountRefusal::NoUsers), "Db2 makes no users");
        }
        (_, made) => {
            for sql in made.unwrap_or_else(|refusal| panic!("{product:?}: {refusal:?}")) {
                exec(&sql);
            }
        }
    }
    exec(&create_role(dialect, &role_name));

    let users = || {
        admin
            .describe(&DescribeRequest::new("users"))
            .expect("users")
            .items
            .iter()
            .map(|item| string(item, "name"))
            .collect::<Vec<_>>()
    };
    let roles = || {
        admin
            .describe(&DescribeRequest::new("roles"))
            .expect("roles")
            .items
            .iter()
            .map(|item| string(item, "name"))
            .collect::<Vec<_>>()
    };
    if product != Product::Db2 {
        assert!(
            users().contains(&user_name),
            "{product:?}: {user_name} made"
        );
    }
    assert!(
        roles().contains(&role_name),
        "{product:?}: {role_name} made"
    );

    // Grants: two privileges on the table to the role, one to the user with
    // the grant option, the role to the user — and on Oracle the right to
    // log in at all, a system privilege.
    let on_table = |privilege: &'static str, grantable: bool| Grant {
        level: GrantLevel::Object,
        privilege,
        catalog: None,
        schema: owner,
        object_type: Some("TABLE"),
        object: Some(&table),
        column: None,
        grantable,
        denied: false,
    };
    for sql in grant_statements(
        dialect,
        as_role,
        &[on_table("SELECT", false), on_table("INSERT", false)],
    ) {
        exec(&sql);
    }
    let update = on_table("UPDATE", true);
    let mut user_grants = vec![update];
    let session = Grant {
        level: GrantLevel::System,
        privilege: "CREATE SESSION",
        catalog: None,
        schema: None,
        object_type: None,
        object: None,
        column: None,
        grantable: false,
        denied: false,
    };
    if product == Product::Oracle {
        user_grants.push(session);
    }
    for sql in grant_statements(dialect, as_user, &user_grants) {
        exec(&sql);
    }
    exec(&member_statement(dialect, &role_name, as_user, false));

    let read = |name: &str, principal: &str| {
        let mut request = DescribeRequest::new("privileges").with_name(name);
        request.principal = Some(principal.to_owned());
        admin
            .describe(&request)
            .unwrap_or_else(|error| panic!("{product:?}: privileges of {name}: {error}"))
            .items
            .iter()
            .map(|item| {
                (
                    string(item, "level"),
                    string(item, "privilege"),
                    item.get("object")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                )
            })
            .collect::<BTreeSet<_>>()
    };
    let object = |privilege: &str| {
        (
            "object".to_string(),
            privilege.to_string(),
            Some(table.clone()),
        )
    };
    let held_role = ("role".to_string(), role_name.clone(), None);
    let user_held = read(&user_name, "user");
    assert!(
        user_held.contains(&object("UPDATE")),
        "{product:?}: {user_held:?}"
    );
    assert!(user_held.contains(&held_role), "{product:?}: {user_held:?}");
    let role_held = read(&role_name, "role");
    assert!(
        role_held.contains(&object("SELECT")),
        "{product:?}: {role_held:?}"
    );
    assert!(
        role_held.contains(&object("INSERT")),
        "{product:?}: {role_held:?}"
    );

    // Revokes: the grantable UPDATE (SQL Server needs CASCADE for that), one
    // of the role's two, and the role from the user.
    for sql in revoke_statements(dialect, as_user, &[update]) {
        exec(&sql);
    }
    for sql in revoke_statements(dialect, as_role, &[on_table("INSERT", false)]) {
        exec(&sql);
    }
    exec(&member_revoke_statement(dialect, &role_name, as_user));
    let user_held = read(&user_name, "user");
    assert!(
        !user_held.contains(&object("UPDATE")),
        "{product:?}: {user_held:?}"
    );
    assert!(
        !user_held.contains(&held_role),
        "{product:?}: {user_held:?}"
    );
    let role_held = read(&role_name, "role");
    assert!(
        role_held.contains(&object("SELECT")),
        "{product:?}: {role_held:?}"
    );
    assert!(
        !role_held.contains(&object("INSERT")),
        "{product:?}: {role_held:?}"
    );

    // A new password, and a login with it: the statement did not only run,
    // it set what the server checks.
    if password.is_some() && product != Product::Db2 {
        let login = (product == Product::MsSql).then_some(user.as_str());
        let changed = "Rb_y2!pw6789";
        exec(
            &change_password(dialect, &user_name, login, changed)
                .unwrap_or_else(|refusal| panic!("{product:?}: {refusal:?}")),
        );
        // The MySQL family checks the database a URL names as part of the
        // login, and the user holds nothing on it by now: it logs in to none.
        let login_url = if hosted {
            let host = url.find("//").map_or(0, |at| at + 2);
            let path = url[host..].find('/').map_or(url.len(), |at| host + at + 1);
            let query = url[path..].find('?').map_or(url.len(), |at| path + at);
            format!("{}{}", &url[..path], &url[query..])
        } else {
            url.clone()
        };
        let mut spec = ConnectionSpec::new(login_url, product.driver_class())
            .with_credentials(user.clone(), changed.to_string())
            .with_jars([product.jar()]);
        if let Some(shipped) = product.shipped() {
            if shipped.session.get("script").is_some() {
                spec.groovy = vec![groovy_jar()];
            }
            spec.profile = Some(shipped.session);
        }
        let logged_in = Session::open(jvm(), &spec).unwrap_or_else(|error| {
            panic!("{product:?}: {user} logs in with the new password: {error}")
        });
        drop(logged_in);
    }

    // A lock, where the product has one, read back as the dialog reads it.
    if can_lock(dialect) {
        exec(&set_locked(dialect, &user_name, true).expect("a lock is written"));
        let properties = user_properties(&admin, &user_name).expect("listed");
        assert!(
            says_locked(&properties),
            "{product:?}: locked: {properties:?}"
        );
        exec(&set_locked(dialect, &user_name, false).expect("an unlock is written"));
        let properties = user_properties(&admin, &user_name).expect("listed");
        assert!(
            !says_locked(&properties),
            "{product:?}: unlocked: {properties:?}"
        );
    } else {
        assert_eq!(
            set_locked(dialect, &user_name, true),
            Err(AccountRefusal::NoLock),
            "{product:?}"
        );
    }

    // Drops, never cascading: what is left of the role's grants is revoked
    // first, the way a review orders it.
    for sql in revoke_statements(dialect, as_role, &[on_table("SELECT", false)]) {
        exec(&sql);
    }
    if product == Product::Oracle {
        for sql in revoke_statements(dialect, as_user, &[session]) {
            exec(&sql);
        }
    }
    exec(&drop_principal(dialect, as_role).expect("a role is dropped"));
    assert!(
        !roles().contains(&role_name),
        "{product:?}: {role_name} dropped"
    );
    match drop_principal(dialect, as_user) {
        Ok(sql) => {
            exec(&sql);
            assert!(
                !users().contains(&user_name),
                "{product:?}: {user_name} dropped"
            );
        }
        Err(refusal) => {
            assert_eq!(product, Product::Db2, "{refusal:?}");
            assert_eq!(refusal, AccountRefusal::NoUsers);
        }
    }
}

// --- CREATE TABLE ----------------------------------------------------------

on_every_product!(creates_a_table_with_its_keys_and_references => create_with_constraints);

/// `plan_create` with every clause it can write, read back out of the
/// catalog.
///
/// The two foreign keys are the pair worth having: one names the referenced
/// columns and one leaves them out. An omitted list is how most products spell
/// "that table's own primary key" — PostgreSQL, SQL Server and Oracle among
/// them, MySQL and MariaDB not — so the form the omitting key takes here is per
/// product, and
/// [`a_foreign_key_with_no_referenced_columns_is_refused_before_mysql_sees_it`]
/// is where the difference is pinned down.
fn create_with_constraints(server: &Server) {
    let parent = server.table("parent");
    let child = server.table("child");
    let (parent_pk, parent_uq, child_fk) = (
        server.constraint(&parent, "_pk"),
        server.constraint(&parent, "_uq"),
        server.constraint(&child, "_fk"),
    );

    let mut create = TableCreate::new([parent.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("code", "varchar(10)").with_not_null(true));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]).with_name(parent_pk.clone()));
    create
        .constraints
        .push(TableConstraint::unique(["code"]).with_name(parent_uq.clone()));
    server.run(&plan_create(&create, server.dialect()).expect("the parent plans"));

    let mut create = TableCreate::new([child.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("parent_id", "integer"));
    create
        .columns
        .push(ColumnDef::new("parent_code", "varchar(10)"));
    create
        .columns
        .push(ColumnDef::new("note", "varchar(80)").with_default("'x'"));
    create.columns.push(
        ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("0"),
    );
    // Unnamed: the server chooses, and what it chooses is read back below.
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    create.constraints.push(
        match server.product {
            // PostgreSQL, SQL Server and Oracle resolve the omitted list to the
            // parent's own key, which is the form that stays correct when that
            // key is later re-ordered.
            Product::Postgres
            | Product::MsSql
            | Product::Oracle
            | Product::Db2
            | Product::Cockroach
            | Product::Firebird => TableConstraint::foreign_key(["parent_id"], [parent.as_str()]),
            // MySQL and MariaDB resolve nothing, so `plan_create` refuses the
            // shape for them. The columns are spelled out here so that the rest
            // of this test is about what it is about.
            Product::MySql | Product::MariaDb | Product::TiDb => {
                TableConstraint::foreign_key_to(["parent_id"], [parent.as_str()], ["id"])
            }
        }
        .with_name(child_fk.clone()),
    );
    create.constraints.push(TableConstraint::foreign_key_to(
        ["parent_code"],
        [parent.as_str()],
        ["code"],
    ));
    server.run(&plan_create(&create, server.dialect()).expect("the child plans"));

    // The columns arrived in the order they were written, with their
    // nullability and their defaults.
    assert_eq!(
        server.column_names(&child),
        ["id", "parent_id", "parent_code", "note", "qty"],
        "{:?}",
        server.product
    );
    let columns = server.columns(&child);
    assert_eq!(columns[0].nullable, Some(false), "id is NOT NULL");
    assert_eq!(columns[1].nullable, Some(true), "parent_id is not");
    assert!(columns[3].defaults_to("x"), "note: {:?}", columns[3]);
    assert_eq!(columns[4].nullable, Some(false), "qty is NOT NULL");
    assert!(columns[4].defaults_to("0"), "qty: {:?}", columns[4]);

    // Both primary keys are real, and the *name* is the interesting half.
    assert_eq!(server.primary_key(&parent), ["id"]);
    assert_eq!(server.primary_key(&child), ["id"]);
    let named = server.primary_key_name(&parent);
    let invented = server.primary_key_name(&child);
    match server.product {
        // Three products keep the name they were given and invent one for the
        // key that was left unnamed. What they invent differs — PostgreSQL's
        // `<table>_pkey` is the only one a person would have guessed — and none
        // of it is a name the user typed, which is why §7.10 has the structure
        // pane read a constraint's name out of the catalog before offering to
        // drop it.
        Product::Postgres
        | Product::MsSql
        | Product::Oracle
        | Product::Db2
        | Product::Cockroach
        | Product::Firebird => {
            assert_eq!(named.as_deref(), Some(parent_pk.as_str()));
            let invented = invented.expect("the server named the unnamed key");
            let looks_generated = match server.product {
                Product::Postgres | Product::Cockroach => invented == format!("{child}_pkey"),
                // `INTEG_<n>`, a counter of the database's own.
                Product::Firebird => invented.starts_with("INTEG_"),
                // `PK__rb_child__<16 hex digits>`, truncating the table name.
                Product::MsSql => invented.starts_with("PK__"),
                // `SQL<timestamp>`, the moment the key was created.
                Product::Db2 => invented.starts_with("SQL"),
                // `SYS_C0011234`, naming nothing at all.
                _ => invented.starts_with("SYS_C"),
            };
            assert!(
                looks_generated,
                "{:?} invented {invented}, which is not the shape this test recorded",
                server.product
            );
        }
        // The MySQL family does not: a primary key is always called `PRIMARY`,
        // whatever the `CONSTRAINT <name>` prefix asked for. Which is exactly
        // why `ConstraintKind::PrimaryKey` drops it by no name at all there —
        // there is no name to drop it by.
        Product::MySql | Product::MariaDb | Product::TiDb => {
            assert_eq!(named.as_deref(), Some("PRIMARY"));
            assert_eq!(invented.as_deref(), Some("PRIMARY"));
        }
    }

    // The unique constraint is backed by a unique index of its own name on
    // both products, which is what makes MySQL's `DROP INDEX` spelling work.
    assert!(
        server.has_unique_index(&parent, &parent_uq),
        "no unique index for the UNIQUE constraint: {:?}",
        server.describe("indexes", &parent)
    );

    // The two references, one of which never named a referenced column.
    let to_code = (
        "parent_code".to_string(),
        parent.clone(),
        "code".to_string(),
    );
    let to_id = ("parent_id".to_string(), parent.clone(), "id".to_string());
    match server.product {
        // Oracle is the one product here whose driver does not report both.
        // `getImportedKeys` in ojdbc11 answers only for a reference whose
        // target is a *primary* key, and `parent_code` points at the unique
        // one — so the constraint that took the trouble to name its referenced
        // column is the one JDBC hides. It is really there: the dictionary is
        // asked below, and answers two. This is a driver's reading of the
        // catalog rather than anything §7.10 claims, but it is the reading
        // the detail panel's references tab shows, so it is worth having
        // written down.
        Product::Oracle => {
            assert_eq!(server.references(&child), [to_id]);
            assert_eq!(
                scalar(
                    &server.session,
                    &format!(
                        "select count(*) from user_constraints \
                         where table_name = '{child}' and constraint_type = 'R'"
                    )
                ),
                "2",
                "both references were created, whatever JDBC says"
            );
        }
        _ => assert_eq!(
            server.references(&child),
            [to_code, to_id],
            "the omitted column list resolved to the parent's own key"
        ),
    }

    // And they are constraints rather than documentation.
    let (id, parent_id, parent_code) = (
        server.col("id"),
        server.col("parent_id"),
        server.col("parent_code"),
    );
    server.exec(&format!("insert into {parent} values (1, 'a')"));
    server.exec(&format!(
        "insert into {child} ({id}, {parent_id}, {parent_code}) values (1, 1, 'a')"
    ));
    server
        .session
        .execute(&StatementSpec::new(format!(
            "insert into {child} ({id}, {parent_id}) values (2, 999)"
        )))
        .expect_err("the foreign key refuses a parent that is not there");
}

#[test]
fn a_foreign_key_with_no_referenced_columns_is_refused_before_mysql_sees_it() {
    let server = server!(Product::MySql);
    reference_without_columns(&server);
}

#[test]
fn a_foreign_key_with_no_referenced_columns_is_refused_before_mariadb_sees_it() {
    // MariaDB inherited the refusal along with the grammar —
    // `named_reference_columns` is the row MariaDB copies from MySQL and this
    // is the server that confirms it — but not the wording: now that it has a
    // `DialectId`, the message names MariaDB, which is what a user staring at
    // their own connection needs to read.
    let server = server!(Product::MariaDb);
    reference_without_columns(&server);
}

/// The refusal, and then the same shape with the columns named going through.
fn reference_without_columns(server: &Server) {
    // The rule this test guards was found here rather than in a manual. An
    // earlier version of it sent `FOREIGN KEY (parent_id) REFERENCES parent`
    // to this server and got
    //
    //     [SQLSTATE 42000, code 1239]: Incorrect foreign key definition for
    //     'rb_nofk_child_..._fk': Key reference and table reference don't match
    //
    // — a message that names neither the omission nor the fix, which is
    // exactly the case §7.10 says to refuse ahead of the server. `plan_create`
    // now does, so what is checked below is the refusal and its words; the
    // evidence behind the rule is the paragraph you are reading.
    let parent = server.table("nofk_parent");
    let child = server.table("nofk_child");

    let mut create = TableCreate::new([parent.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut create = TableCreate::new([child.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("parent_id", "integer"));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    create.constraints.push(TableConstraint::foreign_key(
        ["parent_id"],
        [parent.as_str()],
    ));

    let error = plan_create(&create, server.dialect())
        .expect_err("the generator refuses the shape rather than writing it");
    let message = error.to_string();
    // The refusal names the product the user connected to rather than the
    // family it belongs to, which is what having two `DialectId`s buys.
    let named = match server.product {
        Product::MariaDb => "MariaDB",
        _ => "MySQL",
    };
    assert!(message.contains(named), "{message}");
    assert!(
        message.contains("spelled out"),
        "the refusal has to say what to do about it: {message}"
    );

    // And the same shape with the column named is accepted by the server, so
    // what is being refused is the omission and nothing else about the
    // statement. This half is why the test needs a real server at all.
    create.constraints.pop();
    create.constraints.push(TableConstraint::foreign_key_to(
        ["parent_id"],
        [parent.as_str()],
        ["id"],
    ));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));
    assert_eq!(
        server.references(&child),
        [("parent_id".to_string(), parent.clone(), "id".to_string())]
    );
}

// --- adding, dropping and renaming a column --------------------------------

// --- Which constraint an index enforces ---------------------------------------

on_every_product!(an_index_says_which_constraint_it_enforces => index_constraints);

/// `getIndexInfo` lists a unique constraint's index and a unique index made by
/// `CREATE UNIQUE INDEX` alike, and only the first is a constraint
/// `DROP CONSTRAINT` can drop. Where the vendor reads its dictionary, each
/// index row says which constraint it enforces — `null` for the plain index —
/// and the constraint is dropped by that name. The MySQL family and
/// CockroachDB drop a unique constraint as the index it is, plain or not, so
/// their rows say nothing.
fn index_constraints(server: &Server) {
    let table = server.table("ixc");
    let (pk, uq, ux) = (
        server.constraint(&table, "_pk"),
        server.constraint(&table, "_uq"),
        server.constraint(&table, "_ux"),
    );
    let mut create = TableCreate::new([table.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("code", "varchar(10)").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("email", "varchar(80)").with_not_null(true));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]).with_name(pk.clone()));
    create
        .constraints
        .push(TableConstraint::unique(["code"]).with_name(uq.clone()));
    server.run(&plan_create(&create, server.dialect()).expect("the table plans"));
    server.exec(&format!(
        "create unique index {ux} on {table} ({})",
        server.col("email")
    ));

    let rows = server.describe("indexes", &table);
    let enforced = |index: &str| -> Option<Option<String>> {
        rows.iter()
            .find(|row| row.get("name").and_then(serde_json::Value::as_str) == Some(index))
            .unwrap_or_else(|| panic!("{:?}: no index {index}: {rows:?}", server.product))
            .get("constraint")
            .map(|value| value.as_str().map(str::to_string))
    };
    match server.product {
        Product::MySql | Product::MariaDb | Product::TiDb | Product::Cockroach => {
            assert_eq!(enforced(&uq), None, "{:?}", server.product);
            assert_eq!(enforced(&ux), None, "{:?}", server.product);
        }
        Product::Postgres | Product::MsSql | Product::Oracle | Product::Db2 | Product::Firebird => {
            assert_eq!(
                enforced(&uq),
                Some(Some(uq.clone())),
                "{:?}",
                server.product
            );
            assert_eq!(enforced(&ux), Some(None), "{:?}: {rows:?}", server.product);
            let key_index = rows
                .iter()
                .find(|row| row.get("constraint").and_then(serde_json::Value::as_str) == Some(&pk))
                .unwrap_or_else(|| panic!("{:?}: the key's index: {rows:?}", server.product));
            assert_eq!(
                key_index.get("non_unique"),
                Some(&serde_json::Value::Bool(false))
            );
        }
    }

    // The constraint goes by the name the row gave it.
    let mut alter = TableAlter::new([table.as_str()]);
    alter.drop_constraints.push(ConstraintDrop {
        kind: ConstraintKind::Unique,
        name: uq.clone(),
    });
    server.run(&plan_alter(&alter, server.dialect()).expect("the drop plans"));
    assert!(
        !server.has_unique_index(&table, &uq),
        "{:?}: the unique constraint is still there",
        server.product
    );
}

// --- CREATE INDEX / DROP INDEX ---------------------------------------------

on_every_product!(makes_and_drops_an_index => indexes);

/// The indexes of one `DESCRIBE indexes` answer that the structure pane offers
/// for a `DROP INDEX`, by its rule: not one whose row names a constraint, not a
/// unique one on a product whose rows cannot say, and not one carrying a
/// constraint's name. Each as `(unique, columns in key order)`.
fn offered_indexes(
    rows: &[serde_json::Map<String, serde_json::Value>],
    constraints: &[&str],
) -> BTreeMap<String, (bool, Vec<String>)> {
    /// Whether an index is unique, and its columns beside their ordinals.
    type Found = (bool, Vec<(i64, String)>);
    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    for row in rows {
        let (Some(name), Some(column)) = (
            row.get("name").and_then(serde_json::Value::as_str),
            row.get("column").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        let unique = row.get("non_unique").and_then(serde_json::Value::as_bool) == Some(false);
        let owned = match row.get("constraint") {
            Some(serde_json::Value::String(_)) => true,
            Some(_) => false,
            None => unique,
        };
        if owned || constraints.contains(&name) {
            continue;
        }
        let ordinal = row
            .get("ordinal")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        found
            .entry(name.to_string())
            .or_insert_with(|| (unique, Vec::new()))
            .1
            .push((ordinal, column.to_string()));
    }
    found
        .into_iter()
        .map(|(name, (unique, mut columns))| {
            columns.sort();
            (
                name,
                (unique, columns.into_iter().map(|(_, c)| c).collect()),
            )
        })
        .collect()
}

/// `plan_create`'s and `plan_alter`'s index statements against the table's
/// schema-qualified name — the name the structure pane writes — read back out
/// of the catalog and dropped again.
///
/// The table has a key and a named foreign key beside the indexes, so the
/// pane's rule is checked where it matters: the key's index and the one the
/// MySQL family and Firebird make for the reference are the constraints', and
/// only the three made here are offered. Where the rows can say whose an index
/// is, an unnamed foreign key is added as well, whose index — Firebird makes
/// one — carries no name to go by.
fn indexes(server: &Server) {
    let parent = server.table("ixp");
    let table = server.table("ixt");
    let (made, by_both, one_num, fk) = (
        server.constraint(&table, "_m"),
        server.constraint(&table, "_b"),
        server.constraint(&table, "_n"),
        server.constraint(&table, "_fk"),
    );
    let parts = server.parts(&table);

    let mut create = TableCreate::new(server.parts(&parent));
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("the parent plans"));

    // Born with one index, in the batch that makes it.
    let mut create = TableCreate::new(parts.clone());
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    for column in ["num", "code", "grp", "pid", "qid"] {
        let type_sql = if column == "code" {
            "varchar(10)"
        } else {
            "integer"
        };
        create.columns.push(ColumnDef::new(column, type_sql));
    }
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    create.constraints.push(
        TableConstraint::foreign_key_to(["pid"], server.parts(&parent), ["id"])
            .with_name(fk.clone()),
    );
    create.indexes.push(TableIndex::new(made.clone(), ["code"]));
    let batch = plan_create(&create, server.dialect()).expect("the table plans");
    assert_eq!(batch.len(), 2, "{batch:?}");
    server.run(&batch);

    // And two more once it exists.
    let mut alter = TableAlter::new(parts.clone());
    alter
        .add_indexes
        .push(TableIndex::new(by_both.clone(), ["grp", "code"]));
    alter
        .add_indexes
        .push(TableIndex::new(one_num.clone(), ["num"]).with_unique(true));
    server.run(&plan_alter(&alter, server.dialect()).expect("the indexes plan"));

    let says = server
        .describe("indexes", &table)
        .iter()
        .any(|row| row.contains_key("constraint"));
    if says {
        let mut alter = TableAlter::new(parts.clone());
        alter.add_constraints.push(TableConstraint::foreign_key_to(
            ["qid"],
            server.parts(&parent),
            ["id"],
        ));
        server.run(&plan_alter(&alter, server.dialect()).expect("the second reference plans"));
    }

    let rows = server.describe("indexes", &table);
    let key = server.primary_key_name(&table).unwrap_or_default();
    let offered = offered_indexes(&rows, &[key.as_str(), fk.as_str()]);
    let columns = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
    let mut expected = BTreeMap::from([
        (made.clone(), (false, columns(&["code"]))),
        (by_both.clone(), (false, columns(&["grp", "code"]))),
    ]);
    // A product whose rows cannot say lists every unique index as a unique
    // constraint, and drops it as one.
    if says {
        expected.insert(one_num.clone(), (true, columns(&["num"])));
    }
    assert_eq!(offered, expected, "{:?}: {rows:?}", server.product);
    assert_eq!(
        says,
        !matches!(
            server.product,
            Product::MySql | Product::MariaDb | Product::TiDb | Product::Cockroach
        )
    );

    // The unique one bites.
    let (id, num) = (server.col("id"), server.col("num"));
    server.exec(&format!("insert into {table} ({id}, {num}) values (1, 7)"));
    server
        .session
        .execute(&StatementSpec::new(format!(
            "insert into {table} ({id}, {num}) values (2, 7)"
        )))
        .expect_err("the unique index refuses a second 7");

    // Everything offered drops by the name it was offered under, and the
    // constraints stay.
    let mut alter = TableAlter::new(parts.clone());
    alter.drop_indexes = offered.keys().cloned().collect();
    server.run(&plan_alter(&alter, server.dialect()).expect("the drops plan"));
    let rows = server.describe("indexes", &table);
    let left = offered_indexes(&rows, &[key.as_str(), fk.as_str()]);
    assert!(
        left.keys().all(|name| !expected.contains_key(name)),
        "{:?}: {left:?}",
        server.product
    );
    assert_eq!(server.primary_key(&table), ["id"]);
    assert!(
        server
            .references(&table)
            .iter()
            .any(|(column, _, _)| column == "pid"),
        "{:?}: the foreign key went with its index",
        server.product
    );
}

// --- Column order ------------------------------------------------------------

on_products!(moves_columns_where_there_is_a_statement_for_it => move_columns:
    mysql MySql,
    mariadb MariaDb,
    tidb TiDb,
    firebird Firebird;
    mariadb_profile MariaDb mariadb_on_mysql,
);

/// `plan_alter`'s column moves, read back as the catalog's column order.
///
/// Four columns go from `id, num, note, grp` to `note, id, grp, num`, which is
/// two moves. On the MySQL family the table is made by hand with what the
/// generator does not model — an `AUTO_INCREMENT` key and a comment — and each
/// moved column is restated from `SHOW CREATE TABLE`'s own clause, as the
/// structure pane does it; both have to survive. Firebird names a position
/// instead, and its table is the generator's.
fn move_columns(server: &Server) {
    let table = server.table("mov");
    let mysql = server.product != Product::Firebird;
    if mysql {
        server.exec(&format!(
            "create table {table} (id int NOT NULL AUTO_INCREMENT, num int, \
             note varchar(10) COMMENT 'kept', grp int, PRIMARY KEY (id))"
        ));
    } else {
        let mut create = TableCreate::new([table.as_str()]);
        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        create.columns.push(ColumnDef::new("num", "integer"));
        create.columns.push(ColumnDef::new("note", "varchar(10)"));
        create.columns.push(ColumnDef::new("grp", "integer"));
        server.run(&plan_create(&create, server.dialect()).expect("the table plans"));
    }

    let clauses = if mysql {
        let ddl = server
            .session
            .describe_ddl(
                server.catalog.as_deref(),
                server.schema.as_deref(),
                &table,
                rudbman_jdbc::DdlSource::Native,
            )
            .unwrap_or_else(|error| panic!("{:?}: SHOW CREATE TABLE: {error}", server.product))
            .ddl;
        let clauses = column_definitions(&ddl);
        assert_eq!(clauses.len(), 4, "{:?}: {ddl}", server.product);
        clauses
    } else {
        Vec::new()
    };
    let column = |name: &str, type_sql: &str| {
        let moved = MovedColumn::new(ColumnDef::new(name, type_sql));
        match clauses.iter().find(|(held, _)| held == name) {
            Some((_, clause)) => moved.with_definition(clause.clone()),
            None => moved,
        }
    };

    let mut alter = TableAlter::new(server.parts(&table));
    alter.order = Some(ColumnOrder {
        current: ["id", "num", "note", "grp"].map(String::from).to_vec(),
        wanted: vec![
            column("note", "varchar(10)"),
            column("id", "integer"),
            column("grp", "integer"),
            column("num", "integer"),
        ],
    });
    let batch = plan_alter(&alter, server.dialect()).expect("the moves plan");
    assert_eq!(batch.len(), 2, "{batch:?}");
    server.run(&batch);
    assert_eq!(
        server.column_names(&table),
        ["note", "id", "grp", "num"],
        "{:?}",
        server.product
    );

    if mysql {
        let rows = server.describe("columns", &table);
        let field = |name: &str, key: &str| {
            rows.iter()
                .find(|row| row.get("name").and_then(serde_json::Value::as_str) == Some(name))
                .and_then(|row| row.get(key).cloned())
        };
        assert_eq!(
            field("id", "auto_increment"),
            Some(serde_json::Value::Bool(true)),
            "{:?}: {rows:?}",
            server.product
        );
        assert_eq!(
            field("note", "remarks"),
            Some(serde_json::Value::String("kept".to_string())),
            "{:?}: {rows:?}",
            server.product
        );
        // And the key still numbers itself.
        server.exec(&format!("insert into {table} (num) values (7)"));
    }
}

on_products!(restates_a_column_with_everything_it_is => restate_whole:
    mysql MySql,
    mariadb MariaDb,
    tidb TiDb;
    mariadb_profile MariaDb mariadb_on_mysql,
);

/// The server's `SHOW CREATE TABLE` clause of each column, by name.
fn server_clauses(server: &Server, table: &str) -> Vec<(String, String)> {
    let ddl = server
        .session
        .describe_ddl(
            server.catalog.as_deref(),
            server.schema.as_deref(),
            table,
            rudbman_jdbc::DdlSource::Native,
        )
        .unwrap_or_else(|error| panic!("{:?}: SHOW CREATE TABLE: {error}", server.product))
        .ddl;
    column_definitions(&ddl)
}

/// A retype and a rename on the MySQL family restate the whole column, and a
/// column read from its own clause keeps everything it is through both: an
/// `AUTO_INCREMENT` key retyped, an `ENUM` with a quoted default and a
/// comment renamed, and a `varchar` with its own character set and collation
/// widened — the edits the structure pane makes, from the clauses it reads.
fn restate_whole(server: &Server) {
    let table = server.table("rst");
    server.exec(&format!(
        "create table {table} (id int NOT NULL AUTO_INCREMENT, \
         kind enum('a','b') NOT NULL DEFAULT 'a' COMMENT 'kind', \
         note varchar(10) CHARACTER SET latin1 COLLATE latin1_bin DEFAULT 'x y' COMMENT 'kept', \
         PRIMARY KEY (id))"
    ));
    let clauses = server_clauses(server, &table);
    let read = |name: &str| {
        let (_, clause) = clauses
            .iter()
            .find(|(held, _)| held == name)
            .unwrap_or_else(|| panic!("{:?}: no clause for {name}: {clauses:?}", server.product));
        column_clause(clause)
            .unwrap_or_else(|| panic!("{:?}: unreadable {clause}", server.product))
            .def()
    };

    let mut alter = TableAlter::new(server.parts(&table));
    let id = read("id");
    alter.changes.push(ColumnChange {
        to: ColumnDef {
            type_sql: "bigint".to_string(),
            ..id.clone()
        },
        from: id,
    });
    let kind = read("kind");
    assert!(
        kind.type_sql.contains("'b'"),
        "{:?}: {kind:?}",
        server.product
    );
    alter.changes.push(ColumnChange {
        to: ColumnDef {
            name: "category".to_string(),
            ..kind.clone()
        },
        from: kind,
    });
    let note = read("note");
    assert!(
        note.type_sql.contains("latin1"),
        "{:?}: {note:?}",
        server.product
    );
    alter.changes.push(ColumnChange {
        to: ColumnDef {
            type_sql: note.type_sql.replace("varchar(10)", "varchar(20)"),
            ..note.clone()
        },
        from: note,
    });
    server.run(&plan_alter(&alter, server.dialect()).expect("the changes plan"));

    let after = server_clauses(server, &table);
    let clause = |name: &str| {
        after
            .iter()
            .find(|(held, _)| held == name)
            .map(|(_, clause)| clause.to_lowercase())
            .unwrap_or_else(|| panic!("{:?}: no {name} after: {after:?}", server.product))
    };
    for (name, kept) in [
        ("id", &["bigint", "auto_increment"][..]),
        (
            "category",
            &["enum('a','b')", "default 'a'", "comment 'kind'"][..],
        ),
        (
            "note",
            &[
                "varchar(20)",
                "latin1_bin",
                "default 'x y'",
                "comment 'kept'",
            ][..],
        ),
    ] {
        let text = clause(name);
        for part in kept {
            assert!(
                text.contains(part),
                "{:?}: {name} lost {part}: {text}",
                server.product
            );
        }
    }
    // And the key still numbers itself.
    server.exec(&format!("insert into {table} (note) values ('z')"));
}

on_every_product!(takes_every_referential_action_it_offers => referential_actions_taken);

/// Every `ON DELETE` and `ON UPDATE` action the generator's table says a
/// product takes, sent to that product: a foreign key made with it, read back
/// through `imported_keys` as that action, and dropped again.
///
/// Read back up to the one ambiguity JDBC has, which is not this file's to
/// settle: several drivers report `NO ACTION` as `importedKeyRestrict`, and
/// a product's `RESTRICT` as `NO ACTION`, so the two are taken as one.
fn referential_actions_taken(server: &Server) {
    let parent = server.table("rap");
    let child = server.table("rac");
    for (table, extra) in [(&parent, None), (&child, Some("pid"))] {
        let mut create = TableCreate::new(server.parts(table));
        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        if let Some(column) = extra {
            create.columns.push(ColumnDef::new(column, "integer"));
        }
        create
            .constraints
            .push(TableConstraint::primary_key(["id"]));
        server.run(&plan_create(&create, server.dialect()).expect("the table plans"));
    }

    let refuses = |action: ReferentialAction| {
        matches!(
            action,
            ReferentialAction::NoAction | ReferentialAction::Restrict
        )
    };
    let taken = referential_actions(server.dialect());
    for (event, actions) in [("d", taken.on_delete), ("u", taken.on_update)] {
        for (at, action) in actions.iter().enumerate() {
            let name = server.constraint(&child, &format!("_{event}{at}"));
            let (delete, update) = match event {
                "d" => (Some(*action), None),
                _ => (None, Some(*action)),
            };
            let mut alter = TableAlter::new(server.parts(&child));
            alter.add_constraints.push(
                TableConstraint::foreign_key_to(["pid"], server.parts(&parent), ["id"])
                    .with_name(name.clone())
                    .with_actions(delete, update),
            );
            let batch = plan_alter(&alter, server.dialect()).expect("the reference plans");
            server
                .session
                .execute(&StatementSpec::new(batch[0].clone()))
                .unwrap_or_else(|error| {
                    panic!("{:?} refused {}: {error}", server.product, batch[0])
                });

            let rows = server.describe("imported_keys", &child);
            let row = rows
                .iter()
                .find(|row| row.get("fk_name").and_then(serde_json::Value::as_str) == Some(&name))
                .unwrap_or_else(|| panic!("{:?}: no {name} in {rows:?}", server.product));
            let rule = match event {
                "d" => "delete_rule",
                _ => "update_rule",
            };
            let read = row
                .get(rule)
                .and_then(serde_json::Value::as_i64)
                .and_then(ReferentialAction::from_jdbc)
                .unwrap_or_else(|| panic!("{:?}: no {rule} in {row:?}", server.product));
            assert!(
                read == *action || (refuses(read) && refuses(*action)),
                "{:?}: {} read back as {read:?}",
                server.product,
                batch[0]
            );

            let mut alter = TableAlter::new(server.parts(&child));
            alter.drop_constraints.push(ConstraintDrop {
                kind: ConstraintKind::ForeignKey,
                name,
            });
            server.run(&plan_alter(&alter, server.dialect()).expect("the drop plans"));
        }
    }
}

// --- ALTER TABLE ... ADD CONSTRAINT ------------------------------------------

on_every_product!(adds_a_key_and_a_reference_to_a_table_that_exists => add_constraints);

/// `plan_alter`'s constraint adds, read back out of the catalog: the clause
/// `plan_create` writes, after an `ALTER TABLE t ADD`.
///
/// The parent's key is over a column the same batch makes `NOT NULL`, which
/// is the order the generator promises — every column statement first — and
/// on Db2 the one that needs the `REORG` in between, since the nullability
/// change leaves the table in reorg pending and the key's index would be
/// refused there. The child's reference is unnamed and over a column the same
/// batch adds.
fn add_constraints(server: &Server) {
    let parent = server.table("addp");
    let child = server.table("addc");
    let (parent_pk, parent_uq) = (
        server.constraint(&parent, "_pk"),
        server.constraint(&parent, "_uq"),
    );

    let mut create = TableCreate::new([parent.as_str()]);
    create.columns.push(ColumnDef::new("id", "integer"));
    create
        .columns
        .push(ColumnDef::new("code", "varchar(10)").with_not_null(true));
    server.run(&plan_create(&create, server.dialect()).expect("the parent plans"));
    let mut create = TableCreate::new([child.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    server.run(&plan_create(&create, server.dialect()).expect("the child plans"));

    let mut alter = TableAlter::new([parent.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("id", "integer"),
        to: ColumnDef::new("id", "integer").with_not_null(true),
    });
    alter
        .add_constraints
        .push(TableConstraint::primary_key(["id"]).with_name(parent_pk.clone()));
    alter
        .add_constraints
        .push(TableConstraint::unique(["code"]).with_name(parent_uq.clone()));
    server.run(&plan_alter(&alter, server.dialect()).expect("the parent's keys plan"));

    let mut alter = TableAlter::new([child.as_str()]);
    alter.adds.push(ColumnDef::new("parent_id", "integer"));
    alter.add_constraints.push(TableConstraint::foreign_key_to(
        ["parent_id"],
        [parent.as_str()],
        ["id"],
    ));
    server.run(&plan_alter(&alter, server.dialect()).expect("the reference plans"));

    assert_eq!(
        server.columns(&parent)[0].nullable,
        Some(false),
        "id is NOT NULL"
    );
    assert_eq!(server.primary_key(&parent), ["id"]);
    let named = server.primary_key_name(&parent);
    match server.product {
        // A primary key is always `PRIMARY` there, whatever it was asked to be
        // called; see `create_with_constraints`.
        Product::MySql | Product::MariaDb | Product::TiDb => {
            assert_eq!(named.as_deref(), Some("PRIMARY"));
        }
        _ => assert_eq!(named.as_deref(), Some(parent_pk.as_str())),
    }
    assert!(
        server.has_unique_index(&parent, &parent_uq),
        "no unique index for the UNIQUE constraint: {:?}",
        server.describe("indexes", &parent)
    );
    assert_eq!(
        server.references(&child),
        [("parent_id".to_string(), parent.clone(), "id".to_string())],
        "{:?}",
        server.product
    );

    // And they bite.
    let (id, code, parent_id) = (
        server.col("id"),
        server.col("code"),
        server.col("parent_id"),
    );
    server.exec(&format!(
        "insert into {parent} ({id}, {code}) values (1, 'a')"
    ));
    server
        .session
        .execute(&StatementSpec::new(format!(
            "insert into {parent} ({id}, {code}) values (2, 'a')"
        )))
        .expect_err("the unique constraint refuses a second 'a'");
    server.exec(&format!(
        "insert into {child} ({id}, {parent_id}) values (1, 1)"
    ));
    server
        .session
        .execute(&StatementSpec::new(format!(
            "insert into {child} ({id}, {parent_id}) values (2, 999)"
        )))
        .expect_err("the foreign key refuses a parent that is not there");
}

on_every_product!(adds_drops_and_renames_a_column => add_drop_rename);

/// One batch that adds, renames and drops, in the order §7.10 fixes.
fn add_drop_rename(server: &Server) {
    let t = server.table("cols");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("gone", "varchar(10)"));
    create.columns.push(ColumnDef::new("old_name", "integer"));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut alter = TableAlter::new([t.as_str()]);
    alter.adds.push(
        ColumnDef::new("added", "varchar(20)")
            .with_not_null(true)
            .with_default("'z'"),
    );
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("old_name", "integer"),
        to: ColumnDef::new("new_name", "integer"),
    });
    alter.drops.push("gone".to_string());
    let batch = plan_alter(&alter, server.dialect()).expect("plans");

    // The spellings §7.10 claims, before they are sent. The add comes first,
    // the drop last, and the rename in between names the column the way the
    // catalog still holds it.
    let expected = match server.product {
        Product::Postgres | Product::Cockroach => vec![
            format!("ALTER TABLE {t} ADD COLUMN added varchar(20) NOT NULL DEFAULT 'z'"),
            format!("ALTER TABLE {t} RENAME COLUMN old_name TO new_name"),
            format!("ALTER TABLE {t} DROP COLUMN gone"),
        ],
        // Bare `ADD` and `DROP`, the default ahead of `NOT NULL`, and a
        // rename that is `ALTER COLUMN a TO b`: Firebird takes no other
        // spelling of any of the three. Quoted, because it folds up.
        Product::Firebird => vec![
            format!(r#"ALTER TABLE {t} ADD "added" varchar(20) DEFAULT 'z' NOT NULL"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "old_name" TO "new_name""#),
            format!(r#"ALTER TABLE {t} DROP "gone""#),
        ],
        // `CHANGE COLUMN old new <definition>`, the form that works before
        // MySQL 8.0 as well as after — which is why it restates the type.
        Product::MySql | Product::MariaDb | Product::TiDb => vec![
            format!("ALTER TABLE {t} ADD COLUMN added varchar(20) NOT NULL DEFAULT 'z'"),
            format!("ALTER TABLE {t} CHANGE COLUMN old_name new_name integer"),
            format!("ALTER TABLE {t} DROP COLUMN gone"),
        ],
        // A bare `ADD`, and a rename that is not `ALTER TABLE` at all: SQL
        // Server's is a stored procedure taking the old column qualified by its
        // table and the new one bare, as a name rather than an identifier.
        Product::MsSql => vec![
            format!("ALTER TABLE {t} ADD added varchar(20) NOT NULL DEFAULT 'z'"),
            format!("EXEC sp_rename '{t}.old_name', 'new_name', 'COLUMN'"),
            format!("ALTER TABLE {t} DROP COLUMN gone"),
        ],
        // A bare `ADD` too, with the default ahead of `NOT NULL` — Oracle's
        // grammar puts it in the datatype clause — and every column quoted,
        // because a lower-case name reaching this server unquoted would be
        // stored shouted.
        Product::Oracle => vec![
            format!(r#"ALTER TABLE {t} ADD "added" varchar(20) DEFAULT 'z' NOT NULL"#),
            format!(r#"ALTER TABLE {t} RENAME COLUMN "old_name" TO "new_name""#),
            format!(r#"ALTER TABLE {t} DROP COLUMN "gone""#),
        ],
        // Db2 folds up as Oracle does, so every column is quoted, but it takes
        // the standard `ADD COLUMN` and the default in either place. The drop
        // leaves the table in reorg pending, and the batch says so.
        Product::Db2 => vec![
            format!(r#"ALTER TABLE {t} ADD COLUMN "added" varchar(20) NOT NULL DEFAULT 'z'"#),
            format!(r#"ALTER TABLE {t} RENAME COLUMN "old_name" TO "new_name""#),
            format!(r#"ALTER TABLE {t} DROP COLUMN "gone""#),
            format!("CALL SYSPROC.ADMIN_CMD('REORG TABLE {t}')"),
        ],
    };
    assert_eq!(batch, expected, "{:?}", server.product);
    server.run(&batch);

    assert_eq!(
        server.column_names(&t),
        ["id", "new_name", "added"],
        "{:?}: the dropped column is gone, the renamed one kept its place, and \
         the added one went to the end however it was written",
        server.product
    );
    let added = server.column(&t, "added");
    assert_eq!(added.nullable, Some(false));
    assert!(added.defaults_to("z"), "{added:?}");
}

// --- type, nullability and default -----------------------------------------

on_products!(changes_a_type_a_nullability_and_a_default => attribute_changes:
    postgres Postgres,
    mysql MySql,
    mariadb MariaDb,
    oracle Oracle,
    db2 Db2,
    tidb TiDb,
    cockroach Cockroach,
    firebird Firebird,
);

/// Every attribute change the generator can write, in one batch: nullability
/// both ways, a default set and a default dropped, and a type retyped.
///
/// SQL Server is not here, and cannot be: `plan_alter` refuses a default change
/// for it outright, so the batch below has no SQL Server form. What that
/// product does with the changes it *can* express is
/// [`mssql_changes_a_type_and_a_nullability_in_one_clause`], and the refusal
/// itself is [`mssql_refuses_to_change_a_default`].
fn attribute_changes(server: &Server) {
    let (wider, wider_catalog) = server.product.widened();
    let t = server.table("attrs");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("to_not_null", "integer"));
    create
        .columns
        .push(ColumnDef::new("to_nullable", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("gains_default", "varchar(10)"));
    create.columns.push(
        ColumnDef::new("loses_default", "integer")
            .with_not_null(true)
            .with_default("1"),
    );
    create.columns.push(ColumnDef::new("widens", "integer"));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut alter = TableAlter::new([t.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("to_not_null", "integer"),
        to: ColumnDef::new("to_not_null", "integer").with_not_null(true),
    });
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("to_nullable", "integer").with_not_null(true),
        to: ColumnDef::new("to_nullable", "integer"),
    });
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("gains_default", "varchar(10)"),
        to: ColumnDef::new("gains_default", "varchar(10)").with_default("'d'"),
    });
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("loses_default", "integer")
            .with_not_null(true)
            .with_default("1"),
        to: ColumnDef::new("loses_default", "integer").with_not_null(true),
    });
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("widens", "integer"),
        to: ColumnDef::new("widens", wider),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");

    let expected = match server.product {
        // The standard family: an independent clause per attribute.
        Product::Postgres | Product::Cockroach => vec![
            format!("ALTER TABLE {t} ALTER COLUMN to_not_null SET NOT NULL"),
            format!("ALTER TABLE {t} ALTER COLUMN to_nullable DROP NOT NULL"),
            format!("ALTER TABLE {t} ALTER COLUMN gains_default SET DEFAULT 'd'"),
            format!("ALTER TABLE {t} ALTER COLUMN loses_default DROP DEFAULT"),
            format!("ALTER TABLE {t} ALTER COLUMN widens SET DATA TYPE {wider}"),
        ],
        // MySQL restates — except for a default on its own, which `ALTER
        // COLUMN` changes as metadata where `MODIFY` would rewrite the table.
        // Both spellings are sent here, which is the point of listing them.
        Product::MySql | Product::MariaDb | Product::TiDb => vec![
            format!("ALTER TABLE {t} MODIFY COLUMN to_not_null integer NOT NULL"),
            format!("ALTER TABLE {t} MODIFY COLUMN to_nullable integer"),
            format!("ALTER TABLE {t} ALTER COLUMN gains_default SET DEFAULT 'd'"),
            format!("ALTER TABLE {t} ALTER COLUMN loses_default DROP DEFAULT"),
            format!("ALTER TABLE {t} MODIFY COLUMN widens {wider}"),
        ],
        // Oracle names only what changed, inside one `MODIFY (...)`. Restating
        // an attribute that did not change is not redundant there but an error:
        // `NOT NULL` on a column that already has it is ORA-01442. And a
        // default is removed by being set to `DEFAULT NULL`, which is the one
        // spelling in this table that reads like the opposite of what it does.
        Product::Oracle => vec![
            format!(r#"ALTER TABLE {t} MODIFY ("to_not_null" NOT NULL)"#),
            format!(r#"ALTER TABLE {t} MODIFY ("to_nullable" NULL)"#),
            format!(r#"ALTER TABLE {t} MODIFY ("gains_default" DEFAULT 'd')"#),
            format!(r#"ALTER TABLE {t} MODIFY ("loses_default" DEFAULT NULL)"#),
            format!(r#"ALTER TABLE {t} MODIFY ("widens" {wider})"#),
        ],
        // The standard clauses, quoted because Db2 folds up, and the `REORG`
        // that three of the five changes leave the table waiting for.
        Product::Db2 => vec![
            format!(r#"ALTER TABLE {t} ALTER COLUMN "to_not_null" SET NOT NULL"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "to_nullable" DROP NOT NULL"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "gains_default" SET DEFAULT 'd'"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "loses_default" DROP DEFAULT"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "widens" SET DATA TYPE {wider}"#),
            format!("CALL SYSPROC.ADMIN_CMD('REORG TABLE {t}')"),
        ],
        // The standard clauses but the type's, which is a bare `TYPE`.
        Product::Firebird => vec![
            format!(r#"ALTER TABLE {t} ALTER COLUMN "to_not_null" SET NOT NULL"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "to_nullable" DROP NOT NULL"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "gains_default" SET DEFAULT 'd'"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "loses_default" DROP DEFAULT"#),
            format!(r#"ALTER TABLE {t} ALTER COLUMN "widens" TYPE {wider}"#),
        ],
        Product::MsSql => unreachable!("SQL Server cannot express half of this batch"),
    };
    assert_eq!(batch, expected, "{:?}", server.product);
    server.run(&batch);

    assert_eq!(
        server.column(&t, "to_not_null").nullable,
        Some(false),
        "{:?}",
        server.product
    );
    assert_eq!(
        server.column(&t, "to_nullable").nullable,
        Some(true),
        "{:?}",
        server.product
    );
    let gains = server.column(&t, "gains_default");
    assert!(gains.defaults_to("d"), "{gains:?}");
    let loses = server.column(&t, "loses_default");
    assert!(
        loses.has_no_default(),
        "the default was dropped, not set to something: {loses:?}"
    );
    assert_eq!(server.column(&t, "widens").type_name, wider_catalog);
}

// --- Db2, whose ALTER leaves work behind ----------------------------------

/// A changed type and a changed nullability leave a Db2 table in *reorg
/// pending*, and the `REORG` the generator ends the batch with is what clears
/// it.
///
/// Both halves are sent, the batch without its last statement first: the
/// catalog already shows the new column, reads still work, and an `INSERT` is
/// refused with SQLSTATE 57007 — SQL0668N reason code 7. Then the `REORG`, and
/// the same `INSERT` goes through. The second table carries a name only a
/// quoted identifier can hold, because the `REORG` names its table inside a
/// string literal handed to `SYSPROC.ADMIN_CMD`, and the quotes have to survive
/// the trip.
#[test]
fn db2_reorganizes_after_a_change_that_leaves_the_table_pending() {
    let server = server!(Product::Db2);
    let t = server.table("reorg");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("qty", "integer"));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));
    let (id, qty) = (server.col("id"), server.col("qty"));
    server.exec(&format!("insert into {t} ({id}, {qty}) values (1, 1)"));

    let mut alter = TableAlter::new([t.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("qty", "integer"),
        to: ColumnDef::new("qty", "bigint").with_not_null(true),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    let (reorg, changes) = batch.split_last().expect("a batch");
    assert_eq!(reorg, &format!("CALL SYSPROC.ADMIN_CMD('REORG TABLE {t}')"));

    server.run(changes);
    let qty_column = server.column(&t, "qty");
    assert_eq!(qty_column.type_name, "bigint");
    assert_eq!(qty_column.nullable, Some(false));
    let insert = format!("insert into {t} ({id}, {qty}) values (2, 2)");
    let refused = server
        .session
        .execute(&StatementSpec::new(insert.clone()))
        .expect_err("a table in reorg pending refuses a write");
    assert!(refused.to_string().contains("57007"), "{refused}");
    assert_eq!(
        scalar(&server.session, &format!("select count(*) from {t}")),
        "1",
        "and still answers a read"
    );

    server.run(std::slice::from_ref(reorg));
    server.exec(&insert);
    assert_eq!(
        scalar(&server.session, &format!("select count(*) from {t}")),
        "2"
    );

    // A lower-case name, qualified by the schema: quoted inside the literal.
    let lower = server.fresh("reorg").to_lowercase();
    server.also_drop(&format!("\"{lower}\""));
    let schema = server.schema.clone().expect("Db2 reports a schema");
    let mut create = TableCreate::new([schema.as_str(), lower.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("gone", "integer"));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));
    let mut alter = TableAlter::new([schema.as_str(), lower.as_str()]);
    alter.drops.push("gone".to_string());
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    assert_eq!(
        batch.last().map(String::as_str),
        Some(format!("CALL SYSPROC.ADMIN_CMD('REORG TABLE {schema}.\"{lower}\"')").as_str())
    );
    server.run(&batch);
    server.exec(&format!(
        r#"insert into {schema}."{lower}" ("id") values (1)"#
    ));
}

/// A change that only touches the catalog — an added column, a default, a
/// rename — ends with no `REORG`: Db2 takes it without rewriting a row, and a
/// `REORG` of a large table is not free.
#[test]
fn db2_needs_no_reorg_for_a_catalog_only_change() {
    let server = server!(Product::Db2);
    let t = server.table("noreorg");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("note", "varchar(10)").with_default("'a'"));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut alter = TableAlter::new([t.as_str()]);
    alter
        .adds
        .push(ColumnDef::new("added", "integer").with_default("0"));
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("note", "varchar(10)").with_default("'a'"),
        to: ColumnDef::new("remark", "varchar(10)").with_default("'b'"),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    assert!(
        batch.iter().all(|sql| !sql.contains("ADMIN_CMD")),
        "{batch:#?}"
    );
    server.run(&batch);
    server.exec(&format!(
        "insert into {t} ({}) values (1)",
        server.col("id")
    ));
    assert_eq!(
        server.column_names(&t),
        ["id", "remark", "added"],
        "a rename keeps its place and an add goes to the end"
    );
}

/// The page clause the grid and the query pane append on Db2, against a real
/// server: `OFFSET … ROWS FETCH FIRST … ROWS ONLY` after an `ORDER BY`.
#[test]
fn db2_reads_a_page_with_offset_and_fetch_first() {
    let server = server!(Product::Db2);
    let t = metadata_fixture(&server, "page");
    let (id, note) = (server.col("id"), server.col("note"));
    for n in 1..=5 {
        server.exec(&format!(
            "insert into {t} ({id}, {note}) values ({n}, 'n{n}')"
        ));
    }
    let clause = server.dialect().page_clause(2, 2).expect("Db2 pages");
    let page = fetch(
        &server.session,
        &format!("select {id}, {note} from {t} order by {id} {clause}"),
    );
    assert_eq!(page.rows(), 2);
    assert_eq!(text(&page, 0, 0).as_deref(), Some("3"));
    assert_eq!(text(&page, 1, 1).as_deref(), Some("n4"));
}

/// A grid row with every cell left unset: Db2 has no `DEFAULT VALUES`, and one
/// column set to `DEFAULT` is the row of defaults it does take.
#[test]
fn db2_inserts_a_row_of_nothing_but_defaults() {
    let server = server!(Product::Db2);
    let t = server.table("defaults");
    server.exec(&format!(
        "create table {t} (id int not null generated always as identity primary key, \
         note varchar(10) default 'x', qty int)"
    ));
    let mut edits = TableEdits::new([t.as_str()], ["ID", "NOTE", "QTY"]).with_key([0]);
    edits.inserts.push(vec![
        InsertCell::Unset,
        InsertCell::Unset,
        InsertCell::Unset,
    ]);
    let batch = plan_edits(&edits, server.dialect()).expect("plans");
    assert_eq!(
        batch[0].sql,
        format!("INSERT INTO {t} (ID) VALUES (DEFAULT)")
    );
    assert!(batch[0].values.is_empty());
    server.exec(&batch[0].sql);
    let row = fetch(&server.session, &format!("select id, note, qty from {t}"));
    assert_eq!(row.rows(), 1);
    assert_eq!(text(&row, 0, 0).as_deref(), Some("1"));
    assert_eq!(text(&row, 0, 1).as_deref(), Some("x"));
    assert_eq!(text(&row, 0, 2), None);
}

/// A refused statement says what was wrong in words, not only in codes.
///
/// IBM's JCC answers `getMessage` with `SQLCODE=-204, SQLSTATE=42704,
/// SQLERRMC=...` and nothing a person reads, unless the connection asks it to
/// fetch the server's own text; the bridge asks on every JCC session that has
/// not said otherwise.
#[test]
fn db2_errors_carry_the_servers_own_message() {
    let server = server!(Product::Db2);
    let error = server
        .session
        .execute(&StatementSpec::new("select * from rb_no_such_table"))
        .expect_err("there is no such table");
    let text = error.to_string();
    assert!(text.contains("42704"), "{text}");
    assert!(text.contains("is an undefined name"), "{text}");
}

/// A transfer into a Db2 table in upsert mode: the bridge's `MERGE` over a
/// one-row `VALUES` of bind parameters, which was written from Db2's manual
/// and had never met a server. Row 1 is updated, row 2 inserted, and row 9,
/// which the source says nothing about, is left alone.
#[test]
fn db2_upserts_through_a_merge() {
    let server = server!(Product::Db2);
    let url = std::env::var(Product::Db2.url_var()).expect("the server is up");
    let target = connect(Product::Db2, &url);
    let (source_table, target_table) = (server.table("upsrc"), server.table("updst"));
    for table in [&source_table, &target_table] {
        server.exec(&format!(
            "create table {table} (id int not null primary key, note varchar(20), \
             amount decimal(10, 2), day date)"
        ));
    }
    server.exec(&format!(
        "insert into {source_table} values (1, 'updated', 1.50, '2026-10-28'), \
         (2, 'inserted', null, null)"
    ));
    server.exec(&format!(
        "insert into {target_table} values (1, 'old', 9.99, '2000-01-01'), \
         (9, 'untouched', 0, null)"
    ));

    let schema = server.schema.clone().expect("Db2 reports a schema");
    let mut job = server
        .session
        .start_transfer(
            &TransferSpec::new(
                format!("select id, note, amount, day from {source_table}"),
                target.handle(),
                ObjectRef::new(target_table.clone()).with_schema(schema),
            )
            .with_mode(TransferMode::Upsert),
        )
        .expect("Db2 has a MERGE and the target has a primary key");
    let end = (0..1200)
        .find_map(|_| {
            let progress = job.poll().expect("the job answers a poll");
            if progress.is_terminal() {
                return Some(progress);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            None
        })
        .expect("the job reaches a terminal state");
    assert_eq!(end.state, JobState::Done, "{end:?}");
    assert_eq!((end.rows_done, end.rows_skipped), (2, 0), "{end:?}");

    let rows = fetch(
        &server.session,
        &format!("select id, note, amount, day from {target_table} order by id"),
    );
    let row = |n: usize| (0..4).map(|c| text(&rows, n, c)).collect::<Vec<_>>();
    assert_eq!(rows.rows(), 3);
    assert_eq!(row(0)[..2], [Some("1".into()), Some("updated".into())]);
    assert!(
        row(0)[2]
            .as_deref()
            .is_some_and(|amount| amount.contains("1.5")),
        "{:?}",
        row(0)
    );
    assert_eq!(row(1)[..2], [Some("2".into()), Some("inserted".into())]);
    assert_eq!(row(1)[2..], [None, None]);
    assert_eq!(row(2)[..2], [Some("9".into()), Some("untouched".into())]);
}

// --- SQL Server, whose defaults are constraints ----------------------------

#[test]
fn mssql_changes_a_type_and_a_nullability_in_one_clause() {
    let server = server!(Product::MsSql);
    let (wider, wider_catalog) = Product::MsSql.widened();

    let t = server.table("attrs");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("to_not_null", "integer"));
    create
        .columns
        .push(ColumnDef::new("to_nullable", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("widens", "integer").with_not_null(true));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut alter = TableAlter::new([t.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("to_not_null", "integer"),
        to: ColumnDef::new("to_not_null", "integer").with_not_null(true),
    });
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("to_nullable", "integer").with_not_null(true),
        to: ColumnDef::new("to_nullable", "integer"),
    });
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("widens", "integer").with_not_null(true),
        to: ColumnDef::new("widens", wider).with_not_null(true),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");

    // The type is restated on the two statements that only changed a
    // nullability, and the nullability on the one that only changed a type.
    // Neither is padding: `ALTER COLUMN` takes a whole datatype clause, and
    // leaving the nullability out of it does not mean "as before" but "NULL".
    assert_eq!(
        batch,
        [
            format!("ALTER TABLE {t} ALTER COLUMN to_not_null integer NOT NULL"),
            format!("ALTER TABLE {t} ALTER COLUMN to_nullable integer NULL"),
            format!("ALTER TABLE {t} ALTER COLUMN widens {wider} NOT NULL"),
        ]
    );
    server.run(&batch);

    assert_eq!(server.column(&t, "to_not_null").nullable, Some(false));
    assert_eq!(server.column(&t, "to_nullable").nullable, Some(true));
    let widens = server.column(&t, "widens");
    assert_eq!(widens.type_name, wider_catalog);
    assert_eq!(
        widens.nullable,
        Some(false),
        "the restated NOT NULL survived the retype: {widens:?}"
    );

    // And the trap, sent by hand: the same statement with the nullability left
    // out. SQL Server accepts it and makes the column nullable, which is why
    // the generator writes that clause on every `ALTER COLUMN` it produces.
    server.exec(&format!("ALTER TABLE {t} ALTER COLUMN widens {wider}"));
    let widens = server.column(&t, "widens");
    assert_eq!(
        widens.nullable,
        Some(true),
        "SQL Server reset the column to nullable, exactly as §7.10 warns: {widens:?}"
    );
}

#[test]
fn mssql_refuses_to_change_a_default() {
    let server = server!(Product::MsSql);

    // Nothing is created: the refusal happens in the generator, before a
    // statement exists to send. What the server is here for is the other half —
    // that a default *can* be written by a `CREATE`, so what is being refused
    // is changing one rather than having one.
    let t = server.table("nodefault");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(
        ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("1"),
    );
    server.run(&plan_create(&create, server.dialect()).expect("plans"));
    let qty = server.column(&t, "qty");
    assert!(qty.defaults_to("1"), "the CREATE's default took: {qty:?}");

    let mut alter = TableAlter::new([t.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("1"),
        to: ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("2"),
    });
    let error = plan_alter(&alter, server.dialect())
        .expect_err("the generator refuses rather than writing something the server would take");
    let message = error.to_string();
    assert!(message.contains("SQL Server"), "{message}");
    assert!(
        message.contains("qty"),
        "the refusal names the column it is about: {message}"
    );

    // The reason, which is what makes this a refusal rather than a gap: the
    // default is a constraint of its own, under a name the server invented and
    // `getColumns` never reports, so changing one is a drop and an add of
    // something the pane cannot name. The catalog is asked here so the shape
    // of that name is on the record.
    let invented = scalar(
        &server.session,
        &format!(
            "select name from sys.default_constraints \
             where parent_object_id = object_id('{t}')"
        ),
    );
    assert!(
        invented.starts_with("DF__"),
        "SQL Server named the default constraint {invented}"
    );
    assert_eq!(
        qty.default.as_deref(),
        Some("((1))"),
        "and `getColumns` reports the expression, never that name"
    );
}

// --- the claim §7.10 leans on hardest --------------------------------------

#[test]
fn mysql_modify_column_restates_the_whole_definition() {
    let server = server!(Product::MySql);
    modify_column_restates(&server);
}

#[test]
fn mariadb_modify_column_restates_the_whole_definition() {
    // The claim §7.10 makes is about a grammar, and MariaDB speaks it. Whether
    // it also shares the *behavior* the grammar's restating exists to guard
    // against — the silent loss of a `NOT NULL` — is not something a shared
    // dialect can promise, so the counterfactual half of this test is run
    // against MariaDB too rather than assumed from MySQL.
    let server = server!(Product::MariaDb);
    modify_column_restates(&server);
}

fn modify_column_restates(server: &Server) {
    // Two tables of identical shape. The first gets the statement the
    // generator writes; the second gets the statement a generator that only
    // named the new type would have written. The pair is the test: one of them
    // proves the rule is kept, and the other proves the rule is needed.
    let kept = server.table("restate_kept");
    let lost = server.table("restate_lost");
    for table in [&kept, &lost] {
        let mut create = TableCreate::new([table.as_str()]);
        create
            .columns
            .push(ColumnDef::new("id", "integer").with_not_null(true));
        create.columns.push(
            ColumnDef::new("qty", "integer")
                .with_not_null(true)
                .with_default("7"),
        );
        server.run(&plan_create(&create, server.dialect()).expect("plans"));
    }

    // Only the type changes. Nothing in the diff mentions nullability or the
    // default.
    let mut alter = TableAlter::new([kept.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("7"),
        to: ColumnDef::new("qty", WIDER_INT)
            .with_not_null(true)
            .with_default("7"),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    assert_eq!(
        batch,
        [format!(
            "ALTER TABLE {kept} MODIFY COLUMN qty bigint NOT NULL DEFAULT 7"
        )],
        "the whole definition, restated, from a diff whose only difference is \
         the type"
    );
    server.run(&batch);

    let qty = server.column(&kept, "qty");
    assert_eq!(qty.type_name, "bigint", "{qty:?}");
    assert_eq!(
        qty.nullable,
        Some(false),
        "the restated NOT NULL survived the retype: {qty:?}"
    );
    assert!(
        qty.defaults_to("7"),
        "the restated default survived the retype: {qty:?}"
    );

    // And now the counterfactual, sent by hand: exactly what MySQL does with a
    // `MODIFY COLUMN` that names only the type. It is accepted — there is no
    // error to notice — and it silently takes both attributes away.
    server.exec(&format!("ALTER TABLE {lost} MODIFY COLUMN qty bigint"));
    let qty = server.column(&lost, "qty");
    assert_eq!(qty.type_name, "bigint");
    assert_eq!(
        qty.nullable,
        Some(true),
        "{:?} dropped the NOT NULL, exactly as §7.10 warns: {qty:?}",
        server.product
    );
    // "Without a word" is the point; the two servers do not even report the
    // absence the same way. MySQL answers `COLUMN_DEF` as NULL and MariaDB
    // answers the text `NULL`, which is that server's way of writing the
    // implicit default a nullable column gets — the same fact, spelled.
    assert!(
        qty.has_no_default(),
        "and the default with it, without a word: {qty:?}"
    );
}

#[test]
fn postgres_set_data_type_leaves_nullability_and_default_alone() {
    let server = server!(Product::Postgres);

    let t = server.table("independent");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(
        ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("7"),
    );
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut alter = TableAlter::new([t.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("7"),
        to: ColumnDef::new("qty", WIDER_INT)
            .with_not_null(true)
            .with_default("7"),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    // The mirror of MySQL's restating: one clause, naming one attribute, and
    // nothing said about the other two.
    assert_eq!(
        batch,
        [format!(
            "ALTER TABLE {t} ALTER COLUMN qty SET DATA TYPE bigint"
        )]
    );
    server.run(&batch);

    let qty = server.column(&t, "qty");
    assert_eq!(qty.type_name, "int8", "{qty:?}");
    assert_eq!(
        qty.nullable,
        Some(false),
        "PostgreSQL left the NOT NULL where it was: {qty:?}"
    );
    assert!(qty.defaults_to("7"), "and the default: {qty:?}");
}

/// A column default no longer costs Oracle its `describe columns`.
///
/// `DescribeRequest::new("columns")` used to answer ORA-17027, *stream has
/// already been closed*, for any Oracle table carrying a column default — which
/// is to say for most real Oracle tables, and for every table the structure
/// pane would create with one. Nothing about DDL was involved: the two-column
/// table this test makes by hand was enough to provoke it.
///
/// The fault was `Describe.columns` in `bridge/src/main/java`, which read
/// `getColumns`' fields out of order: `IS_NULLABLE` is column 18 of that result
/// set and was fetched ahead of `REMARKS` (12) and `COLUMN_DEF` (13). Oracle
/// hands back `COLUMN_DEF` as a `LONG`, and a `LONG` is a stream the driver
/// closes the moment a column to its right is read, so the later reach for the
/// default found nothing left to read. The bridge now takes every metadata
/// result set in column order, the rule JDBC has always asked of callers.
///
/// So the assertion is the ordinary one: the default the `CREATE` wrote comes
/// back through the ordinary path.
#[test]
fn oracle_describe_columns_survives_a_column_default() {
    let server = server!(Product::Oracle);

    let t = server.table("longdef");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .columns
        .push(ColumnDef::new("qty", "integer").with_default("7"));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let request = DescribeRequest::new("columns")
        .with_table(&t)
        .with_schema(server.schema.clone().expect("Oracle reports a schema"));
    let items = server
        .session
        .describe(&request)
        .unwrap_or_else(|error| panic!("describe columns of {t}: {error}"))
        .items;

    assert_eq!(items.len(), 2);
    let default = items[1]
        .get("default")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_else(|| panic!("the default is there to read: {:?}", items[1]));
    // Oracle keeps `data_default` as the source text of the expression, newline
    // and all, and streams it back the same way. The text either side is what
    // the CREATE wrote.
    assert_eq!(
        default.trim(),
        "7",
        "the default the CREATE wrote, read back through JDBC"
    );
}

#[test]
fn oracle_modify_names_only_what_changed_because_restating_is_an_error() {
    let server = server!(Product::Oracle);

    let t = server.table("only_changed");
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(
        ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("7"),
    );
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    // Only the type changes, so only the type is named — and unlike MySQL's
    // restating, that is not a choice between two working spellings.
    let mut alter = TableAlter::new([t.as_str()]);
    alter.changes.push(ColumnChange {
        from: ColumnDef::new("qty", "integer")
            .with_not_null(true)
            .with_default("7"),
        to: ColumnDef::new("qty", "number(19)")
            .with_not_null(true)
            .with_default("7"),
    });
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    assert_eq!(
        batch,
        [format!(r#"ALTER TABLE {t} MODIFY ("qty" number(19))"#)]
    );
    server.run(&batch);

    let qty = server.column(&t, "qty");
    assert_eq!(
        qty.nullable,
        Some(false),
        "Oracle left the NOT NULL where it was: {qty:?}"
    );
    assert!(qty.defaults_to("7"), "and the default: {qty:?}");

    // The counterfactual, sent by hand: the same statement with the unchanged
    // `NOT NULL` restated the way MySQL's form would have restated it. MySQL
    // needs that clause and Oracle refuses it, which is why §7.10 has two
    // restating families rather than one.
    let error = server
        .session
        .execute(&StatementSpec::new(format!(
            r#"ALTER TABLE {t} MODIFY ("qty" number(19) NOT NULL)"#
        )))
        .expect_err("restating a NOT NULL that is already there is ORA-01442");
    assert!(
        error.to_string().contains("01442"),
        "the error should be ORA-01442, and was: {error}"
    );
}

// --- dropping constraints --------------------------------------------------

on_products!(drops_a_constraint_of_every_kind => drop_every_constraint:
    postgres Postgres,
    mysql MySql,
    mssql MsSql,
    oracle Oracle,
    db2 Db2,
    tidb TiDb,
    cockroach Cockroach,
    firebird Firebird,
);

/// The test that split the dialect in two, and the reason `DialectId::MariaDb`
/// exists.
///
/// Three of the four spellings `Dialect::MYSQL` writes are MariaDB's too. The
/// fourth is not: `ALTER TABLE t DROP CHECK c` is MySQL 8.0.16's syntax for
/// taking a check constraint away, and MariaDB 11 answers
///
/// ```text
/// [SQLSTATE 42000, code 1064]: You have an error in your SQL syntax; check the
/// manual that corresponds to your MariaDB server version for the right syntax
/// to use near 'CHECK rb_dc_child_..._ck' at line 1
/// ```
///
/// MariaDB spells it `DROP CONSTRAINT c`, which it has taken since 10.2.22 and
/// which this test confirmed against a running server. So the two products
/// disagree about exactly one row of `AlterStyle` — and a row is what
/// `AlterStyle` is for, which is why the fix was `Dialect::MARIADB`, a copy of
/// MySQL's row with `DropStyle::PerKind`'s `check` word replaced, rather than a
/// branch in the emitter. Everything else this file asserts about the pair is
/// unchanged, which is the other half of what the split had to prove.
#[test]
fn mariadb_drops_a_constraint_of_every_kind() {
    let server = server!(Product::MariaDb);
    drop_every_constraint(&server);
}

/// The same, through MariaDB's profile on `mysql`: its `DROP CONSTRAINT` is
/// the profile's `alter.check_drop`.
#[test]
fn mariadb_through_a_profile_drops_a_constraint_of_every_kind() {
    let server = server!(Product::MariaDb, mariadb_on_mysql());
    assert_eq!(server.dialect().product(), "MariaDB");
    drop_every_constraint(&server);
}

/// The four kinds, dropped in one batch.
///
/// This is the test MySQL was in scope for. §7.10 claims that everywhere but
/// MySQL a drop is `DROP CONSTRAINT <name>`, and that MySQL has no generic
/// form and spells each kind separately — `DROP PRIMARY KEY` with no name at
/// all, `DROP FOREIGN KEY`, `DROP INDEX` for a unique, `DROP CHECK`. Four
/// different statements where one would do, none of which a server had ever
/// confirmed. Running it against SQL Server and Oracle is what turns
/// "everywhere but MySQL" from a generalization about the standard into a
/// reading of two more servers. Running it against MariaDB is what found the
/// edge of the family: three of the four spellings are shared, and the check
/// drop is not — which is why the expectation below forks on the product for
/// one line and agrees on the other three.
fn drop_every_constraint(server: &Server) {
    let parent = server.table("dc_parent");
    let child = server.table("dc_child");
    let (fk, pk, uq, ck) = (
        server.constraint(&child, "_fk"),
        server.constraint(&child, "_pk"),
        server.constraint(&child, "_uq"),
        server.constraint(&child, "_ck"),
    );

    let mut create = TableCreate::new([parent.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut create = TableCreate::new([child.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("parent_id", "integer"));
    // Db2 refuses a unique constraint over a column that admits NULL
    // (SQL0542N), where the others let it hold any number of them.
    create
        .columns
        .push(ColumnDef::new("code", "varchar(10)").with_not_null(server.product == Product::Db2));
    create
        .columns
        .push(ColumnDef::new("qty", "integer").with_not_null(true));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]).with_name(pk.clone()));
    create
        .constraints
        .push(TableConstraint::unique(["code"]).with_name(uq.clone()));
    create.constraints.push(
        // The referenced column is named because MySQL insists on it; this
        // test is about the drop, not about the omitted list.
        TableConstraint::foreign_key_to(["parent_id"], [parent.as_str()], ["id"])
            .with_name(fk.clone()),
    );
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    // `plan_alter` drops constraints and never adds one (§7.10), so the check
    // constraint is put there by hand. It is the fixture, not the thing under
    // test — what is under test is the statement that takes it away.
    server.exec(&format!(
        "ALTER TABLE {child} ADD CONSTRAINT {ck} CHECK ({} >= 0)",
        server.col("qty")
    ));

    assert_eq!(server.primary_key(&child), ["id"]);
    assert_eq!(server.references(&child).len(), 1);
    assert!(server.has_unique_index(&child, &uq));
    assert_eq!(server.check_constraints(&ck), 1);

    let mut alter = TableAlter::new([child.as_str()]);
    for (kind, suffix) in [
        // The foreign key goes first: on MySQL its index would otherwise be in
        // the way, and on both products a constraint naming a column is what
        // §7.10 puts ahead of everything else for.
        (ConstraintKind::ForeignKey, "_fk"),
        (ConstraintKind::PrimaryKey, "_pk"),
        (ConstraintKind::Unique, "_uq"),
        (ConstraintKind::Check, "_ck"),
    ] {
        alter.drop_constraints.push(ConstraintDrop {
            kind,
            name: server.constraint(&child, suffix),
        });
    }
    let batch = plan_alter(&alter, server.dialect()).expect("plans");

    let expected = match server.product {
        // One spelling, whatever the kind — the kind is carried only because
        // MySQL needs it.
        Product::Postgres | Product::MsSql | Product::Oracle | Product::Db2 | Product::Firebird => {
            vec![
                format!("ALTER TABLE {child} DROP CONSTRAINT {fk}"),
                format!("ALTER TABLE {child} DROP CONSTRAINT {pk}"),
                format!("ALTER TABLE {child} DROP CONSTRAINT {uq}"),
                format!("ALTER TABLE {child} DROP CONSTRAINT {ck}"),
            ]
        }
        // A unique constraint is the index it is: CockroachDB drops it as
        // one, and the profile's `alter.unique_drop` says how.
        Product::Cockroach => vec![
            format!("ALTER TABLE {child} DROP CONSTRAINT {fk}"),
            format!("ALTER TABLE {child} DROP CONSTRAINT {pk}"),
            format!("DROP INDEX {child}@{uq} CASCADE"),
            format!("ALTER TABLE {child} DROP CONSTRAINT {ck}"),
        ],
        // Four. Note that the primary key is dropped by no name at all, which
        // is just as well: the MySQL family called it `PRIMARY` rather than
        // what the `CREATE` asked for.
        Product::MySql | Product::TiDb => vec![
            format!("ALTER TABLE {child} DROP FOREIGN KEY {fk}"),
            format!("ALTER TABLE {child} DROP PRIMARY KEY"),
            format!("ALTER TABLE {child} DROP INDEX {uq}"),
            format!("ALTER TABLE {child} DROP CHECK {ck}"),
        ],
        // The same four but the last, which is the whole of what separates the
        // two dialects: MariaDB answers 1064 to `DROP CHECK` and takes the
        // generic form instead. The three above are byte-for-byte MySQL's.
        Product::MariaDb => vec![
            format!("ALTER TABLE {child} DROP FOREIGN KEY {fk}"),
            format!("ALTER TABLE {child} DROP PRIMARY KEY"),
            format!("ALTER TABLE {child} DROP INDEX {uq}"),
            format!("ALTER TABLE {child} DROP CONSTRAINT {ck}"),
        ],
    };
    assert_eq!(batch, expected, "{:?}", server.product);
    // TiDB keeps a clustered primary key, and CockroachDB any primary key,
    // for as long as the table lives: each refuses to drop one on its own
    // and says why, and the other three still go.
    let keeps_its_key = matches!(server.product, Product::TiDb | Product::Cockroach);
    if keeps_its_key {
        for (at, statement) in batch.iter().enumerate() {
            let sent = server
                .session
                .execute(&StatementSpec::new(statement.clone()));
            if at == 1 {
                let error = sent.expect_err("the primary key stays");
                assert!(
                    error.to_string().to_lowercase().contains("primary key"),
                    "{:?}: {error}",
                    server.product
                );
            } else {
                sent.unwrap_or_else(|error| panic!("{:?}: {statement}: {error}", server.product));
            }
        }
    } else {
        server.run(&batch);
    }

    if keeps_its_key {
        assert_eq!(server.primary_key(&child), ["id"], "{:?}", server.product);
    } else {
        assert!(
            server.primary_key(&child).is_empty(),
            "{:?}: the primary key is still there",
            server.product
        );
    }
    assert!(
        server.references(&child).is_empty(),
        "{:?}: the foreign key is still there",
        server.product
    );
    assert!(
        !server.has_unique_index(&child, &uq),
        "{:?}: the unique index is still there: {:?}",
        server.product,
        server.describe("indexes", &child)
    );
    assert_eq!(
        server.check_constraints(&ck),
        0,
        "{:?}: the check constraint is still there",
        server.product
    );
}

// --- renaming the table ----------------------------------------------------

on_every_product!(renames_a_table => rename_table);

/// `ALTER TABLE t RENAME TO n` — the same statement on four of the five, and
/// `sp_rename` on the fifth. Whichever it is, §7.10 puts it last in a batch so
/// that everything before it names the table the way the catalog still holds
/// it.
fn rename_table(server: &Server) {
    let before = server.table("rename");
    let after = server.name(&format!("{before}_renamed"));
    server.also_drop(&after);

    let mut create = TableCreate::new([before.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("note", "varchar(30)"));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));

    let mut alter = TableAlter::new([before.as_str()]);
    alter.rename_to = Some(after.clone());
    // Firebird has no rename: the profile says so, and the editor is told
    // why before anything is sent.
    if server.product == Product::Firebird {
        let error = plan_alter(&alter, server.dialect()).expect_err("Firebird cannot rename");
        assert!(
            matches!(
                error,
                rudbman_sql::DdlError::Unsupported {
                    what: rudbman_sql::Unsupported::TableRename,
                    ..
                }
            ),
            "{error}"
        );
        assert!(
            error.to_string().contains("Firebird cannot rename a table"),
            "{error}"
        );
        return;
    }
    let batch = plan_alter(&alter, server.dialect()).expect("plans");
    let expected = match server.product {
        // Not `ALTER TABLE` at all: the old name is a string literal and the
        // new one is a bare name, so neither goes through `quote_ident`.
        Product::MsSql => format!("EXEC sp_rename '{before}', '{after}'"),
        // Db2's `ALTER TABLE` has no rename clause; the statement is its own.
        Product::Db2 => format!("RENAME TABLE {before} TO {after}"),
        _ => format!("ALTER TABLE {before} RENAME TO {after}"),
    };
    assert_eq!(batch, [expected]);
    server.run(&batch);

    assert!(
        server.columns(&before).is_empty(),
        "{:?}: the old name still answers",
        server.product
    );
    assert_eq!(server.column_names(&after), ["id", "note"]);
    assert_eq!(
        server.primary_key(&after),
        ["id"],
        "the key came with the table"
    );
}

// --- what the drivers really say about a result's source table -------------
//
// §7.9's "Editing a query result" leans on `ColumnInfo`'s `table`, `schema` and
// `catalog` — the gate offers editing only where every column that names a
// source table names the same one. The document is careful to call the
// metadata a hint, and says two things about it that were until now unverified:
// that several drivers answer `""` for schema and catalog, and that MySQL "can
// report an alias where the table was asked for".
//
// The five tests below assert what each driver actually answered, for a
// plain column, an aliased column, a computed column and a column of an
// aliased table. The findings, in short:
//
//   * **Schema and catalog are all but useless.** pgjdbc 42.7.4 answers `""`
//     for *both*, on a plain column of an ordinary table in `public`.
//     Connector/J 9.1.0 and MariaDB Connector/J 3.5.1 answer `""` for schema
//     and the database name for catalog. So the gate can never lean on schema,
//     and only the MySQL family offers a catalog.
//   * **Two drivers report no source table at all.** mssql-jdbc 12.8.1 and
//     ojdbc11 23.6 answer `""` for `getTableName` on a plain column of an
//     ordinary table — not a wrong table, not an alias, nothing. §7.9's gate
//     offers editing only where every column names the same source table, so on
//     SQL Server and Oracle it will never offer it at all. That is a bigger
//     claim than the document's "several drivers answer `""` for schema and
//     catalog", and it is measured rather than reasoned: see
//     [`mssql_reports_no_source_table_at_all`] and
//     [`oracle_reports_no_source_table_at_all`].
//   * **MySQL did not report an alias for the table**, on Connector/J 9.1.0
//     with its defaults: `select b.id from t b` reports `t`. The alias comes
//     back only with the legacy `useOldAliasMetadataBehavior=true`, which the
//     second half of the MySQL test sets on a connection of its own to show
//     that the document's "can" is a real behavior and not the default one.
//     MariaDB's driver has no such property and always answers the real table.
//   * **pgjdbc reports the column *alias* as the column name.** `getColumnName`
//     and `getColumnLabel` both answer `label` for `note AS label`, where the
//     MySQL family distinguishes them. Nothing in §7.9 says otherwise, but it
//     bears on the gate: a result that aliases a key column looks, on
//     PostgreSQL, like a result that does not carry that key column — and the
//     gate's answer to that is to stay read-only, which is the safe direction.
//     Oracle does the same, and shouts the alias on top of it.

/// The `(name, label, table, schema, catalog)` of every column of `sql`.
fn column_sources(session: &Session, sql: &str) -> Vec<(String, String, String, String, String)> {
    let cursor = session
        .execute(&StatementSpec::new(sql.to_string()))
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    cursor
        .columns()
        .iter()
        .map(|column| {
            let field = |value: &Option<String>| value.clone().unwrap_or_default();
            (
                field(&column.name),
                field(&column.label),
                field(&column.table),
                field(&column.schema),
                field(&column.catalog),
            )
        })
        .collect()
}

/// A table with two columns and a key, for the metadata tests.
fn metadata_fixture(server: &Server, what: &str) -> String {
    let t = server.table(what);
    let mut create = TableCreate::new([t.as_str()]);
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("note", "varchar(30)"));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));
    t
}

#[test]
fn postgres_reports_no_schema_and_no_catalog_for_a_result_column() {
    let server = server!(Product::Postgres);
    let t = metadata_fixture(&server, "meta");

    let sources = column_sources(
        &server.session,
        &format!("select id, note as label, id + 1 as computed from {t}"),
    );
    assert_eq!(
        sources,
        [
            // A plain column: the source table is there, and nothing else is.
            (
                "id".into(),
                "id".into(),
                t.clone(),
                String::new(),
                String::new()
            ),
            // An aliased column. pgjdbc answers the *alias* for the column
            // name as well as for the label — it is `getBaseColumnName` that
            // does the lookup, and JDBC's `getColumnName` is not it.
            (
                "label".into(),
                "label".into(),
                t.clone(),
                String::new(),
                String::new()
            ),
            // A computed column names no table, which is the `""` §7.9 filters
            // for first and treats as "unknown" alongside null.
            (
                "computed".into(),
                "computed".into(),
                String::new(),
                String::new(),
                String::new()
            ),
        ],
        "pgjdbc's answers changed"
    );

    // An aliased *table* still reports the real table. The alias is nowhere in
    // the metadata.
    let sources = column_sources(&server.session, &format!("select b.id from {t} b"));
    assert_eq!(
        sources,
        [(
            "id".into(),
            "id".into(),
            t.clone(),
            String::new(),
            String::new()
        )],
        "pgjdbc reported the alias where the table was asked for"
    );
}

#[test]
fn mysql_reports_a_catalog_but_no_schema_for_a_result_column() {
    let server = server!(Product::MySql);
    let t = metadata_fixture(&server, "meta");
    let database = server.catalog.clone().expect("MySQL reports a catalog");

    let sources = column_sources(
        &server.session,
        &format!("select id, note as label, id + 1 as computed from {t}"),
    );
    assert_eq!(
        sources,
        [
            // The catalog is the database. The schema is `""` — Connector/J
            // treats the database as a catalog and has no schema to report.
            (
                "id".into(),
                "id".into(),
                t.clone(),
                String::new(),
                database.clone()
            ),
            // Connector/J keeps the name and the label apart, where pgjdbc
            // does not.
            (
                "note".into(),
                "label".into(),
                t.clone(),
                String::new(),
                database.clone()
            ),
            // A computed column: nothing at all, catalog included.
            (
                "computed".into(),
                "computed".into(),
                String::new(),
                String::new(),
                String::new()
            ),
        ],
        "Connector/J's answers changed"
    );

    // The claim in §7.9 — that MySQL "can report an alias where the table was
    // asked for" — is about a connection property rather than about MySQL.
    // With the defaults, an aliased table reports the real table:
    let aliased = format!("select b.id from {t} b");
    let sources = column_sources(&server.session, &aliased);
    assert_eq!(
        sources,
        [(
            "id".into(),
            "id".into(),
            t.clone(),
            String::new(),
            database.clone()
        )],
        "Connector/J 9.1.0 reports the real table by default"
    );

    // ...and with `useOldAliasMetadataBehavior=true`, the 5.x behavior the
    // document is describing, it really does answer the alias. Which is why
    // §7.9 makes the metadata a hint that can only ever *offer* editing: a
    // connection property nobody in this codebase sets can change what the
    // gate is looking at.
    let url = std::env::var(Product::MySql.url_var()).expect("the test would have returned");
    let separator = if url.contains('?') { '&' } else { '?' };
    let legacy = connect(
        Product::MySql,
        &format!("{url}{separator}useOldAliasMetadataBehavior=true"),
    );
    let sources = column_sources(&legacy, &aliased);
    assert_eq!(
        sources[0].2, "b",
        "with the legacy property, the alias is what comes back"
    );
}

#[test]
fn mariadb_answers_exactly_what_connector_j_does() {
    let server = server!(Product::MariaDb);
    let t = metadata_fixture(&server, "meta");
    let database = server.catalog.clone().expect("MariaDB reports a catalog");

    // Column for column, this is [`mysql_reports_a_catalog_but_no_schema_for_a_result_column`]'s
    // answer: the database as the catalog, no schema, the name and the label
    // kept apart, and nothing at all for a computed column. Two drivers written
    // by different people agreeing is worth an assertion of its own, because
    // the moment one of them stops agreeing §7.9's gate behaves differently on
    // a product the dialect table says is the same one.
    let sources = column_sources(
        &server.session,
        &format!("select id, note as label, id + 1 as computed from {t}"),
    );
    assert_eq!(
        sources,
        [
            (
                "id".into(),
                "id".into(),
                t.clone(),
                String::new(),
                database.clone()
            ),
            (
                "note".into(),
                "label".into(),
                t.clone(),
                String::new(),
                database.clone()
            ),
            (
                "computed".into(),
                "computed".into(),
                String::new(),
                String::new(),
                String::new()
            ),
        ],
        "MariaDB Connector/J's answers changed"
    );

    // And the real table for an aliased one. MariaDB's driver has no
    // `useOldAliasMetadataBehavior`, so this is the only behavior it has —
    // where Connector/J's is the default of two.
    let sources = column_sources(&server.session, &format!("select b.id from {t} b"));
    assert_eq!(
        sources,
        [(
            "id".into(),
            "id".into(),
            t.clone(),
            String::new(),
            database.clone()
        )],
        "MariaDB Connector/J reported the alias where the table was asked for"
    );
}

#[test]
fn mssql_reports_no_source_table_at_all() {
    let server = server!(Product::MsSql);
    let t = metadata_fixture(&server, "meta");

    // Not "no schema" or "no catalog", which is the most §7.9 warns about:
    // mssql-jdbc 12.8.1 answers `""` for the *table* of a plain column of an
    // ordinary table in `dbo`, on a connection that just created it. The name
    // and the label are all it will say.
    let sources = column_sources(
        &server.session,
        &format!("select id, note as label, id + 1 as computed from {t}"),
    );
    assert_eq!(
        sources,
        [
            (
                "id".into(),
                "id".into(),
                String::new(),
                String::new(),
                String::new()
            ),
            // The alias, for the name as well as the label, the way pgjdbc
            // does it.
            (
                "label".into(),
                "label".into(),
                String::new(),
                String::new(),
                String::new()
            ),
            (
                "computed".into(),
                "computed".into(),
                String::new(),
                String::new(),
                String::new()
            ),
        ],
        "mssql-jdbc's answers changed"
    );

    // Which settles what §7.9's gate does on this product: every column's
    // source table is unknown, so no two of them can be shown to name the same
    // one, and the result stays read-only. A driver that starts answering would
    // turn editing on by itself, which is the direction that is safe to be
    // surprised in.
    let sources = column_sources(&server.session, &format!("select b.id from {t} b"));
    assert_eq!(sources[0].2, "", "mssql-jdbc started naming a table");
}

#[test]
fn oracle_reports_no_source_table_at_all() {
    let server = server!(Product::Oracle);
    let t = metadata_fixture(&server, "meta");
    let (id, note) = (server.col("id"), server.col("note"));

    // ojdbc11 is the second driver here with nothing to say about where a
    // column came from. The other half of what this measures is case: the
    // quoted `"id"` comes back lower-cased because that is how the column was
    // stored, while the *alias* `label` was written unquoted and so comes back
    // shouted. Both halves are what §7.9's gate would have to compare, and it
    // is comparing strings the server folded on two different rules.
    let sources = column_sources(
        &server.session,
        &format!("select {id}, {note} as label, {id} + 1 as computed from {t}"),
    );
    assert_eq!(
        sources,
        [
            (
                "id".into(),
                "id".into(),
                String::new(),
                String::new(),
                String::new()
            ),
            (
                "LABEL".into(),
                "LABEL".into(),
                String::new(),
                String::new(),
                String::new()
            ),
            (
                "COMPUTED".into(),
                "COMPUTED".into(),
                String::new(),
                String::new(),
                String::new()
            ),
        ],
        "ojdbc11's answers changed"
    );

    let sources = column_sources(&server.session, &format!("select b.{id} from {t} b"));
    assert_eq!(sources[0].2, "", "ojdbc11 started naming a table");
}

/// IBM's JCC is the driver here that answers the most: the real table under
/// an alias, and the schema. A computed column names no table, as everywhere.
///
/// Two of the answers arrive as the bridge reworked them, and both for the
/// sake of §7.9's gate, which builds the `UPDATE` it offers from these parts
/// and looks the table's key up with them. JCC reports an implicitly created
/// schema blank-padded to eight characters — `"RUDBMAN "` — which the bridge
/// trims; and it reports the database as every column's catalog, while its
/// own metadata calls, handed that name, find nothing, so the bridge drops it.
/// So the gate opens on Db2, and the key lookup it then makes finds the key:
/// the result is editable.
#[test]
fn db2_reports_a_source_table_the_edit_gate_can_use() {
    let server = server!(Product::Db2);
    let t = metadata_fixture(&server, "meta");
    let (id, note) = (server.col("id"), server.col("note"));
    let schema = server.schema.clone().expect("Db2 reports a schema");

    let sources = column_sources(
        &server.session,
        &format!("select {id}, {note} as label, {id} + 1 as computed from {t}"),
    );
    assert_eq!(
        sources,
        [
            (
                "id".into(),
                "id".into(),
                t.clone(),
                schema.clone(),
                String::new()
            ),
            (
                "note".into(),
                "LABEL".into(),
                t.clone(),
                schema.clone(),
                String::new()
            ),
            (
                "COMPUTED".into(),
                "COMPUTED".into(),
                String::new(),
                String::new(),
                String::new()
            ),
        ],
        "JCC's answers changed"
    );
    let sources = column_sources(&server.session, &format!("select b.{id} from {t} b"));
    assert_eq!(sources[0].2, t, "JCC reports the table, not the alias");

    let mut request = DescribeRequest::new("primary_keys").with_table(&t);
    request.schema = Some(schema);
    let keys = server
        .session
        .describe(&request)
        .expect("the key lookup the gate makes")
        .items;
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert_eq!(string(&keys[0], "column"), "id");
}

// --- comments, and the `remarks` they have to come back as -----------------
//
// A comment is the one piece of a table's documentation that lives in the
// server, and the five products keep it in five places: PostgreSQL and Oracle
// in a catalog of their own that only `COMMENT ON` writes, MySQL and MariaDB
// inside the table definition, SQL Server in extended properties that are not
// part of the schema at all. JDBC has one word for all of it — `REMARKS`,
// answered by both `getTables` and `getColumns` — and the drivers answer it
// with wildly different diligence: ojdbc hands back nothing unless
// `remarksReporting` is on, which costs a dictionary join per describe, and
// mssql-jdbc has never looked at an extended property in its life.
//
// So the bridge fills the gap, and these five tests are what says it did. Each
// writes a table comment and one column comment in the product's own spelling,
// leaves a second column uncommented, and reads all three facts back out of
// `describe`. The comments carry 한글 on purpose: a comment that survives the
// round trip in ASCII proves the plumbing, and one that survives in Hangul
// proves the plumbing is UTF-8 the whole way — through the driver's own
// catalog query, the bridge's JSON and this crate's decoder.

/// The table comment every test below writes.
const TABLE_COMMENT: &str = "주문 테이블 / orders";
/// The comment on `id`. `note` is deliberately left without one.
const COLUMN_COMMENT: &str = "식별자 / the key";

#[test]
fn postgres_comments_come_back_as_remarks() {
    let server = server!(Product::Postgres);
    let t = commented_table(&server);
    assert_comments(&server, &t);
}

/// TiDB's, through MySQL's comment queries and the profile on `mysql`, the
/// view placeholder included.
#[test]
fn tidb_comments_come_back_as_remarks() {
    let server = server!(Product::TiDb);
    let t = commented_table(&server);
    assert_comments(&server, &t);
    assert_no_view_placeholder(&server, &t);
}

#[test]
fn cockroach_comments_come_back_as_remarks() {
    let server = server!(Product::Cockroach);
    let t = commented_table(&server);
    assert_comments(&server, &t);
}

/// A connection marked read-only opens on TiDB and refuses a write, with the
/// properties the application takes from the profile. Without them it does not
/// open: TiDB has no `SET SESSION TRANSACTION READ ONLY`.
#[test]
fn tidb_opens_read_only() {
    let server = server!(Product::TiDb);
    let t = commented_table(&server);
    let url = std::env::var(Product::TiDb.url_var()).expect("the server is open");
    let (user, password) = Product::TiDb.credentials();
    let mut spec = ConnectionSpec::new(url, Product::TiDb.driver_class())
        .with_credentials(user, password)
        .with_jars([Product::TiDb.jar()]);
    spec.read_only = true;
    spec.props = registry().report.driver_props("tidb");
    let session = Session::open(jvm(), &spec).expect("opens read-only");

    let count = format!("select count(*) from {t}");
    let before = scalar(&session, &count);
    session
        .execute(&StatementSpec::new(format!("delete from {t}")))
        .expect_err("a write on a read-only connection");
    assert_eq!(scalar(&session, &count), before);

    spec.props.clear();
    let error = Session::open(jvm(), &spec).expect_err("TiDB has learned it: drop the property");
    assert!(error.to_string().contains("READ ONLY"), "{error}");
}

/// Firebird keeps a comment as RDB$DESCRIPTION, which Jaybird reports as
/// `REMARKS`.
#[test]
fn firebird_comments_come_back_as_remarks() {
    let server = server!(Product::Firebird);
    let t = commented_table(&server);
    assert_comments(&server, &t);
}

/// MySQL's, with the placeholder its `information_schema` puts on a view.
///
/// `information_schema.TABLES.TABLE_COMMENT` is not a comment column: for a
/// view it holds the literal word `VIEW`, which is MySQL's way of saying "this
/// row is not a table" and not anything a user typed. Anything reading that
/// view straight through to `REMARKS` would put `VIEW` in the detail panel's
/// comment field for every view in the database, so the second half of this
/// test creates one and insists that whatever comes back, it is not that word.
///
/// It was not a hypothetical: the first run of this assertion failed. Connector/J
/// hands `TABLE_COMMENT` straight to `REMARKS`, so every view really did arrive
/// commented `VIEW`, and the bridge normalizes it away now.
#[test]
fn mysql_table_comment_survives_information_schema() {
    let server = server!(Product::MySql);
    let t = commented_table(&server);
    assert_comments(&server, &t);
    assert_no_view_placeholder(&server, &t);
}

/// MariaDB's, including the view placeholder — see
/// [`mysql_table_comment_survives_information_schema`] for what it is.
///
/// Pinned separately rather than assumed from MySQL's: the two products have
/// two drivers and two dialect rows precisely because what they share has to be
/// demonstrated one product at a time.
#[test]
fn mariadb_comments_come_back_as_remarks() {
    let server = server!(Product::MariaDb);
    let t = commented_table(&server);
    assert_comments(&server, &t);
    assert_no_view_placeholder(&server, &t);
}

#[test]
fn mssql_extended_properties_become_remarks() {
    let server = server!(Product::MsSql);
    let t = commented_table(&server);
    assert_comments(&server, &t);
}

/// Oracle's, and the connection property this deliberately does not set.
///
/// `oracle.jdbc.remarksReporting=true` is ojdbc's own answer to this, and it is
/// not one worth taking: it makes every `getTables` and `getColumns` join
/// `all_tab_comments` and `all_col_comments` for the whole schema, on a product
/// where those describes are already the slowest of the five. No session opened
/// by this file sets it — [`connect`] passes credentials and a JAR and nothing
/// else — so a comment that arrives here arrived some other way.
#[test]
fn oracle_comments_come_back_without_remarks_reporting() {
    let server = server!(Product::Oracle);
    let t = commented_table(&server);
    assert_comments(&server, &t);
}

#[test]
fn db2_comments_come_back_as_remarks() {
    let server = server!(Product::Db2);
    let t = commented_table(&server);
    assert_comments(&server, &t);
}

/// A two-column table carrying a table comment and one column comment, written
/// the way this product spells them.
///
/// The table itself goes through `plan_create` on the three products whose
/// comments are separate statements, so that Oracle's columns are quoted and
/// stored lower-cased like every other column in this file. MySQL and MariaDB
/// have no `COMMENT ON` and take a comment only inside the definition, so
/// theirs is hand-written — which costs nothing there, since neither folds an
/// unquoted name up.
fn commented_table(server: &Server) -> String {
    let t = server.table("comment");
    match server.product {
        Product::MySql | Product::MariaDb | Product::TiDb => {
            server.exec(&format!(
                "create table {t} (\
                   id integer not null comment '{COLUMN_COMMENT}', \
                   note varchar(40)\
                 ) comment='{TABLE_COMMENT}'"
            ));
        }
        _ => {
            let mut create = TableCreate::new([t.as_str()]);
            create
                .columns
                .push(ColumnDef::new("id", "integer").with_not_null(true));
            create.columns.push(ColumnDef::new("note", "varchar(40)"));
            server.run(&plan_create(&create, server.dialect()).expect("plans"));

            match server.product {
                // The SQL-standard spelling, which PostgreSQL, Oracle and Db2
                // all take. The column has to be named the way it was stored,
                // so it goes through `Server::col` — quoted where the product
                // folds up, bare elsewhere.
                Product::Postgres
                | Product::Oracle
                | Product::Db2
                | Product::Cockroach
                | Product::Firebird => {
                    server.exec(&format!("comment on table {t} is '{TABLE_COMMENT}'"));
                    server.exec(&format!(
                        "comment on column {t}.{} is '{COLUMN_COMMENT}'",
                        server.col("id")
                    ));
                }
                // SQL Server has no comment syntax at all: `MS_Description` is
                // an extended property, a name-value pair hung off a schema
                // object by a stored procedure, and the convention that it is
                // *the* comment is SSMS's rather than the server's. The `N`
                // prefixes make the literals `nvarchar`, without which the
                // Hangul would arrive as question marks — which is the half of
                // this test the ASCII would never have caught.
                Product::MsSql => {
                    let schema = server
                        .schema
                        .as_deref()
                        .expect("SQL Server reports a schema");
                    let level0 = format!(
                        "@level0type=N'SCHEMA', @level0name=N'{schema}', \
                         @level1type=N'TABLE', @level1name=N'{t}'"
                    );
                    server.exec(&format!(
                        "exec sp_addextendedproperty @name=N'MS_Description', \
                         @value=N'{TABLE_COMMENT}', {level0}"
                    ));
                    server.exec(&format!(
                        "exec sp_addextendedproperty @name=N'MS_Description', \
                         @value=N'{COLUMN_COMMENT}', {level0}, \
                         @level2type=N'COLUMN', @level2name=N'id'"
                    ));
                }
                Product::MySql | Product::MariaDb | Product::TiDb => {
                    unreachable!("handled above")
                }
            }
        }
    }
    t
}

/// The three facts every one of the five has to answer with: the table's
/// comment, the commented column's, and nothing for the column that has none.
///
/// The last is the one that catches an enrichment that works by joining rather
/// than by matching — a comment lookup that lost its column name would put the
/// table's comment, or the neighboring column's, on every column of the table,
/// and both of those readings pass the first two assertions.
fn assert_comments(server: &Server, table: &str) {
    assert_eq!(
        server.table_remarks(table).as_deref(),
        Some(TABLE_COMMENT),
        "{:?}: the table's comment, read back",
        server.product
    );

    let id = server.column(table, "id");
    assert_eq!(
        id.remarks.as_deref(),
        Some(COLUMN_COMMENT),
        "{:?}: the column's comment, read back: {id:?}",
        server.product
    );

    let note = server.column(table, "note");
    assert_eq!(
        note.remarks, None,
        "{:?}: an uncommented column has no comment: {note:?}",
        server.product
    );
}

/// A view over `table` reports no comment, and above all not the literal word
/// `VIEW` — the MySQL family's `information_schema` placeholder, and a real
/// leak rather than a guarded-against one.
fn assert_no_view_placeholder(server: &Server, table: &str) {
    let v = server.view("cmtview");
    server.exec(&format!("create view {v} as select id, note from {table}"));
    let item = server.table_item(&v);
    assert_ne!(
        item.get("remarks").and_then(serde_json::Value::as_str),
        Some("VIEW"),
        "{:?}: the information_schema placeholder leaked into a view's remarks",
        server.product
    );
    assert_eq!(
        remarks(&item),
        None,
        "{:?}: a view nobody commented has no comment: {item:?}",
        server.product
    );
}

// --- server cursors --------------------------------------------------------

/// SQL Server's grid read is a real server cursor, and it keeps paging while
/// the session it shares does what the panes do between two scrolls.
///
/// The point is the shared session. A default result set from Microsoft's
/// driver streams only until another command runs on the connection; then the
/// driver reads the whole rest of it into the bridge heap. The primary key
/// lookup below is exactly such a command. A server cursor fetches one batch
/// per round trip instead, and `sys.dm_exec_cursors` is the server's own word
/// that one is open.
#[test]
fn mssql_grid_reads_page_through_a_server_cursor_while_the_session_works() {
    let server = server!(Product::MsSql);
    let table = server.table("cursor");
    server.exec(&format!(
        "create table {table} (id int primary key, note nvarchar(max))"
    ));
    server.exec(&format!(
        "insert into {table} select top (5000) \
         row_number() over (order by (select null)), replicate(N'x', 100) \
         from sys.all_objects a cross join sys.all_objects b"
    ));
    let open_cursors = "select count(*) from sys.dm_exec_cursors(@@spid)";
    let ids = |batch: &Batch| -> Vec<String> {
        (0..batch.rows())
            .map(|row| text(batch, row, 0).expect("id is never null"))
            .collect()
    };

    let cursor = server
        .session
        .execute(
            &StatementSpec::new(format!("select id, note from {table} order by id"))
                .with_fetch_size(100)
                .with_server_cursor(true),
        )
        .expect("a plain select opens as a server cursor");
    let first = cursor.fetch(100).expect("the first batch decodes");
    assert_eq!(ids(&first).first().map(String::as_str), Some("1"));
    assert_eq!(first.rows(), 100);
    assert_eq!(scalar(&server.session, open_cursors), "1");

    // What the panes send in between: the edit gate's key lookup, another
    // query, and a write to rows the cursor has not reached. A server cursor
    // holds no locks between fetches, so the write does not wait on it.
    assert_eq!(server.primary_key(&table), ["id"]);
    assert_eq!(scalar(&server.session, "select 1"), "1");
    server
        .session
        .execute(
            &StatementSpec::new(format!("update {table} set note = N'y' where id > 4000"))
                .with_timeout_s(10),
        )
        .expect("a write beside an open server cursor does not block");

    let second = cursor
        .fetch(100)
        .expect("the cursor survives the session's other work");
    assert_eq!(ids(&second).first().map(String::as_str), Some("101"));
    assert_eq!(second.rows(), 100);

    // A server cursor names each column's table, which a default result set
    // from this driver leaves blank — the query pane's edit gate reads it.
    assert_eq!(cursor.columns()[0].table.as_deref(), Some(table.as_str()));

    cursor.close().expect("the server cursor closes");
    assert_eq!(scalar(&server.session, open_cursors), "0");
}

/// The flag is a request, not a command: on every other product the bridge
/// opens the driver's default result set, so asking can never break a read.
#[test]
fn a_server_cursor_request_is_a_plain_read_everywhere_else() {
    for product in [
        Product::Postgres,
        Product::MySql,
        Product::MariaDb,
        Product::Oracle,
        Product::Db2,
    ] {
        let Some(server) = Server::open(product) else {
            continue;
        };
        let sql = match product {
            Product::Oracle => "select 1 from dual",
            Product::Db2 => "select 1 from sysibm.sysdummy1",
            _ => "select 1",
        };
        let batch = server
            .session
            .execute(&StatementSpec::new(sql).with_server_cursor(true))
            .unwrap_or_else(|error| panic!("{product:?}: {error}"))
            .fetch(10)
            .expect("the batch decodes");
        assert_eq!(text(&batch, 0, 0).as_deref(), Some("1"), "{product:?}");
    }
}

// --- routines --------------------------------------------------------------

/// Something a test created outside the table registry, dropped however the
/// test ends.
struct DropOnExit<'a> {
    server: &'a Server,
    drop: String,
}

impl Drop for DropOnExit<'_> {
    fn drop(&mut self) {
        let _ = self
            .server
            .session
            .execute(&StatementSpec::new(self.drop.clone()));
    }
}

on_every_product!(lists_each_routine_once_and_quotes_its_ddl => routines);

/// One function and one procedure: each listed under its own kind only, and
/// each one's `CREATE` read back from the server and laid out.
///
/// The listing is the half that was broken. The MySQL family's drivers answer
/// `getProcedures` with every routine of the schema, functions included, and
/// `getFunctions` with the functions again, so the explorer drew every
/// function twice — once under procedures. The DDL is the half that was
/// missing: a routine's panel had no `CREATE` to show.
///
/// MySQL refuses `CREATE FUNCTION` from an account without `SUPER` while
/// binary logging is on, which it is by default and the CI image does not
/// change, so there the function half runs only where the server allows it.
fn routines(server: &Server) {
    let function = server.fresh("fn");
    let procedure = server.fresh("proc");
    // TiDB has no stored routines at all: the folders answer none.
    if server.product == Product::TiDb {
        for kind in ["procedures", "functions"] {
            let mut request = DescribeRequest::new(kind);
            request.catalog = server.catalog.clone();
            let items = server
                .session
                .describe(&request)
                .unwrap_or_else(|error| panic!("TiDb: describe {kind}: {error}"))
                .items;
            assert!(items.is_empty(), "TiDb lists {kind}: {items:?}");
        }
        return;
    }
    let (create_function, create_procedure, drop_function, drop_procedure) = match server.product {
        Product::Postgres | Product::Cockroach => (
            format!(
                "create function {function}(a int, b int) returns int \
                 language sql as 'select a + b'"
            ),
            format!(
                "create procedure {procedure}(who text) language plpgsql \
                 as $$ begin raise notice 'hi %', who; end $$"
            ),
            format!("drop function if exists {function}(int, int)"),
            format!("drop procedure if exists {procedure}(text)"),
        ),
        Product::MySql | Product::MariaDb => (
            format!(
                "create function {function}(a int, b int) returns int deterministic \
                 begin declare x int default 0; if a > b then set x = a; else set x = b; \
                 end if; return a + b + x; end"
            ),
            format!(
                "create procedure {procedure}(in who varchar(20), out msg varchar(100)) \
                 begin select concat('hi ', who) into msg from dual where 1 = 1; end"
            ),
            format!("drop function if exists {function}"),
            format!("drop procedure if exists {procedure}"),
        ),
        Product::MsSql => (
            format!(
                "create function dbo.{function}(@a int, @b int) returns int \
                 as begin return @a + @b end"
            ),
            format!("create procedure dbo.{procedure} @who nvarchar(20) as begin select @who end"),
            format!("drop function if exists dbo.{function}"),
            format!("drop procedure if exists dbo.{procedure}"),
        ),
        Product::Oracle => (
            format!(
                "create or replace function {function}(a number, b number) return number is \
                 x number := 0; begin if a > b then x := a; end if; return a + b + x; end;"
            ),
            format!(
                "create or replace procedure {procedure}(who in varchar2) is \
                 begin null; end;"
            ),
            format!("drop function {function}"),
            format!("drop procedure {procedure}"),
        ),
        // SQL PL: a compound body with a declaration and a branch in it, so
        // that the layout has more than a header to work on.
        Product::Db2 => (
            format!(
                "create or replace function {function}(a int, b int) returns int \
                 language sql deterministic no external action \
                 begin declare x int default 0; if a > b then set x = a; end if; \
                 return a + b + x; end"
            ),
            format!(
                "create or replace procedure {procedure}(in who varchar(20), out msg varchar(100)) \
                 language sql begin set msg = 'hi ' || who; end"
            ),
            format!("drop function {function}"),
            format!("drop procedure {procedure}"),
        ),
        // PSQL: a declaration ahead of the body, and a selectable procedure
        // that hands its output back with SUSPEND.
        Product::Firebird => (
            format!(
                "create function {function}(a int, b int) returns int as \
                 declare x int = 0; begin if (a > b) then x = a; return a + b + x; end"
            ),
            format!(
                "create procedure {procedure}(who varchar(20)) returns (msg varchar(100)) as \
                 begin msg = 'hi ' || who; suspend; end"
            ),
            format!("drop function {function}"),
            format!("drop procedure {procedure}"),
        ),
        Product::TiDb => unreachable!("answered above"),
    };

    server.exec(&create_procedure);
    let _procedure = DropOnExit {
        server,
        drop: drop_procedure,
    };
    let has_function = match server
        .session
        .execute(&StatementSpec::new(create_function.clone()))
    {
        Ok(_) => true,
        Err(error) if server.product == Product::MySql && error.to_string().contains("SUPER") => {
            println!("skipped the function half: MySQL wants SUPER for it here: {error}");
            false
        }
        Err(error) => panic!("{:?}: {create_function}: {error}", server.product),
    };
    let _function = DropOnExit {
        server,
        drop: drop_function,
    };

    // SQL Server numbers its routines in these lists, `name;1`; the explorer
    // shows what the driver says, so the comparison looks past the number.
    let listed = |kind: &str, name: &str| -> Vec<String> {
        let mut request = DescribeRequest::new(kind);
        request.catalog = server.catalog.clone();
        request.schema = server.schema.clone();
        request.name_pattern = Some(format!("{name}%"));
        server
            .session
            .describe(&request)
            .unwrap_or_else(|error| panic!("{:?}: describe {kind}: {error}", server.product))
            .items
            .iter()
            .map(|item| string(item, "name"))
            .filter(|listed| listed.split(';').next() == Some(name))
            .collect()
    };

    let procedures = listed("procedures", &procedure);
    assert_eq!(procedures.len(), 1, "{:?}: {procedures:?}", server.product);
    let mut routines = vec![(procedures[0].clone(), ObjectKind::Procedure)];
    if has_function {
        assert!(
            listed("procedures", &function).is_empty(),
            "{:?}: a function is listed among the procedures",
            server.product
        );
        let functions = listed("functions", &function);
        assert_eq!(functions.len(), 1, "{:?}: {functions:?}", server.product);
        routines.push((functions[0].clone(), ObjectKind::Function));
    }

    for (name, kind) in routines {
        let ddl = server
            .session
            .describe_object_ddl(
                server.catalog.as_deref(),
                server.schema.as_deref(),
                &name,
                kind,
                DdlSource::Auto,
            )
            .unwrap_or_else(|error| panic!("{:?}: ddl of {name}: {error}", server.product));
        assert!(
            ddl.is_native(),
            "{:?}: {name}: {}",
            server.product,
            ddl.source
        );
        assert!(
            !ddl.ddl.to_uppercase().contains("DEFINER="),
            "{:?}: {}",
            server.product,
            ddl.ddl
        );
        let bare = name.split(';').next().unwrap_or_default();
        assert!(
            ddl.ddl.to_lowercase().contains(&bare.to_lowercase()),
            "{:?}: {}",
            server.product,
            ddl.ddl
        );

        // The layout the panel puts on it changes whitespace and the case of
        // keywords, and nothing else, on the text each server really answers.
        let formatted = format_ddl(&ddl.ddl, server.dialect());
        let squeezed = |text: &str| -> String {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_uppercase()
        };
        assert_eq!(
            squeezed(&formatted),
            squeezed(&ddl.ddl),
            "{:?}:\n{}\n---\n{formatted}",
            server.product,
            ddl.ddl
        );
        println!("{:?} {name}:\n{formatted}\n", server.product);
    }
}

// --- dropping routines and triggers ----------------------------------------

#[test]
fn postgres_drops_each_overload_and_a_trigger_through_its_table() {
    routine_and_trigger_drops(&server!(Product::Postgres));
}

on_products!(drops_a_routine_and_a_trigger_by_name => routine_and_trigger_drops:
    mysql MySql,
    mariadb MariaDb,
);

#[test]
fn mssql_drops_a_routine_and_a_trigger_inside_their_database() {
    routine_and_trigger_drops(&server!(Product::MsSql));
}

#[test]
fn oracle_drops_a_routine_and_a_trigger_and_keeps_a_package_whole() {
    routine_and_trigger_drops(&server!(Product::Oracle));
}

#[test]
fn db2_drops_each_overload_by_its_specific_name() {
    routine_and_trigger_drops(&server!(Product::Db2));
}

/// What the explorer's drop of a routine or a trigger asks the catalog, and
/// the statements it writes from the answer, sent to the real server.
///
/// The statements are spelled here the way `rudbman-app`'s `drop_sql` writes
/// them — this crate cannot reach that module — so this is the servers' half
/// of its tests: each lookup answers what the spelling needs, and each product
/// takes the spelling. PostgreSQL and Db2 overload a function's name and are
/// given two; PostgreSQL drops a trigger through its table; Oracle lists a
/// packaged routine under its package, which the drop leaves alone.
///
/// MySQL wants `SUPER` for a trigger while binary logging is on, as it does for
/// a function, so the trigger half runs there only where the server allows it.
fn routine_and_trigger_drops(server: &Server) {
    let product = server.product;
    let table = server.table("drop_t");
    server.exec(&format!("create table {table} (id int)"));
    let routine = server.fresh("drop_r");
    let trigger = server.fresh("drop_trg");
    let schema = server.schema.clone().unwrap_or_default();
    let catalog = server.catalog.clone().unwrap_or_default();
    let mut cleanup: Vec<DropOnExit<'_>> = Vec::new();
    let mut later = |drop: String| cleanup.push(DropOnExit { server, drop });

    // The routine, as a function or a procedure, and the trigger.
    let (kind, creates, trigger_create): (&str, Vec<String>, String) = match product {
        Product::Postgres => {
            let fires = server.fresh("drop_tf");
            later(format!("drop function if exists {fires}()"));
            server.exec(&format!(
                "create function {fires}() returns trigger language plpgsql \
                 as $$ begin return new; end $$"
            ));
            (
                "functions",
                vec![
                    format!(
                        "create function {routine}(a int) returns int language sql as 'select a'"
                    ),
                    format!(
                        "create function {routine}(a int, b text) returns int \
                         language sql as 'select a'"
                    ),
                ],
                format!(
                    "create trigger {trigger} before insert on {table} \
                     for each row execute function {fires}()"
                ),
            )
        }
        Product::MySql | Product::MariaDb => (
            "procedures",
            vec![format!("create procedure {routine}() select 1")],
            format!(
                "create trigger {trigger} before insert on {table} for each row set new.id = new.id"
            ),
        ),
        Product::TiDb | Product::Cockroach | Product::Firebird => {
            unreachable!("not a product of this suite")
        }
        Product::MsSql => (
            "procedures",
            vec![format!(
                "create procedure {schema}.{routine} as begin select 1 end"
            )],
            format!(
                "create trigger {schema}.{trigger} on {schema}.{table} after insert \
                 as begin set nocount on end"
            ),
        ),
        Product::Oracle => (
            "functions",
            vec![format!(
                "create or replace function {routine}(a number) return number is \
                 begin return a; end;"
            )],
            format!(
                "create or replace trigger {trigger} before insert on {table} \
                 for each row begin null; end;"
            ),
        ),
        Product::Db2 => (
            "functions",
            vec![
                format!("create function {routine}(a int) returns int language sql return a"),
                format!(
                    "create function {routine}(a int, b int) returns int language sql \
                     return a + b"
                ),
            ],
            format!(
                "create trigger {trigger} no cascade before insert on {table} \
                 referencing new as n for each row set n.id = n.id"
            ),
        ),
    };
    for create in &creates {
        server.exec(create);
    }
    let keyword = if kind == "functions" {
        "function"
    } else {
        "procedure"
    };
    later(match product {
        Product::Postgres => format!("drop function if exists {routine}(int)"),
        _ => format!("drop {keyword} {routine}"),
    });
    later(match product {
        Product::Postgres => format!("drop function if exists {routine}(int, text)"),
        _ => format!("drop {keyword} {routine}"),
    });
    let has_trigger = match server
        .session
        .execute(&StatementSpec::new(trigger_create.clone()))
    {
        Ok(_) => true,
        Err(error) if product == Product::MySql && error.to_string().contains("SUPER") => {
            println!("skipped the trigger half: MySQL wants SUPER for it here: {error}");
            false
        }
        Err(error) => panic!("{product:?}: {trigger_create}: {error}"),
    };

    let found = |kind: &str, name: &str| -> Vec<serde_json::Map<String, serde_json::Value>> {
        let mut request = DescribeRequest::new(kind).with_name(name);
        request.catalog = server.catalog.clone();
        request.schema = server.schema.clone();
        server
            .session
            .describe(&request)
            .unwrap_or_else(|error| panic!("{product:?}: describe {kind} {name}: {error}"))
            .items
            .into_iter()
            .filter(|item| item.get("name").and_then(serde_json::Value::as_str) == Some(name))
            .collect()
    };

    // The routine: one statement per overload, as `drop_sql` writes it.
    let routines = found(kind, &routine);
    assert_eq!(routines.len(), creates.len(), "{product:?}: {routines:?}");
    let drops: Vec<String> = match product {
        Product::Postgres => {
            let mut arguments: Vec<String> = routines
                .iter()
                .map(|item| {
                    assert_eq!(
                        item.get("routine_kind").and_then(serde_json::Value::as_str),
                        Some("f"),
                        "{item:?}"
                    );
                    string(item, "arguments")
                })
                .collect();
            arguments.sort();
            assert_eq!(arguments, ["a integer", "a integer, b text"]);
            arguments
                .iter()
                .map(|arguments| format!("DROP FUNCTION {schema}.{routine}({arguments})"))
                .collect()
        }
        Product::Db2 => {
            let specifics: Vec<String> = routines
                .iter()
                .map(|item| string(item, "specific_name"))
                .collect();
            assert_ne!(specifics[0], specifics[1], "{routines:?}");
            specifics
                .iter()
                .map(|specific| format!("DROP SPECIFIC FUNCTION {schema}.{specific}"))
                .collect()
        }
        Product::MsSql => vec![format!(
            "EXEC {catalog}.sys.sp_executesql N'DROP PROCEDURE {schema}.{routine}'"
        )],
        Product::MySql | Product::MariaDb => {
            vec![format!("DROP PROCEDURE {catalog}.{routine}")]
        }
        Product::Oracle => vec![format!("DROP FUNCTION {schema}.{routine}")],
        Product::TiDb | Product::Cockroach | Product::Firebird => {
            unreachable!("not a product of this suite")
        }
    };
    server.run(&drops);
    assert!(
        found(kind, &routine).is_empty(),
        "{product:?}: {drops:?} left the routine"
    );

    // The trigger: through its table on PostgreSQL, by its name elsewhere.
    if has_trigger {
        let triggers = found("triggers", &trigger);
        assert_eq!(triggers.len(), 1, "{product:?}: {triggers:?}");
        assert!(
            string(&triggers[0], "table").eq_ignore_ascii_case(&table),
            "{product:?}: {triggers:?}"
        );
        let drop = match product {
            Product::Postgres => format!("DROP TRIGGER {trigger} ON {schema}.{table}"),
            Product::MsSql => {
                format!("EXEC {catalog}.sys.sp_executesql N'DROP TRIGGER {schema}.{trigger}'")
            }
            Product::MySql | Product::MariaDb => format!("DROP TRIGGER {catalog}.{trigger}"),
            Product::Oracle | Product::Db2 => format!("DROP TRIGGER {schema}.{trigger}"),
            Product::TiDb | Product::Cockroach | Product::Firebird => {
                unreachable!("not a product of this suite")
            }
        };
        server.run(std::slice::from_ref(&drop));
        assert!(
            found("triggers", &trigger).is_empty(),
            "{product:?}: {drop} left the trigger"
        );
    }

    // Oracle files a packaged routine under its package, the catalog of the
    // listing, which is what keeps it out of a drop of its own.
    if product == Product::Oracle {
        let package = server.fresh("drop_pkg");
        let member = server.fresh("drop_pm");
        later(format!("drop package {package}"));
        server.exec(&format!(
            "create or replace package {package} as procedure {member}; end;"
        ));
        server.exec(&format!(
            "create or replace package body {package} as procedure {member} is \
             begin null; end; end;"
        ));
        let members = found("procedures", &member);
        assert_eq!(members.len(), 1, "{members:?}");
        assert_eq!(string(&members[0], "catalog"), package);
    }
}

// --- sequences -------------------------------------------------------------

/// A MariaDB sequence, asked for the way the explorer asks: the database as
/// the catalog, no schema.
///
/// The `SEQUENCES` view answered `def` for the catalog, so a request naming the
/// database filtered every sequence out and the folder stayed empty; and the
/// view only exists from 11.5, so on older servers there was nothing to filter.
#[test]
fn mariadb_lists_its_sequences_under_the_database() {
    let server = server!(Product::MariaDb);
    let sequence = server.fresh("seq");
    server.exec(&format!(
        "create sequence {sequence} start with 100 increment by 5 minvalue 10 \
         maxvalue 100000 cycle cache 20 comment 'order numbers'"
    ));
    let _sequence = DropOnExit {
        server: &server,
        drop: format!("drop sequence if exists {sequence}"),
    };

    let describe = |name: Option<&str>| {
        let mut request = DescribeRequest::new("sequences");
        request.catalog = server.catalog.clone();
        request.name = name.map(str::to_string);
        server
            .session
            .describe(&request)
            .unwrap_or_else(|error| panic!("describe sequences: {error}"))
            .items
    };

    let listed = describe(None);
    let item = listed
        .iter()
        .find(|item| string(item, "name") == sequence)
        .unwrap_or_else(|| panic!("{sequence} is not among {listed:?}"));
    assert_eq!(
        item.get("catalog"),
        Some(&serde_json::json!(server.catalog))
    );
    assert_eq!(item.get("schema"), Some(&serde_json::Value::Null));
    assert_eq!(string(item, "start_value"), "100");
    assert_eq!(string(item, "increment"), "5");
    assert_eq!(string(item, "min_value"), "10");
    assert_eq!(string(item, "max_value"), "100000");
    assert_eq!(string(item, "cache"), "20");
    assert_eq!(item.get("cycle"), Some(&serde_json::json!(true)));
    assert_eq!(string(item, "data_type").to_lowercase(), "bigint");
    assert_eq!(remarks(item).as_deref(), Some("order numbers"));

    // And by name, which is how the detail panel asks.
    let one = describe(Some(&sequence));
    assert_eq!(one.len(), 1, "{one:?}");
    assert_eq!(string(&one[0], "name"), sequence);
}

/// A fraction of a second reaches the grid as the server holds it.
///
/// MariaDB Connector/J drops the leading zeros of a fraction below six digits
/// of precision — a `DATETIME(3)` holding `.064` reads as `….64000` — and the
/// grid's text was the driver's: an edit saved it back as `.640`, and a
/// backup restored that. The bridge mends it from the value
/// (`codec/DriverText.java`); a fraction the driver writes right stays as the
/// driver writes it.
#[test]
fn mariadb_reads_a_fraction_of_a_second_as_the_server_holds_it() {
    let server = server!(Product::MariaDb);
    let table = server.table("frac");
    server.exec(&format!(
        "create table {table} (id int primary key, t3 datetime(3), ts3 timestamp(3) null, \
         d5 datetime(5), d6 datetime(6))"
    ));
    server.exec(&format!(
        "insert into {table} values \
         (1, '2026-11-21 02:21:39.064', '2026-11-21 02:21:39.006', \
             '2026-11-21 02:21:39.00006', '2026-11-21 02:21:39.000064'), \
         (2, '2026-11-21 02:21:39.123', '2026-11-21 02:21:39.5', \
             '2026-11-21 02:21:39.12345', '2026-11-21 02:21:39.123456')"
    ));
    let batch = fetch(
        &server.session,
        &format!("select t3, ts3, d5, d6 from {table} order by id"),
    );
    let row = |at: usize| {
        (0..4)
            .map(|column| text(&batch, at, column).unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row(0),
        [
            "2026-11-21 02:21:39.064000",
            "2026-11-21 02:21:39.006000",
            "2026-11-21 02:21:39.000060",
            "2026-11-21 02:21:39.000064",
        ]
    );
    assert_eq!(
        row(1),
        [
            "2026-11-21 02:21:39.123000",
            "2026-11-21 02:21:39.500000",
            "2026-11-21 02:21:39.123450",
            "2026-11-21 02:21:39.123456",
        ],
        "what the driver writes right"
    );
}

/// The same over the binary protocol, where the driver writes a `TIME`'s
/// fraction wrong too (`.005` as `….5000`) — a `TIME` beyond a day or below
/// zero included — and a `DATETIME`'s as over the text protocol.
#[test]
fn mariadb_reads_a_time_over_the_binary_protocol_as_the_server_holds_it() {
    let server = server!(Product::MariaDb);
    let table = server.table("bfrac");
    server.exec(&format!(
        "create table {table} (id int primary key, t3 time(3), t5 time(5), d3 datetime(3))"
    ));
    server.exec(&format!(
        "insert into {table} values \
         (1, '10:00:00.005', '125:00:00.00006', '2026-11-21 02:21:39.064'), \
         (2, '-838:59:59.005', '10:00:00.12345', '2026-11-21 02:21:39.123')"
    ));
    let url = std::env::var(Product::MariaDb.url_var()).expect("the server is up");
    let separator = if url.contains('?') { '&' } else { '?' };
    let binary = connect(
        Product::MariaDb,
        &format!("{url}{separator}useServerPrepStmts=true"),
    );
    let batch = binary
        .execute(
            &StatementSpec::new(format!(
                "select t3, t5, d3 from {table} where id > ? order by id"
            ))
            .with_params([rudbman_jdbc::Param::I64(0)]),
        )
        .unwrap_or_else(|error| panic!("{error}"))
        .fetch(10)
        .expect("the batch decodes");
    let row = |at: usize| {
        (0..3)
            .map(|column| text(&batch, at, column).unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row(0),
        [
            "10:00:00.005000",
            "125:00:00.000060",
            "2026-11-21 02:21:39.064000"
        ]
    );
    assert_eq!(
        row(1),
        [
            "-838:59:59.005000",
            "10:00:00.123450",
            "2026-11-21 02:21:39.123000"
        ]
    );
    binary.close().expect("closes");
}

/// MariaDB through its profile on `mysql` answers a sequence exactly as the
/// built-in does — listed, read by name, and written with its own `CREATE` —
/// where MySQL, the profile's base, has no sequences at all: the script's
/// `sequences` and the profile's `texts.sequence` stand for MariaDB's own
/// vendor (`docs/dialect-profiles.md`, §9).
#[test]
fn mariadb_through_a_profile_answers_its_sequences_as_the_built_in_does() {
    let server = server!(Product::MariaDb);
    let profiled = server!(Product::MariaDb, mariadb_on_mysql());
    let sequence = server.fresh("pseq");
    server.exec(&format!(
        "create sequence {sequence} start with 100 increment by 5 minvalue 10 \
         maxvalue 100000 cycle cache 20 comment 'order numbers'"
    ));
    let _sequence = DropOnExit {
        server: &server,
        drop: format!("drop sequence if exists {sequence}"),
    };
    let describe = |session: &Session, name: Option<&str>| {
        let mut request = DescribeRequest::new("sequences");
        request.catalog = server.catalog.clone();
        request.name = name.map(str::to_string);
        session
            .describe(&request)
            .unwrap_or_else(|error| panic!("describe sequences: {error}"))
            .items
    };
    // Of a whole listing, only this test's sequence: the other tests make
    // and drop theirs meanwhile.
    let ours = |items: Vec<serde_json::Map<String, serde_json::Value>>| {
        items
            .into_iter()
            .filter(|item| string(item, "name") == sequence)
            .collect::<Vec<_>>()
    };
    for name in [None, Some(sequence.as_str())] {
        let built_in = ours(describe(&server.session, name));
        assert_eq!(built_in.len(), 1, "{built_in:?}");
        assert_eq!(
            ours(describe(&profiled.session, name)),
            built_in,
            "by {name:?}"
        );
    }
    let ddl = |session: &Session| {
        session
            .describe_object_ddl(
                server.catalog.as_deref(),
                None,
                &sequence,
                ObjectKind::Sequence,
                DdlSource::Auto,
            )
            .unwrap_or_else(|error| panic!("ddl of {sequence}: {error}"))
            .ddl
    };
    assert_eq!(ddl(&profiled.session), ddl(&server.session));
}

// --- every kind of object ----------------------------------------------------

on_every_product!(lists_and_quotes_every_kind_of_object => every_kind);

/// A table, a view, a sequence and a trigger, each listed by the request the
/// explorer's folder sends and each answered with its own `CREATE` — the
/// procedure and the function are [`routines`]'.
///
/// The view is the one that was wrong: every product but MySQL's family and H2
/// answered it with the `CREATE TABLE` its column list rebuilds into, a
/// different object a reader would take for this one. Sequences and triggers
/// had no `CREATE` at all, and triggers were not listed. MySQL refuses
/// `CREATE TRIGGER` from an account without `SUPER` while binary logging is on,
/// as it does `CREATE FUNCTION`, so there that half runs only where the server
/// allows it.
fn every_kind(server: &Server) {
    let product = server.product;
    let table = server.table("obj");
    let view = server.view("objv");
    let sequence = server.fresh("objseq");
    let trigger = server.fresh("objtrg");
    let note = server.col("note");
    // `not null` spelled out: Db2 refuses a key column that is not, where the
    // others imply it.
    server.exec(&format!(
        "create table {table} (id int not null primary key, {note} varchar(20))"
    ));
    server.exec(&format!(
        "create view {view} as select id from {table} where id > 0"
    ));

    let has_sequences = product != Product::MySql;
    // Firebird's sequences keep no cache to set.
    let cache = if product == Product::Firebird {
        ""
    } else {
        " cache 20"
    };
    let _sequence = has_sequences.then(|| {
        server.exec(&format!(
            "create sequence {sequence} start with 100 increment by 5{cache}"
        ));
        DropOnExit {
            server,
            drop: format!("drop sequence {sequence}"),
        }
    });

    let mut guards = Vec::new();
    let create_trigger = match product {
        Product::Postgres | Product::Cockroach => {
            let function = server.fresh("objtrgfn");
            server.exec(&format!(
                "create function {function}() returns trigger language plpgsql \
                 as $$ begin return new; end $$"
            ));
            guards.push(DropOnExit {
                server,
                drop: format!("drop function if exists {function}() cascade"),
            });
            format!(
                "create trigger {trigger} before insert or update on {table} \
                 for each row execute function {function}()"
            )
        }
        Product::MySql | Product::MariaDb => format!(
            "create trigger {trigger} before insert on {table} for each row \
             set new.note = upper(new.note)"
        ),
        Product::MsSql => {
            format!("create trigger {trigger} on {table} after insert as begin set nocount on; end")
        }
        Product::Oracle => format!(
            "create or replace trigger {trigger} before insert on {table} for each row \
             begin :new.{note} := upper(:new.{note}); end;"
        ),
        Product::Db2 => format!(
            "create or replace trigger {trigger} no cascade before insert on {table} \
             referencing new as n for each row set n.{note} = upper(n.{note})"
        ),
        Product::Firebird => format!(
            "create trigger {trigger} for {table} before insert as \
             begin new.{note} = upper(new.{note}); end"
        ),
        // TiDB has no triggers.
        Product::TiDb => String::new(),
    };
    let has_trigger = !create_trigger.is_empty()
        && match server
            .session
            .execute(&StatementSpec::new(create_trigger.clone()))
        {
            Ok(_) => true,
            Err(error) if product == Product::MySql && error.to_string().contains("SUPER") => {
                println!("skipped the trigger half: MySQL wants SUPER for it here: {error}");
                false
            }
            Err(error) => panic!("{product:?}: {create_trigger}: {error}"),
        };

    let describe = |kind: &str, name: Option<&str>, types: Option<&[&str]>| {
        let mut request = DescribeRequest::new(kind);
        request.catalog = server.catalog.clone();
        request.schema = server.schema.clone();
        request.name = name.map(str::to_string);
        if let Some(types) = types {
            request.table_pattern = name.map(str::to_string);
            request.name = None;
            request.types = Some(types.iter().map(|t| (*t).to_string()).collect());
        }
        server
            .session
            .describe(&request)
            .unwrap_or_else(|error| panic!("{product:?}: describe {kind}: {error}"))
            .items
    };
    let names = |items: &[serde_json::Map<String, serde_json::Value>]| -> Vec<String> {
        items.iter().map(|item| string(item, "name")).collect()
    };

    // The explorer's folders, as it asks for them.
    assert_eq!(
        names(&describe("tables", Some(&table), Some(&["TABLE"]))),
        std::slice::from_ref(&table),
        "{product:?}"
    );
    assert_eq!(
        names(&describe(
            "tables",
            Some(&view),
            Some(&["VIEW", "MATERIALIZED VIEW"])
        )),
        std::slice::from_ref(&view),
        "{product:?}"
    );
    let mut objects = vec![
        (table.clone(), ObjectKind::Table, "TABLE"),
        (view.clone(), ObjectKind::View, "VIEW"),
    ];
    if has_sequences {
        let listed = describe("sequences", Some(&sequence), None);
        assert_eq!(
            names(&listed),
            std::slice::from_ref(&sequence),
            "{product:?}"
        );
        assert_eq!(string(&listed[0], "increment"), "5", "{product:?}");
        objects.push((sequence.clone(), ObjectKind::Sequence, "SEQUENCE"));
    }
    if has_trigger {
        let listed = describe("triggers", Some(&trigger), None);
        assert_eq!(
            names(&listed),
            std::slice::from_ref(&trigger),
            "{product:?}: {listed:?}"
        );
        assert_eq!(string(&listed[0], "table"), table, "{product:?}");
        assert!(
            string(&listed[0], "events").contains("INSERT"),
            "{product:?}: {listed:?}"
        );
        objects.push((trigger.clone(), ObjectKind::Trigger, "TRIGGER"));
    }

    for (name, kind, word) in objects {
        let ddl = server
            .session
            .describe_object_ddl(
                server.catalog.as_deref(),
                server.schema.as_deref(),
                &name,
                kind,
                DdlSource::Auto,
            )
            .unwrap_or_else(|error| panic!("{product:?}: ddl of {kind:?} {name}: {error}"));
        let upper = ddl.ddl.to_uppercase();
        assert!(
            upper.contains(word) && upper.contains(&name.to_uppercase()),
            "{product:?} {kind:?}: {}",
            ddl.ddl
        );
        if kind == ObjectKind::View {
            assert!(!upper.contains("CREATE TABLE"), "{product:?}: {}", ddl.ddl);
        }
        if kind != ObjectKind::Table {
            assert!(
                !ddl.is_reconstructed(),
                "{product:?} {kind:?}: {}",
                ddl.source
            );
        }
        // The account and the plan that made the object are not the object.
        for clause in ["DEFINER=", "ALGORITHM=", "SQL SECURITY"] {
            assert!(!upper.contains(clause), "{product:?} {kind:?}: {}", ddl.ddl);
        }

        // Laid out, the text is the same statement.
        let formatted = format_ddl(&ddl.ddl, server.dialect());
        let squeezed = |text: &str| -> String {
            text.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_uppercase()
        };
        assert_eq!(squeezed(&formatted), squeezed(&ddl.ddl), "{product:?}");
        println!("{product:?} {kind:?} ({}):\n{formatted}\n", ddl.source);
    }

    // PostgreSQL browses the database it connected to and no other, so that
    // is the one catalog it lists.
    if product == Product::Postgres {
        let catalogs = server
            .session
            .describe(&DescribeRequest::new("catalogs"))
            .expect("catalogs")
            .items;
        assert_eq!(
            names(&catalogs),
            [scalar(&server.session, "select current_database()")]
        );
    }

    // Connector/J answers getExportedKeys once per unique key of the parent;
    // the bridge answers the one foreign key once.
    if matches!(product, Product::MySql | Product::MariaDb) {
        let parent = server.table("fkp");
        let child = server.table("fkc");
        server.exec(&format!(
            "create table {parent} (id int primary key, code varchar(10) not null unique)"
        ));
        server.exec(&format!(
            "create table {child} (id int primary key, parent_id int not null, \
             foreign key (parent_id) references {parent}(id))"
        ));
        let exported = server.describe("exported_keys", &parent);
        assert_eq!(exported.len(), 1, "{product:?}: {exported:?}");
    }
}

// --- dialect profiles ------------------------------------------------------

on_products!(a_session_answers_from_its_dialect_profile => profile_answers:
    mysql MySql,
    mariadb MariaDb,
);

/// A session opened with a dialect profile answers from the profile's
/// `bridge` half, and as the profile's base where the half says nothing
/// (`docs/dialect-profiles.md`, §4.3) — and a session opened with none finds
/// the profile whose `detect` names the server's product.
///
/// The MySQL family only: its trigger catalog is the one a hand-written query
/// reads the same way on both servers, and a profile needs a server of its
/// base to be tested against.
fn profile_answers(server: &Server) {
    let product = server.product;
    let catalog = server
        .catalog
        .clone()
        .expect("the MySQL family has a database");
    let table = server.table("profiled");
    let trigger = server.name(&format!("{table}_tr"));
    server.exec(&format!(
        "CREATE TABLE {table} (id INT PRIMARY KEY, note VARCHAR(20))"
    ));
    let trigger_create = format!(
        "CREATE TRIGGER {trigger} BEFORE INSERT ON {table} FOR EACH ROW SET NEW.note = 'x'"
    );
    let has_trigger = match server.session.execute(&StatementSpec::new(trigger_create)) {
        Ok(_) => true,
        Err(error) if product == Product::MySql && error.to_string().contains("SUPER") => {
            println!("skipped the trigger half: MySQL wants SUPER for it here: {error}");
            false
        }
        Err(error) => panic!("{product:?}: {error}"),
    };

    let base = match product {
        Product::MySql => "mysql",
        _ => "mariadb",
    };
    let bridge = serde_json::json!({
        "triggers": {
            "sql": "SELECT TRIGGER_SCHEMA, NULL, TRIGGER_NAME, EVENT_OBJECT_TABLE, \
                    ACTION_TIMING, EVENT_MANIPULATION, 'ROW', 'Y', 'from the profile' \
                    FROM information_schema.TRIGGERS WHERE 1 = 1",
            "filters": {
                "catalog": "TRIGGER_SCHEMA",
                "schema": "TRIGGER_SCHEMA",
                "name": "TRIGGER_NAME",
            },
            "order_by": "1, 3",
        },
        // No text of its own: a table's DDL is rebuilt from the metadata.
        "texts": { "table": null },
    });
    let url = std::env::var(product.url_var()).expect("the server is up");
    let (user, password) = product.credentials();
    let open = |profile: Option<serde_json::Value>, detect: Vec<serde_json::Value>| {
        let mut spec = ConnectionSpec::new(url.clone(), product.driver_class())
            .with_credentials(user.clone(), password.clone())
            .with_jars([product.jar()]);
        spec.profile = profile;
        spec.detect_profiles = detect;
        Session::open(jvm(), &spec).unwrap_or_else(|error| panic!("{product:?}: {error}"))
    };
    let remarks_of = |session: &Session| {
        let request = DescribeRequest::new("triggers")
            .with_catalog(&catalog)
            .with_name(&trigger);
        session
            .describe(&request)
            .unwrap_or_else(|error| panic!("{product:?}: {error}"))
            .items
            .iter()
            .map(remarks)
            .collect::<Vec<_>>()
    };
    let native_ddl =
        |session: &Session| session.describe_ddl(Some(&catalog), None, &table, DdlSource::Native);

    let profiled = open(
        Some(serde_json::json!({ "id": "marked", "base": base, "bridge": bridge })),
        Vec::new(),
    );
    if has_trigger {
        assert_eq!(
            remarks_of(&profiled),
            [Some("from the profile".to_string())],
            "{product:?}: the profile's trigger query"
        );
        assert_eq!(
            remarks_of(&server.session),
            [None],
            "{product:?}: and only the profiled session's"
        );
    }
    assert!(
        native_ddl(&profiled).is_err(),
        "{product:?}: `texts.table: null` leaves no text of the server's own"
    );
    assert!(
        native_ddl(&server.session).is_ok_and(|ddl| ddl.is_native()),
        "{product:?}: which the base has"
    );
    let rebuilt = profiled
        .describe_ddl(Some(&catalog), None, &table, DdlSource::Auto)
        .unwrap_or_else(|error| panic!("{product:?}: {error}"));
    assert!(rebuilt.is_reconstructed(), "{product:?}: {}", rebuilt.ddl);
    assert!(
        rebuilt.ddl.contains("PRIMARY KEY"),
        "{product:?}: the base's reconstruction: {}",
        rebuilt.ddl
    );
    profiled.close().expect("closes");

    // Opened with no profile of its own, a session takes the first whose
    // words its product name holds.
    let detected = open(
        None,
        vec![
            serde_json::json!({ "id": "elsewhere", "base": "generic",
                                "bridge": { "detect": ["no such product"] } }),
            serde_json::json!({ "id": "found", "base": base,
                                "bridge": { "detect": [base], "texts": { "table": null } } }),
        ],
    );
    assert!(
        native_ddl(&detected).is_err(),
        "{product:?}: the detected profile answers"
    );
    detected.close().expect("closes");
}

// --- rows, pages, plans and backups -----------------------------------------

on_products!(edits_pages_explains_and_backs_up_rows => rows_and_backup:
    tidb TiDb,
    cockroach Cockroach,
    firebird Firebird,
);

/// A planned statement's bind value as the bridge takes it.
fn bind(value: &rudbman_sql::DmlValue) -> rudbman_jdbc::Param {
    use rudbman_jdbc::Param;
    use rudbman_sql::DmlKind;
    let Some(text) = value.text() else {
        return Param::Null;
    };
    match value.kind() {
        DmlKind::I64 => Param::I64(text.parse().expect("the planner was given an integer")),
        DmlKind::Decimal => Param::Decimal(text.to_string()),
        DmlKind::Bool => Param::Bool(text == "true"),
        DmlKind::Date => Param::Date(text.to_string()),
        DmlKind::Time => Param::Time(text.to_string()),
        DmlKind::Timestamp => Param::Timestamp(text.to_string()),
        DmlKind::Str | DmlKind::Bytes => Param::Str(text.to_string()),
    }
}

/// The paths the grid and the backup take on a product a shipped profile
/// describes: the grid's edits as `plan_edits` plans them, sent with their
/// binds; a page read through the profile's page clause; a plan read through
/// its `EXPLAIN`; and a backup of a table, a view and a sequence with their
/// rows, which, run back with the script splitter, gives the rows and the
/// sequence back as they were.
///
/// Each runs in a namespace of its own where the product has one — a
/// database on TiDB, a schema on CockroachDB — so that the backup holds this
/// test's objects and nothing a test beside it is making; Firebird's tests
/// take turns.
fn rows_and_backup(server: &Server) {
    use rudbman_jdbc::{BackupDataOptions, BackupObjects, BackupSpec, DdlOptions};
    use rudbman_sql::{DmlKind, DmlValue, RowUpdate};
    let product = server.product;
    let space = server.fresh("bk");
    let _space = match product {
        Product::TiDb => {
            server.exec(&format!("create database {space}"));
            Some(DropOnExit {
                server,
                drop: format!("drop database if exists {space}"),
            })
        }
        Product::Cockroach => {
            server.exec(&format!("create schema {space}"));
            Some(DropOnExit {
                server,
                drop: format!("drop schema if exists {space} cascade"),
            })
        }
        _ => None,
    };
    let path = |name: &str| -> Vec<String> {
        match product {
            Product::TiDb | Product::Cockroach => vec![space.clone(), name.to_string()],
            _ => vec![name.to_string()],
        }
    };
    let qualified = |name: &str| {
        server
            .dialect()
            .qualify(path(name).iter().map(String::as_str))
    };
    let (table, view, sequence) = (
        server.fresh("rows"),
        server.fresh("rowsv"),
        server.fresh("rowseq"),
    );
    let (t, v, s) = (qualified(&table), qualified(&view), qualified(&sequence));
    let mut cleanup = Vec::new();
    if product == Product::Firebird {
        // No namespace to drop whole: each object, the view first.
        for drop in [
            format!("drop view {v}"),
            format!("drop table {t}"),
            format!("drop sequence {s}"),
        ] {
            cleanup.push(DropOnExit { server, drop });
        }
    }
    let (id, note, qty) = (server.col("id"), server.col("note"), server.col("qty"));

    let mut create = TableCreate::new(path(&table));
    create
        .columns
        .push(ColumnDef::new("id", "integer").with_not_null(true));
    create.columns.push(ColumnDef::new("note", "varchar(20)"));
    create.columns.push(ColumnDef::new("qty", "integer"));
    create
        .constraints
        .push(TableConstraint::primary_key(["id"]));
    server.run(&plan_create(&create, server.dialect()).expect("plans"));
    server.exec(&format!(
        "create view {v} as select {id}, {note} from {t} where {qty} > 0"
    ));
    server.exec(&format!("create sequence {s} start with 10 increment by 1"));

    // The grid's edits: five rows in, one changed, one gone.
    let read = || {
        let batch = fetch(
            &server.session,
            &format!("select {id}, {note}, {qty} from {t} order by {id}"),
        );
        (0..batch.rows())
            .map(|row| {
                (0..3)
                    .map(|c| text(&batch, row, c).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect::<Vec<_>>()
    };
    let apply = |edits: &TableEdits| {
        for statement in plan_edits(edits, server.dialect()).expect("the edits plan") {
            server
                .session
                .execute(
                    &StatementSpec::new(statement.sql.clone())
                        .with_params(statement.values.iter().map(bind)),
                )
                .unwrap_or_else(|error| panic!("{product:?}: {}: {error}", statement.sql));
        }
    };
    let mut edits = TableEdits::new(path(&table), ["id", "note", "qty"]).with_key([0]);
    for n in 1..=5 {
        edits.inserts.push(vec![
            InsertCell::Set(DmlValue::new(DmlKind::I64, n.to_string())),
            InsertCell::Set(DmlValue::new(DmlKind::Str, format!("n{n}"))),
            InsertCell::Set(DmlValue::new(DmlKind::I64, (n * 10).to_string())),
        ]);
    }
    apply(&edits);
    let mut edits = TableEdits::new(path(&table), ["id", "note", "qty"]).with_key([0]);
    edits.updates.push(RowUpdate {
        key: vec![DmlValue::new(DmlKind::I64, "3")],
        set: vec![(2, DmlValue::new(DmlKind::I64, "300"))],
    });
    edits.deletes.push(vec![DmlValue::new(DmlKind::I64, "2")]);
    apply(&edits);
    let rows = read();
    assert_eq!(
        rows,
        ["1|n1|10", "3|n3|300", "4|n4|40", "5|n5|50"],
        "{product:?}"
    );

    // A page, through the profile's clause.
    let clause = server
        .dialect()
        .page_clause(2, 2)
        .expect("the product pages");
    let page = fetch(
        &server.session,
        &format!("select {id} from {t} order by {id} {clause}"),
    );
    assert_eq!(
        (0..page.rows())
            .map(|row| text(&page, row, 0).unwrap_or_default())
            .collect::<Vec<_>>(),
        ["4", "5"],
        "{product:?}: {clause}"
    );

    // A plan, where the profile has a way to ask for one; Firebird has none.
    match rudbman_sql::explain(*server.dialect(), &format!("select {id} from {t}")) {
        Some(explain) => {
            for sql in &explain.before {
                server.exec(sql);
            }
            let plan = fetch(&server.session, &explain.plan);
            assert!(plan.rows() > 0, "{product:?}: {}", explain.plan);
            for sql in &explain.after {
                server.exec(sql);
            }
        }
        None => assert_eq!(product, Product::Firebird, "only Firebird has no EXPLAIN"),
    }

    // The sequence moved on from its start, to be resumed where it stands.
    let next = match product {
        Product::TiDb => format!("select nextval({s})"),
        Product::Cockroach => format!("select nextval('{s}')"),
        _ => format!("select next value for {s} from rdb$database"),
    };
    for _ in 0..3 {
        scalar(&server.session, &next);
    }

    let dir = tempfile::tempdir().expect("a folder for the backup");
    let file = dir.path().join("backup.sql");
    let mut spec = BackupSpec::new(&file)
        .with_ddl(DdlOptions::included().with_drop(true))
        .with_objects(BackupObjects::all())
        .with_data(BackupDataOptions::included());
    spec = match product {
        Product::TiDb => spec.with_catalog(space.clone()),
        Product::Cockroach => spec.with_schema(space.clone()),
        _ => spec,
    };
    let mut job = server
        .session
        .start_backup(&spec)
        .expect("the backup starts");
    let end = (0..2400)
        .find_map(|_| {
            let progress = job.poll().expect("the job answers a poll");
            if progress.is_terminal() {
                return Some(progress);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
            None
        })
        .expect("the backup ends");
    assert_eq!(end.state, JobState::Done, "{product:?}: {end:?}");
    assert!(end.errors.is_empty(), "{product:?}: {:?}", end.errors);
    let script = std::fs::read_to_string(&file).expect("the backup is UTF-8");
    println!("{product:?} backup:\n{script}");

    // Run back over the schema: its DROPs first, then everything again.
    let statements = rudbman_sql::split_script(&script, server.dialect())
        .unwrap_or_else(|error| panic!("{product:?}: the backup splits: {error:?}"));
    for statement in &statements {
        server
            .session
            .execute(&StatementSpec::new(statement.sql.clone()))
            .unwrap_or_else(|error| {
                panic!(
                    "{product:?}: line {}: {}\n{error}",
                    statement.line, statement.sql
                )
            });
    }
    assert_eq!(read(), rows, "{product:?}: the rows came back");
    let view_rows = fetch(&server.session, &format!("select count(*) from {v}"));
    assert_eq!(
        text(&view_rows, 0, 0).as_deref(),
        Some("4"),
        "{product:?}: the view came back"
    );
    // Past the last value handed out: at the next one, or on TiDB at the next
    // block no node has cached, which is where it resumes so that no cached
    // value is handed out twice.
    let resumed: i64 = scalar(&server.session, &next).parse().expect("a number");
    if product == Product::TiDb {
        assert!(resumed > 12, "TiDb: the sequence resumes at {resumed}");
    } else {
        assert_eq!(resumed, 13, "{product:?}: the sequence resumes");
    }
}
