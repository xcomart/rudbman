//! What the users and roles dialog works on: the principals a connection
//! lists, what each holds, and the changes staged against them.
//!
//! Kept apart from the dialog's widgets so that the part that decides what
//! runs — which statements a set of staged changes comes to, in which order,
//! and which of them are done once a run stops part way — is plain data and
//! can be tested without a window.
//!
//! # Reading
//!
//! The bridge's four `DESCRIBE` kinds (`users`, `roles`, `privileges`,
//! `role_members`; architecture document, §6) answer the lists. Every one of
//! them is read the way the bridge reads its catalogs: what a login without
//! the administrator's views may see is still an answer, so a short list is
//! not a failure.
//!
//! # Staging
//!
//! Nothing the dialog's form does touches the server. Each action becomes a
//! [`Change`] — a user created, a password changed, a grant or a revoke, a
//! drop — and [`plan`] writes the statements for the whole list in one go,
//! in the order a server can take them: what is created first, what is
//! dropped last. A password is a [`Secret`], and the statements are written
//! twice: with it, to run, and with a mask, to show.

use std::fmt;

use gpui::SharedString;
use rudbman_jdbc::{DescribeRequest, Session};
use rudbman_sql::{
    AccountRefusal, Dialect, Grant, GrantLevel, Principal, PrincipalKind, change_password,
    create_role, create_user, drop_principal, grant_statements, member_statement,
    revoke_statements, set_locked,
};

use crate::i18n::ts;
use crate::table_detail::{flag, items, text};

/// What a password is shown as.
pub const MASK: &str = "********";

/// A password the user typed.
///
/// Its `Debug` is the mask, so that a change logged or shown in a test
/// failure does not carry it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// `password`, held.
    pub fn new(password: impl Into<String>) -> Self {
        Self(password.into())
    }

    /// The password, for the statement that runs.
    fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

/// A user or a role, by what it is and its name — `user@host` on the MySQL
/// family.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    /// Users first, then roles.
    pub role: bool,
    /// The name.
    pub name: String,
}

impl Key {
    /// A user's key.
    pub fn user(name: impl Into<String>) -> Self {
        Self {
            role: false,
            name: name.into(),
        }
    }

    /// A role's key.
    pub fn role(name: impl Into<String>) -> Self {
        Self {
            role: true,
            name: name.into(),
        }
    }

    /// What it is, for [`rudbman_sql::grant`].
    pub fn kind(&self) -> PrincipalKind {
        if self.role {
            PrincipalKind::Role
        } else {
            PrincipalKind::User
        }
    }

    /// The principal, for [`rudbman_sql::grant`].
    pub fn principal(&self) -> Principal<'_> {
        Principal {
            name: &self.name,
            kind: self.kind(),
        }
    }
}

/// One user or role, as the catalog lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// What it is and its name.
    pub key: Key,
    /// The user part of the name, on the MySQL family; the name elsewhere.
    pub user: String,
    /// The host part, on the MySQL family.
    pub host: Option<String>,
    /// The catalog's comment on it.
    pub remarks: Option<String>,
    /// Its other properties, by the bridge's key, in the order sent.
    pub properties: Vec<(String, serde_json::Value)>,
}

impl Account {
    /// Whether the account is locked, where the catalog says: MySQL's
    /// `account_locked`, Oracle's `ACCOUNT_STATUS`.
    pub fn locked(&self) -> Option<bool> {
        self.properties
            .iter()
            .find_map(|(key, value)| match (key.as_str(), value) {
                ("locked", serde_json::Value::Bool(locked)) => Some(*locked),
                ("locked", serde_json::Value::String(text)) => {
                    Some(matches!(text.trim(), "Y" | "y" | "YES" | "yes" | "1"))
                }
                ("account_status", serde_json::Value::String(status)) => {
                    Some(status.to_ascii_uppercase().contains("LOCKED"))
                }
                _ => None,
            })
    }

    /// The login a SQL Server user stands on, whose password is its own.
    pub fn login(&self) -> Option<&str> {
        self.properties
            .iter()
            .find_map(|(key, value)| match (key.as_str(), value) {
                ("login", serde_json::Value::String(login)) if !login.trim().is_empty() => {
                    Some(login.as_str())
                }
                _ => None,
            })
    }

