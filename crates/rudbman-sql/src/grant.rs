//! The `GRANT` statements that give a user or a role what a catalog says it
//! holds.
//!
//! The explorer's security folders read each principal's grants from the
//! catalog — a row per privilege, at one of six [levels](GrantLevel) — and
//! show them back as the statements that would make them, the way a table's
//! panel shows its `CREATE`. This module writes those statements. What
//! differs from product to product is the record here, [`GrantSpelling`], one
//! row per dialect in that dialect's own file and read through
//! [`Dialect::grant_spelling`]; the writer matches on its fields and never on
//! which product it is.
//!
//! The same rows, turned around, are what [`revoke_statements`] takes back:
//! the users and roles dialog stages a grant or a revoke one row at a time and
//! runs what this module writes for it.
//!
//! Only grants are written here. A user's password cannot be read back, and
//! the attributes a `CREATE USER` would carry differ too much to restate from
//! a list of properties — [`crate::account`] writes the statements that make,
//! change and drop a user or a role from what the dialog's form says instead.
//! Ownership is not a grant either, so what an owner holds by owning is not in
//! the rows to begin with.
//!
//! # Grouping
//!
//! Privileges on one object with the same grant option go in one statement —
//! `GRANT SELECT, INSERT ON app.person TO alice` — and the columns of one
//! privilege on one table go in one column list. A role granted is a
//! statement of its own, as is every `DENY`.

use crate::Dialect;

/// How a product spells the statements of this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrantSpelling {
    /// How the principal a grant goes to is named.
    pub grantee: GranteeSpelling,
    /// How a role is granted.
    pub roles: RoleGrant,
    /// How a privilege that is on no object is granted.
    pub system: SystemGrant,
    /// How a privilege on a database is granted.
    pub database: DatabaseGrant,
    /// How a privilege on a schema is granted.
    pub schema: SchemaGrant,
    /// What says which kind of object a privilege is on.
    pub objects: ObjectKeyword,
    /// Whether one column's privilege can be revoked on its own. Where it
    /// cannot, revoking it revokes the privilege on the whole table, which
    /// takes every column's with it: Oracle and Db2.
    pub column_revoke: bool,
    /// What a revoke of a privilege that may be passed on needs.
    pub grantable_revoke: GrantableRevoke,
    /// Whether a privilege can be denied as well as granted: SQL Server's
    /// `DENY`, which outranks every grant.
    pub deny: bool,
}

impl GrantSpelling {
    /// Standard SQL — and PostgreSQL's, which is it — and what each
    /// product's row starts from.
    pub(crate) const STANDARD: Self = Self {
        grantee: GranteeSpelling::Plain,
        roles: RoleGrant::Grant,
        system: SystemGrant::AdminOption,
        database: DatabaseGrant::Named,
        schema: SchemaGrant::Schema,
        objects: ObjectKeyword::Typed,
        column_revoke: true,
        grantable_revoke: GrantableRevoke::Plain,
        deny: false,
    };
}

/// What revoking a privilege held `WITH GRANT OPTION` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantableRevoke {
    /// A plain `REVOKE`, which takes the option with the privilege.
    Plain,
    /// `REVOKE ... CASCADE`: SQL Server refuses the plain one outright, and
    /// the cascade takes back what the grantee passed on as well.
    Cascade,
}

/// How a grantee is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GranteeSpelling {
    /// Its name, as an identifier.
    Plain,
    /// `'user'@'host'`: the MySQL family, whose account is a user and a host,
    /// listed as `user@host` and split at the last `@`. A name with no `@` —
    /// a MariaDB role — is an identifier.
    Hosted,
    /// `USER u`, `ROLE r` or `GROUP g`: Db2, where one name may be all three.
    Typed,
}

