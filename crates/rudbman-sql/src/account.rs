//! The statements that make, change and drop a user or a role.
//!
//! The users and roles dialog stages these from its form — a name, a
//! password, whether the account is locked — and runs them with the grants
//! [`crate::grant`] writes. What differs from product to product is the
//! record here, [`AccountSpelling`], one row per dialect in that dialect's own
//! file and read through [`Dialect::account_spelling`]; the writer matches on
//! its fields and never on which product it is.
//!
//! # A password is in the text
//!
//! No product takes a password as a bind parameter in `CREATE USER`, so the
//! statements written here carry it as a literal. The dialog writes them twice:
//! once with the password, to run, and once with a mask in its place, to show
//! — and nothing it shows or keeps holds the first.
//!
//! # What is refused
//!
//! A statement a product has no spelling for is an [`AccountRefusal`] rather
//! than a guess: Db2 keeps no users of its own (they are the operating
//! system's), and a product whose `CREATE USER` needs a password is not sent
//! one without.

use crate::Dialect;
use crate::grant::{Principal, PrincipalKind, account_name, string};

/// How a product spells the statements of this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccountSpelling {
    /// How a user is created.
    pub create_user: CreateUser,
    /// How a user's password is changed.
    pub change_password: ChangePassword,
    /// How a password is written.
    pub password: PasswordLiteral,
    /// Whether `CREATE USER` needs a password.
    pub password_required: bool,
    /// How an account is locked and unlocked.
    pub lock: AccountLock,
    /// Whether a user can be dropped. Not on Db2, whose users are not its
    /// own to drop.
    pub drop_user: bool,
}

impl AccountSpelling {
    /// `CREATE USER u PASSWORD 'p'`, which is Firebird's and HSQLDB's — the
    /// standard has no `CREATE USER` — and what each product's row starts
    /// from.
    pub(crate) const STANDARD: Self = Self {
        create_user: CreateUser::Password,
        change_password: ChangePassword::Password,
        password: PasswordLiteral::String,
        password_required: true,
        lock: AccountLock::None,
        drop_user: true,
    };
}

/// How a user is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateUser {
    /// `CREATE USER u PASSWORD 'p'`: Firebird, H2.
    Password,
    /// `CREATE USER u [WITH PASSWORD 'p']`: PostgreSQL.
    WithPassword,
    /// `CREATE USER u [IDENTIFIED BY p]`: Oracle, the MySQL family.
    IdentifiedBy,
    /// `CREATE LOGIN [u] WITH PASSWORD = N'p'` and a user for it, or a user
    /// `WITHOUT LOGIN`: SQL Server, whose database users stand on server
    /// logins.
    Login,
    /// None at all: Db2, whose users are the operating system's.
    None,
}

/// How a user's password is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangePassword {
    /// `ALTER USER u PASSWORD 'p'`: Firebird.
    Password,
    /// `ALTER USER u SET PASSWORD 'p'`: H2.
    SetPassword,
    /// `ALTER USER u WITH PASSWORD 'p'`: PostgreSQL.
    WithPassword,
    /// `ALTER USER u IDENTIFIED BY p`: Oracle, the MySQL family.
    IdentifiedBy,
    /// `ALTER LOGIN [l] WITH PASSWORD = N'p'`: SQL Server, on the user's
    /// login.
    Login,
    /// None: Db2.
    None,
}

/// How a password is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordLiteral {
    /// A string literal, `'p'`, its backslashes doubled where they escape.
    String,
    /// `N'p'`: SQL Server.
    NationalString,
    /// `"p"`: Oracle, whose password is an identifier, and which no password
    /// with a `"` in it can be written as.
    Quoted,
}

/// How an account is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountLock {
    /// There is no lock to set here.
    None,
    /// `ALTER USER u ACCOUNT LOCK` and `ACCOUNT UNLOCK`: Oracle, the MySQL
    /// family.
    AccountLock,
}

