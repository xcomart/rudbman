//! The users and roles dialog: who can log in to a connection's database,
//! which roles there are, what each holds — and changing all of it.
//!
//! Opened from a connection's menus over that connection's session. The list
//! on the left is the catalog's users, then its roles; the right side is one
//! principal's tabs — its properties and password, the roles it holds, its
//! privileges, a role's members, and the `GRANT` script that would give it the
//! same again — or the form for a new one.
//!
//! # Nothing runs until it is reviewed
//!
//! Every edit is staged as a [`Change`] (see [`crate::security`]) and shown
//! in place: a revoked grant struck through, a granted one in the success
//! color, a user to be dropped marked in the list. "Review changes" writes the
//! statements for the whole list, with every password masked, and only "Run"
//! sends them — one at a time, each committed as it goes, the way the
//! explorer's drops run. A run that stops part way keeps the changes that did
//! not finish, so the failure can be fixed and the rest run again.
//!
//! A drop is asked twice: its name typed to stage it, and the review that
//! lists it in the danger color before anything runs. No drop cascades.
//!
//! # Passwords
//!
//! A typed password lives in a masked field until it is staged, then in a
//! [`Secret`], and is written into a statement only on the way to the
//! session. Nothing here goes through the query history, and nothing is
//! logged with a statement's text.

use std::collections::HashMap;

use gpui::{
    App, ClickEvent, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    IntoElement, Render, ScrollHandle, SharedString, Task, Window, div, prelude::*, px, svg,
};
use rudbman_sql::{
    ChangePassword, CreateUser, DatabaseGrant, Dialect, GrantLevel, GranteeSpelling, can_lock,
    create_user,
};
use rugpui::{
    Button, ButtonVariant, Checkbox, ScrollbarExt as _, Segmented, Select, SelectOption,
    SmoothScrollExt, TextInput, Theme, form_row, modal, theme,
};

use crate::connection::SessionHandle;
use crate::i18n::ts;
use crate::icons;
use crate::query::QueryError;
use crate::security::{
    self, Account, Change, Held, HeldGrant, Key, Planned, RoleMember, Secret, left_after, plan,
    runnable,
};

/// Width of the dialog panel.
const DIALOG_WIDTH: f32 = 880.;

/// Width of the list of principals.
const LIST_WIDTH: f32 = 230.;

/// Height of the list and of the tab area beside it, fixed so that moving
/// from a short tab to a long one does not move the buttons under them —
/// while the window has room for it. A shorter window takes it down to
/// [`BODY_MIN_HEIGHT`], the buttons staying in view, and only past that does
/// the whole dialog scroll.
const BODY_HEIGHT: f32 = 440.;

/// The least the list and the tabs give up to a short window.
const BODY_MIN_HEIGHT: f32 = 140.;

/// The levels the privilege form offers, in its order. A role is granted on
/// its own tab, and a column is an object's privilege with a column named.
const LEVELS: [GrantLevel; 4] = [
    GrantLevel::Object,
    GrantLevel::Schema,
    GrantLevel::Database,
    GrantLevel::System,
];

/// The kinds of object the privilege form offers. SQL words, never
/// translated.
const OBJECT_TYPES: [&str; 6] = [
    "TABLE",
    "VIEW",
    "SEQUENCE",
    "FUNCTION",
    "PROCEDURE",
    "PACKAGE",
];

/// Tab order of the dialog, spaced so controls can be inserted without
/// renumbering.
mod tab {
    pub const LIST: isize = 100;
    pub const LIST_LIMIT: isize = 199;
    pub const TABS: isize = 200;
    pub const NAME: isize = 210;
    pub const HOST: isize = 211;
    pub const PASSWORD: isize = 212;
    pub const CONFIRM: isize = 213;
    pub const CREATE: isize = 214;
    pub const LOCK: isize = 215;
    pub const PICK: isize = 220;
    pub const ADMIN: isize = 221;
    pub const ADD: isize = 222;
    pub const LEVEL: isize = 230;
    pub const PRIVILEGES: isize = 231;
    pub const DATABASE: isize = 232;
    pub const SCHEMA: isize = 233;
    pub const OBJECT: isize = 234;
    pub const OBJECT_TYPE: isize = 235;
    pub const COLUMN: isize = 236;
    pub const GRANT_OPTION: isize = 237;
    pub const DENY: isize = 238;
    pub const GRANT: isize = 239;
    pub const ROWS: isize = 300;
    pub const ROWS_LIMIT: isize = 399;
    pub const CONFIRM_INPUT: isize = 400;
    pub const NEW_USER: isize = 500;
    pub const NEW_ROLE: isize = 501;
    pub const DROP: isize = 502;
    pub const CLOSE: isize = 510;
    pub const REVIEW: isize = 511;
}

/// Emitted by [`SecurityDialog`] when the user closes it.
pub enum SecurityDialogEvent {
    /// The dialog was dismissed; the shell should restore focus.
    Dismissed,
}

/// Something read on the session's thread.
enum Loadable<T> {
    Loading,
    Ready(T),
    Failed(SharedString),
}

/// What the right side shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Selection {
    /// The form for a new user.
    NewUser,
    /// The form for a new role.
    NewRole,
    /// One principal, listed or staged.
    Principal(Key),
}

/// One principal's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    General,
    Roles,
    Privileges,
    Members,
    Script,
}

impl Tab {
    fn label(self) -> SharedString {
        match self {
            Tab::General => ts!("security.tab_general"),
            Tab::Roles => ts!("security.tab_roles"),
            Tab::Privileges => ts!("security.tab_privileges"),
            Tab::Members => ts!("security.tab_members"),
            Tab::Script => ts!("security.tab_script"),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Tab::General => "general",
            Tab::Roles => "roles",
            Tab::Privileges => "privileges",
            Tab::Members => "members",
            Tab::Script => "script",
        }
    }
}

/// Which half of the dialog is up.
enum Stage {
    /// The list and the tabs.
    Edit,
    /// The statements the staged changes come to, masked.
    Review(Vec<Planned>),
    /// Those statements running.
    Running(Vec<Planned>),
}

/// Which dropdown is open; one at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dropdown {
    None,
    Level,
    ObjectType,
    Role,
    Member,
}

/// Which question the footer is asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Question {
    None,
    /// Type the selected principal's name to stage its drop.
    Drop,
    /// Throw the staged changes away and close.
    Discard,
}

/// How a row of a grant table stands against the staged changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowState {
    /// In the catalog, and staying.
    Held,
    /// In the catalog, and to be revoked.
    Revoked,
    /// Staged, and to be granted.
    Added,
}

/// A row of one of the grant tables, with the change that toggles it.
struct GridRow {
    cells: Vec<SharedString>,
    state: RowState,
    toggle: Change,
}

/// The users and roles dialog.
///
/// Like the other dialogs, the shell owns it as an [`Entity`], listens for
/// [`SecurityDialogEvent`], and renders it as the last child of a
/// `relative()` root. It renders nothing while [`SecurityDialog::is_open`] is
/// `false`.
pub struct SecurityDialog {
    open: bool,
    focus_handle: FocusHandle,
    pending_focus: bool,
    /// The session everything is read and run on, held while the dialog is
    /// open.
    session: Option<SessionHandle>,
    /// The connection's dialect, which spells every statement.
    dialect: Dialect,
    /// The connection's name, for the title.
    connection_name: SharedString,
    /// Whether the connection's profile is read-only, which nothing here may
    /// change.
    read_only: bool,
    /// The auto-commit the session goes back to after a run.
    auto_commit: bool,
    accounts: Loadable<Vec<Account>>,
    held: HashMap<Key, Loadable<Held>>,
    selected: Option<Selection>,
    tab: Tab,
    changes: Vec<Change>,
    stage: Stage,
    dropdown: Dropdown,
    question: Question,
    /// A message under the tabs, and whether it is a failure.
    notice: Option<(SharedString, bool)>,
    name_input: Entity<TextInput>,
    host_input: Entity<TextInput>,
    password_input: Entity<TextInput>,
    confirm_input: Entity<TextInput>,
    privileges_input: Entity<TextInput>,
    database_input: Entity<TextInput>,
    schema_input: Entity<TextInput>,
    object_input: Entity<TextInput>,
    column_input: Entity<TextInput>,
    drop_input: Entity<TextInput>,
    level: GrantLevel,
    object_type: usize,
    grant_option: bool,
    deny: bool,
    pick_role: Option<String>,
    role_admin: bool,
    pick_member: Option<Key>,
    member_admin: bool,
    list_scroll: ScrollHandle,
    body_scroll: ScrollHandle,
    /// Reading the list, or running the changes. Dropping it abandons what
    /// comes back.
    _task: Option<Task<()>>,
    label_width: gpui::Pixels,
}