    /// The properties as rows of a two-column table: a label in the active
    /// language and the value as text.
    pub fn property_rows(&self) -> Vec<(SharedString, SharedString)> {
        let mut rows = vec![(ts!("security.name"), SharedString::from(self.user.clone()))];
        if let Some(host) = &self.host {
            rows.push((ts!("security.host"), SharedString::from(host.clone())));
        }
        if let Some(remarks) = &self.remarks {
            rows.push((ts!("security.remarks"), SharedString::from(remarks.clone())));
        }
        for (key, value) in &self.properties {
            let value = match value {
                serde_json::Value::Bool(true) => ts!("security.flag_yes"),
                serde_json::Value::Bool(false) => ts!("security.flag_no"),
                serde_json::Value::String(text) => SharedString::from(text.clone()),
                serde_json::Value::Null => continue,
                other => SharedString::from(other.to_string()),
            };
            rows.push((property_label(key), value));
        }
        rows
    }
}

/// One grant a user or a role holds, as the catalog listed it, or as the
/// dialog's form staged it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldGrant {
    /// Where it reaches.
    pub level: GrantLevel,
    /// The privilege, or at [`GrantLevel::Role`] the role held.
    pub privilege: String,
    /// The database it is in, or the one it is on.
    pub catalog: Option<String>,
    /// The schema it is in, or the one it is on.
    pub schema: Option<String>,
    /// `TABLE`, `VIEW`, `SEQUENCE`, `FUNCTION`, ...
    pub object_type: Option<String>,
    /// The object it is on.
    pub object: Option<String>,
    /// The column it is on.
    pub column: Option<String>,
    /// Who granted it, where the catalog says.
    pub grantor: Option<String>,
    /// Whether it may be passed on.
    pub grantable: bool,
    /// Whether it is a `DENY`.
    pub denied: bool,
}

impl HeldGrant {
    /// A role held, with or without the right to pass it on.
    pub fn role(role: impl Into<String>, admin: bool) -> Self {
        Self {
            level: GrantLevel::Role,
            privilege: role.into(),
            catalog: None,
            schema: None,
            object_type: None,
            object: None,
            column: None,
            grantor: None,
            grantable: admin,
            denied: false,
        }
    }

    /// The grant as [`rudbman_sql::grant`] takes it.
    pub fn as_grant(&self) -> Grant<'_> {
        Grant {
            level: self.level,
            privilege: &self.privilege,
            catalog: self.catalog.as_deref(),
            schema: self.schema.as_deref(),
            object_type: self.object_type.as_deref(),
            object: self.object.as_deref(),
            column: self.column.as_deref(),
            grantable: self.grantable,
            denied: self.denied,
        }
    }

    /// Whether `other` is the same grant: the same privilege on the same
    /// thing. Who granted it and with which option is not part of it.
    pub fn same(&self, other: &HeldGrant) -> bool {
        self.level == other.level
            && self.privilege.eq_ignore_ascii_case(&other.privilege)
            && self.catalog == other.catalog
            && self.schema == other.schema
            && self.object == other.object
            && self.column == other.column
    }

    /// What the grant is on, as one line: `app.person (note)`, a schema, a
    /// database, or nothing for a role or a system privilege.
    pub fn target(&self) -> Option<String> {
        match self.level {
            GrantLevel::Role | GrantLevel::System => None,
            GrantLevel::Database => self.catalog.clone(),
            GrantLevel::Schema => self.schema.clone().or_else(|| self.catalog.clone()),
            GrantLevel::Object | GrantLevel::Column => {
                let qualifier = self.schema.as_deref().or(self.catalog.as_deref());
                let mut name = match (qualifier, self.object.as_deref()) {
                    (Some(qualifier), Some(object)) => format!("{qualifier}.{object}"),
                    (None, Some(object)) => object.to_string(),
                    (_, None) => String::new(),
                };
                if let Some(column) = self.column.as_deref() {
                    name.push_str(&format!(" ({column})"));
                }
                Some(name).filter(|name| !name.is_empty())
            }
        }
    }

    /// `WITH GRANT OPTION`, `WITH ADMIN OPTION`, `DENY` or nothing: SQL
    /// words, never translated.
    pub fn option(&self) -> &'static str {
        if self.denied {
            "DENY"
        } else if !self.grantable {
            ""
        } else if self.level == GrantLevel::Role {
            "WITH ADMIN OPTION"
        } else {
            "WITH GRANT OPTION"
        }
    }
}