/// Why a statement of this module was not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountRefusal {
    /// The product keeps no users of its own to create, change or drop.
    NoUsers,
    /// The product's `CREATE USER` needs a password, and there was none.
    PasswordRequired,
    /// The password holds a character the product's spelling cannot carry.
    PasswordQuote,
    /// The user's password is its login's, and the user has none.
    NoLogin,
    /// The product has no lock to set.
    NoLock,
}

/// The statements that create the user `name` — `user@host` on the MySQL
/// family — with `password`, if one is given.
pub fn create_user(
    dialect: &Dialect,
    name: &str,
    password: Option<&str>,
) -> Result<Vec<String>, AccountRefusal> {
    let spelling = dialect.account_spelling();
    let password = password.filter(|password| !password.is_empty());
    if spelling.create_user == CreateUser::None {
        return Err(AccountRefusal::NoUsers);
    }
    if password.is_none() && spelling.password_required {
        return Err(AccountRefusal::PasswordRequired);
    }
    let user = account_name(dialect, name);
    let secret = password
        .map(|password| literal(dialect, spelling, password))
        .transpose()?;
    Ok(match (spelling.create_user, secret) {
        (CreateUser::None, _) => unreachable!("refused above"),
        (CreateUser::Login, Some(secret)) => vec![
            format!("CREATE LOGIN {user} WITH PASSWORD = {secret};"),
            format!("CREATE USER {user} FOR LOGIN {user};"),
        ],
        (CreateUser::Login, None) => vec![format!("CREATE USER {user} WITHOUT LOGIN;")],
        (_, None) => vec![format!("CREATE USER {user};")],
        (CreateUser::Password, Some(secret)) => {
            vec![format!("CREATE USER {user} PASSWORD {secret};")]
        }
        (CreateUser::WithPassword, Some(secret)) => {
            vec![format!("CREATE USER {user} WITH PASSWORD {secret};")]
        }
        (CreateUser::IdentifiedBy, Some(secret)) => {
            vec![format!("CREATE USER {user} IDENTIFIED BY {secret};")]
        }
    })
}

/// The statement that creates the role `name`.
pub fn create_role(dialect: &Dialect, name: &str) -> String {
    format!("CREATE ROLE {};", account_name(dialect, name))
}

/// The statement that gives the user `name` the password `password`.
///
/// `login` is the user's login, where its password is the login's: SQL
/// Server's.
pub fn change_password(
    dialect: &Dialect,
    name: &str,
    login: Option<&str>,
    password: &str,
) -> Result<String, AccountRefusal> {
    let spelling = dialect.account_spelling();
    let user = account_name(dialect, name);
    let secret = literal(dialect, spelling, password)?;
    Ok(match spelling.change_password {
        ChangePassword::None => return Err(AccountRefusal::NoUsers),
        ChangePassword::Password => format!("ALTER USER {user} PASSWORD {secret};"),
        ChangePassword::SetPassword => format!("ALTER USER {user} SET PASSWORD {secret};"),
        ChangePassword::WithPassword => format!("ALTER USER {user} WITH PASSWORD {secret};"),
        ChangePassword::IdentifiedBy => format!("ALTER USER {user} IDENTIFIED BY {secret};"),
        ChangePassword::Login => {
            let login = login
                .filter(|login| !login.trim().is_empty())
                .ok_or(AccountRefusal::NoLogin)?;
            format!(
                "ALTER LOGIN {} WITH PASSWORD = {secret};",
                dialect.quote_ident(login)
            )
        }
    })
}

/// The statement that locks the user `name`, or unlocks it.
pub fn set_locked(dialect: &Dialect, name: &str, locked: bool) -> Result<String, AccountRefusal> {
    match dialect.account_spelling().lock {
        AccountLock::None => Err(AccountRefusal::NoLock),
        AccountLock::AccountLock => Ok(format!(
            "ALTER USER {} ACCOUNT {};",
            account_name(dialect, name),
            if locked { "LOCK" } else { "UNLOCK" }
        )),
    }
}