/// How a role is granted to a principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleGrant {
    /// `GRANT r TO u [WITH ADMIN OPTION]`.
    Grant,
    /// `GRANT ROLE r TO USER u [WITH ADMIN OPTION]`: Db2.
    Typed,
    /// `ALTER ROLE r ADD MEMBER u`: SQL Server, whose database roles take
    /// members rather than grants, and have no admin option.
    AddMember,
}

/// How a privilege on no object — Oracle's system privileges, SQL Server's
/// permissions on the database itself, MySQL's global privileges — is
/// granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemGrant {
    /// `GRANT p TO u [WITH ADMIN OPTION]`: Oracle.
    AdminOption,
    /// `GRANT p TO u [WITH GRANT OPTION]`: SQL Server.
    GrantOption,
    /// `GRANT p ON *.* TO u [WITH GRANT OPTION]`: the MySQL family.
    Global,
}

/// How a privilege on a database is granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseGrant {
    /// `ON DATABASE d`: PostgreSQL.
    Named,
    /// `ON DATABASE`, the one connected to: Db2.
    Current,
    /// `ON d.*`: the MySQL family, whose database holds the tables.
    AllTables,
}

/// How a privilege on a schema is granted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaGrant {
    /// `ON SCHEMA s`.
    Schema,
    /// `ON SCHEMA::s`: SQL Server.
    Class,
}

/// What precedes an object's name in `ON`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKeyword {
    /// `ON TABLE t`, `ON SEQUENCE s`, `ON FUNCTION f`, `ON PROCEDURE p`:
    /// standard SQL, PostgreSQL, Db2.
    Typed,
    /// A routine's keyword and nothing for a table: the MySQL family.
    Routines,
    /// Nothing at all: Oracle, SQL Server, H2.
    Bare,
}

/// Where a grant reaches, from the principal outwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GrantLevel {
    /// A role, held.
    Role,
    /// A privilege on no object.
    System,
    /// A privilege on a database.
    Database,
    /// A privilege on a schema.
    Schema,
    /// A privilege on a table, a view, a sequence or a routine.
    Object,
    /// A privilege on some columns of a table.
    Column,
}

impl GrantLevel {
    /// The level as the bridge names it: `role`, `system`, `database`,
    /// `schema`, `object` or `column`.
    pub fn parse(level: &str) -> Option<Self> {
        Some(match level.trim().to_ascii_lowercase().as_str() {
            "role" => Self::Role,
            "system" => Self::System,
            "database" => Self::Database,
            "schema" => Self::Schema,
            "object" => Self::Object,
            "column" => Self::Column,
            _ => return None,
        })
    }
}

/// What kind of principal a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrincipalKind {
    /// A user, or an account.
    User,
    /// A role.
    Role,
    /// An operating system's group, on Db2.
    Group,
}

/// A principal, as the catalog lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Principal<'a> {
    /// Its name; `user@host` for a MySQL-family account.
    pub name: &'a str,
    /// What it is.
    pub kind: PrincipalKind,
}

/// One privilege a principal holds, as the catalog lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant<'a> {
    /// Where it reaches.
    pub level: GrantLevel,
    /// The privilege, or at [`GrantLevel::Role`] the role's name.
    pub privilege: &'a str,
    /// The database it is in: a MySQL database, the one a database privilege
    /// is on.
    pub catalog: Option<&'a str>,
    /// The schema it is in, or the one a schema privilege is on.
    pub schema: Option<&'a str>,
    /// `TABLE`, `VIEW`, `SEQUENCE`, `FUNCTION`, `PROCEDURE`, ...
    pub object_type: Option<&'a str>,
    /// The object it is on.
    pub object: Option<&'a str>,
    /// The column it is on.
    pub column: Option<&'a str>,
    /// Whether it may be passed on.
    pub grantable: bool,
    /// Whether it is SQL Server's `DENY` rather than a grant.
    pub denied: bool,
}