/// One holder of a role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleMember {
    /// Who.
    pub key: Key,
    /// Whether it may grant the role on.
    pub admin: bool,
}

/// What one principal holds, and who holds a role.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    /// What it holds: the roles granted to it at [`GrantLevel::Role`], and
    /// its privileges.
    pub grants: Vec<HeldGrant>,
    /// For a role: who holds it.
    pub members: Vec<RoleMember>,
}

/// The users, then the roles, of the session's database.
///
/// **Blocks**, and is called from `cx.background_spawn`.
pub fn load_accounts(session: &Session) -> Result<Vec<Account>, String> {
    let mut accounts = Vec::new();
    for (kind, role) in [("users", false), ("roles", true)] {
        for item in items(session, &DescribeRequest::new(kind))? {
            let Some(name) = text(&item, "name") else {
                continue;
            };
            let properties = item
                .get("properties")
                .and_then(serde_json::Value::as_array)
                .map(|pairs| {
                    pairs
                        .iter()
                        .filter_map(|pair| match pair.as_array().map(Vec::as_slice) {
                            Some([serde_json::Value::String(key), value]) => {
                                Some((key.clone(), value.clone()))
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            accounts.push(Account {
                key: Key {
                    role,
                    name: name.to_string(),
                },
                user: text(&item, "user").unwrap_or(name).to_string(),
                host: text(&item, "host").map(str::to_owned),
                remarks: text(&item, "remarks")
                    .map(|remarks| remarks.trim().to_owned())
                    .filter(|remarks| !remarks.is_empty()),
                properties,
            });
        }
    }
    Ok(accounts)
}

/// What `key` holds, and for a role who holds it.
///
/// **Blocks**, like [`load_accounts`].
pub fn load_held(session: &Session, key: &Key) -> Result<Held, String> {
    let mut request = DescribeRequest::new("privileges").with_name(&key.name);
    request.principal = Some(if key.role { "role" } else { "user" }.to_string());
    let grants = items(session, &request)?
        .iter()
        .filter_map(|item| {
            Some(HeldGrant {
                level: GrantLevel::parse(text(item, "level")?)?,
                privilege: text(item, "privilege")?.to_string(),
                catalog: text(item, "catalog").map(str::to_owned),
                schema: text(item, "schema").map(str::to_owned),
                object_type: text(item, "object_type").map(str::to_owned),
                object: text(item, "object").map(str::to_owned),
                column: text(item, "column").map(str::to_owned),
                grantor: text(item, "grantor").map(str::to_owned),
                grantable: flag(item, "grantable").unwrap_or(false),
                denied: flag(item, "denied").unwrap_or(false),
            })
        })
        .collect();
    let members = if key.role {
        items(
            session,
            &DescribeRequest::new("role_members").with_name(&key.name),
        )?
        .iter()
        .filter_map(|item| {
            Some(RoleMember {
                key: Key {
                    role: text(item, "kind") == Some("ROLE"),
                    name: text(item, "name")?.to_string(),
                },
                admin: flag(item, "admin").unwrap_or(false),
            })
        })
        .collect()
    } else {
        Vec::new()
    };
    Ok(Held { grants, members })
}

/// One thing the dialog will do when its changes are run.
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// A new user, with its password where one was given.
    CreateUser {
        /// `user@host` on the MySQL family.
        name: String,
        /// Its password.
        password: Option<Secret>,
    },
    /// A new role.
    CreateRole {
        /// Its name.
        name: String,
    },
    /// A user's new password.
    Password {
        /// The user's name.
        name: String,
        /// Its login, on SQL Server.
        login: Option<String>,
        /// The password.
        password: Secret,
    },
    /// A user locked or unlocked.
    Lock {
        /// The user's name.
        name: String,
        /// Whether it ends up locked.
        locked: bool,
    },
    /// A grant given: a privilege, or at [`GrantLevel::Role`] a role.
    Grant {
        /// Who gets it.
        grantee: Key,
        /// What.
        grant: HeldGrant,
    },
    /// A grant taken back.
    Revoke {
        /// Who loses it.
        grantee: Key,
        /// What.
        grant: HeldGrant,
    },
    /// A user or a role dropped.
    Drop {
        /// Which.
        key: Key,
    },
}

impl Change {
    /// The principal the change is about — for a grant or a revoke, its
    /// grantee.
    pub fn key(&self) -> Key {
        match self {
            Change::CreateUser { name, .. }
            | Change::Password { name, .. }
            | Change::Lock { name, .. } => Key::user(name.clone()),
            Change::CreateRole { name } => Key::role(name.clone()),
            Change::Grant { grantee, .. } | Change::Revoke { grantee, .. } => grantee.clone(),
            Change::Drop { key } => key.clone(),
        }
    }

    /// When it runs: what is created first, then what changes, what is
    /// revoked before what is granted, and what is dropped last.
    fn stage(&self) -> u8 {
        match self {
            Change::CreateUser { .. } | Change::CreateRole { .. } => 0,
            Change::Password { .. } | Change::Lock { .. } => 1,
            Change::Revoke { .. } => 2,
            Change::Grant { .. } => 3,
            Change::Drop { .. } => 4,
        }
    }
}

/// One statement of a plan, and the change it was written for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    /// The index of its change in the staged list.
    pub change: usize,
    /// The statement, with its `;`.
    pub sql: String,
}

/// A change no statement could be written for, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    /// The index of the change.
    pub change: usize,
    /// Why.
    pub reason: AccountRefusal,
}

/// The statements `changes` come to, in the order they run: by
/// [`Change::stage`], and in the order staged within one.
///
/// `reveal` writes the passwords in; without it every password is
/// [`MASK`], which is the text to show.
pub fn plan(dialect: &Dialect, changes: &[Change], reveal: bool) -> Result<Vec<Planned>, Refused> {
    let mut order: Vec<usize> = (0..changes.len()).collect();
    order.sort_by_key(|&index| changes[index].stage());
    let secret = |password: &Secret| -> String {
        if reveal {
            password.reveal().to_string()
        } else {
            MASK.to_string()
        }
    };
    let mut out = Vec::new();
    for index in order {
        let refused = |reason| Refused {
            change: index,
            reason,
        };
        let statements: Vec<String> = match &changes[index] {
            Change::CreateUser { name, password } => {
                // Refused on the password itself, so that a mask never
                // hides one the product cannot take.
                if let Some(password) = password {
                    create_user(dialect, name, Some(password.reveal())).map_err(refused)?;
                }
                create_user(dialect, name, password.as_ref().map(secret).as_deref())
                    .map_err(refused)?
            }
            Change::CreateRole { name } => vec![create_role(dialect, name)],
            Change::Password {
                name,
                login,
                password,
            } => {
                change_password(dialect, name, login.as_deref(), password.reveal())
                    .map_err(refused)?;
                vec![
                    change_password(dialect, name, login.as_deref(), &secret(password))
                        .map_err(refused)?,
                ]
            }
            Change::Lock { name, locked } => {
                vec![set_locked(dialect, name, *locked).map_err(refused)?]
            }
            Change::Grant { grantee, grant } => {
                grant_statements(dialect, grantee.principal(), &[grant.as_grant()])
            }
            Change::Revoke { grantee, grant } => {
                revoke_statements(dialect, grantee.principal(), &[grant.as_grant()])
            }
            Change::Drop { key } => {
                vec![drop_principal(dialect, key.principal()).map_err(refused)?]
            }
        };
        out.extend(
            statements
                .into_iter()
                .map(|sql| Planned { change: index, sql }),
        );
    }
    Ok(out)
}

/// The changes left to run once the first `ran` statements of `planned` have:
/// every change with a statement that did not run, in the order staged.
pub fn left_after(changes: &[Change], planned: &[Planned], ran: usize) -> Vec<Change> {
    let unfinished: std::collections::BTreeSet<usize> =
        planned.iter().skip(ran).map(|step| step.change).collect();
    changes
        .iter()
        .enumerate()
        .filter(|(index, _)| unfinished.contains(index))
        .map(|(_, change)| change.clone())
        .collect()
}

/// `text` with every password `changes` hold masked, as typed and as a
/// string literal spells it.
///
/// For a server's error message, which some products — H2 among them — write
/// with the failed statement's text in it.
pub fn scrub(changes: &[Change], text: &str) -> String {
    let mut spellings: Vec<String> = Vec::new();
    for change in changes {
        let password = match change {
            Change::CreateUser {
                password: Some(password),
                ..
            }
            | Change::Password { password, .. } => password.reveal(),
            _ => continue,
        };
        if password.is_empty() {
            continue;
        }
        let quoted = password.replace('\'', "''");
        for spelling in [
            password.replace('\\', "\\\\"),
            quoted.replace('\\', "\\\\"),
            quoted,
            password.to_owned(),
        ] {
            if !spellings.contains(&spelling) {
                spellings.push(spelling);
            }
        }
    }
    // The longest first, so no shorter spelling leaves a piece of a longer one.
    spellings.sort_by_key(|spelling| std::cmp::Reverse(spelling.len()));
    spellings.iter().fold(text.to_owned(), |text, spelling| {
        text.replace(spelling.as_str(), MASK)
    })
}

/// `statement` as it is sent: without the `;` the script shows, which
/// Oracle's driver refuses.
pub fn runnable(statement: &str) -> String {
    statement
        .trim_end()
        .trim_end_matches(';')
        .trim_end()
        .to_string()
}

/// The `GRANT` statements that give `key` what `held` lists again: its own
/// grants, then — for a role — one statement per member. Empty when it holds
/// nothing and nothing holds it.
pub fn script(dialect: &Dialect, key: &Key, held: &Held) -> String {
    let grants: Vec<Grant<'_>> = held.grants.iter().map(HeldGrant::as_grant).collect();
    let mut lines = grant_statements(dialect, key.principal(), &grants);
    if !held.members.is_empty() {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(held.members.iter().map(|member| {
            member_statement(dialect, &key.name, member.key.principal(), member.admin)
        }));
    }
    lines.join("\n")
}

/// The label of one of a principal's properties, by the bridge's key: the
/// ones it is known to send in the active language, and any other as the
/// catalog spelled it.
pub fn property_label(key: &str) -> SharedString {
    match key {
        "account_status" => ts!("security.prop_account_status"),
        "active" => ts!("security.prop_active"),
        "admin" => ts!("security.prop_admin"),
        "auth_plugin" => ts!("security.prop_auth_plugin"),
        "authentication" => ts!("security.prop_authentication"),
        "builtin" => ts!("security.prop_builtin"),
        "bypass_rls" => ts!("security.prop_bypass_rls"),
        "connection_limit" => ts!("security.prop_connection_limit"),
        "create_db" => ts!("security.prop_create_db"),
        "create_role" => ts!("security.prop_create_role"),
        "created" => ts!("security.prop_created"),
        "default_schema" => ts!("security.prop_default_schema"),
        "default_tablespace" => ts!("security.prop_default_tablespace"),
        "expires" => ts!("security.prop_expires"),
        "inherit" => ts!("security.prop_inherit"),
        "locked" => ts!("security.prop_locked"),
        "locked_since" => ts!("security.prop_locked_since"),
        "login" => ts!("security.prop_login"),
        "modified" => ts!("security.prop_modified"),
        "owner" => ts!("security.prop_owner"),
        "password_changed" => ts!("security.prop_password_changed"),
        "password_expired" => ts!("security.prop_password_expired"),
        "profile" => ts!("security.prop_profile"),
        "replication" => ts!("security.prop_replication"),
        "superuser" => ts!("security.prop_superuser"),
        "temporary_tablespace" => ts!("security.prop_temporary_tablespace"),
        "type" => ts!("security.prop_type"),
        "valid_until" => ts!("security.prop_valid_until"),
        other => SharedString::from(other.to_owned()),
    }
}

/// Why a change could not be written, in the active language.
pub fn refusal_message(reason: AccountRefusal) -> SharedString {
    match reason {
        AccountRefusal::NoUsers => ts!("security.refused_no_users"),
        AccountRefusal::PasswordRequired => ts!("security.refused_password_required"),
        AccountRefusal::PasswordQuote => ts!("security.refused_password_quote"),
        AccountRefusal::NoLogin => ts!("security.refused_no_login"),
        AccountRefusal::NoLock => ts!("security.refused_no_lock"),
    }
}

/// Every property key [`property_label`] has a translation for, for the test
/// that each one still reaches it.
#[cfg(test)]
pub(crate) const PROPERTY_KEYS: [&str; 28] = [
    "account_status",
    "active",
    "admin",
    "auth_plugin",
    "authentication",
    "builtin",
    "bypass_rls",
    "connection_limit",
    "create_db",
    "create_role",
    "created",
    "default_schema",
    "default_tablespace",
    "expires",
    "inherit",
    "locked",
    "locked_since",
    "login",
    "modified",
    "owner",
    "password_changed",
    "password_expired",
    "profile",
    "replication",
    "superuser",
    "temporary_tablespace",
    "type",
    "valid_until",
];

#[cfg(test)]
mod tests {
    use super::*;
    use rudbman_jdbc::StatementSpec;

    #[test]
    fn every_property_key_has_a_label_of_its_own() {
        for key in PROPERTY_KEYS {
            assert_ne!(property_label(key).as_ref(), key, "{key} has no label");
        }
        // A key the bridge adds later is shown as it came, not dropped.
        assert_eq!(property_label("tls_required").as_ref(), "tls_required");
    }

    fn on(schema: &str, object: &str, privilege: &str) -> HeldGrant {
        HeldGrant {
            level: GrantLevel::Object,
            schema: Some(schema.to_string()),
            object: Some(object.to_string()),
            object_type: Some("TABLE".to_string()),
            privilege: privilege.to_string(),
            ..HeldGrant::role("", false)
        }
    }

    #[test]
    fn a_plan_creates_first_drops_last_and_masks_the_password() {
        let pg = Dialect::POSTGRES;
        let changes = vec![
            Change::Drop {
                key: Key::user("old"),
            },
            Change::Grant {
                grantee: Key::user("alice"),
                grant: on("app", "person", "SELECT"),
            },
            Change::CreateUser {
                name: "alice".into(),
                password: Some(Secret::new("s3cret")),
            },
            Change::Revoke {
                grantee: Key::user("bob"),
                grant: HeldGrant::role("app_rw", false),
            },
            Change::CreateRole {
                name: "app_rw".into(),
            },
        ];
        let shown: Vec<String> = plan(&pg, &changes, false)
            .unwrap()
            .into_iter()
            .map(|step| step.sql)
            .collect();
        assert_eq!(
            shown,
            [
                "CREATE USER alice WITH PASSWORD '********';",
                "CREATE ROLE app_rw;",
                "REVOKE app_rw FROM bob;",
                "GRANT SELECT ON TABLE app.person TO alice;",
                "DROP USER old;",
            ]
        );
        let run = plan(&pg, &changes, true).unwrap();
        assert_eq!(run[0].sql, "CREATE USER alice WITH PASSWORD 's3cret';");
        assert_eq!(
            run.iter().map(|step| step.change).collect::<Vec<_>>(),
            [2, 4, 3, 1, 0]
        );
        assert!(!format!("{changes:?}").contains("s3cret"));
    }

    #[test]
    fn a_change_the_product_cannot_spell_is_refused_by_its_index() {
        let changes = vec![
            Change::CreateRole { name: "r".into() },
            Change::CreateUser {
                name: "u".into(),
                password: Some(Secret::new("a\"b")),
            },
        ];
        assert_eq!(
            plan(&Dialect::ORACLE, &changes, false),
            Err(Refused {
                change: 1,
                reason: AccountRefusal::PasswordQuote
            })
        );
    }

    #[test]
    fn an_error_message_never_repeats_a_password() {
        let changes = vec![
            Change::CreateUser {
                name: "BOB".into(),
                password: Some(Secret::new("it's")),
            },
            Change::Password {
                name: "ANN".into(),
                login: None,
                password: Secret::new("s3cret"),
            },
        ];
        let message = "Syntax error in SQL statement \"CREATE USER BOB PASSWORD 'it''s'\"; \
                       ALTER USER ANN SET PASSWORD 's3cret' failed";
        let scrubbed = scrub(&changes, message);
        assert!(
            !scrubbed.contains("it''s") && !scrubbed.contains("s3cret"),
            "{scrubbed}"
        );
        assert!(
            scrubbed.contains(&format!("PASSWORD '{MASK}'")),
            "{scrubbed}"
        );
        assert_eq!(scrub(&[], message), message);
    }

    #[test]
    fn what_is_left_after_a_run_stops_is_every_change_not_finished() {
        let changes = vec![
            Change::CreateUser {
                name: "a".into(),
                password: Some(Secret::new("p")),
            },
            Change::CreateRole { name: "r".into() },
            Change::Drop {
                key: Key::role("x"),
            },
        ];
        let planned = plan(&Dialect::MSSQL, &changes, true).unwrap();
        // The login and the user, the role, the drop.
        assert_eq!(planned.len(), 4);
        // The login ran, the user did not: the whole change is left.
        assert_eq!(left_after(&changes, &planned, 1), changes);
        assert_eq!(left_after(&changes, &planned, 3), [changes[2].clone()]);
        assert!(left_after(&changes, &planned, 4).is_empty());
        assert_eq!(runnable("DROP ROLE x; "), "DROP ROLE x");
    }

    #[test]
    fn a_lock_is_read_from_whichever_property_the_product_sends() {
        let account = |key: &str, value: serde_json::Value| Account {
            key: Key::user("a"),
            user: "a".into(),
            host: None,
            remarks: None,
            properties: vec![(key.to_string(), value)],
        };
        assert_eq!(account("locked", "Y".into()).locked(), Some(true));
        assert_eq!(account("locked", "N".into()).locked(), Some(false));
        assert_eq!(account("locked", true.into()).locked(), Some(true));
        assert_eq!(
            account("account_status", "EXPIRED & LOCKED".into()).locked(),
            Some(true)
        );
        assert_eq!(
            account("account_status", "OPEN".into()).locked(),
            Some(false)
        );
        assert_eq!(account("superuser", true.into()).locked(), None);
        assert_eq!(account("login", "clerk".into()).login(), Some("clerk"));
    }

    /// The round trip on H2: what the plan writes runs, and what is read back
    /// is what was staged.
    #[test]
    fn staged_changes_run_and_read_back_on_h2() {
        let connected = crate::explorer::tests::h2_fixture("security-plan");
        let session = connected.session();

        let changes = vec![
            Change::CreateUser {
                name: "BOB".into(),
                password: Some(Secret::new("pw")),
            },
            Change::CreateRole {
                name: "READER".into(),
            },
            Change::Grant {
                grantee: Key::role("READER"),
                grant: on("APP", "PERSON", "SELECT"),
            },
            Change::Grant {
                grantee: Key::user("BOB"),
                grant: HeldGrant::role("READER", false),
            },
        ];
        for step in plan(&Dialect::H2, &changes, true).unwrap() {
            session
                .execute(&StatementSpec::new(runnable(&step.sql)))
                .unwrap_or_else(|error| panic!("{}: {error}", step.sql));
        }

        let accounts = load_accounts(session).expect("the lists load");
        assert!(
            accounts
                .iter()
                .any(|account| account.key == Key::user("BOB"))
        );
        assert!(
            accounts
                .iter()
                .any(|account| account.key == Key::role("READER"))
        );

        let reader = load_held(session, &Key::role("READER")).expect("the role loads");
        assert!(
            reader
                .grants
                .iter()
                .any(|grant| grant.same(&on("APP", "PERSON", "SELECT"))),
            "{reader:?}"
        );
        assert!(
            reader
                .members
                .iter()
                .any(|member| member.key == Key::user("BOB")),
            "{reader:?}"
        );
        assert_eq!(
            script(&Dialect::H2, &Key::role("READER"), &reader),
            "GRANT SELECT ON APP.PERSON TO READER;\n\nGRANT READER TO BOB;"
        );

        // And back: revoked, then dropped.
        let undo = vec![
            Change::Drop {
                key: Key::user("BOB"),
            },
            Change::Revoke {
                grantee: Key::role("READER"),
                grant: on("APP", "PERSON", "SELECT"),
            },
        ];
        for step in plan(&Dialect::H2, &undo, true).unwrap() {
            session
                .execute(&StatementSpec::new(runnable(&step.sql)))
                .unwrap_or_else(|error| panic!("{}: {error}", step.sql));
        }
        let accounts = load_accounts(session).expect("the lists load");
        assert!(
            !accounts
                .iter()
                .any(|account| account.key == Key::user("BOB"))
        );
        assert!(
            load_held(session, &Key::role("READER"))
                .expect("the role loads")
                .grants
                .is_empty()
        );
    }
}