/// The statement that drops `principal`.
///
/// Never with `CASCADE`: a user that owns something is refused by the
/// server, and what it owns is the user's to move or drop first.
pub fn drop_principal(
    dialect: &Dialect,
    principal: Principal<'_>,
) -> Result<String, AccountRefusal> {
    let name = account_name(dialect, principal.name);
    match principal.kind {
        PrincipalKind::Role => Ok(format!("DROP ROLE {name};")),
        _ if !dialect.account_spelling().drop_user => Err(AccountRefusal::NoUsers),
        _ => Ok(format!("DROP USER {name};")),
    }
}

/// Whether locking a user can be written here.
pub fn can_lock(dialect: &Dialect) -> bool {
    dialect.account_spelling().lock != AccountLock::None
}

/// `password` as the product writes it.
fn literal(
    dialect: &Dialect,
    spelling: &AccountSpelling,
    password: &str,
) -> Result<String, AccountRefusal> {
    Ok(match spelling.password {
        PasswordLiteral::Quoted if password.contains('"') => {
            return Err(AccountRefusal::PasswordQuote);
        }
        PasswordLiteral::Quoted => format!("\"{password}\""),
        PasswordLiteral::NationalString => format!("N{}", string(password)),
        PasswordLiteral::String if dialect.syntax().backslash_escapes => {
            string(&password.replace('\\', "\\\\"))
        }
        PasswordLiteral::String => string(password),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str) -> Principal<'_> {
        Principal {
            name,
            kind: PrincipalKind::User,
        }
    }

    fn role(name: &str) -> Principal<'_> {
        Principal {
            name,
            kind: PrincipalKind::Role,
        }
    }

    #[test]
    fn each_product_creates_a_user_its_own_way() {
        let cases = [
            (
                Dialect::POSTGRES,
                "alice",
                vec!["CREATE USER alice WITH PASSWORD 'it''s';"],
            ),
            (
                Dialect::MYSQL,
                "alice@%",
                vec![r"CREATE USER 'alice'@'%' IDENTIFIED BY 'it''s';"],
            ),
            (
                Dialect::ORACLE,
                "ALICE",
                vec![r#"CREATE USER ALICE IDENTIFIED BY "it's";"#],
            ),
            (
                Dialect::MSSQL,
                "alice",
                vec![
                    "CREATE LOGIN alice WITH PASSWORD = N'it''s';",
                    "CREATE USER alice FOR LOGIN alice;",
                ],
            ),
            (
                Dialect::H2,
                "ALICE",
                vec!["CREATE USER ALICE PASSWORD 'it''s';"],
            ),
            (
                Dialect::GENERIC,
                "ALICE",
                vec!["CREATE USER ALICE PASSWORD 'it''s';"],
            ),
        ];
        for (dialect, name, expected) in cases {
            assert_eq!(
                create_user(&dialect, name, Some("it's")).unwrap(),
                expected,
                "{}",
                dialect.name()
            );
        }
    }

    #[test]
    fn a_user_without_a_password_is_created_only_where_one_is_optional() {
        assert_eq!(
            create_user(&Dialect::POSTGRES, "bob", None).unwrap(),
            ["CREATE USER bob;"]
        );
        assert_eq!(
            create_user(&Dialect::MYSQL, "bob@localhost", Some("")).unwrap(),
            ["CREATE USER 'bob'@'localhost';"]
        );
        assert_eq!(
            create_user(&Dialect::MSSQL, "bob", None).unwrap(),
            ["CREATE USER bob WITHOUT LOGIN;"]
        );
        assert_eq!(
            create_user(&Dialect::ORACLE, "BOB", None),
            Err(AccountRefusal::PasswordRequired)
        );
        assert_eq!(
            create_user(&Dialect::H2, "BOB", None),
            Err(AccountRefusal::PasswordRequired)
        );
        assert_eq!(
            create_user(&Dialect::DB2, "BOB", Some("x")),
            Err(AccountRefusal::NoUsers)
        );
    }

    #[test]
    fn a_password_is_escaped_for_the_literal_it_goes_in() {
        // MySQL's backslash is an escape inside a string.
        assert_eq!(
            create_user(&Dialect::MYSQL, "a@%", Some(r"x\'y")).unwrap(),
            [r"CREATE USER 'a'@'%' IDENTIFIED BY 'x\\''y';"]
        );
        // PostgreSQL's is not.
        assert_eq!(
            change_password(&Dialect::POSTGRES, "a", None, r"x\y").unwrap(),
            r"ALTER USER a WITH PASSWORD 'x\y';"
        );
        // Oracle's password is an identifier, and no `"` fits in one.
        assert_eq!(
            create_user(&Dialect::ORACLE, "A", Some("say \"hi\"")),
            Err(AccountRefusal::PasswordQuote)
        );
    }

    #[test]
    fn a_password_is_changed_on_the_user_or_on_its_login() {
        assert_eq!(
            change_password(&Dialect::ORACLE, "SCOTT", None, "tiger").unwrap(),
            r#"ALTER USER SCOTT IDENTIFIED BY "tiger";"#
        );
        assert_eq!(
            change_password(&Dialect::MARIADB, "app@%", None, "pw").unwrap(),
            "ALTER USER 'app'@'%' IDENTIFIED BY 'pw';"
        );
        assert_eq!(
            change_password(&Dialect::H2, "SA", None, "pw").unwrap(),
            "ALTER USER SA SET PASSWORD 'pw';"
        );
        assert_eq!(
            change_password(&Dialect::GENERIC, "SYSDBA", None, "pw").unwrap(),
            "ALTER USER SYSDBA PASSWORD 'pw';"
        );
        assert_eq!(
            change_password(&Dialect::MSSQL, "clerk", Some("clerk_login"), "pw").unwrap(),
            "ALTER LOGIN clerk_login WITH PASSWORD = N'pw';"
        );
        assert_eq!(
            change_password(&Dialect::MSSQL, "clerk", None, "pw"),
            Err(AccountRefusal::NoLogin)
        );
        assert_eq!(
            change_password(&Dialect::DB2, "JANE", None, "pw"),
            Err(AccountRefusal::NoUsers)
        );
    }

    #[test]
    fn an_account_is_locked_where_the_product_has_a_lock() {
        assert_eq!(
            set_locked(&Dialect::ORACLE, "SCOTT", true).unwrap(),
            "ALTER USER SCOTT ACCOUNT LOCK;"
        );
        assert_eq!(
            set_locked(&Dialect::MYSQL, "app@%", false).unwrap(),
            "ALTER USER 'app'@'%' ACCOUNT UNLOCK;"
        );
        assert!(can_lock(&Dialect::MARIADB));
        assert!(!can_lock(&Dialect::POSTGRES));
        assert_eq!(
            set_locked(&Dialect::POSTGRES, "a", true),
            Err(AccountRefusal::NoLock)
        );
    }

    #[test]
    fn roles_are_created_and_dropped_alike_everywhere() {
        assert_eq!(
            create_role(&Dialect::POSTGRES, "app_rw"),
            "CREATE ROLE app_rw;"
        );
        assert_eq!(
            create_role(&Dialect::MYSQL, "reader"),
            "CREATE ROLE reader;"
        );
        assert_eq!(
            create_role(&Dialect::DB2, "AUDITOR"),
            "CREATE ROLE AUDITOR;"
        );
        assert_eq!(
            drop_principal(&Dialect::MYSQL, role("reader@%")).unwrap(),
            "DROP ROLE 'reader'@'%';"
        );
        assert_eq!(
            drop_principal(&Dialect::MSSQL, role("Mixed Case")).unwrap(),
            r#"DROP ROLE "Mixed Case";"#
        );
        assert_eq!(
            drop_principal(&Dialect::POSTGRES, user("alice")).unwrap(),
            "DROP USER alice;"
        );
        assert_eq!(
            drop_principal(&Dialect::DB2, user("JANE")),
            Err(AccountRefusal::NoUsers)
        );
    }
}