/// The statements that grant `grantee` everything in `grants`, one per
/// element, each terminated with `;`.
///
/// A grant that cannot be written — a database privilege with no database
/// named where the product needs one — is left out rather than guessed at.
pub fn grant_statements(
    dialect: &Dialect,
    grantee: Principal<'_>,
    grants: &[Grant<'_>],
) -> Vec<String> {
    statements(dialect, grantee, grants, Verb::Grant)
}

/// The statements that take from `grantee` everything in `grants`, each
/// terminated with `;`: the [`grant_statements`] of the same rows, turned
/// around.
///
/// A `DENY` is taken back by the same `REVOKE` as a grant, which is SQL
/// Server's rule. A column's privilege on a product that cannot revoke one
/// column's ([`GrantSpelling::column_revoke`]) is revoked on its table, and
/// the privilege goes from every column with it — the only spelling there is.
pub fn revoke_statements(
    dialect: &Dialect,
    grantee: Principal<'_>,
    grants: &[Grant<'_>],
) -> Vec<String> {
    statements(dialect, grantee, grants, Verb::Revoke)
}

/// The statement that takes `role` from `member`.
pub fn member_revoke_statement(dialect: &Dialect, role: &str, member: Principal<'_>) -> String {
    let spelling = dialect.grant_spelling();
    let from = grantee_name(dialect, spelling, member);
    role_revoke(dialect, spelling, role, &from)
}

/// Which way a statement of this module goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Grant,
    Revoke,
}

fn statements(
    dialect: &Dialect,
    grantee: Principal<'_>,
    grants: &[Grant<'_>],
    verb: Verb,
) -> Vec<String> {
    let spelling = dialect.grant_spelling();
    let to = grantee_name(dialect, spelling, grantee);
    let mut out = Vec::new();

    // Grouped in the order the catalog gave them: one statement per target
    // and option, its privileges (or columns) gathered in.
    let mut groups: Vec<(Target<'_>, Vec<&str>)> = Vec::new();
    for grant in grants {
        if grant.level == GrantLevel::Role {
            out.push(match verb {
                Verb::Grant => {
                    role_statement(dialect, spelling, grant.privilege, &to, grant.grantable)
                }
                Verb::Revoke => role_revoke(dialect, spelling, grant.privilege, &to),
            });
            continue;
        }
        // A column's privilege, where one column's cannot be revoked, is
        // revoked on the table.
        let level = match grant.level {
            GrantLevel::Column if verb == Verb::Revoke && !spelling.column_revoke => {
                GrantLevel::Object
            }
            level => level,
        };
        let target = Target {
            level,
            catalog: grant.catalog,
            schema: grant.schema,
            object_type: grant.object_type,
            object: grant.object,
            privilege: (level == GrantLevel::Column).then_some(grant.privilege),
            // A revoke takes the option with the privilege, and only SQL
            // Server's spelling of that differs.
            grantable: grant.grantable,
            // Taken back by the same `REVOKE` as a grant.
            denied: grant.denied && verb == Verb::Grant,
        };
        let item = match level {
            GrantLevel::Column => grant.column.unwrap_or_default(),
            _ => grant.privilege,
        };
        match groups.iter_mut().find(|(known, _)| *known == target) {
            Some((_, items)) if !items.contains(&item) => items.push(item),
            Some(_) => {}
            None => groups.push((target, vec![item])),
        }
    }
    for (target, items) in groups {
        if let Some(statement) = statement(dialect, spelling, &target, &items, &to, verb) {
            out.push(statement);
        }
    }
    out
}

/// The statement that makes `member` a member of `role`, which is how a
/// role's own script lists who holds it.
pub fn member_statement(
    dialect: &Dialect,
    role: &str,
    member: Principal<'_>,
    admin: bool,
) -> String {
    let spelling = dialect.grant_spelling();
    let to = grantee_name(dialect, spelling, member);
    role_statement(dialect, spelling, role, &to, admin)
}

/// One `GRANT` or `DENY`, less what it grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Target<'a> {
    level: GrantLevel,
    catalog: Option<&'a str>,
    schema: Option<&'a str>,
    object_type: Option<&'a str>,
    object: Option<&'a str>,
    /// A column privilege's own privilege, whose columns are the items.
    privilege: Option<&'a str>,
    grantable: bool,
    denied: bool,
}

fn statement(
    dialect: &Dialect,
    spelling: &GrantSpelling,
    target: &Target<'_>,
    items: &[&str],
    to: &str,
    direction: Verb,
) -> Option<String> {
    let (verb, to_word) = match direction {
        Verb::Revoke => ("REVOKE", "FROM"),
        Verb::Grant if target.denied => ("DENY", "TO"),
        Verb::Grant => ("GRANT", "TO"),
    };
    let to = format!("{to_word} {to}");
    let option = |admin: bool| match direction {
        Verb::Revoke => {
            if target.grantable && spelling.grantable_revoke == GrantableRevoke::Cascade {
                " CASCADE"
            } else {
                ""
            }
        }
        Verb::Grant if !target.grantable || target.denied => "",
        Verb::Grant if admin => " WITH ADMIN OPTION",
        Verb::Grant => " WITH GRANT OPTION",
    };
    let privileges = items.join(", ");
    Some(match target.level {
        GrantLevel::Role => unreachable!("a role is written on its own"),
        GrantLevel::System => match spelling.system {
            SystemGrant::AdminOption => format!("{verb} {privileges} {to}{};", option(true)),
            SystemGrant::GrantOption => format!("{verb} {privileges} {to}{};", option(false)),
            SystemGrant::Global => {
                format!("{verb} {privileges} ON *.* {to}{};", option(false))
            }
        },
        GrantLevel::Database => {
            let on = match spelling.database {
                DatabaseGrant::Named => {
                    format!(
                        "DATABASE {}",
                        dialect.quote_ident(nonempty(target.catalog)?)
                    )
                }
                DatabaseGrant::Current => "DATABASE".to_string(),
                DatabaseGrant::AllTables => {
                    format!("{}.*", dialect.quote_ident(nonempty(target.catalog)?))
                }
            };
            format!("{verb} {privileges} ON {on} {to}{};", option(false))
        }
        GrantLevel::Schema => {
            let schema = dialect.quote_ident(nonempty(target.schema)?);
            let on = match spelling.schema {
                SchemaGrant::Schema => format!("SCHEMA {schema}"),
                SchemaGrant::Class => format!("SCHEMA::{schema}"),
            };
            format!("{verb} {privileges} ON {on} {to}{};", option(false))
        }
        GrantLevel::Object => {
            let on = object_name(dialect, spelling, target)?;
            format!("{verb} {privileges} ON {on} {to}{};", option(false))
        }
        GrantLevel::Column => {
            let on = object_name(dialect, spelling, target)?;
            let columns = items
                .iter()
                .map(|column| dialect.quote_ident(column).into_owned())
                .collect::<Vec<_>>()
                .join(", ");
            let privilege = target.privilege.unwrap_or("SELECT");
            format!(
                "{verb} {privilege} ({columns}) ON {on} {to}{};",
                option(false)
            )
        }
    })
}

/// The object a privilege is on, with the keyword the product wants before
/// it, qualified by its schema — or, on the MySQL family, which has none, its
/// database.
fn object_name(dialect: &Dialect, spelling: &GrantSpelling, target: &Target<'_>) -> Option<String> {
    let object = nonempty(target.object)?;
    let qualifier = nonempty(target.schema).or(nonempty(target.catalog));
    let kind = target
        .object_type
        .map(|kind| kind.trim().to_ascii_uppercase())
        .unwrap_or_default();
    if spelling.objects == ObjectKeyword::Bare && kind == "DIRECTORY" {
        // Oracle's directories have no schema.
        return Some(format!("DIRECTORY {}", dialect.quote_ident(object)));
    }
    let name = dialect.qualify(qualifier.into_iter().chain([object]));
    let keyword = match (spelling.objects, kind.as_str()) {
        (ObjectKeyword::Bare, _) => None,
        (_, "FUNCTION") => Some("FUNCTION"),
        (_, "PROCEDURE") => Some("PROCEDURE"),
        (ObjectKeyword::Routines, _) => None,
        (_, "SEQUENCE") => Some("SEQUENCE"),
        (_, "PACKAGE") => Some("PACKAGE"),
        _ => Some("TABLE"),
    };
    Some(match keyword {
        Some(keyword) => format!("{keyword} {name}"),
        None => name,
    })
}

fn role_statement(
    dialect: &Dialect,
    spelling: &GrantSpelling,
    role: &str,
    to: &str,
    admin: bool,
) -> String {
    let role_name = role_name(dialect, spelling, role);
    let option = if admin { " WITH ADMIN OPTION" } else { "" };
    match spelling.roles {
        RoleGrant::Grant => format!("GRANT {role_name} TO {to}{option};"),
        RoleGrant::Typed => format!("GRANT ROLE {role_name} TO {to}{option};"),
        RoleGrant::AddMember => format!("ALTER ROLE {role_name} ADD MEMBER {to};"),
    }
}

fn role_revoke(dialect: &Dialect, spelling: &GrantSpelling, role: &str, from: &str) -> String {
    let role_name = role_name(dialect, spelling, role);
    match spelling.roles {
        RoleGrant::Grant => format!("REVOKE {role_name} FROM {from};"),
        RoleGrant::Typed => format!("REVOKE ROLE {role_name} FROM {from};"),
        RoleGrant::AddMember => format!("ALTER ROLE {role_name} DROP MEMBER {from};"),
    }
}

/// A role as `GRANT` names it: `'r'@'%'` for a MySQL role listed with its
/// host, an identifier everywhere else.
fn role_name(dialect: &Dialect, spelling: &GrantSpelling, role: &str) -> String {
    match spelling.grantee {
        GranteeSpelling::Hosted => hosted(dialect, role),
        _ => dialect.quote_ident(role).into_owned(),
    }
}

/// A user or a role as `CREATE`, `ALTER` and `DROP` name it: the grantee's
/// spelling, less Db2's `USER` or `ROLE` before it.
pub(crate) fn account_name(dialect: &Dialect, name: &str) -> String {
    match dialect.grant_spelling().grantee {
        GranteeSpelling::Hosted => hosted(dialect, name),
        _ => dialect.quote_ident(name).into_owned(),
    }
}

fn grantee_name(dialect: &Dialect, spelling: &GrantSpelling, grantee: Principal<'_>) -> String {
    match spelling.grantee {
        GranteeSpelling::Plain => dialect.quote_ident(grantee.name).into_owned(),
        GranteeSpelling::Hosted => hosted(dialect, grantee.name),
        GranteeSpelling::Typed => {
            let kind = match grantee.kind {
                PrincipalKind::User => "USER",
                PrincipalKind::Role => "ROLE",
                PrincipalKind::Group => "GROUP",
            };
            format!("{kind} {}", dialect.quote_ident(grantee.name))
        }
    }
}

/// `'user'@'host'`, from `user@host` split at its last `@`; a name with none
/// is an identifier.
fn hosted(dialect: &Dialect, name: &str) -> String {
    match name.rsplit_once('@') {
        Some((user, host)) => format!("{}@{}", string(user), string(host)),
        None => dialect.quote_ident(name).into_owned(),
    }
}

pub(crate) fn string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

fn nonempty(part: Option<&str>) -> Option<&str> {
    part.filter(|part| !part.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(level: GrantLevel, privilege: &'static str) -> Grant<'static> {
        Grant {
            level,
            privilege,
            catalog: None,
            schema: None,
            object_type: None,
            object: None,
            column: None,
            grantable: false,
            denied: false,
        }
    }

    fn on(
        schema: &'static str,
        object: &'static str,
        kind: &'static str,
        privilege: &'static str,
    ) -> Grant<'static> {
        Grant {
            schema: Some(schema),
            object: Some(object),
            object_type: Some(kind),
            ..grant(GrantLevel::Object, privilege)
        }
    }

    fn user(name: &str) -> Principal<'_> {
        Principal {
            name,
            kind: PrincipalKind::User,
        }
    }

    #[test]
    fn postgresql_names_each_kind_of_object_and_groups_privileges() {
        let pg = Dialect::POSTGRES;
        let grants = [
            Grant {
                grantable: true,
                ..grant(GrantLevel::Role, "app_rw")
            },
            Grant {
                catalog: Some("shop"),
                ..grant(GrantLevel::Database, "CONNECT")
            },
            Grant {
                schema: Some("app"),
                ..grant(GrantLevel::Schema, "USAGE")
            },
            on("app", "person", "TABLE", "SELECT"),
            on("app", "person", "TABLE", "INSERT"),
            on("app", "seq", "SEQUENCE", "USAGE"),
            on("app", "touch", "FUNCTION", "EXECUTE"),
            Grant {
                level: GrantLevel::Column,
                column: Some("note"),
                ..on("app", "person", "TABLE", "UPDATE")
            },
            Grant {
                level: GrantLevel::Column,
                column: Some("id"),
                ..on("app", "person", "TABLE", "UPDATE")
            },
        ];
        assert_eq!(
            grant_statements(&pg, user("alice"), &grants),
            [
                "GRANT app_rw TO alice WITH ADMIN OPTION;",
                "GRANT CONNECT ON DATABASE shop TO alice;",
                "GRANT USAGE ON SCHEMA app TO alice;",
                "GRANT SELECT, INSERT ON TABLE app.person TO alice;",
                "GRANT USAGE ON SEQUENCE app.seq TO alice;",
                "GRANT EXECUTE ON FUNCTION app.touch TO alice;",
                "GRANT UPDATE (note, id) ON TABLE app.person TO alice;",
            ]
        );
    }

    #[test]
    fn a_grant_option_splits_a_statement() {
        let grants = [
            on("app", "t", "TABLE", "SELECT"),
            Grant {
                grantable: true,
                ..on("app", "t", "TABLE", "INSERT")
            },
        ];
        assert_eq!(
            grant_statements(&Dialect::POSTGRES, user("bob"), &grants),
            [
                "GRANT SELECT ON TABLE app.t TO bob;",
                "GRANT INSERT ON TABLE app.t TO bob WITH GRANT OPTION;",
            ]
        );
    }

    #[test]
    fn the_mysql_family_names_an_account_by_user_and_host() {
        let my = Dialect::MYSQL;
        let grants = [
            grant(GrantLevel::Role, "reader@%"),
            Grant {
                grantable: true,
                ..grant(GrantLevel::System, "PROCESS")
            },
            Grant {
                catalog: Some("shop"),
                ..grant(GrantLevel::Database, "SELECT")
            },
            Grant {
                catalog: Some("shop"),
                object: Some("orders"),
                object_type: Some("TABLE"),
                ..grant(GrantLevel::Object, "DELETE")
            },
            Grant {
                catalog: Some("shop"),
                object: Some("refund"),
                object_type: Some("PROCEDURE"),
                ..grant(GrantLevel::Object, "EXECUTE")
            },
        ];
        assert_eq!(
            grant_statements(&my, user("o'neil@10.0.%"), &grants),
            [
                "GRANT 'reader'@'%' TO 'o''neil'@'10.0.%';",
                "GRANT PROCESS ON *.* TO 'o''neil'@'10.0.%' WITH GRANT OPTION;",
                "GRANT SELECT ON shop.* TO 'o''neil'@'10.0.%';",
                "GRANT DELETE ON shop.orders TO 'o''neil'@'10.0.%';",
                "GRANT EXECUTE ON PROCEDURE shop.refund TO 'o''neil'@'10.0.%';",
            ]
        );
        // A user name may hold an `@`; a host never does.
        assert_eq!(
            member_statement(&my, "reader@%", user("me@work@localhost"), false),
            "GRANT 'reader'@'%' TO 'me@work'@'localhost';"
        );
        // A MariaDB role has no host.
        let table = Grant {
            catalog: Some("shop"),
            object: Some("t"),
            object_type: Some("TABLE"),
            ..grant(GrantLevel::Object, "SELECT")
        };
        assert_eq!(
            grant_statements(&Dialect::MARIADB, user("editor"), &[table]),
            ["GRANT SELECT ON shop.t TO editor;"]
        );
    }

    #[test]
    fn sql_server_adds_members_denies_and_names_a_schema_class() {
        let ms = Dialect::MSSQL;
        let grants = [
            grant(GrantLevel::Role, "db_datareader"),
            grant(GrantLevel::System, "CONNECT"),
            Grant {
                schema: Some("sales"),
                ..grant(GrantLevel::Schema, "SELECT")
            },
            Grant {
                denied: true,
                ..on("dbo", "salary", "TABLE", "SELECT")
            },
        ];
        assert_eq!(
            grant_statements(&ms, user("clerk"), &grants),
            [
                "ALTER ROLE db_datareader ADD MEMBER clerk;",
                "GRANT CONNECT TO clerk;",
                "GRANT SELECT ON SCHEMA::sales TO clerk;",
                "DENY SELECT ON dbo.salary TO clerk;",
            ]
        );
    }

    #[test]
    fn db2_says_what_kind_each_principal_is() {
        let db2 = Dialect::DB2;
        let grants = [
            Grant {
                grantable: true,
                ..grant(GrantLevel::Role, "AUDITOR")
            },
            grant(GrantLevel::Database, "CONNECT"),
            on("APP", "T", "TABLE", "SELECT"),
        ];
        assert_eq!(
            grant_statements(&db2, user("JANE"), &grants),
            [
                "GRANT ROLE AUDITOR TO USER JANE WITH ADMIN OPTION;",
                "GRANT CONNECT ON DATABASE TO USER JANE;",
                "GRANT SELECT ON TABLE APP.T TO USER JANE;",
            ]
        );
        let role = Principal {
            name: "AUDITOR",
            kind: PrincipalKind::Role,
        };
        assert_eq!(
            grant_statements(&db2, role, &[on("APP", "T", "TABLE", "SELECT")]),
            ["GRANT SELECT ON TABLE APP.T TO ROLE AUDITOR;"]
        );
    }

    #[test]
    fn oracle_writes_objects_bare_and_system_privileges_with_their_admin_option() {
        let ora = Dialect::ORACLE;
        let grants = [
            Grant {
                grantable: true,
                ..grant(GrantLevel::System, "CREATE SESSION")
            },
            on("HR", "EMPLOYEES", "TABLE", "SELECT"),
            on("HR", "PAYROLL", "PACKAGE", "EXECUTE"),
            on("SYS", "DATA_PUMP_DIR", "DIRECTORY", "READ"),
        ];
        assert_eq!(
            grant_statements(&ora, user("SCOTT"), &grants),
            [
                "GRANT CREATE SESSION TO SCOTT WITH ADMIN OPTION;",
                "GRANT SELECT ON HR.EMPLOYEES TO SCOTT;",
                "GRANT EXECUTE ON HR.PAYROLL TO SCOTT;",
                "GRANT READ ON DIRECTORY DATA_PUMP_DIR TO SCOTT;",
            ]
        );
    }

    #[test]
    fn a_name_that_needs_quoting_is_quoted() {
        assert_eq!(
            grant_statements(
                &Dialect::POSTGRES,
                user("Mixed Case"),
                &[on("my schema", "order", "TABLE", "SELECT")]
            ),
            [r#"GRANT SELECT ON TABLE "my schema"."order" TO "Mixed Case";"#]
        );
    }

    #[test]
    fn a_database_privilege_with_no_database_named_is_left_out() {
        assert!(
            grant_statements(
                &Dialect::POSTGRES,
                user("x"),
                &[grant(GrantLevel::Database, "CONNECT")]
            )
            .is_empty()
        );
    }

    #[test]
    fn a_revoke_takes_back_what_the_grant_gave() {
        let pg = Dialect::POSTGRES;
        let grants = [
            grant(GrantLevel::Role, "app_rw"),
            Grant {
                grantable: true,
                ..on("app", "person", "TABLE", "SELECT")
            },
            Grant {
                level: GrantLevel::Column,
                column: Some("note"),
                ..on("app", "person", "TABLE", "UPDATE")
            },
        ];
        assert_eq!(
            revoke_statements(&pg, user("alice"), &grants),
            [
                "REVOKE app_rw FROM alice;",
                "REVOKE SELECT ON TABLE app.person FROM alice;",
                "REVOKE UPDATE (note) ON TABLE app.person FROM alice;",
            ]
        );
        assert_eq!(
            member_revoke_statement(&pg, "app_rw", user("bob")),
            "REVOKE app_rw FROM bob;"
        );
    }

    #[test]
    fn each_product_revokes_in_its_own_spelling() {
        // SQL Server takes a member out of a role, takes a DENY back with a
        // REVOKE, and will not revoke a grantable privilege without CASCADE.
        let ms = Dialect::MSSQL;
        let grants = [
            grant(GrantLevel::Role, "db_datareader"),
            Grant {
                denied: true,
                ..on("dbo", "salary", "TABLE", "SELECT")
            },
            Grant {
                grantable: true,
                ..on("dbo", "orders", "TABLE", "INSERT")
            },
        ];
        assert_eq!(
            revoke_statements(&ms, user("clerk"), &grants),
            [
                "ALTER ROLE db_datareader DROP MEMBER clerk;",
                "REVOKE SELECT ON dbo.salary FROM clerk;",
                "REVOKE INSERT ON dbo.orders FROM clerk CASCADE;",
            ]
        );
        // Oracle revokes a column's privilege on the whole table, and a
        // system privilege on nothing.
        let ora = Dialect::ORACLE;
        let column = Grant {
            level: GrantLevel::Column,
            column: Some("SAL"),
            ..on("HR", "EMP", "TABLE", "UPDATE")
        };
        assert_eq!(
            revoke_statements(
                &ora,
                user("SCOTT"),
                &[column, grant(GrantLevel::System, "CREATE SESSION")]
            ),
            [
                "REVOKE UPDATE ON HR.EMP FROM SCOTT;",
                "REVOKE CREATE SESSION FROM SCOTT;",
            ]
        );
        // Db2 says what kind of principal loses it.
        assert_eq!(
            revoke_statements(
                &Dialect::DB2,
                user("JANE"),
                &[
                    grant(GrantLevel::Role, "AUDITOR"),
                    grant(GrantLevel::Database, "CONNECT")
                ]
            ),
            [
                "REVOKE ROLE AUDITOR FROM USER JANE;",
                "REVOKE CONNECT ON DATABASE FROM USER JANE;",
            ]
        );
        // The MySQL family names hosts on both sides.
        assert_eq!(
            revoke_statements(
                &Dialect::MYSQL,
                user("app@%"),
                &[
                    grant(GrantLevel::Role, "reader@%"),
                    grant(GrantLevel::System, "PROCESS")
                ]
            ),
            [
                "REVOKE 'reader'@'%' FROM 'app'@'%';",
                "REVOKE PROCESS ON *.* FROM 'app'@'%';",
            ]
        );
    }

    #[test]
    fn levels_read_as_the_bridge_names_them() {
        assert_eq!(GrantLevel::parse("object"), Some(GrantLevel::Object));
        assert_eq!(GrantLevel::parse(" ROLE "), Some(GrantLevel::Role));
        assert_eq!(GrantLevel::parse("table"), None);
    }
}