impl SecurityDialog {
    /// Builds the dialog, closed.
    pub fn new(cx: &mut Context<Self>) -> Self {
        let field = |cx: &mut Context<Self>, placeholder: &'static str, index: isize| {
            cx.new(move |cx| TextInput::new(cx).placeholder(placeholder).tab_index(index))
        };
        let secret = |cx: &mut Context<Self>, index: isize| {
            cx.new(move |cx| TextInput::new(cx).masked(true).tab_index(index))
        };
        Self {
            open: false,
            focus_handle: cx.focus_handle(),
            pending_focus: false,
            session: None,
            dialect: Dialect::GENERIC,
            connection_name: SharedString::default(),
            read_only: false,
            auto_commit: true,
            accounts: Loadable::Loading,
            held: HashMap::new(),
            selected: None,
            tab: Tab::General,
            changes: Vec::new(),
            stage: Stage::Edit,
            dropdown: Dropdown::None,
            question: Question::None,
            notice: None,
            // The placeholders are examples a server actually takes, not
            // words, so none is translated.
            name_input: field(cx, "app_user", tab::NAME),
            host_input: field(cx, "%", tab::HOST),
            password_input: secret(cx, tab::PASSWORD),
            confirm_input: secret(cx, tab::CONFIRM),
            privileges_input: field(cx, "SELECT, INSERT", tab::PRIVILEGES),
            database_input: field(cx, "shop", tab::DATABASE),
            schema_input: field(cx, "app", tab::SCHEMA),
            object_input: field(cx, "orders", tab::OBJECT),
            column_input: field(cx, "", tab::COLUMN),
            drop_input: field(cx, "", tab::CONFIRM_INPUT),
            level: GrantLevel::Object,
            object_type: 0,
            grant_option: false,
            deny: false,
            pick_role: None,
            role_admin: false,
            pick_member: None,
            member_admin: false,
            list_scroll: ScrollHandle::new(),
            body_scroll: ScrollHandle::new(),
            _task: None,
            label_width: px(rugpui::modal::FORM_LABEL_WIDTH),
        }
    }

    /// Shows the dialog over `session`, reading its users and roles afresh.
    pub fn open(
        &mut self,
        session: SessionHandle,
        dialect: Dialect,
        connection_name: SharedString,
        read_only: bool,
        auto_commit: bool,
        cx: &mut Context<Self>,
    ) {
        self.session = Some(session);
        self.dialect = dialect;
        self.connection_name = connection_name;
        self.read_only = read_only;
        self.auto_commit = auto_commit;
        self.held.clear();
        self.selected = None;
        self.tab = Tab::General;
        self.changes.clear();
        self.stage = Stage::Edit;
        self.dropdown = Dropdown::None;
        self.question = Question::None;
        self.notice = None;
        self.open = true;
        self.pending_focus = true;
        self.reload(cx);
    }

    /// Whether the dialog is visible.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Whether statements are running under it, which nothing but their end
    /// may close it from.
    pub fn is_running(&self) -> bool {
        self.open && matches!(self.stage, Stage::Running(_))
    }

    /// Hides the dialog without emitting an event, throwing away what is
    /// staged.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.pending_focus = false;
        self.session = None;
        self._task = None;
        self.accounts = Loadable::Loading;
        self.held.clear();
        self.changes.clear();
        self.stage = Stage::Edit;
        self.selected = None;
        cx.notify();
    }

    /// Closes the dialog and reports it, so the shell can restore focus.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.emit(SecurityDialogEvent::Dismissed);
        self.close(cx);
    }

    /// Closing as the user asks for it: straight away with nothing staged,
    /// and only after a question with something that has not run.
    fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.is_running() {
            return;
        }
        if self.changes.is_empty() {
            self.dismiss(cx);
        } else {
            self.question = Question::Discard;
            cx.notify();
        }
    }

    /// `Escape`, one layer at a time: an open dropdown, the question in the
    /// footer, the review, and then the dialog.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.dropdown != Dropdown::None {
            self.dropdown = Dropdown::None;
            cx.notify();
            return;
        }
        if self.question != Question::None {
            self.question = Question::None;
            cx.notify();
            return;
        }
        match self.stage {
            Stage::Running(_) => {}
            Stage::Review(_) => {
                self.stage = Stage::Edit;
                cx.notify();
            }
            Stage::Edit => self.request_close(cx),
        }
    }

    /// Reads the users and roles again, and what the selected one holds.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        self.accounts = Loadable::Loading;
        self.held.clear();
        let loading =
            cx.background_spawn(async move { security::load_accounts(session.session()) });
        self._task = Some(cx.spawn(async move |this, cx| {
            let loaded = loading.await;
            this.update(cx, |dialog, cx| {
                dialog.accounts = match loaded {
                    Ok(accounts) => Loadable::Ready(accounts),
                    Err(error) => Loadable::Failed(ts!("security.load_failed", error = error)),
                };
                // A principal that is gone — dropped by the run just made —
                // takes the selection with it.
                if let Some(Selection::Principal(key)) = dialog.selected.clone() {
                    if dialog.known(&key) {
                        dialog.ensure_held(&key, cx);
                    } else {
                        dialog.selected = None;
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The accounts as read, or none while they load.
    fn listed(&self) -> &[Account] {
        match &self.accounts {
            Loadable::Ready(accounts) => accounts,
            _ => &[],
        }
    }

    /// The listed account with `key`.
    fn account(&self, key: &Key) -> Option<&Account> {
        self.listed().iter().find(|account| account.key == *key)
    }

    /// Whether `key` is staged to be created.
    fn staged_create(&self, key: &Key) -> bool {
        self.changes.iter().any(|change| {
            matches!(
                change,
                Change::CreateUser { .. } | Change::CreateRole { .. }
            ) && change.key() == *key
        })
    }

    /// Whether `key` is staged to be dropped.
    fn staged_drop(&self, key: &Key) -> bool {
        self.changes
            .iter()
            .any(|change| matches!(change, Change::Drop { key: dropped } if dropped == key))
    }

    /// Whether `key` is listed or staged.
    fn known(&self, key: &Key) -> bool {
        self.account(key).is_some() || self.staged_create(key)
    }

    /// Every principal the list shows: the listed ones, then the staged ones,
    /// users first.
    fn keys(&self) -> Vec<Key> {
        let mut keys: Vec<Key> = self
            .listed()
            .iter()
            .map(|account| account.key.clone())
            .collect();
        for change in &self.changes {
            if matches!(
                change,
                Change::CreateUser { .. } | Change::CreateRole { .. }
            ) {
                let key = change.key();
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys.sort_by_key(|key| key.role);
        keys
    }

    /// Starts reading what `key` holds, unless it is known already or is not
    /// in the catalog yet.
    fn ensure_held(&mut self, key: &Key, cx: &mut Context<Self>) {
        if self.held.contains_key(key) {
            return;
        }
        if self.account(key).is_none() {
            self.held
                .insert(key.clone(), Loadable::Ready(Held::default()));
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.held.insert(key.clone(), Loadable::Loading);
        let target = key.clone();
        let loading =
            cx.background_spawn(async move { security::load_held(session.session(), &target) });
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let loaded = loading.await;
            this.update(cx, |dialog, cx| {
                // A reload since then has its own read under way.
                if !matches!(dialog.held.get(&key), Some(Loadable::Loading)) {
                    return;
                }
                dialog.held.insert(
                    key,
                    match loaded {
                        Ok(held) => Loadable::Ready(held),
                        Err(error) => Loadable::Failed(SharedString::from(error)),
                    },
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What `key` holds as read, or nothing while it loads.
    fn held_of(&self, key: &Key) -> Option<&Held> {
        match self.held.get(key) {
            Some(Loadable::Ready(held)) => Some(held),
            _ => None,
        }
    }

    /// Shows `selection` on the right.
    fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.stage_busy() {
            return;
        }
        if let Selection::Principal(key) = &selection {
            self.ensure_held(key, cx);
            if self.tab == Tab::Members && !key.role {
                self.tab = Tab::General;
            }
        } else {
            for input in [
                &self.name_input,
                &self.host_input,
                &self.password_input,
                &self.confirm_input,
            ] {
                input.update(cx, |input, cx| input.clear(cx));
            }
            if self.dialect.grant_spelling().grantee == GranteeSpelling::Hosted {
                self.host_input
                    .update(cx, |input, cx| input.set_content("%", cx));
            }
        }
        self.selected = Some(selection);
        self.question = Question::None;
        self.dropdown = Dropdown::None;
        self.pick_role = None;
        self.pick_member = None;
        self.notice = None;
        cx.notify();
    }

    /// Whether the review or a run is up, which the list and the tabs wait
    /// for.
    fn stage_busy(&self) -> bool {
        !matches!(self.stage, Stage::Edit)
    }

    /// Adds `change` unless it is staged already.
    fn stage_change(&mut self, change: Change, cx: &mut Context<Self>) {
        if !self.changes.contains(&change) {
            self.changes.push(change);
        }
        self.notice = None;
        cx.notify();
    }

    /// Takes `change` back out if it is staged, and stages it otherwise.
    fn toggle(&mut self, change: Change, cx: &mut Context<Self>) {
        match self.changes.iter().position(|staged| *staged == change) {
            Some(index) => {
                self.changes.remove(index);
            }
            None => self.changes.push(change),
        }
        self.notice = None;
        cx.notify();
    }

    fn report(&mut self, message: SharedString, error: bool, cx: &mut Context<Self>) {
        self.notice = Some((message, error));
        cx.notify();
    }

    /// The name the new-principal form makes: `user@host` on the MySQL
    /// family's users.
    fn typed_name(&self, role: bool, cx: &App) -> String {
        let user = text(&self.name_input, cx);
        if !role && self.dialect.grant_spelling().grantee == GranteeSpelling::Hosted {
            let host = text(&self.host_input, cx);
            let host = if host.is_empty() {
                "%".to_string()
            } else {
                host
            };
            format!("{user}@{host}")
        } else {
            user
        }
    }

    /// Stages the user or role the form describes, and selects it.
    fn create(&mut self, role: bool, cx: &mut Context<Self>) {
        let user = text(&self.name_input, cx);
        if user.is_empty() {
            return self.report(ts!("security.name_required"), true, cx);
        }
        let name = self.typed_name(role, cx);
        let key = Key { role, name };
        if self.known(&key) {
            return self.report(ts!("security.name_taken"), true, cx);
        }
        let change = if role {
            Change::CreateRole {
                name: key.name.clone(),
            }
        } else {
            let password = self.password_input.read(cx).content().to_string();
            if password != self.confirm_input.read(cx).content() {
                return self.report(ts!("security.password_mismatch"), true, cx);
            }
            let password = (!password.is_empty()).then_some(password);
            if let Err(reason) = create_user(&self.dialect, &key.name, password.as_deref()) {
                return self.report(security::refusal_message(reason), true, cx);
            }
            Change::CreateUser {
                name: key.name.clone(),
                password: password.map(Secret::new),
            }
        };
        self.changes.push(change);
        self.tab = Tab::General;
        self.select(Selection::Principal(key), cx);
    }

    /// Stages the password the general tab's fields hold for `key`, in place
    /// of one staged before.
    fn stage_password(&mut self, key: &Key, cx: &mut Context<Self>) {
        let password = self.password_input.read(cx).content().to_string();
        if password.is_empty() {
            return;
        }
        if password != self.confirm_input.read(cx).content() {
            return self.report(ts!("security.password_mismatch"), true, cx);
        }
        let login = self
            .account(key)
            .and_then(Account::login)
            .map(str::to_owned);
        if let Err(reason) =
            rudbman_sql::change_password(&self.dialect, &key.name, login.as_deref(), &password)
        {
            return self.report(security::refusal_message(reason), true, cx);
        }
        self.changes
            .retain(|change| !matches!(change, Change::Password { name, .. } if *name == key.name));
        self.changes.push(Change::Password {
            name: key.name.clone(),
            login,
            password: Secret::new(password),
        });
        self.password_input.update(cx, |input, cx| input.clear(cx));
        self.confirm_input.update(cx, |input, cx| input.clear(cx));
        self.report(ts!("security.password_staged"), false, cx);
    }

    /// Whether `key`'s lock ends up set, counting a staged change.
    fn locked(&self, key: &Key) -> bool {
        self.changes
            .iter()
            .rev()
            .find_map(|change| match change {
                Change::Lock { name, locked } if *name == key.name => Some(*locked),
                _ => None,
            })
            .or_else(|| self.account(key).and_then(Account::locked))
            .unwrap_or(false)
    }

    /// Stages `key`'s lock as `locked`, or takes the staged one back when
    /// that is where it stands already.
    fn set_lock(&mut self, key: &Key, locked: bool, cx: &mut Context<Self>) {
        self.changes
            .retain(|change| !matches!(change, Change::Lock { name, .. } if *name == key.name));
        let current = self.account(key).and_then(Account::locked).unwrap_or(false);
        if locked != current {
            self.changes.push(Change::Lock {
                name: key.name.clone(),
                locked,
            });
        }
        cx.notify();
    }

    /// Stages the drop of the selected principal once its name has been
    /// typed — or, for one that is only staged, takes back everything staged
    /// about it.
    fn drop_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Selection::Principal(key)) = self.selected.clone() else {
            return;
        };
        if self.staged_drop(&key) {
            self.changes.retain(
                |change| !matches!(change, Change::Drop { key: dropped } if *dropped == key),
            );
            cx.notify();
            return;
        }
        let about = |change: &Change| {
            change.key() == key
                || matches!(change, Change::Grant { grant, .. } | Change::Revoke { grant, .. }
                    if key.role && grant.level == GrantLevel::Role && grant.privilege == key.name)
        };
        if self.staged_create(&key) {
            self.changes.retain(|change| !about(change));
            self.selected = None;
            cx.notify();
            return;
        }
        if text(&self.drop_input, cx) != key.name {
            return;
        }
        self.changes.retain(|change| !about(change));
        self.changes.push(Change::Drop { key });
        self.question = Question::None;
        cx.notify();
    }

    /// The grant the privilege form describes, one per privilege named.
    fn typed_grants(&self, cx: &App) -> Result<Vec<HeldGrant>, SharedString> {
        let privileges: Vec<String> = text(&self.privileges_input, cx)
            .split(',')
            .map(|privilege| privilege.trim().to_ascii_uppercase())
            .filter(|privilege| !privilege.is_empty())
            .collect();
        if privileges.is_empty() {
            return Err(ts!("security.privilege_required"));
        }
        let nonempty = |input: &Entity<TextInput>| Some(text(input, cx)).filter(|t| !t.is_empty());
        let (catalog, schema, object, column, object_type) = match self.level {
            GrantLevel::Database => {
                let database = nonempty(&self.database_input);
                if database.is_none()
                    && self.dialect.grant_spelling().database != DatabaseGrant::Current
                {
                    return Err(ts!("security.target_required"));
                }
                (database, None, None, None, None)
            }
            GrantLevel::Schema => {
                let schema = nonempty(&self.schema_input);
                if schema.is_none() {
                    return Err(ts!("security.target_required"));
                }
                (None, schema, None, None, None)
            }
            GrantLevel::Object => {
                let object = nonempty(&self.object_input);
                if object.is_none() {
                    return Err(ts!("security.target_required"));
                }
                (
                    None,
                    nonempty(&self.schema_input),
                    object,
                    nonempty(&self.column_input),
                    Some(OBJECT_TYPES[self.object_type].to_string()),
                )
            }
            _ => (None, None, None, None, None),
        };
        let level = if column.is_some() {
            GrantLevel::Column
        } else {
            self.level
        };
        Ok(privileges
            .into_iter()
            .map(|privilege| HeldGrant {
                level,
                privilege,
                catalog: catalog.clone(),
                schema: schema.clone(),
                object_type: object_type.clone(),
                object: object.clone(),
                column: column.clone(),
                grantor: None,
                grantable: self.grant_option && !self.deny,
                denied: self.deny,
            })
            .collect())
    }

    /// Stages what the privilege form describes for `key`.
    fn grant_typed(&mut self, key: &Key, cx: &mut Context<Self>) {
        match self.typed_grants(cx) {
            Ok(grants) => {
                let held = self.held_of(key).cloned().unwrap_or_default();
                for grant in grants {
                    // Granting what is held already, and not being revoked, is
                    // a statement that changes nothing.
                    let revoking = self.changes.iter().any(|change| {
                        matches!(change, Change::Revoke { grantee, grant: revoked }
                            if grantee == key && revoked.same(&grant))
                    });
                    if !revoking && held.grants.iter().any(|known| known.same(&grant)) {
                        self.report(ts!("security.already_held"), true, cx);
                        continue;
                    }
                    self.stage_change(
                        Change::Grant {
                            grantee: key.clone(),
                            grant,
                        },
                        cx,
                    );
                }
                self.privileges_input
                    .update(cx, |input, cx| input.clear(cx));
                self.column_input.update(cx, |input, cx| input.clear(cx));
            }
            Err(message) => self.report(message, true, cx),
        }
    }

    /// Writes the statements the staged changes come to, masked, and puts
    /// them up for review.
    fn review(&mut self, cx: &mut Context<Self>) {
        match plan(&self.dialect, &self.changes, false) {
            Ok(planned) => {
                self.stage = Stage::Review(planned);
                self.question = Question::None;
                self.dropdown = Dropdown::None;
                self.notice = None;
            }
            Err(refused) => {
                let name = self
                    .changes
                    .get(refused.change)
                    .map(|change| change.key().name)
                    .unwrap_or_default();
                self.notice = Some((
                    SharedString::from(format!(
                        "{name}: {}",
                        security::refusal_message(refused.reason)
                    )),
                    true,
                ));
            }
        }
        cx.notify();
    }

    /// Runs the staged changes, one statement at a time.
    fn run(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.read_only {
            return self.report(ts!("security.read_only"), true, cx);
        }
        if session.has_uncommitted() {
            let refusal = session.uncommitted_refusal();
            return self.report(refusal, true, cx);
        }
        let planned = match plan(&self.dialect, &self.changes, true) {
            Ok(planned) => planned,
            Err(refused) => {
                self.stage = Stage::Edit;
                return self.report(security::refusal_message(refused.reason), true, cx);
            }
        };
        let shown = match std::mem::replace(&mut self.stage, Stage::Edit) {
            Stage::Review(shown) => shown,
            _ => return,
        };
        self.stage = Stage::Running(shown);
        let statements: Vec<String> = planned.iter().map(|step| runnable(&step.sql)).collect();
        let restore = self.auto_commit;
        let running = cx.background_spawn(async move {
            crate::struct_pane::apply_alter(session.session(), &statements, restore)
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let outcome = running.await;
            this.update(cx, |dialog, cx| dialog.ran(&planned, outcome, cx))
                .ok();
        }));
        cx.notify();
    }

    /// Reports how a run ended, keeps what did not finish, and reads the
    /// lists again: whatever ran has changed them.
    fn ran(
        &mut self,
        planned: &[Planned],
        outcome: Result<usize, crate::struct_pane::AlterFailure>,
        cx: &mut Context<Self>,
    ) {
        self.stage = Stage::Edit;
        match outcome {
            Ok(count) => {
                self.changes.clear();
                self.notice = Some((ts!("security.ran", count = count), false));
            }
            Err(failure) => {
                // The server's message alone, and with the passwords masked:
                // some products repeat the failed statement in it. Nothing of
                // a statement's text is logged.
                let error = security::scrub(&self.changes, &QueryError::new(failure.error).message);
                self.changes = left_after(&self.changes, planned, failure.committed);
                log::warn!(
                    "a users and roles change stopped at statement {} of {}",
                    failure.committed + 1,
                    failure.total
                );
                self.notice = Some((
                    ts!(
                        "security.run_failed",
                        number = failure.committed + 1,
                        total = failure.total,
                        committed = failure.committed,
                        error = error
                    ),
                    true,
                ));
            }
        }
        // A user created by a failed run's first half is listed; the rest of
        // its changes stay staged against it.
        self.reload(cx);
    }

    fn apply_pending_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pending_focus {
            return;
        }
        self.pending_focus = false;
        let handle = self.focus_handle.clone();
        window.focus(&handle, cx);
    }

    /// The tabs a principal has: a role's members only on a role, and the
    /// script only once it is in the catalog.
    fn tabs_of(&self, key: &Key) -> Vec<Tab> {
        let mut tabs = vec![Tab::General, Tab::Roles, Tab::Privileges];
        if key.role {
            tabs.push(Tab::Members);
        }
        if self.account(key).is_some() {
            tabs.push(Tab::Script);
        }
        tabs
    }

    // Rendering.

    /// The list of principals.
    fn render_list(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        match &self.accounts {
            Loadable::Loading => rows.push(muted(ts!("security.loading"), cx).into_any_element()),
            Loadable::Failed(message) => rows.push(
                div()
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .text_color(chrome.danger)
                    .child(message.clone())
                    .into_any_element(),
            ),
            Loadable::Ready(_) => {}
        }
        let keys = self.keys();
        let mut last_role: Option<bool> = None;
        for (index, key) in keys.iter().enumerate() {
            if last_role != Some(key.role) {
                last_role = Some(key.role);
                rows.push(
                    div()
                        .pt(px(if index == 0 { 0. } else { 8. }))
                        .pb(px(2.))
                        .px(px(8.))
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(chrome.text_muted)
                        .child(if key.role {
                            ts!("security.roles")
                        } else {
                            ts!("security.users")
                        })
                        .into_any_element(),
                );
            }
            let selected = self.selected == Some(Selection::Principal(key.clone()));
            let dropped = self.staged_drop(key);
            let created = self.staged_create(key);
            let changed =
                !dropped && !created && self.changes.iter().any(|change| change.key() == *key);
            let subtitle = if dropped {
                Some((ts!("security.state_drop"), chrome.danger))
            } else if created {
                Some((ts!("security.state_new"), chrome.success))
            } else if changed {
                Some((ts!("security.state_changed"), chrome.accent))
            } else if !key.role && self.account(key).and_then(Account::locked) == Some(true) {
                Some((ts!("security.state_locked"), chrome.text_muted))
            } else {
                None
            };
            let select = this.clone();
            let target = key.clone();
            rows.push(
                div()
                    .id(("security-row", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded_md()
                    .cursor_pointer()
                    .tab_index((tab::LIST + index as isize).min(tab::LIST_LIMIT))
                    .when(selected, |row| row.bg(chrome.surface_active))
                    .when(!selected, |row| {
                        row.hover(|row| row.bg(chrome.surface_hover))
                    })
                    .child(
                        svg()
                            .path(if key.role { icons::ROLE } else { icons::USER })
                            .size(rugpui::scaled(14., cx))
                            .flex_none()
                            .text_color(chrome.text_muted),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(rugpui::TextSize::Sm.size(cx))
                                    .text_color(if dropped {
                                        chrome.text_muted
                                    } else {
                                        chrome.text
                                    })
                                    .when(dropped, |name| name.line_through())
                                    .truncate()
                                    .child(SharedString::from(key.name.clone())),
                            )
                            .children(subtitle.map(|(subtitle, color)| {
                                div()
                                    .text_size(rugpui::scaled(10., cx))
                                    .text_color(color)
                                    .truncate()
                                    .child(subtitle)
                            })),
                    )
                    .on_click(move |_, _window, cx| {
                        let target = target.clone();
                        select.update(cx, |dialog, cx| {
                            dialog.select(Selection::Principal(target), cx);
                        });
                    })
                    .into_any_element(),
            );
        }
        if matches!(self.accounts, Loadable::Ready(_)) && keys.is_empty() {
            rows.push(muted(ts!("security.none"), cx).into_any_element());
        }

        // As tall as the row it sits in, which is what gives up height to a
        // short window; the bar is drawn over the box around the scroll area.
        div()
            .relative()
            .flex_none()
            .w(rugpui::scaled(LIST_WIDTH, cx))
            .border_r_1()
            .border_color(chrome.border)
            .child(
                div()
                    .id("security-list")
                    .track_scroll(&self.list_scroll)
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .pr(px(4.))
                    .overflow_y_scroll()
                    .smooth_scroll(&self.list_scroll)
                    .restrict_scroll_to_axis()
                    .children(rows),
            )
            .with_scrollbar("security-list-scrollbar", &self.list_scroll)
    }

    /// The right side.
    fn render_detail(&self, chrome: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let body = match &self.selected {
            None => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(muted(ts!("security.none_selected"), cx))
                .into_any_element(),
            Some(Selection::NewUser) => self.render_new(false, cx).into_any_element(),
            Some(Selection::NewRole) => self.render_new(true, cx).into_any_element(),
            Some(Selection::Principal(key)) => {
                let key = key.clone();
                let tabs = self.tabs_of(&key);
                let tab = if tabs.contains(&self.tab) {
                    self.tab
                } else {
                    Tab::General
                };
                let this = cx.entity();
                let ids: Vec<Tab> = tabs.clone();
                let strip = Segmented::new("security-tabs")
                    .options(tabs.iter().map(|tab| (tab.id(), tab.label())))
                    .selected(tabs.iter().position(|shown| *shown == tab).unwrap_or(0))
                    .tab_index(tab::TABS)
                    .on_select(move |index, _window, cx| {
                        let Some(tab) = ids.get(index).copied() else {
                            return;
                        };
                        this.update(cx, |dialog, cx| {
                            dialog.tab = tab;
                            dialog.dropdown = Dropdown::None;
                            dialog.notice = None;
                            cx.notify();
                        });
                    });
                let content = match tab {
                    Tab::General => self.render_general(&key, chrome, cx).into_any_element(),
                    Tab::Roles => self.render_roles(&key, chrome, cx),
                    Tab::Privileges => self.render_privileges(&key, chrome, cx),
                    Tab::Members => self.render_members(&key, chrome, cx),
                    Tab::Script => self.render_script(&key, chrome, cx),
                };
                // Its own height, never the box's: squeezed to fit, it would
                // leave the box nothing to scroll.
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap(px(10.))
                    .debug_selector(|| "security-detail-content".to_string())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rugpui::TextSize::Body.size(cx))
                                    .text_color(chrome.text)
                                    .child(SharedString::from(key.name.clone())),
                            )
                            .child(strip),
                    )
                    .child(content)
                    .into_any_element()
            }
        };
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .id("security-detail")
                    .debug_selector(|| "security-detail".to_string())
                    .track_scroll(&self.body_scroll)
                    .size_full()
                    .flex()
                    .flex_col()
                    .pr(px(10.))
                    .overflow_y_scroll()
                    .smooth_scroll(&self.body_scroll)
                    .restrict_scroll_to_axis()
                    .child(body),
            )
            .with_scrollbar("security-detail-scrollbar", &self.body_scroll)
            .into_any_element()
    }

    /// The form for a new user or role.
    fn render_new(&self, role: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let spelling = self.dialect.account_spelling();
        let hosted = !role && self.dialect.grant_spelling().grantee == GranteeSpelling::Hosted;
        let password = !role && spelling.create_user != CreateUser::None;
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .text_size(rugpui::TextSize::Body.size(cx))
                    .child(if role {
                        ts!("security.new_role")
                    } else {
                        ts!("security.new_user")
                    }),
            )
            .child(
                form_row(ts!("security.name"), self.name_input.clone())
                    .label_width(self.label_width),
            )
            .when(hosted, |form| {
                form.child(
                    form_row(ts!("security.host"), self.host_input.clone())
                        .label_width(self.label_width),
                )
            })
            .when(password, |form| {
                form.child(
                    form_row(ts!("security.password"), self.password_input.clone())
                        .label_width(self.label_width),
                )
                .child(
                    form_row(ts!("security.confirm_password"), self.confirm_input.clone())
                        .label_width(self.label_width),
                )
                .when(!spelling.password_required, |form| {
                    form.child(muted(ts!("security.password_optional"), cx))
                })
            })
            .when(!role && spelling.create_user == CreateUser::None, |form| {
                form.child(muted(ts!("security.users_external"), cx))
            })
            .when(!role && spelling.create_user == CreateUser::Login, |form| {
                form.child(muted(ts!("security.login_note"), cx))
            })
            .child(
                div().flex().flex_row().child(
                    Button::new("security-create", ts!("security.stage_create"))
                        .variant(ButtonVariant::Secondary)
                        .disabled(!role && spelling.create_user == CreateUser::None)
                        .tab_index(tab::CREATE)
                        .on_click(move |_, _window, cx| {
                            this.update(cx, |dialog, cx| dialog.create(role, cx));
                        }),
                ),
            )
    }

    /// A principal's properties, password and lock.
    fn render_general(
        &self,
        key: &Key,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity();
        let spelling = self.dialect.account_spelling();
        let account = self.account(key);
        let created = self.staged_create(key);
        let mut column = div().flex().flex_col().gap(px(10.));

        if created {
            column = column.child(muted(ts!("security.created_note"), cx));
        }
        if let Some(account) = account {
            let rows = account.property_rows();
            column = column.child(div().flex().flex_col().gap(px(2.)).children(
                rows.into_iter().map(|(label, value)| {
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(12.))
                        .text_size(rugpui::TextSize::Sm.size(cx))
                        .child(
                            div()
                                .w(self.label_width)
                                .flex_none()
                                .text_color(chrome.text_muted)
                                .child(label),
                        )
                        .child(div().flex_1().min_w_0().child(value))
                }),
            ));
        }

        if !key.role && account.is_some() && !created {
            if spelling.change_password == ChangePassword::None {
                column = column.child(muted(ts!("security.users_external"), cx));
            } else if spelling.change_password == ChangePassword::Login
                && account.and_then(Account::login).is_none()
            {
                column = column.child(muted(ts!("security.refused_no_login"), cx));
            } else {
                let stage = this.clone();
                let target = key.clone();
                let staged = self.changes.iter().any(
                    |change| matches!(change, Change::Password { name, .. } if *name == key.name),
                );
                column = column
                    .child(div().h(px(1.)).w_full().bg(chrome.border))
                    .child(
                        form_row(ts!("security.new_password"), self.password_input.clone())
                            .label_width(self.label_width),
                    )
                    .child(
                        form_row(ts!("security.confirm_password"), self.confirm_input.clone())
                            .label_width(self.label_width),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("security-password", ts!("security.change_password"))
                                    .variant(ButtonVariant::Secondary)
                                    .tab_index(tab::CREATE)
                                    .on_click(move |_, _window, cx| {
                                        let target = target.clone();
                                        stage.update(cx, |dialog, cx| {
                                            dialog.stage_password(&target, cx);
                                        });
                                    }),
                            )
                            .when(staged, |row| {
                                row.child(muted(ts!("security.password_staged"), cx))
                            }),
                    );
            }
            if can_lock(&self.dialect) {
                let lock = this.clone();
                let target = key.clone();
                column = column.child(
                    Checkbox::new("security-lock", ts!("security.locked"))
                        .checked(self.locked(key))
                        .tab_index(tab::LOCK)
                        .on_toggle(move |checked, _window, cx| {
                            let target = target.clone();
                            lock.update(cx, |dialog, cx| dialog.set_lock(&target, checked, cx));
                        }),
                );
            }
        }
        column
    }

    /// The roles `key` holds, and the picker that grants another.
    fn render_roles(&self, key: &Key, chrome: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(held) = self.held_view(key, chrome, cx) else {
            return self.held_placeholder(key, chrome, cx);
        };
        let mut rows: Vec<GridRow> = held
            .grants
            .iter()
            .filter(|grant| grant.level == GrantLevel::Role)
            .map(|grant| {
                let toggle = Change::Revoke {
                    grantee: key.clone(),
                    grant: grant.clone(),
                };
                GridRow {
                    cells: vec![
                        SharedString::from(grant.privilege.clone()),
                        SharedString::new_static(grant.option()),
                    ],
                    state: self.state_of(&toggle),
                    toggle,
                }
            })
            .collect();
        rows.extend(
            self.staged_grants(key, true)
                .into_iter()
                .map(|grant| GridRow {
                    cells: vec![
                        SharedString::from(grant.privilege.clone()),
                        SharedString::new_static(grant.option()),
                    ],
                    state: RowState::Added,
                    toggle: Change::Grant {
                        grantee: key.clone(),
                        grant,
                    },
                }),
        );

        // Every role but this one and the ones it holds already.
        let held_names: Vec<String> = rows
            .iter()
            .filter(|row| row.state != RowState::Revoked)
            .map(|row| row.cells[0].to_string())
            .collect();
        let choices: Vec<String> = self
            .keys()
            .into_iter()
            .filter(|other| other.role && *other != *key && !held_names.contains(&other.name))
            .map(|other| other.name)
            .collect();
        let this = cx.entity();
        let picker = {
            let values = choices.clone();
            let pick = this.clone();
            let open = this.clone();
            Select::new("security-pick-role")
                .chevron_icon(icons::CHEVRON_DOWN)
                .options(choices.iter().map(|name| {
                    SelectOption::new(SharedString::from(name.clone())).leading(icons::ROLE)
                }))
                .selected(self.pick_role.clone())
                .placeholder(ts!("security.pick_role"))
                .open(self.dropdown == Dropdown::Role)
                .width(rugpui::scaled(240., cx))
                .tab_index(tab::PICK)
                .on_select(move |index, _label, _window, cx| {
                    let value = values.get(index).cloned();
                    pick.update(cx, |dialog, cx| {
                        dialog.pick_role = value;
                        dialog.dropdown = Dropdown::None;
                        cx.notify();
                    });
                })
                .on_open_change(move |opened, _window, cx| {
                    open.update(cx, |dialog, cx| {
                        dialog.dropdown = if opened {
                            Dropdown::Role
                        } else {
                            Dropdown::None
                        };
                        cx.notify();
                    });
                })
        };
        let grant = {
            let this = this.clone();
            let target = key.clone();
            Button::new("security-grant-role", ts!("security.grant"))
                .variant(ButtonVariant::Secondary)
                .disabled(self.pick_role.is_none())
                .tab_index(tab::ADD)
                .on_click(move |_, _window, cx| {
                    let target = target.clone();
                    this.update(cx, |dialog, cx| {
                        let Some(role) = dialog.pick_role.take() else {
                            return;
                        };
                        let admin = dialog.role_admin;
                        dialog.stage_change(
                            Change::Grant {
                                grantee: target,
                                grant: HeldGrant::role(role, admin),
                            },
                            cx,
                        );
                    });
                })
        };
        let admin = {
            let this = this.clone();
            Checkbox::new("security-role-admin", ts!("security.admin_option"))
                .checked(self.role_admin)
                .tab_index(tab::ADMIN)
                .on_toggle(move |checked, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        dialog.role_admin = checked;
                        cx.notify();
                    });
                })
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.grid(
                "security-roles",
                &[(ts!("security.role"), 3.), (ts!("security.option"), 2.)],
                rows,
                chrome,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(picker)
                    .child(admin)
                    .child(grant),
            )
            .into_any_element()
    }

    /// The privileges `key` holds, and the form that grants another.
    fn render_privileges(
        &self,
        key: &Key,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(held) = self.held_view(key, chrome, cx) else {
            return self.held_placeholder(key, chrome, cx);
        };
        let row_of = |grant: &HeldGrant| -> Vec<SharedString> {
            vec![
                level_label(grant.level),
                SharedString::from(grant.privilege.clone()),
                SharedString::from(grant.target().unwrap_or_default()),
                SharedString::new_static(grant.option()),
                SharedString::from(grant.grantor.clone().unwrap_or_default()),
            ]
        };
        let mut rows: Vec<GridRow> = held
            .grants
            .iter()
            .filter(|grant| grant.level != GrantLevel::Role)
            .map(|grant| {
                let toggle = Change::Revoke {
                    grantee: key.clone(),
                    grant: grant.clone(),
                };
                GridRow {
                    cells: row_of(grant),
                    state: self.state_of(&toggle),
                    toggle,
                }
            })
            .collect();
        rows.extend(
            self.staged_grants(key, false)
                .into_iter()
                .map(|grant| GridRow {
                    cells: row_of(&grant),
                    state: RowState::Added,
                    toggle: Change::Grant {
                        grantee: key.clone(),
                        grant,
                    },
                }),
        );

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.grid(
                "security-privileges",
                &[
                    (ts!("security.level"), 1.2),
                    (ts!("security.privilege"), 1.6),
                    (ts!("security.object"), 2.4),
                    (ts!("security.option"), 1.6),
                    (ts!("security.grantor"), 1.2),
                ],
                rows,
                chrome,
                cx,
            ))
            .child(div().h(px(1.)).w_full().bg(chrome.border))
            .child(self.render_privilege_form(key, cx))
            .into_any_element()
    }

    /// The form that stages a privilege.
    fn render_privilege_form(&self, key: &Key, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let level_select = {
            let pick = this.clone();
            let open = this.clone();
            Select::new("security-level")
                .chevron_icon(icons::CHEVRON_DOWN)
                .options(
                    LEVELS
                        .iter()
                        .map(|level| SelectOption::new(level_label(*level))),
                )
                .selected(Some(level_label(self.level)))
                .open(self.dropdown == Dropdown::Level)
                .width(rugpui::scaled(180., cx))
                .tab_index(tab::LEVEL)
                .on_select(move |index, _label, _window, cx| {
                    pick.update(cx, |dialog, cx| {
                        if let Some(level) = LEVELS.get(index) {
                            dialog.level = *level;
                        }
                        dialog.dropdown = Dropdown::None;
                        cx.notify();
                    });
                })
                .on_open_change(move |opened, _window, cx| {
                    open.update(cx, |dialog, cx| {
                        dialog.dropdown = if opened {
                            Dropdown::Level
                        } else {
                            Dropdown::None
                        };
                        cx.notify();
                    });
                })
        };
        let type_select = {
            let pick = this.clone();
            let open = this.clone();
            Select::new("security-object-type")
                .chevron_icon(icons::CHEVRON_DOWN)
                .options(OBJECT_TYPES.iter().map(|kind| SelectOption::new(*kind)))
                .selected(Some(OBJECT_TYPES[self.object_type]))
                .open(self.dropdown == Dropdown::ObjectType)
                .width(rugpui::scaled(180., cx))
                .tab_index(tab::OBJECT_TYPE)
                .on_select(move |index, _label, _window, cx| {
                    pick.update(cx, |dialog, cx| {
                        dialog.object_type = index.min(OBJECT_TYPES.len() - 1);
                        dialog.dropdown = Dropdown::None;
                        cx.notify();
                    });
                })
                .on_open_change(move |opened, _window, cx| {
                    open.update(cx, |dialog, cx| {
                        dialog.dropdown = if opened {
                            Dropdown::ObjectType
                        } else {
                            Dropdown::None
                        };
                        cx.notify();
                    });
                })
        };
        let grant_option = {
            let this = this.clone();
            Checkbox::new(
                "security-grant-option",
                if self.level == GrantLevel::System
                    && self.dialect.grant_spelling().system == rudbman_sql::SystemGrant::AdminOption
                {
                    ts!("security.admin_option")
                } else {
                    ts!("security.grant_option")
                },
            )
            .checked(self.grant_option)
            .tab_index(tab::GRANT_OPTION)
            .on_toggle(move |checked, _window, cx| {
                this.update(cx, |dialog, cx| {
                    dialog.grant_option = checked;
                    cx.notify();
                });
            })
        };
        let deny = self.dialect.grant_spelling().deny.then(|| {
            let this = this.clone();
            Checkbox::new("security-deny", ts!("security.deny"))
                .checked(self.deny)
                .tab_index(tab::DENY)
                .on_toggle(move |checked, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        dialog.deny = checked;
                        cx.notify();
                    });
                })
        });
        let grant = {
            let target = key.clone();
            Button::new(
                "security-grant",
                if self.deny {
                    ts!("security.deny")
                } else {
                    ts!("security.grant")
                },
            )
            .variant(ButtonVariant::Secondary)
            .tab_index(tab::GRANT)
            .on_click(move |_, _window, cx| {
                let target = target.clone();
                this.update(cx, |dialog, cx| dialog.grant_typed(&target, cx));
            })
        };
        let width = self.label_width;
        let level = self.level;
        let needs_database = self.dialect.grant_spelling().database != DatabaseGrant::Current;

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(form_row(ts!("security.level"), level_select).label_width(width))
            .child(
                form_row(ts!("security.privilege"), self.privileges_input.clone())
                    .label_width(width),
            )
            .when(level == GrantLevel::Database && needs_database, |form| {
                form.child(
                    form_row(ts!("security.database"), self.database_input.clone())
                        .label_width(width),
                )
            })
            .when(
                matches!(level, GrantLevel::Schema | GrantLevel::Object),
                |form| {
                    form.child(
                        form_row(ts!("security.schema"), self.schema_input.clone())
                            .label_width(width),
                    )
                },
            )
            .when(level == GrantLevel::Object, |form| {
                form.child(form_row(ts!("security.object_type"), type_select).label_width(width))
                    .child(
                        form_row(ts!("security.object"), self.object_input.clone())
                            .label_width(width),
                    )
                    .child(
                        form_row(ts!("security.column"), self.column_input.clone())
                            .label_width(width),
                    )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(12.))
                    .child(grant_option)
                    .children(deny)
                    .child(div().flex_1())
                    .child(grant),
            )
    }

    /// Who holds the role `key`, and the picker that adds another.
    fn render_members(
        &self,
        key: &Key,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(held) = self.held_view(key, chrome, cx) else {
            return self.held_placeholder(key, chrome, cx);
        };
        let kind =
            |member: &Key| SharedString::new_static(if member.role { "ROLE" } else { "USER" });
        let mut rows: Vec<GridRow> = held
            .members
            .iter()
            .map(|RoleMember { key: member, admin }| {
                let toggle = Change::Revoke {
                    grantee: member.clone(),
                    grant: HeldGrant::role(key.name.clone(), *admin),
                };
                GridRow {
                    cells: vec![
                        SharedString::from(member.name.clone()),
                        kind(member),
                        SharedString::new_static(if *admin { "WITH ADMIN OPTION" } else { "" }),
                    ],
                    state: self.state_of(&toggle),
                    toggle,
                }
            })
            .collect();
        for change in &self.changes {
            if let Change::Grant { grantee, grant } = change
                && grant.level == GrantLevel::Role
                && grant.privilege == key.name
            {
                rows.push(GridRow {
                    cells: vec![
                        SharedString::from(grantee.name.clone()),
                        kind(grantee),
                        SharedString::new_static(grant.option()),
                    ],
                    state: RowState::Added,
                    toggle: change.clone(),
                });
            }
        }

        let members: Vec<String> = rows
            .iter()
            .filter(|row| row.state != RowState::Revoked)
            .map(|row| row.cells[0].to_string())
            .collect();
        let choices: Vec<Key> = self
            .keys()
            .into_iter()
            .filter(|other| *other != *key && !members.contains(&other.name))
            .collect();
        let this = cx.entity();
        let picker = {
            let values = choices.clone();
            let pick = this.clone();
            let open = this.clone();
            Select::new("security-pick-member")
                .chevron_icon(icons::CHEVRON_DOWN)
                .options(choices.iter().map(|other| {
                    SelectOption::new(SharedString::from(other.name.clone()))
                        .leading(if other.role { icons::ROLE } else { icons::USER })
                }))
                .selected(
                    self.pick_member
                        .as_ref()
                        .map(|member| SharedString::from(member.name.clone())),
                )
                .placeholder(ts!("security.pick_member"))
                .open(self.dropdown == Dropdown::Member)
                .width(rugpui::scaled(240., cx))
                .tab_index(tab::PICK)
                .on_select(move |index, _label, _window, cx| {
                    let value = values.get(index).cloned();
                    pick.update(cx, |dialog, cx| {
                        dialog.pick_member = value;
                        dialog.dropdown = Dropdown::None;
                        cx.notify();
                    });
                })
                .on_open_change(move |opened, _window, cx| {
                    open.update(cx, |dialog, cx| {
                        dialog.dropdown = if opened {
                            Dropdown::Member
                        } else {
                            Dropdown::None
                        };
                        cx.notify();
                    });
                })
        };
        let admin = {
            let this = this.clone();
            Checkbox::new("security-member-admin", ts!("security.admin_option"))
                .checked(self.member_admin)
                .tab_index(tab::ADMIN)
                .on_toggle(move |checked, _window, cx| {
                    this.update(cx, |dialog, cx| {
                        dialog.member_admin = checked;
                        cx.notify();
                    });
                })
        };
        let add = {
            let role = key.name.clone();
            Button::new("security-add-member", ts!("security.add_member"))
                .variant(ButtonVariant::Secondary)
                .disabled(self.pick_member.is_none())
                .tab_index(tab::ADD)
                .on_click(move |_, _window, cx| {
                    let role = role.clone();
                    this.update(cx, |dialog, cx| {
                        let Some(member) = dialog.pick_member.take() else {
                            return;
                        };
                        let admin = dialog.member_admin;
                        dialog.stage_change(
                            Change::Grant {
                                grantee: member,
                                grant: HeldGrant::role(role, admin),
                            },
                            cx,
                        );
                    });
                })
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(self.grid(
                "security-members",
                &[
                    (ts!("security.member"), 3.),
                    (ts!("security.kind"), 1.),
                    (ts!("security.option"), 2.),
                ],
                rows,
                chrome,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(picker)
                    .child(admin)
                    .child(add),
            )
            .into_any_element()
    }

    /// The `GRANT` script that gives `key` what the catalog lists again.
    fn render_script(&self, key: &Key, chrome: &Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(held) = self.held_view(key, chrome, cx) else {
            return self.held_placeholder(key, chrome, cx);
        };
        let script = security::script(&self.dialect, key, held);
        if script.is_empty() {
            return muted(ts!("security.script_none"), cx).into_any_element();
        }
        let copied = script.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(muted(ts!("security.script_note"), cx))
            .child(
                div()
                    .p(px(8.))
                    .rounded_md()
                    .bg(chrome.surface)
                    .border_1()
                    .border_color(chrome.border)
                    .font_family(crate::app_settings::monospace_family(cx))
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .whitespace_normal()
                    .children(
                        script
                            .lines()
                            .map(|line| {
                                div()
                                    .min_h(px(16.))
                                    .child(SharedString::from(line.to_string()))
                            })
                            .collect::<Vec<_>>(),
                    ),
            )
            .child(
                div().flex().flex_row().child(
                    Button::new("security-copy-script", ts!("security.copy"))
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                ),
            )
            .into_any_element()
    }

    /// What `key` holds, once read — or, for one that is only staged,
    /// nothing at all.
    fn held_view(&self, key: &Key, _chrome: &Theme, _cx: &App) -> Option<&Held> {
        static EMPTY: std::sync::OnceLock<Held> = std::sync::OnceLock::new();
        if self.account(key).is_none() {
            return Some(EMPTY.get_or_init(Held::default));
        }
        self.held_of(key)
    }

    /// What a tab shows while `key`'s grants load, or when they could not be.
    fn held_placeholder(&self, key: &Key, chrome: &Theme, cx: &App) -> gpui::AnyElement {
        match self.held.get(key) {
            Some(Loadable::Failed(message)) => div()
                .text_size(rugpui::TextSize::Sm.size(cx))
                .text_color(chrome.danger)
                .child(message.clone())
                .into_any_element(),
            _ => muted(ts!("security.loading"), cx).into_any_element(),
        }
    }

    /// The grants staged for `key`: its roles, or its privileges.
    fn staged_grants(&self, key: &Key, roles: bool) -> Vec<HeldGrant> {
        self.changes
            .iter()
            .filter_map(|change| match change {
                Change::Grant { grantee, grant }
                    if grantee == key && (grant.level == GrantLevel::Role) == roles =>
                {
                    Some(grant.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// How a listed row stands: revoked when its revoke is staged.
    fn state_of(&self, revoke: &Change) -> RowState {
        if self.changes.contains(revoke) {
            RowState::Revoked
        } else {
            RowState::Held
        }
    }

    /// A table of grants, each row with the button that stages or takes back
    /// its change.
    fn grid(
        &self,
        id: &'static str,
        columns: &[(SharedString, f32)],
        rows: Vec<GridRow>,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity();
        let size = rugpui::TextSize::Sm.size(cx);
        let action_width = rugpui::scaled(76., cx);
        let header = div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .px(px(6.))
            .pb(px(4.))
            .border_b_1()
            .border_color(chrome.border)
            .text_size(rugpui::TextSize::Xs.size(cx))
            .text_color(chrome.text_muted)
            .children(
                columns
                    .iter()
                    .map(|(label, weight)| column_cell(*weight).child(label.clone())),
            )
            .child(div().w(action_width).flex_none());
        let empty = rows.is_empty();
        let body =
            rows.into_iter().enumerate().map(|(index, row)| {
                let (color, label) = match row.state {
                    RowState::Held => (chrome.text, ts!("security.revoke")),
                    RowState::Revoked => (chrome.text_muted, ts!("security.undo")),
                    RowState::Added => (chrome.success, ts!("security.undo")),
                };
                let struck = row.state == RowState::Revoked;
                let toggle = row.toggle;
                let this = this.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(6.))
                    .py(px(2.))
                    .text_size(size)
                    .text_color(color)
                    .children(row.cells.into_iter().zip(columns.iter()).map(
                        |(cell, (_, weight))| {
                            column_cell(*weight)
                                .when(struck, |cell| cell.line_through())
                                .child(cell)
                        },
                    ))
                    .child(
                        div()
                            .w(action_width)
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(
                                Button::new((id, index), label)
                                    .variant(ButtonVariant::Ghost)
                                    .compact()
                                    .tab_index((tab::ROWS + index as isize).min(tab::ROWS_LIMIT))
                                    .on_click(move |_: &ClickEvent, _window, cx| {
                                        let toggle = toggle.clone();
                                        this.update(cx, |dialog, cx| dialog.toggle(toggle, cx));
                                    }),
                            ),
                    )
            });
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(body)
            .when(empty, |grid| {
                grid.child(
                    div()
                        .px(px(6.))
                        .py(px(4.))
                        .child(muted(ts!("security.none"), cx)),
                )
            })
    }

    /// The statements to review, or running.
    fn render_review(
        &self,
        planned: &[Planned],
        chrome: &Theme,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let drops = self
            .changes
            .iter()
            .any(|change| matches!(change, Change::Drop { .. }));
        let running = self.is_running();
        let review = div()
            .id("security-review")
            .track_scroll(&self.body_scroll)
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pr(px(10.))
            .overflow_y_scroll()
            .smooth_scroll(&self.body_scroll)
            .restrict_scroll_to_axis()
            .child(muted(
                if running {
                    ts!("security.running")
                } else {
                    ts!("security.review_note")
                },
                cx,
            ))
            .when(drops, |review| {
                review.child(
                    div()
                        .text_size(rugpui::TextSize::Sm.size(cx))
                        .text_color(chrome.danger)
                        .child(ts!("security.review_drops")),
                )
            })
            .child(
                div()
                    .p(px(8.))
                    .rounded_md()
                    .bg(chrome.surface)
                    .border_1()
                    .border_color(chrome.border)
                    .font_family(crate::app_settings::monospace_family(cx))
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .children(planned.iter().map(|step| {
                        let drop =
                            matches!(self.changes.get(step.change), Some(Change::Drop { .. }));
                        div()
                            .when(drop, |line| line.text_color(chrome.danger))
                            .child(SharedString::from(step.sql.clone()))
                    })),
            );
        div()
            .relative()
            .flex()
            .flex_col()
            .h(rugpui::scaled(BODY_HEIGHT, cx))
            .min_h(rugpui::scaled(BODY_MIN_HEIGHT, cx))
            .child(review)
            .with_scrollbar("security-review-scrollbar", &self.body_scroll)
    }

    /// The message strip, the question being asked, and the buttons.
    fn render_footer(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let notice = self.notice.clone().map(|(message, error)| {
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(if error { chrome.danger } else { chrome.success })
                .child(message)
        });

        let selected_key = match &self.selected {
            Some(Selection::Principal(key)) => Some(key.clone()),
            _ => None,
        };

        let question = match self.question {
            Question::None => None,
            Question::Drop => selected_key.clone().map(|key| {
                let cancel = this.clone();
                let drop = this.clone();
                let typed = text(&self.drop_input, cx) == key.name;
                div()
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
                            .child(ts!("security.drop_confirm", name = key.name.clone())),
                    )
                    .child(
                        div()
                            .w(rugpui::scaled(200., cx))
                            .child(self.drop_input.clone()),
                    )
                    .child(
                        Button::new("security-drop-cancel", ts!("common.cancel"))
                            .variant(ButtonVariant::Secondary)
                            .on_click(move |_, _window, cx| {
                                cancel.update(cx, |dialog, cx| {
                                    dialog.question = Question::None;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(
                        Button::new("security-drop-confirm", ts!("security.drop"))
                            .variant(ButtonVariant::Danger)
                            .disabled(!typed)
                            .on_click(move |_, _window, cx| {
                                drop.update(cx, |dialog, cx| dialog.drop_selected(cx));
                            }),
                    )
                    .into_any_element()
            }),
            Question::Discard => {
                let keep = this.clone();
                let discard = this.clone();
                Some(
                    div()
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
                                .child(ts!("security.discard_confirm", count = self.changes.len())),
                        )
                        .child(
                            Button::new("security-discard-keep", ts!("security.keep_editing"))
                                .variant(ButtonVariant::Secondary)
                                .on_click(move |_, _window, cx| {
                                    keep.update(cx, |dialog, cx| {
                                        dialog.question = Question::None;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("security-discard", ts!("security.discard"))
                                .variant(ButtonVariant::Danger)
                                .on_click(move |_, _window, cx| {
                                    discard.update(cx, |dialog, cx| dialog.dismiss(cx));
                                }),
                        )
                        .into_any_element(),
                )
            }
        };

        let buttons = match &self.stage {
            Stage::Edit => {
                let ready = matches!(self.accounts, Loadable::Ready(_));
                let spelling = self.dialect.account_spelling();
                let droppable = selected_key
                    .as_ref()
                    .is_some_and(|key| key.role || spelling.drop_user || self.staged_create(key));
                let dropping = selected_key
                    .as_ref()
                    .is_some_and(|key| self.staged_drop(key));
                let new_user = this.clone();
                let new_role = this.clone();
                let drop = this.clone();
                let close = this.clone();
                let review = this.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("security-new-user", ts!("security.new_user"))
                            .variant(ButtonVariant::Secondary)
                            .disabled(!ready || spelling.create_user == CreateUser::None)
                            .tab_index(tab::NEW_USER)
                            .on_click(move |_, _window, cx| {
                                new_user.update(cx, |dialog, cx| {
                                    dialog.select(Selection::NewUser, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("security-new-role", ts!("security.new_role"))
                            .variant(ButtonVariant::Secondary)
                            .disabled(!ready)
                            .tab_index(tab::NEW_ROLE)
                            .on_click(move |_, _window, cx| {
                                new_role.update(cx, |dialog, cx| {
                                    dialog.select(Selection::NewRole, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new(
                            "security-drop",
                            if dropping {
                                ts!("security.keep")
                            } else {
                                ts!("security.drop")
                            },
                        )
                        .variant(ButtonVariant::Secondary)
                        .disabled(!droppable || self.question != Question::None)
                        .tab_index(tab::DROP)
                        .on_click(move |_, _window, cx| {
                            drop.update(cx, |dialog, cx| {
                                let Some(Selection::Principal(key)) = dialog.selected.clone()
                                else {
                                    return;
                                };
                                if dialog.staged_drop(&key) || dialog.staged_create(&key) {
                                    dialog.drop_selected(cx);
                                } else {
                                    dialog.drop_input.update(cx, |input, cx| input.clear(cx));
                                    dialog.question = Question::Drop;
                                    cx.notify();
                                }
                            });
                        }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("security-close", ts!("common.close"))
                            .variant(ButtonVariant::Secondary)
                            .tab_index(tab::CLOSE)
                            .on_click(move |_, _window, cx| {
                                close.update(cx, |dialog, cx| dialog.request_close(cx));
                            }),
                    )
                    .child(
                        Button::new(
                            "security-review",
                            ts!("security.review", count = self.changes.len()),
                        )
                        .variant(ButtonVariant::Primary)
                        .disabled(self.changes.is_empty())
                        .tab_index(tab::REVIEW)
                        .on_click(move |_, _window, cx| {
                            review.update(cx, |dialog, cx| dialog.review(cx));
                        }),
                    )
                    .into_any_element()
            }
            Stage::Review(_) | Stage::Running(_) => {
                let running = self.is_running();
                let back = this.clone();
                let run = this.clone();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("security-back", ts!("security.back"))
                            .variant(ButtonVariant::Secondary)
                            .disabled(running)
                            .tab_index(tab::CLOSE)
                            .on_click(move |_, _window, cx| {
                                back.update(cx, |dialog, cx| {
                                    dialog.stage = Stage::Edit;
                                    cx.notify();
                                });
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("security-run", ts!("security.run"))
                            .variant(ButtonVariant::Primary)
                            .disabled(running)
                            .tab_index(tab::REVIEW)
                            .on_click(move |_, _window, cx| {
                                run.update(cx, |dialog, cx| dialog.run(cx));
                            }),
                    )
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(10.))
            .debug_selector(|| "security-footer".to_string())
            .child(div().h(px(1.)).w_full().flex_none().bg(chrome.border))
            .children(notice)
            .children(question)
            .child(buttons)
    }

    /// Every label the forms can show, for [`rugpui::fit_label_width`].
    fn form_labels(&self) -> Vec<SharedString> {
        vec![
            ts!("security.name"),
            ts!("security.host"),
            ts!("security.password"),
            ts!("security.confirm_password"),
            ts!("security.new_password"),
            ts!("security.level"),
            ts!("security.privilege"),
            ts!("security.database"),
            ts!("security.schema"),
            ts!("security.object_type"),
            ts!("security.object"),
            ts!("security.column"),
        ]
    }
}

impl EventEmitter<SecurityDialogEvent> for SecurityDialog {}

impl Focusable for SecurityDialog {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SecurityDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().id("security-dialog");
        }
        self.label_width = rugpui::fit_label_width(self.form_labels(), window, cx);
        self.apply_pending_focus(window, cx);
        let chrome = theme(cx);

        let body = match &self.stage {
            Stage::Edit => div()
                .flex()
                .flex_row()
                .gap(px(14.))
                .h(rugpui::scaled(BODY_HEIGHT, cx))
                .min_h(rugpui::scaled(BODY_MIN_HEIGHT, cx))
                .child(self.render_list(&chrome, cx))
                .child(self.render_detail(&chrome, cx))
                .into_any_element(),
            Stage::Review(planned) | Stage::Running(planned) => {
                self.render_review(planned, &chrome, cx).into_any_element()
            }
        };
        let footer = self.render_footer(&chrome, cx);

        let on_dismiss = {
            let this = cx.entity();
            move |_window: &mut Window, cx: &mut App| {
                this.update(cx, |dialog, cx| dialog.escape(cx));
            }
        };
        let title = if self.connection_name.is_empty() {
            ts!("security.title")
        } else {
            SharedString::from(format!(
                "{} — {}",
                ts!("security.title"),
                self.connection_name
            ))
        };

        div()
            .id("security-dialog")
            .absolute()
            .inset_0()
            .size_full()
            .track_focus(&self.focus_handle)
            .child(
                modal(
                    "security-modal",
                    title,
                    rugpui::scaled(DIALOG_WIDTH, cx),
                    // The row gives up height to a short window, down to its
                    // least, before the body scrolls; the buttons stay below.
                    body,
                    on_dismiss,
                )
                .footer(footer)
                // A press beside the card could throw staged changes away, so
                // it does nothing; `Escape` and "Close" ask first.
                .backdrop_dismisses(false),
            )
    }
}

/// A muted line of text.
fn muted(text: SharedString, cx: &App) -> impl IntoElement + use<> {
    let chrome = theme(cx);
    div()
        .text_size(rugpui::TextSize::Sm.size(cx))
        .text_color(chrome.text_muted)
        .child(text)
}

/// Where a grant reaches, in the active language.
fn level_label(level: GrantLevel) -> SharedString {
    match level {
        GrantLevel::Role => ts!("security.level_role"),
        GrantLevel::System => ts!("security.level_system"),
        GrantLevel::Database => ts!("security.level_database"),
        GrantLevel::Schema => ts!("security.level_schema"),
        GrantLevel::Object => ts!("security.level_object"),
        GrantLevel::Column => ts!("security.level_column"),
    }
}

/// One cell of a grant table, as wide as its column's share.
fn column_cell(weight: f32) -> gpui::Div {
    div()
        .flex_grow(1.)
        .flex_shrink(1.)
        .flex_basis(px(weight * 60.))
        .min_w_0()
        .truncate()
}

/// Trimmed content of `input`.
fn text(input: &Entity<TextInput>, cx: &App) -> String {
    input.read(cx).content().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, WindowHandle};

    use super::*;
    use crate::connection::Connected;

    /// The dialog over an H2 database with `setup` run in it, once its list
    /// has been read.
    fn dialog(connected: &Connected, cx: &mut TestAppContext) -> WindowHandle<SecurityDialog> {
        cx.update(|cx| {
            rugpui::init(cx);
        });
        let session = connected.handle();
        let window = cx.add_window(|_window, cx| SecurityDialog::new(cx));
        window
            .update(cx, |dialog, _window, cx| {
                dialog.open(session, Dialect::H2, "h2".into(), false, true, cx);
            })
            .expect("the window is open");
        settle(&window, cx);
        window
    }

    /// Runs the background reads and runs until nothing is loading or
    /// running.
    fn settle(window: &WindowHandle<SecurityDialog>, cx: &mut TestAppContext) {
        for _ in 0..5_000 {
            cx.run_until_parked();
            let busy = window
                .update(cx, |dialog, _window, _cx| {
                    matches!(dialog.accounts, Loadable::Loading)
                        || matches!(dialog.stage, Stage::Running(_))
                        || dialog
                            .held
                            .values()
                            .any(|held| matches!(held, Loadable::Loading))
                })
                .expect("the window is open");
            if !busy {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the dialog never settled");
    }

    fn fill(input: &Entity<TextInput>, text: &str, cx: &mut Context<SecurityDialog>) {
        input.update(cx, |input, cx| input.set_content(text.to_string(), cx));
    }

    #[gpui::test]
    fn staged_changes_run_through_the_dialog(cx: &mut TestAppContext) {
        let connected = crate::restore::tests::h2(
            "security-dialog-run",
            &[
                "CREATE SCHEMA APP",
                "CREATE TABLE APP.ORDERS (ID INT PRIMARY KEY)",
                "CREATE ROLE AUDITOR",
            ],
        );
        let window = dialog(&connected, cx);

        // A new user with a password, a new role, a privilege on the role
        // and the role on the user, all staged before anything runs.
        window
            .update(cx, |dialog, _window, cx| {
                dialog.select(Selection::NewUser, cx);
                fill(&dialog.name_input, "CLERK", cx);
                fill(&dialog.password_input, "it's", cx);
                fill(&dialog.confirm_input, "it's", cx);
                dialog.create(false, cx);
                assert_eq!(
                    dialog.selected,
                    Some(Selection::Principal(Key::user("CLERK")))
                );

                dialog.select(Selection::NewRole, cx);
                fill(&dialog.name_input, "READER", cx);
                dialog.create(true, cx);
                let reader = Key::role("READER");
                dialog.level = GrantLevel::Object;
                fill(&dialog.privileges_input, "select, insert", cx);
                fill(&dialog.schema_input, "APP", cx);
                fill(&dialog.object_input, "ORDERS", cx);
                dialog.grant_typed(&reader, cx);

                dialog.select(Selection::Principal(Key::user("CLERK")), cx);
                dialog.stage_change(
                    Change::Grant {
                        grantee: Key::user("CLERK"),
                        grant: HeldGrant::role("READER", false),
                    },
                    cx,
                );
                assert_eq!(dialog.changes.len(), 5, "{:?}", dialog.changes);

                // A name that is taken is refused, not staged twice.
                dialog.select(Selection::NewRole, cx);
                fill(&dialog.name_input, "AUDITOR", cx);
                dialog.create(true, cx);
                assert_eq!(dialog.changes.len(), 5);
                assert!(dialog.notice.as_ref().is_some_and(|(_, error)| *error));

                dialog.review(cx);
                let Stage::Review(planned) = &dialog.stage else {
                    panic!("the review is up: {:?}", dialog.notice);
                };
                let script: Vec<&str> = planned.iter().map(|step| step.sql.as_str()).collect();
                assert!(
                    script
                        .iter()
                        .all(|sql| !sql.contains("it's") && !sql.contains("it''s")),
                    "{script:?}"
                );
                dialog.run(cx);
            })
            .expect("the window is open");
        settle(&window, cx);

        window
            .update(cx, |dialog, _window, cx| {
                assert!(dialog.changes.is_empty(), "{:?}", dialog.notice);
                assert!(dialog.notice.as_ref().is_some_and(|(_, error)| !*error));
                assert!(dialog.account(&Key::user("CLERK")).is_some());
                assert!(dialog.account(&Key::role("READER")).is_some());
                dialog.select(Selection::Principal(Key::user("CLERK")), cx);
            })
            .expect("the window is open");
        settle(&window, cx);

        // What ran is what is read back; then the user is dropped, which
        // needs its name typed.
        window
            .update(cx, |dialog, _window, cx| {
                let clerk = Key::user("CLERK");
                let held = dialog.held_of(&clerk).expect("read").clone();
                assert!(
                    held.grants
                        .iter()
                        .any(|grant| grant.level == GrantLevel::Role && grant.privilege == "READER"),
                    "{held:?}"
                );
                dialog.question = Question::Drop;
                fill(&dialog.drop_input, "CLERKS", cx);
                dialog.drop_selected(cx);
                assert!(dialog.changes.is_empty(), "a mistyped name stages nothing");
                fill(&dialog.drop_input, "CLERK", cx);
                dialog.drop_selected(cx);
                assert_eq!(dialog.changes, vec![Change::Drop { key: clerk }]);
                dialog.review(cx);
                dialog.run(cx);
            })
            .expect("the window is open");
        settle(&window, cx);
        window
            .update(cx, |dialog, _window, _cx| {
                assert!(dialog.changes.is_empty(), "{:?}", dialog.notice);
                assert!(dialog.account(&Key::user("CLERK")).is_none());
                assert_eq!(dialog.selected, None, "the dropped user is not shown");
            })
            .expect("the window is open");
    }

    #[gpui::test]
    fn a_failed_run_keeps_what_did_not_run_and_masks_the_password(cx: &mut TestAppContext) {
        let connected = crate::restore::tests::h2("security-dialog-fail", &[]);
        let window = dialog(&connected, cx);
        window
            .update(cx, |dialog, _window, cx| {
                dialog.select(Selection::NewUser, cx);
                fill(&dialog.name_input, "ANN", cx);
                fill(&dialog.password_input, "hunter2", cx);
                fill(&dialog.confirm_input, "hunter2", cx);
                dialog.create(false, cx);
                // A grant of a role that does not exist fails on the server,
                // after the user was made.
                dialog.stage_change(
                    Change::Grant {
                        grantee: Key::user("ANN"),
                        grant: HeldGrant::role("NO_SUCH_ROLE", false),
                    },
                    cx,
                );
                dialog.review(cx);
                dialog.run(cx);
            })
            .expect("the window is open");
        settle(&window, cx);
        window
            .update(cx, |dialog, _window, _cx| {
                let (message, error) = dialog.notice.clone().expect("a notice");
                assert!(error, "{message}");
                assert!(!message.contains("hunter2"), "{message}");
                assert_eq!(dialog.changes.len(), 1, "only the grant is left");
                assert!(matches!(dialog.changes[0], Change::Grant { .. }));
                assert!(dialog.account(&Key::user("ANN")).is_some());
            })
            .expect("the window is open");
    }

    /// A window too short for the dialog takes height from the list and the
    /// tabs, and the buttons stay under them in view; shorter still, the
    /// body scrolls above the buttons.
    #[gpui::test]
    fn a_short_window_keeps_the_buttons_in_view(cx: &mut TestAppContext) {
        let connected = crate::restore::tests::h2("security-dialog-short", &[]);
        let window = dialog(&connected, cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        let mut layout = |height: f32| {
            cx.simulate_resize(gpui::size(px(1000.), px(height)));
            cx.run_until_parked();
            let body = cx.debug_bounds("modal-body").expect("the body is drawn");
            let footer = cx
                .debug_bounds("security-footer")
                .expect("the buttons are drawn");
            assert!(
                footer.top() >= body.bottom(),
                "at {height} px the buttons {footer:?} sit under the body {body:?}"
            );
            assert!(
                footer.bottom() <= px(height),
                "at {height} px the buttons {footer:?} are in the window"
            );
            body
        };
        let tall = layout(900.);
        let short = layout(480.);
        assert!(short.size.height < tall.size.height, "{short:?} {tall:?}");
        layout(260.);
    }

    /// A tab longer than a short window's room scrolls: its content keeps its
    /// own height rather than being squeezed into the box, which would leave
    /// the box nothing to scroll.
    #[gpui::test]
    fn a_long_tab_scrolls_in_a_short_window(cx: &mut TestAppContext) {
        let connected = crate::restore::tests::h2("security-dialog-long-tab", &[]);
        let window = dialog(&connected, cx);
        window
            .update(cx, |dialog, _window, cx| {
                let key = dialog
                    .keys()
                    .into_iter()
                    .find(|key| key.name == "SA")
                    .expect("H2's own administrator");
                dialog.tab = Tab::Privileges;
                dialog.select(Selection::Principal(key), cx);
            })
            .expect("the window is open");
        settle(&window, cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(gpui::size(px(1000.), px(300.)));
        cx.run_until_parked();
        let detail = cx
            .debug_bounds("security-detail")
            .expect("the tabs are drawn");
        let content = cx
            .debug_bounds("security-detail-content")
            .expect("the tab is drawn");
        assert!(
            content.size.height > detail.size.height,
            "the tab {content:?} keeps its height in the box {detail:?}"
        );
        let reach = window
            .update(&mut cx, |dialog, _, _| dialog.body_scroll.max_offset().y)
            .expect("the window is open");
        assert!(reach > px(0.), "the box has something to scroll");
        for _ in 0..40 {
            cx.simulate_event(gpui::ScrollWheelEvent {
                position: detail.center(),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40.))),
                ..Default::default()
            });
            cx.run_until_parked();
        }
        let scrolled = cx
            .debug_bounds("security-detail-content")
            .expect("the tab is drawn");
        assert!(
            scrolled.bottom() <= detail.bottom() + px(1.),
            "the wheel brings the end of the tab {scrolled:?} into the box {detail:?}"
        );
    }

    #[gpui::test]
    fn every_shape_of_the_dialog_lays_out(cx: &mut TestAppContext) {
        let connected = crate::restore::tests::h2(
            "security-dialog-shapes",
            &[
                "CREATE SCHEMA APP",
                "CREATE TABLE APP.ORDERS (ID INT PRIMARY KEY)",
                "CREATE USER BOB PASSWORD 'pw'",
                "CREATE ROLE READER",
                "GRANT SELECT ON APP.ORDERS TO READER",
                "GRANT READER TO BOB",
            ],
        );
        let window = dialog(&connected, cx);
        for key in [Key::user("BOB"), Key::role("READER")] {
            window
                .update(cx, |dialog, _window, cx| {
                    dialog.select(Selection::Principal(key.clone()), cx)
                })
                .expect("the window is open");
            settle(&window, cx);
            for tab in [
                Tab::General,
                Tab::Roles,
                Tab::Privileges,
                Tab::Members,
                Tab::Script,
            ] {
                for dropdown in [Dropdown::None, Dropdown::Level, Dropdown::Role] {
                    window
                        .update(cx, |dialog, _window, cx| {
                            dialog.tab = tab;
                            dialog.dropdown = dropdown;
                            cx.notify();
                        })
                        .expect("the window is open");
                    cx.run_until_parked();
                }
            }
        }
        window
            .update(cx, |dialog, _window, cx| {
                dialog.dropdown = Dropdown::None;
                dialog.toggle(
                    Change::Revoke {
                        grantee: Key::user("BOB"),
                        grant: HeldGrant::role("READER", false),
                    },
                    cx,
                );
                dialog.question = Question::Drop;
                cx.notify();
            })
            .expect("the window is open");
        cx.run_until_parked();
        for selection in [Selection::NewUser, Selection::NewRole] {
            window
                .update(cx, |dialog, _window, cx| dialog.select(selection, cx))
                .expect("the window is open");
            cx.run_until_parked();
        }
        window
            .update(cx, |dialog, _window, cx| {
                dialog.question = Question::Discard;
                cx.notify();
            })
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(cx, |dialog, _window, cx| {
                dialog.question = Question::None;
                dialog.review(cx);
                assert!(matches!(dialog.stage, Stage::Review(_)));
            })
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(cx, |dialog, _window, cx| {
                let Stage::Review(planned) = std::mem::replace(&mut dialog.stage, Stage::Edit)
                else {
                    unreachable!()
                };
                dialog.stage = Stage::Running(planned);
                cx.notify();
            })
            .expect("the window is open");
        cx.run_until_parked();
        window
            .update(cx, |dialog, _window, cx| {
                dialog.stage = Stage::Edit;
                dialog.accounts = Loadable::Failed("refused".into());
                cx.notify();
            })
            .expect("the window is open");
        cx.run_until_parked();
    }
}
