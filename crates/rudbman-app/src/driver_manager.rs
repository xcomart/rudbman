//! The JDBC driver manager: which drivers exist, where their JARs are, and how
//! to fetch one from Maven Central.
//!
//! Edits [`DriverStore`] and nothing else. It opens on top of the connection
//! dialog — the two are one workflow, since the first thing a new profile needs
//! is a driver with a JAR behind it — and reports back through
//! [`DriverManagerEvent`] so that the picker reloads when a driver is added or
//! removed.
//!
//! # A JAR arrives one of two ways
//!
//! Either the user points at a copy they already have ([`DriverManager::add_jars`],
//! a platform file dialog), or rudbman fetches it from the coordinate the
//! definition carries ([`DriverManager::download`]). Both end in the same place:
//! a path in [`DriverDef::jars`], which is the class path the bridge builds an
//! isolated loader from.
//!
//! # The class name is looked up, not typed
//!
//! [`DriverManager::detect_class`] asks the bridge which `java.sql.Driver`
//! implementations the registered JARs hold ([`Jvm::probe_drivers`][probe]), so
//! the user does not have to find a fully qualified class name in a vendor's
//! documentation. The scan never runs a static initializer, so looking at a file
//! opens no socket and loads no native library.
//!
//! [probe]: rudbman_jdbc::Jvm::probe_drivers
//!
//! Three outcomes that are *not* the same thing, and are not worded as if they
//! were: an archive with no driver in it means the wrong file was picked — a
//! sources or javadoc JAR, which is the mistake people actually make; a damaged
//! archive means a broken download; a path that is not there means the file
//! moved. Each names its own fix.
//!
//! # The download does not block the window
//!
//! [`maven::download`] is synchronous and runs on a background task; progress
//! arrives on a channel that a `cx.spawn` drains into the view. Canceling sets
//! a flag the download checks once per chunk, so the button takes effect within
//! one read rather than at the end of the transfer.

use rugpui::SmoothScrollExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{
    App, Context, DragMoveEvent, Entity, EventEmitter, FocusHandle, Focusable, IntoElement,
    MouseButton, MouseUpEvent, PathPromptOptions, Render, ScrollHandle, SharedString, Task, Window,
    div, img, prelude::*, px,
};
use rudbman_core::dialects::{self, Report};
use rudbman_core::{DriverDef, DriverStore, dialects_dir, drivers_dir};
use rudbman_jdbc::{BridgeErrorKind, DriverProbe, Error as JdbcError};
use rudbman_sql::Dialect;
use rugpui::{
    Button, ButtonVariant, Checkbox, DraggedThumb, Scrollbar, ScrollbarAxis, ScrollbarState,
    Select, TextInput, Theme, form_row, hide_later, hide_now, scroll_to, scrolled, theme,
};

use crate::app_settings;
use crate::connection::{self, ConnectError};
use crate::i18n::ts;
use crate::icons;
use crate::maven::{self, Cancel, Coordinate, DownloadError, Progress};

/// Element id of the driver list's overlay scroll indicator.
const LIST_SCROLLBAR: &str = "driver-list-scrollbar";

/// Element id of the detail pane's overlay scroll indicator.
const BODY_SCROLLBAR: &str = "driver-body-scrollbar";

/// Width of the driver list column.
const LIST_WIDTH: f32 = 200.;

/// Edge length of the product logo beside each driver of the list: as tall as
/// the row's two lines of text are, so it stands beside both.
const DRIVER_MARK_SIZE: f32 = 20.;

/// Height at which the two columns start scrolling.
const BODY_MAX_HEIGHT: f32 = 460.;

/// Tab order of the manager's controls.
mod tab {
    /// First index of the driver list; one per driver from there.
    pub const LIST: isize = 300;
    /// Ceiling of the list's range, so a long driver list cannot run into the
    /// form below it.
    pub const LIST_LIMIT: isize = 399;
    /// Display name.
    pub const NAME: isize = 400;
    /// Driver class.
    pub const CLASS: isize = 410;
    /// The "detect it from the JAR" button beside the class.
    pub const DETECT: isize = 411;
    /// First index of the rows offered when a JAR holds several drivers.
    ///
    /// Nine of them before the URL template's index, which is more drivers than
    /// any archive has ever shipped; a tenth would simply share the last index.
    pub const PROBE_CHOICE: isize = 412;
    /// URL template.
    pub const URL_TEMPLATE: isize = 420;
    /// Default port.
    pub const PORT: isize = 430;
    /// SQL dialect id.
    pub const DIALECT: isize = 440;
    /// "Export…", beside the dialect.
    pub const EXPORT_DIALECT: isize = 441;
    /// "Open folder", beside it.
    pub const DIALECT_FOLDER: isize = 442;
    /// "Allow script…" or "Turn off", under the dialect.
    pub const SCRIPT: isize = 443;
    /// "Keep it off", in the question before a script is allowed.
    pub const TRUST_REFUSE: isize = 444;
    /// "Allow and run it", beside it.
    pub const TRUST_ALLOW: isize = 445;
    /// Maven coordinate.
    pub const MAVEN: isize = 450;
    /// The download button beside the coordinate.
    pub const DOWNLOAD: isize = 455;
    /// "Add JAR…".
    pub const ADD_JAR: isize = 460;
    /// First index of the per-JAR remove buttons.
    pub const REMOVE_JAR: isize = 461;
    /// "Read table comments with a query".
    pub const USE_TABLE_COMMENTS: isize = 470;
    /// The table-comment statement.
    pub const TABLE_COMMENTS: isize = 471;
    /// "Read column comments with a query".
    pub const USE_COLUMN_COMMENTS: isize = 472;
    /// The column-comment statement.
    pub const COLUMN_COMMENTS: isize = 473;
    /// New driver.
    pub const NEW: isize = 500;
    /// Delete driver.
    pub const DELETE: isize = 510;
    /// Close.
    pub const CLOSE: isize = 520;
    /// Save.
    pub const SAVE: isize = 530;
}

/// What the manager tells the dialog that opened it.
pub enum DriverManagerEvent {
    /// A driver was added, edited or removed and `drivers.json` was rewritten.
    /// The connection dialog re-reads its picker.
    Changed,
    /// The manager was closed.
    Dismissed,
}

/// Where a driver-class probe has got to.
enum Probe {
    /// The scan is running. The task is held rather than detached so that
    /// closing the manager abandons it.
    Running {
        /// Dropped, and so canceled, with the manager.
        _task: Task<()>,
    },
    /// Several drivers were found and the user has to say which.
    Choosing {
        /// Every class found, the declared services first.
        candidates: Vec<String>,
        /// The one [`DriverProbe::recommended`] would pick, preselected.
        recommended: Option<String>,
    },
}

/// Why a probe produced no class name.
///
/// Four cases rather than one string, because each has a different fix and the
/// UI says so; see [`DriverManager::probed`].
#[derive(Debug)]
enum ProbeFailure {
    /// The JVM would not start — no Java runtime, or no bridge JAR.
    Jvm(String),
    /// A registered JAR is not where the definition says it is.
    Missing(String),
    /// The archive could not be read to the end.
    Damaged(String),
    /// Anything else the JNI layer reported.
    Other(String),
}

impl From<JdbcError> for ProbeFailure {
    fn from(error: JdbcError) -> Self {
        match error {
            JdbcError::JvmStart(message) => ProbeFailure::Jvm(message),
            // The bridge tells the two archive failures apart for us: a path
            // that is not there is `driver`, a stream that dies part way
            // through is `io`.
            JdbcError::Bridge(bridge) => match bridge.kind {
                BridgeErrorKind::Driver => ProbeFailure::Missing(bridge.message),
                BridgeErrorKind::Io => ProbeFailure::Damaged(bridge.message),
                _ => ProbeFailure::Other(bridge.to_string()),
            },
            other => ProbeFailure::Other(other.to_string()),
        }
    }
}

/// The classes a probe offers, in the order to offer them.
///
/// The `META-INF/services` declarations first — that is the vendor naming its
/// own entry point — then whatever the scan turned up that the declaration did
/// not already cover. Deduplicated, because the two lists overlap for every
/// well-formed driver JAR.
fn candidates_of(probe: &DriverProbe) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for class in probe.services.iter().chain(probe.classes.iter()) {
        if !found.contains(class) {
            found.push(class.clone());
        }
    }
    found
}

/// What a probe failure is shown as.
///
/// Separate from [`DriverManager::probed`] so that "a damaged archive says the
/// download is broken" can be asserted without a window.
fn probe_message(failure: &ProbeFailure) -> SharedString {
    match failure {
        ProbeFailure::Jvm(error) => ts!("driver.probe_jvm_failed", error = error.clone()),
        ProbeFailure::Missing(error) => ts!("driver.probe_missing", error = error.clone()),
        ProbeFailure::Damaged(error) => ts!("driver.probe_damaged", error = error.clone()),
        ProbeFailure::Other(error) => ts!("driver.probe_failed", error = error.clone()),
    }
}

/// What a download that did not land says: not found, the network, a
/// checksum that does not match, or a file that could not be written.
///
/// Shared with the connection dialog, whose own "Download" fetches the same
/// artifacts the same way.
pub(crate) fn download_failure(error: DownloadError) -> SharedString {
    match error {
        DownloadError::NotFound(url) => ts!("driver.not_found", url = url),
        DownloadError::Network(message) => ts!("driver.network_failed", error = message),
        DownloadError::Checksum { expected, actual } => {
            ts!(
                "driver.checksum_failed",
                expected = expected,
                actual = actual
            )
        }
        DownloadError::Io(message) => ts!("driver.save_failed", error = message),
        DownloadError::Canceled => ts!("driver.download_canceled"),
    }
}

/// What the `dialect` a definition names is to the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    /// A dialect built into the SQL layer.
    Builtin(Dialect),
    /// The profile at this place among the report's entries, loaded or not.
    Profile(usize),
    /// Neither: generic SQL, until a profile of that name appears.
    Unknown,
}

/// A profile's script waiting on the user's answer before it is allowed
/// (`docs/dialect-profiles.md`, §6).
struct Trust {
    /// The profile's name, as the question names it.
    profile: String,
    /// The script, as it was read when the question was asked: what is
    /// allowed is that version of the file.
    script: dialects::Script,
}

/// A download in flight.
struct Download {
    /// What is being fetched, for the message.
    file_name: SharedString,
    /// How far it has got.
    progress: Progress,
    /// The flag the cancel button raises.
    cancel: Cancel,
}

/// The driver manager view.
pub struct DriverManager {
    /// The store as it stands, including unsaved edits to the selected driver.
    store: DriverStore,
    /// The store as it was last read or written, which is what tells the
    /// definitions this dialog changed or removed from the ones it only shows.
    base: DriverStore,
    /// Why `drivers.json` could not be read when the manager opened, while
    /// that still stands. Shown whenever nothing newer is.
    load_error: Option<SharedString>,
    /// The file read and written in place of the application's own, for a
    /// test; `None` is the application's.
    file: Option<PathBuf>,
    /// Id of the driver being edited, or `None` when the store is empty.
    selected: Option<String>,
    /// A download in flight, if any.
    download: Option<Download>,
    /// A driver-class probe running, or waiting for the user to pick.
    probe: Option<Probe>,
    /// Message strip under the form.
    status: Option<SharedString>,
    /// Whether the message is a failure rather than a report.
    status_is_error: bool,
    /// Whether the delete confirmation is showing.
    confirming: bool,
    /// The script whose question is showing, before it is allowed.
    trusting: Option<Trust>,
    /// Focus of the manager's root.
    focus_handle: FocusHandle,
    /// Scroll of the driver list.
    list_scroll: ScrollHandle,
    /// Whether the list's overlay bar is on screen.
    list_scrollbar: ScrollbarState,
    /// Scroll of the detail pane.
    body_scroll: ScrollHandle,
    /// Whether the detail pane's overlay bar is on screen.
    body_scrollbar: ScrollbarState,
    /// Display name of the selected driver.
    name_input: Entity<TextInput>,
    /// Fully qualified driver class.
    class_input: Entity<TextInput>,
    /// URL skeleton with `{placeholder}` holes.
    url_template_input: Entity<TextInput>,
    /// Port the connection editor pre-fills; blank for a file-backed database.
    port_input: Entity<TextInput>,
    /// The selected driver's SQL dialect, as `drivers.json` spells it: a
    /// built-in's name, a profile's id, or whatever the file says.
    dialect: String,
    /// Whether the dialect list is open.
    dialect_open: bool,
    /// What loading the dialect profiles came to, read again each time the
    /// manager or the dialect list opens.
    profiles: Arc<Report>,
    /// The directory the profiles are read from in place of the
    /// application's own, for a test; `None` is the application's.
    profiles_dir: Option<PathBuf>,
    /// Maven coordinate, `group:artifact:version`.
    maven_input: Entity<TextInput>,
    /// Query answering table comments the driver leaves blank.
    table_comments_input: Entity<TextInput>,
    /// Query answering column comments the driver leaves blank.
    column_comments_input: Entity<TextInput>,
    /// The label column's width: the widest label of the form in the
    /// language on screen ([`rugpui::fit_label_width`]), measured each frame
    /// so a translated label is not broken mid-word and every row lines up.
    label_width: gpui::Pixels,
}

impl DriverManager {
    /// Builds the manager over the drivers on disk.
    ///
    /// A `drivers.json` that cannot be read is reported and the built-in
    /// definitions are shown instead. They are only shown: [`Self::write`]
    /// leaves the file alone for as long as it cannot be read.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::over(None, cx)
    }

    /// The manager over `file`, or over the application's own.
    fn over(file: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let field = |cx: &mut Context<Self>, placeholder: SharedString, index: isize| {
            cx.new(move |cx| TextInput::new(cx).placeholder(placeholder).tab_index(index))
        };

        let (store, load_error) = match load_drivers(file.as_deref()) {
            Ok(store) => (store, None),
            Err(error) => {
                log::error!("could not read drivers.json: {error:#}");
                (
                    DriverStore::default(),
                    Some(ts!("driver.load_failed", error = format!("{error:#}"))),
                )
            }
        };
        let selected = store.drivers().first().map(|driver| driver.id.clone());

        // The placeholders are examples, and every one of them is a value a
        // driver actually uses; none of them is a word, so none is translated.
        let mut manager = Self {
            base: store.clone(),
            store,
            load_error,
            file,
            selected,
            download: None,
            probe: None,
            status: None,
            status_is_error: false,
            confirming: false,
            trusting: None,
            focus_handle: cx.focus_handle(),
            label_width: px(rugpui::modal::FORM_LABEL_WIDTH),
            list_scroll: ScrollHandle::new(),
            list_scrollbar: ScrollbarState::new(),
            body_scroll: ScrollHandle::new(),
            body_scrollbar: ScrollbarState::new(),
            name_input: field(cx, "PostgreSQL".into(), tab::NAME),
            class_input: field(cx, "org.postgresql.Driver".into(), tab::CLASS),
            url_template_input: field(
                cx,
                "jdbc:postgresql://{host}:{port}/{database}".into(),
                tab::URL_TEMPLATE,
            ),
            port_input: field(cx, "5432".into(), tab::PORT),
            dialect: String::new(),
            dialect_open: false,
            // Read again here rather than taken from start-up, so that a
            // profile edited since needs no restart (§7 of the design).
            profiles: profiles_now(),
            profiles_dir: None,
            maven_input: field(cx, "org.postgresql:postgresql:42.7.15".into(), tab::MAVEN),
            table_comments_input: field(
                cx,
                "SELECT table_name, comments FROM all_tab_comments WHERE owner = '${schema}'"
                    .into(),
                tab::TABLE_COMMENTS,
            ),
            column_comments_input: field(
                cx,
                "SELECT table_name, column_name, comments FROM all_col_comments \
                 WHERE owner = '${schema}'"
                    .into(),
                tab::COLUMN_COMMENTS,
            ),
        };
        manager.fill_form(cx);
        manager
    }

    /// The driver currently being edited.
    fn current(&self) -> Option<&DriverDef> {
        self.selected.as_deref().and_then(|id| self.store.get(id))
    }

    /// Copies the selected driver into the fields.
    fn fill_form(&mut self, cx: &mut App) {
        let driver = self.current().cloned().unwrap_or_default();
        set_text(&self.name_input, driver.name, cx);
        set_text(&self.class_input, driver.class, cx);
        set_text(&self.url_template_input, driver.url_template, cx);
        set_text(
            &self.port_input,
            driver
                .default_port
                .map(|port| port.to_string())
                .unwrap_or_default(),
            cx,
        );
        self.dialect = driver.dialect;
        self.dialect_open = false;
        set_text(&self.maven_input, driver.maven.unwrap_or_default(), cx);
        set_text(&self.table_comments_input, driver.table_comments_sql, cx);
        set_text(&self.column_comments_input, driver.column_comments_sql, cx);
    }

    /// Reads the fields back into the selected driver.
    ///
    /// Called before every action that leaves the form — switching drivers,
    /// adding a JAR, saving — so that a half-typed edit is never silently lost.
    /// The JAR list is not a field and is written directly, so it is left alone
    /// here.
    fn collect(&mut self, cx: &App) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some(existing) = self.store.get(&id).cloned() else {
            return;
        };
        let port = text(&self.port_input, cx);
        self.store.upsert(DriverDef {
            name: text(&self.name_input, cx),
            class: text(&self.class_input, cx),
            url_template: text(&self.url_template_input, cx),
            // A blank port is a database with no port, which is what SQLite and
            // an embedded H2 are; it is not zero.
            default_port: port.parse::<u16>().ok().filter(|port| *port > 0),
            dialect: match self.dialect.trim() {
                "" => Dialect::GENERIC.name().to_string(),
                dialect => dialect.to_string(),
            },
            maven: Some(text(&self.maven_input, cx)).filter(|text| !text.is_empty()),
            // The statements are kept whatever their flags say: a user who
            // turns a query off is switching it off, not throwing it away.
            table_comments_sql: text(&self.table_comments_input, cx),
            column_comments_sql: text(&self.column_comments_input, cx),
            ..existing
        });
    }

    /// Turns one of the two custom comment queries on or off.
    ///
    /// The flags are not text fields, so they are written straight into the
    /// store the way the JAR list is, rather than being read back by
    /// [`DriverManager::collect`].
    fn toggle_comments(&mut self, table: bool, enabled: bool, cx: &mut Context<Self>) {
        self.collect(cx);
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some(mut driver) = self.store.get(&id).cloned() else {
            return;
        };
        if table {
            driver.use_table_comments = enabled;
        } else {
            driver.use_column_comments = enabled;
        }
        self.store.upsert(driver);
        cx.notify();
    }

    /// Selects driver `id`, when the store has one by that id.
    ///
    /// What the connection dialog opens the manager with: the driver its form
    /// names, which is the one the user came here to give a JAR, rather than
    /// whichever happens to head the list.
    pub fn show_driver(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.store.get(id).is_some() {
            self.select(id.to_string(), cx);
        }
    }

    /// Selects `id`, keeping whatever was typed into the driver being left.
    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.collect(cx);
        self.confirming = false;
        self.trusting = None;
        self.status = None;
        // A chooser listing another driver's classes would be answered into
        // this one's class field.
        self.probe = None;
        self.selected = Some(id);
        self.fill_form(cx);
        cx.notify();
    }

    /// Adds a driver definition with nothing in it and selects it.
    fn new_driver(&mut self, cx: &mut Context<Self>) {
        self.collect(cx);
        self.probe = None;
        let id = unique_id("driver", &self.store);
        self.store.upsert(DriverDef {
            id: id.clone(),
            name: ts!("driver.new_name").to_string(),
            dialect: "generic".to_string(),
            ..DriverDef::default()
        });
        self.selected = Some(id);
        self.confirming = false;
        self.status = None;
        self.fill_form(cx);
        cx.notify();
    }

    /// Removes the selected driver, once confirmed.
    ///
    /// Profiles that name it are left alone: a profile whose driver has gone
    /// reports "no driver definition named …" when it is opened, which is a
    /// message the user can act on, whereas rewriting their profiles behind
    /// their back is not.
    fn delete_driver(&mut self, cx: &mut Context<Self>) {
        self.confirming = false;
        let Some(id) = self.selected.clone() else {
            return;
        };
        self.collect(cx);
        let kept = self.store.clone();
        self.store.remove(&id);
        if !self.write(cx) {
            // Still in the file, so still in the list.
            self.store = kept;
        }
        cx.notify();
    }

    /// Reads the form, writes `drivers.json` and tells the connection dialog
    /// to re-read it. Answers whether the file was written; when it was not,
    /// the reason is under the form.
    fn persist(&mut self, cx: &mut Context<Self>) -> bool {
        self.collect(cx);
        self.write(cx)
    }

    /// [`Self::persist`] once the form has been read.
    ///
    /// The manager's list was read when it opened, and another window may have
    /// written the file since; saving the list would undo that, and saving it
    /// after the read failed would replace every definition with the built-ins
    /// on screen. So the file is read again and only what was changed here is
    /// applied to it. One that cannot be read is left exactly as it is.
    fn write(&mut self, cx: &mut Context<Self>) -> bool {
        let written = load_drivers(self.file.as_deref()).and_then(|mut store| {
            let selected = apply_edits(
                &mut store,
                &self.base,
                &self.store,
                self.selected.as_deref(),
            );
            match &self.file {
                Some(path) => store.save_to(path)?,
                None => store.save()?,
            }
            Ok((store, selected))
        });
        let (store, selected) = match written {
            Ok(written) => written,
            Err(error) => {
                log::error!("drivers.json was not changed: {error:#}");
                self.report(
                    ts!("driver.save_failed", error = format!("{error:#}")),
                    true,
                    cx,
                );
                return false;
            }
        };
        let shown = self.current().cloned();
        self.base = store.clone();
        self.store = store;
        self.load_error = None;
        self.selected =
            selected.or_else(|| self.store.drivers().first().map(|driver| driver.id.clone()));
        if self.current() != shown.as_ref() {
            self.fill_form(cx);
        }
        cx.emit(DriverManagerEvent::Changed);
        true
    }

    /// Saves and closes.
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.persist(cx) {
            cx.emit(DriverManagerEvent::Dismissed);
        }
    }

    /// Puts a message under the form.
    fn report(&mut self, message: SharedString, is_error: bool, cx: &mut Context<Self>) {
        self.status = Some(message);
        self.status_is_error = is_error;
        cx.notify();
    }

    /// Asks the platform for JAR files and appends what it hands back.
    ///
    /// Nothing waits on the prompt: on X11 that call is exactly the one gpui had
    /// to be patched around, so the click returns immediately and the answer is
    /// picked up on a task of its own — the same shape the settings dialog's
    /// import uses.
    fn add_jars(&mut self, cx: &mut Context<Self>) {
        self.collect(cx);
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(ts!("driver.add_jar_select")),
        });

        cx.spawn(async move |manager, cx| {
            let chosen = match paths.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    log::warn!("the file picker could not be opened: {error:#}");
                    return;
                }
            };
            manager
                .update(cx, |manager, cx| manager.install_jars(chosen, cx))
                .ok();
        })
        .detach();
    }

    /// Appends `paths` to the selected driver's class path, in the order picked.
    ///
    /// Order is part of the identity of the loader the bridge caches: when two
    /// JARs carry the same class, the first one wins, so appending rather than
    /// sorting is what keeps a user-chosen precedence.
    ///
    /// Answers whether they are on it in `drivers.json` too.
    fn install_jars(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.selected.clone() else {
            return false;
        };
        let Some(mut driver) = self.store.get(&id).cloned() else {
            return false;
        };
        for path in paths {
            if !driver.jars.contains(&path) {
                driver.jars.push(path);
            }
        }
        self.store.upsert(driver);
        self.status = None;
        cx.notify();
        self.persist(cx)
    }

    /// Drops one JAR from the selected driver's class path.
    fn remove_jar(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some(mut driver) = self.store.get(&id).cloned() else {
            return;
        };
        if index >= driver.jars.len() {
            return;
        }
        driver.jars.remove(index);
        self.store.upsert(driver);
        self.persist(cx);
        cx.notify();
    }

    /// Fetches the selected driver's Maven coordinate into the drivers
    /// directory and adds the result to its class path.
    fn download(&mut self, cx: &mut Context<Self>) {
        self.collect(cx);
        if self.download.is_some() {
            return;
        }
        let coordinate = text(&self.maven_input, cx);
        let Some(coordinate) = Coordinate::parse(&coordinate) else {
            self.report(
                ts!("driver.bad_coordinate", coordinate = coordinate),
                true,
                cx,
            );
            return;
        };
        let directory = match drivers_dir() {
            Ok(directory) => directory,
            Err(error) => {
                self.report(
                    ts!("driver.save_failed", error = format!("{error:#}")),
                    true,
                    cx,
                );
                return;
            }
        };

        let cancel = Cancel::new();
        self.download = Some(Download {
            file_name: coordinate.file_name().into(),
            progress: Progress {
                received: 0,
                total: None,
            },
            cancel: cancel.clone(),
        });
        self.status = None;
        cx.notify();

        // The download blocks; the progress channel is what brings it back to
        // the window without the view ever waiting on it.
        let (reporter, mut reports) = mpsc::unbounded::<Progress>();
        let flag = cancel.clone();
        let fetch = cx.background_spawn(async move {
            maven::download(&coordinate, &directory, &flag, |progress| {
                // A closed receiver means the view is gone; the cancel flag is
                // what stops the transfer in that case, not this send.
                let _ = reporter.unbounded_send(progress);
            })
        });

        cx.spawn(async move |manager, cx| {
            // Drained on the same task as the result is awaited on, so a
            // progress report can never arrive after the outcome.
            let drain = async {
                while let Some(progress) = reports.next().await {
                    let updated = manager.update(cx, |manager, cx| {
                        if let Some(download) = manager.download.as_mut() {
                            download.progress = progress;
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        return;
                    }
                }
            };
            let (outcome, ()) = futures::join!(fetch, drain);
            manager
                .update(cx, |manager, cx| manager.downloaded(outcome, cx))
                .ok();
        })
        .detach();
    }

    /// Takes the progress bar down and reports what the download produced.
    fn downloaded(&mut self, outcome: Result<PathBuf, DownloadError>, cx: &mut Context<Self>) {
        self.download = None;
        match outcome {
            Ok(path) => {
                let name = file_name_of(&path);
                if self.install_jars(vec![path], cx) {
                    self.report(ts!("driver.downloaded", file = name), false, cx);
                }
            }
            // A canceled download is a thing the user did, not a failure, so it
            // is reported in the neutral color.
            Err(DownloadError::Canceled) => {
                self.report(ts!("driver.download_canceled"), false, cx);
            }
            Err(error) => {
                self.report(download_failure(error), true, cx);
            }
        }
    }

    /// Raises the cancel flag of the download in flight.
    fn cancel_download(&mut self, cx: &mut Context<Self>) {
        if let Some(download) = self.download.as_ref() {
            download.cancel.cancel();
            cx.notify();
        }
    }

    /// `Escape`, one layer at a time.
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.dialect_open {
            self.dialect_open = false;
            cx.notify();
            return;
        }
        if self.confirming {
            self.confirming = false;
            cx.notify();
            return;
        }
        // Backing out of the script's question keeps the script off.
        if self.trusting.take().is_some() {
            cx.notify();
            return;
        }
        // Backing out of the class chooser — or of a probe still running —
        // undoes only that, not the whole form.
        if self.probe.take().is_some() {
            cx.notify();
            return;
        }
        if self.download.is_some() {
            self.cancel_download(cx);
            return;
        }
        cx.emit(DriverManagerEvent::Dismissed);
    }

    /// The two overlay bars, as they stand.
    fn scrollbar(&self, id: &'static str) -> Scrollbar {
        let (handle, state) = if id == LIST_SCROLLBAR {
            (&self.list_scroll, &self.list_scrollbar)
        } else {
            (&self.body_scroll, &self.body_scrollbar)
        };
        Scrollbar::for_handle(id, ScrollbarAxis::Vertical, handle).fade(state.fade())
    }

    /// The same bar, listening for the pointer reaching the edge it rides.
    ///
    /// Only the bars that are drawn need it: the ones the drag path builds are
    /// there to be measured, and never reach an element tree.
    fn hovering_scrollbar(&self, id: &'static str, cx: &mut Context<Self>) -> Scrollbar {
        let list = id == LIST_SCROLLBAR;
        self.scrollbar(id)
            .on_hover(cx.listener(move |manager, hovered: &bool, _window, cx| {
                manager.hover_scrollbar(list, *hovered, cx);
            }))
    }

    /// Puts each bar up when its surface has moved, and starts the clock.
    fn watch_scroll(&mut self, cx: &mut Context<Self>) {
        for list in [true, false] {
            let (handle, state) = if list {
                (&self.list_scroll, &mut self.list_scrollbar)
            } else {
                (&self.body_scroll, &mut self.body_scrollbar)
            };
            let moved = scrolled(handle, ScrollbarAxis::Vertical);
            if let Some(epoch) = state.moved(moved) {
                hide_later(epoch, cx, move |manager: &mut Self| {
                    Some(if list {
                        &mut manager.list_scrollbar
                    } else {
                        &mut manager.body_scrollbar
                    })
                });
            }
        }
    }

    /// Scrolls whichever bar's thumb is being dragged.
    fn drag_scrollbar(&mut self, event: &DragMoveEvent<DraggedThumb>, cx: &mut Context<Self>) {
        for id in [LIST_SCROLLBAR, BODY_SCROLLBAR] {
            let Some(progress) = self.scrollbar(id).dragged(event, cx) else {
                continue;
            };
            let list = id == LIST_SCROLLBAR;
            let (handle, state) = if list {
                (&self.list_scroll, &mut self.list_scrollbar)
            } else {
                (&self.body_scroll, &mut self.body_scrollbar)
            };
            state.hold();
            let handle = handle.clone();
            scroll_to(&handle, ScrollbarAxis::Vertical, progress);
            cx.notify();
            return;
        }
    }

    /// Lets go of whichever thumb was held.
    fn release_scrollbars(&mut self, cx: &mut Context<Self>) {
        for list in [true, false] {
            let state = if list {
                &mut self.list_scrollbar
            } else {
                &mut self.body_scrollbar
            };
            if let Some(epoch) = state.release() {
                hide_later(epoch, cx, move |manager: &mut Self| {
                    Some(if list {
                        &mut manager.list_scrollbar
                    } else {
                        &mut manager.body_scrollbar
                    })
                });
                cx.notify();
            }
        }
    }

    /// Puts one surface's bar up while the pointer rests on the edge it rides,
    /// and starts it going the moment the pointer leaves.
    ///
    /// Told which bar rather than asked to work it out: each strip senses only
    /// its own edge.
    fn hover_scrollbar(&mut self, list: bool, hovered: bool, cx: &mut Context<Self>) {
        let state = if list {
            &mut self.list_scrollbar
        } else {
            &mut self.body_scrollbar
        };
        if hovered {
            if state.hover_enter() {
                cx.notify();
            }
            return;
        }

        let Some(epoch) = state.hover_leave() else {
            return;
        };
        hide_now(self, epoch, cx, move |manager: &mut Self| {
            Some(if list {
                &mut manager.list_scrollbar
            } else {
                &mut manager.body_scrollbar
            })
        });
    }

    /// The list of driver definitions.
    fn render_list(
        &self,
        chrome: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity();
        let rows: Vec<_> = self
            .store
            .drivers()
            .iter()
            .enumerate()
            .map(|(index, driver)| {
                let id = driver.id.clone();
                let selected = self.selected.as_deref() == Some(driver.id.as_str());
                let name = if driver.name.is_empty() {
                    SharedString::from(driver.id.clone())
                } else {
                    SharedString::from(driver.name.clone())
                };
                // A driver with no JAR cannot open anything, and that is the one
                // fact about it worth carrying in a one-line row — with a
                // dialect profile that did not load, which leaves it on
                // generic SQL.
                let jars = if driver.jars.is_empty() {
                    ts!("driver.no_jar")
                } else {
                    ts!("driver.jar_count", count = driver.jars.len())
                };
                let failed = self.profile_failure(driver).is_some();
                let warning = driver.jars.is_empty() || failed;
                let subtitle = if failed {
                    SharedString::from(format!("{jars} · {}", ts!("driver.dialect_failed_row")))
                } else {
                    jars
                };
                let this = this.clone();
                // Resampled to the pixels it covers: drawn from its 64 px file by
                // the GPU, it would come out stepped (see `rugpui::scaled_image`).
                let mark_size = rugpui::scaled(DRIVER_MARK_SIZE, cx);
                let mark =
                    rugpui::scaled_image(&icons::driver_icon(driver, cx), mark_size, window, cx)
                        .unwrap_or_else(|| SharedString::new_static(icons::GENERIC_DRIVER).into());
                div()
                    .id(("driver-row", index))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(5.))
                    .rounded_md()
                    .cursor_pointer()
                    .tab_index((tab::LIST + index as isize).min(tab::LIST_LIMIT))
                    .when(selected, |row| row.bg(chrome.surface_active))
                    .when(!selected, |row| {
                        row.hover(|row| row.bg(chrome.surface_hover))
                    })
                    .child(img(mark).size(mark_size).flex_none())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(rugpui::TextSize::Sm.size(cx))
                                    .text_color(chrome.text)
                                    .truncate()
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(rugpui::scaled(10., cx))
                                    .text_color(if warning {
                                        chrome.danger
                                    } else {
                                        chrome.text_muted
                                    })
                                    .truncate()
                                    .child(subtitle),
                            ),
                    )
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |manager, cx| manager.select(id.clone(), cx));
                    })
            })
            .collect();

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w(rugpui::scaled(LIST_WIDTH, cx))
            .min_h_0()
            .child(
                div()
                    .id("driver-list")
                    .track_scroll(&self.list_scroll)
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_h_0()
                    .max_h(rugpui::scaled(BODY_MAX_HEIGHT, cx))
                    .overflow_y_scroll()
                    .smooth_scroll(&self.list_scroll)
                    .restrict_scroll_to_axis()
                    .children(rows),
            )
            .children(self.hovering_scrollbar(LIST_SCROLLBAR, cx).render(chrome))
    }

    /// The driver class field, its "detect" button, and whatever the last probe
    /// had to say.
    ///
    /// The button is held while the selected driver has no JAR: there is nothing
    /// to look inside of, and a button that can only report "add a JAR first" is
    /// a worse way of saying what the JAR row already says.
    fn render_class_row(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let has_jars = self.current().is_some_and(|driver| !driver.jars.is_empty());
        let probing = matches!(self.probe, Some(Probe::Running { .. }));

        let detect = Button::new("driver-detect", ts!("driver.detect"))
            .variant(ButtonVariant::Secondary)
            .disabled(!has_jars || probing)
            .tab_index(tab::DETECT)
            .on_click({
                let this = this.clone();
                move |_, _window, cx| {
                    this.update(cx, |manager, cx| manager.detect_class(cx));
                }
            });

        // Starting the JVM is part of the first probe of a process and takes
        // seconds, so the wait is said out loud rather than left to a button
        // that has simply gone quiet.
        let running = probing.then(|| hint(ts!("driver.detecting"), cx));

        // More than one driver in the archive: the vendor's own
        // `META-INF/services` declaration heads the list and is preselected, and
        // the rest — internal and deprecated drivers, mostly — follow. Picking
        // one for the user silently is exactly what the scan cannot be trusted
        // to do.
        let choice = match &self.probe {
            Some(Probe::Choosing {
                candidates,
                recommended,
            }) => {
                let rows: Vec<_> = candidates
                    .iter()
                    .enumerate()
                    .map(|(index, class)| {
                        let this = this.clone();
                        let picked = class.clone();
                        let preferred = Some(class) == recommended.as_ref();
                        div()
                            .id(("driver-probe-choice", index))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .px(px(8.))
                            .py(px(4.))
                            .rounded_md()
                            .cursor_pointer()
                            .tab_index(tab::PROBE_CHOICE + index as isize)
                            .when(preferred, |row| row.bg(chrome.surface_active))
                            .when(!preferred, |row| {
                                row.hover(|row| row.bg(chrome.surface_hover))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(rugpui::TextSize::Xs.size(cx))
                                    .text_color(chrome.text)
                                    .child(SharedString::from(class.clone())),
                            )
                            .when(preferred, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_size(rugpui::scaled(10., cx))
                                        .text_color(chrome.accent)
                                        .child(ts!("driver.probe_recommended")),
                                )
                            })
                            .on_click(move |_, _window, cx| {
                                this.update(cx, |manager, cx| {
                                    manager.take_class(picked.clone(), cx);
                                });
                            })
                    })
                    .collect();

                Some(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(hint(ts!("driver.probe_choose"), cx))
                        .children(rows),
                )
            }
            _ => None,
        };

        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.class_input.clone()))
                    .child(detect),
            )
            .children(running)
            .children(choice)
            .child(hint(ts!("driver.class_hint"), cx))
    }

    /// Asks the bridge which `java.sql.Driver` implementations the selected
    /// driver's JARs hold.
    ///
    /// Everything about this blocks — the first probe of a process starts the
    /// JVM, and the scan then reads every entry of every archive — so it runs on
    /// a background task and the view only ever sees the answer.
    fn detect_class(&mut self, cx: &mut Context<Self>) {
        self.collect(cx);
        let jars = self
            .current()
            .map(|driver| driver.jars.clone())
            .unwrap_or_default();
        if jars.is_empty() || matches!(self.probe, Some(Probe::Running { .. })) {
            return;
        }

        let settings = app_settings::current(cx);
        self.status = None;
        cx.notify();

        let scan = cx.background_spawn(async move {
            // The same bootstrap the connection path uses, so a probe and the
            // connection that follows it run in one VM under one set of options.
            let jvm = connection::start_jvm(&settings).map_err(|error| match error {
                ConnectError::JvmStart(message) => ProbeFailure::Jvm(message),
                other => ProbeFailure::Other(other.message()),
            })?;
            jvm.probe_drivers(&jars).map_err(ProbeFailure::from)
        });

        let task = cx.spawn(async move |manager, cx| {
            let outcome = scan.await;
            manager
                .update(cx, |manager, cx| manager.probed(outcome, cx))
                .ok();
        });
        self.probe = Some(Probe::Running { _task: task });
    }

    /// Records what a probe found.
    ///
    /// The three failure modes get three different sentences on purpose. An
    /// archive with nothing in it is a *wrong file* — a sources or javadoc JAR,
    /// which is the mistake that is actually made; a damaged archive is a *broken
    /// download*; a path that is not there is a *moved file*. One "could not
    /// probe" for all three would leave the user guessing which.
    fn probed(&mut self, outcome: Result<DriverProbe, ProbeFailure>, cx: &mut Context<Self>) {
        self.probe = None;
        let probe = match outcome {
            Ok(probe) => probe,
            Err(failure) => {
                self.report(probe_message(&failure), true, cx);
                return;
            }
        };

        let candidates = candidates_of(&probe);
        match candidates.len() {
            0 => self.report(ts!("driver.probe_none"), true, cx),
            1 => self.take_class(candidates[0].clone(), cx),
            _ => {
                self.probe = Some(Probe::Choosing {
                    recommended: probe.recommended().map(str::to_owned),
                    candidates,
                });
                cx.notify();
            }
        }
    }

    /// Writes a probed class into the field and puts the chooser away.
    fn take_class(&mut self, class: String, cx: &mut Context<Self>) {
        self.probe = None;
        set_text(&self.class_input, class.clone(), cx);
        self.report(ts!("driver.probe_found", class = class), false, cx);
    }

    /// The class path: one row per JAR, plus the two ways to add one.
    fn render_jars(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let jars = self
            .current()
            .map(|driver| driver.jars.clone())
            .unwrap_or_default();

        let rows: Vec<_> = jars
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let this = this.clone();
                let missing = !path.is_file();
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rugpui::TextSize::Xs.size(cx))
                            .text_color(if missing { chrome.danger } else { chrome.text })
                            .child(SharedString::from(path.display().to_string())),
                    )
                    // A path in `drivers.json` that no longer exists is worth
                    // saying out loud: the failure it otherwise produces is a
                    // ClassNotFoundException, which points at the class rather
                    // than at the file that is missing.
                    .when(missing, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(rugpui::scaled(10., cx))
                                .text_color(chrome.danger)
                                .child(ts!("driver.jar_missing")),
                        )
                    })
                    .child(
                        Button::new(("driver-remove-jar", index), ts!("driver.remove_jar"))
                            .variant(ButtonVariant::Secondary)
                            .tab_index(tab::REMOVE_JAR + index as isize)
                            .on_click(move |_, _window, cx| {
                                this.update(cx, |manager, cx| manager.remove_jar(index, cx));
                            }),
                    )
            })
            .collect();

        let empty = jars.is_empty().then(|| hint(ts!("driver.no_jar_hint"), cx));
        let add = {
            let this = this.clone();
            Button::new("driver-add-jar", ts!("driver.add_jar"))
                .variant(ButtonVariant::Secondary)
                .tab_index(tab::ADD_JAR)
                .on_click(move |_, _window, cx| {
                    this.update(cx, |manager, cx| manager.add_jars(cx));
                })
        };

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(rows)
            .children(empty)
            .child(add)
    }

    /// The Maven coordinate, its download button, and the progress of a fetch
    /// in flight.
    fn render_maven(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let downloading = self.download.is_some();

        let button = {
            let this = this.clone();
            Button::new("driver-download", ts!("driver.download"))
                .variant(ButtonVariant::Secondary)
                .disabled(downloading)
                .tab_index(tab::DOWNLOAD)
                .on_click(move |_, _window, cx| {
                    this.update(cx, |manager, cx| manager.download(cx));
                })
        };

        let progress = self.download.as_ref().map(|download| {
            let fraction = download.progress.fraction();
            let label = match fraction {
                Some(fraction) => ts!(
                    "driver.downloading_percent",
                    file = download.file_name.clone(),
                    percent = (fraction * 100.).round() as u32
                ),
                None => ts!("driver.downloading", file = download.file_name.clone()),
            };
            let this = this.clone();

            div()
                .flex()
                .flex_col()
                .gap(px(5.))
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
                                .text_size(rugpui::TextSize::Xs.size(cx))
                                .text_color(chrome.text_muted)
                                .child(label),
                        )
                        .child(
                            Button::new("driver-cancel-download", ts!("common.cancel"))
                                .variant(ButtonVariant::Secondary)
                                .on_click(move |_, _window, cx| {
                                    this.update(cx, |manager, cx| manager.cancel_download(cx));
                                }),
                        ),
                )
                // A determinate bar when the server declared a length and a full
                // muted track when it did not: a bar that never moves would read
                // as a stalled download rather than an unknown one.
                .child(
                    div()
                        .w_full()
                        .h(px(4.))
                        .rounded_full()
                        .bg(chrome.surface_active)
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(chrome.accent)
                                .w(gpui::relative(fraction.unwrap_or(1.))),
                        ),
                )
        });

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.maven_input.clone()))
                    .child(button),
            )
            .children(progress)
    }

    /// What the dialect a definition names is to the picker.
    fn choice_of(&self, dialect: &str) -> Choice {
        if dialect.trim().is_empty() {
            return Choice::Builtin(Dialect::GENERIC);
        }
        // `find` searches the registered profiles too; only a built-in's row is
        // wanted here, a profile's is the report's.
        if let Some(found) = Dialect::find(dialect)
            && Dialect::ALL.contains(&found)
        {
            return Choice::Builtin(found);
        }
        match self.profiles.find(dialect) {
            Some(at) => Choice::Profile(at),
            None => Choice::Unknown,
        }
    }

    /// The picker's rows, each with the value picking it stores: the
    /// built-ins, every profile, and the definition's own value when it is
    /// neither — so that opening the list never loses it.
    fn dialect_choices(&self) -> Vec<(Option<String>, SharedString)> {
        let mut choices: Vec<(Option<String>, SharedString)> = Dialect::ALL
            .iter()
            .map(|&dialect| (Some(dialect.name().to_string()), builtin_label(dialect)))
            .collect();
        for entry in &self.profiles.entries {
            let file = format!("{}.yml", entry.id);
            let label = match entry.failure() {
                None => ts!(
                    "driver.dialect_profile",
                    name = entry.label().to_string(),
                    file = file
                ),
                Some(_) => ts!("driver.dialect_profile_failed", file = file),
            };
            choices.push((Some(entry.id.clone()), label));
        }
        if self.choice_of(&self.dialect) == Choice::Unknown {
            choices.push((
                None,
                ts!(
                    "driver.dialect_unknown",
                    name = self.dialect.trim().to_string()
                ),
            ));
        }
        choices
    }

    /// The label of the row the definition's dialect is.
    fn dialect_label(&self) -> SharedString {
        match self.choice_of(&self.dialect) {
            Choice::Builtin(dialect) => builtin_label(dialect),
            Choice::Profile(at) => {
                let entry = &self.profiles.entries[at];
                let file = format!("{}.yml", entry.id);
                match entry.failure() {
                    None => ts!(
                        "driver.dialect_profile",
                        name = entry.label().to_string(),
                        file = file
                    ),
                    Some(_) => ts!("driver.dialect_profile_failed", file = file),
                }
            }
            Choice::Unknown => {
                ts!(
                    "driver.dialect_unknown",
                    name = self.dialect.trim().to_string()
                )
            }
        }
    }

    /// The dialect the definition's dialect is, where it is one that loaded.
    fn chosen_dialect(&self) -> Option<Dialect> {
        match self.choice_of(&self.dialect) {
            Choice::Builtin(dialect) => Some(dialect),
            Choice::Profile(at) => self.profiles.entries[at].dialect(),
            Choice::Unknown => None,
        }
    }

    /// Why the profile `driver`'s dialect names did not load, when it names
    /// one that did not.
    fn profile_failure(&self, driver: &DriverDef) -> Option<&str> {
        match self.choice_of(&driver.dialect) {
            Choice::Profile(at) => self.profiles.entries[at].failure(),
            Choice::Builtin(_) | Choice::Unknown => None,
        }
    }

    /// Stores the picked row's value; the row of a value that is neither a
    /// built-in nor a profile keeps it as it was.
    fn pick_dialect(&mut self, value: Option<String>, cx: &mut Context<Self>) {
        if let Some(value) = value {
            self.dialect = value;
        }
        self.dialect_open = false;
        self.trusting = None;
        self.collect(cx);
        cx.notify();
    }

    /// Opens or closes the dialect list; opening reads the profiles again, so
    /// a file edited with the manager open shows without closing it.
    fn toggle_dialects(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.reload_profiles();
        }
        self.dialect_open = open;
        cx.notify();
    }

    /// Writes the chosen dialect out as a profile with every key filled in,
    /// where the user says — the profiles' folder to begin with — and reads
    /// the profiles again, so that a copy saved there is in the list at once.
    fn export_dialect(&mut self, cx: &mut Context<Self>) {
        let Some(dialect) = self.chosen_dialect() else {
            return;
        };
        let directory = match dialects_dir() {
            Ok(directory) => directory,
            Err(error) => {
                let error = format!("{error:#}");
                self.report(ts!("driver.dialect_export_failed", error = error), true, cx);
                return;
            }
        };
        // Where the export is suggested to go; a folder that cannot be made
        // only means the prompt opens somewhere else.
        let _ = std::fs::create_dir_all(&directory);
        let text = dialects::export(dialect);
        let suggested = format!("{}-copy.yml", dialect.name());
        let prompt = cx.prompt_for_new_path(&directory, Some(&suggested));
        cx.spawn(async move |manager, cx| {
            let path = match prompt.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(error)) => {
                    log::warn!("the save dialog could not be opened: {error:#}");
                    return;
                }
            };
            let written = rudbman_core::paths::write_atomic(&path, text.as_bytes());
            manager
                .update(cx, |manager, cx| match written {
                    Ok(()) => {
                        manager.reload_profiles();
                        let path = path.display().to_string();
                        manager.report(ts!("driver.dialect_exported", path = path), false, cx);
                    }
                    Err(error) => {
                        let error = format!("{error:#}");
                        manager.report(
                            ts!("driver.dialect_export_failed", error = error),
                            true,
                            cx,
                        );
                    }
                })
                .ok();
        })
        .detach();
    }

    /// Reads the profiles again: the application's, registering what loaded
    /// (`dialects::reload`), or the directory a test put in their place.
    fn reload_profiles(&mut self) {
        self.profiles = match &self.profiles_dir {
            None => profiles_now(),
            Some(dir) => Arc::new(dialects::load_from(dir)),
        };
    }

    /// The directory the allow list is kept in: the profiles'.
    fn allow_list_dir(&self) -> anyhow::Result<PathBuf> {
        match &self.profiles_dir {
            Some(dir) => Ok(dir.clone()),
            None => dialects_dir(),
        }
    }

    /// The profile the definition's dialect is, where it is one that loaded
    /// with a script.
    fn chosen_script(&self) -> Option<(&dialects::Entry, &dialects::Script)> {
        let Choice::Profile(at) = self.choice_of(&self.dialect) else {
            return None;
        };
        let entry = &self.profiles.entries[at];
        entry.dialect()?;
        Some((entry, entry.hooks.as_ref()?))
    }

    /// Asks before the chosen profile's script is allowed: what it is, where
    /// it is, and that it runs with rudbman's rights (§6).
    fn ask_trust(&mut self, cx: &mut Context<Self>) {
        // Read again, so that the question is about the file as it is now.
        self.reload_profiles();
        self.trusting = self.chosen_script().map(|(entry, script)| Trust {
            profile: entry.label().to_string(),
            script: script.clone(),
        });
        cx.notify();
    }

    /// Allows the script the question was about, in the version it showed.
    fn allow_script(&mut self, cx: &mut Context<Self>) {
        let Some(trust) = self.trusting.take() else {
            return;
        };
        let file = trust.script.name.clone();
        match self
            .allow_list_dir()
            .and_then(|dir| dialects::allow_in(&dir, &trust.script))
        {
            Ok(()) => {
                self.reload_profiles();
                self.report(ts!("driver.dialect_script_allowed", file = file), false, cx);
            }
            Err(error) => {
                let error = format!("{error:#}");
                self.report(ts!("driver.dialect_script_failed", error = error), true, cx);
            }
        }
    }

    /// Takes the chosen profile's script off the allow list.
    fn turn_script_off(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.chosen_script().map(|(_, script)| script.name.clone()) else {
            return;
        };
        match self
            .allow_list_dir()
            .and_then(|dir| dialects::disallow_in(&dir, &name))
        {
            Ok(()) => {
                self.reload_profiles();
                self.report(
                    ts!("driver.dialect_script_turned_off", file = name),
                    false,
                    cx,
                );
            }
            Err(error) => {
                let error = format!("{error:#}");
                self.report(ts!("driver.dialect_script_failed", error = error), true, cx);
            }
        }
    }

    /// The line under the picker that says whether the chosen profile's
    /// script runs, with the button that changes it.
    fn render_script(
        &self,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (_, script) = self.chosen_script()?;
        let this = cx.entity();
        let file = script.name.clone();
        let (text, button) = if script.allowed {
            (
                ts!("driver.dialect_script_on", file = file),
                Button::new("driver-script-off", ts!("driver.dialect_script_disallow"))
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |manager, cx| manager.turn_script_off(cx));
                    }),
            )
        } else {
            (
                ts!("driver.dialect_script_off", file = file),
                Button::new("driver-script-allow", ts!("driver.dialect_script_allow"))
                    .variant(ButtonVariant::Secondary)
                    .disabled(self.trusting.is_some())
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |manager, cx| manager.ask_trust(cx));
                    }),
            )
        };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(chrome.text_muted)
                        .child(text),
                )
                .child(button.tab_index(tab::SCRIPT)),
        )
    }

    /// The question asked before a script is allowed: the profile, the file
    /// and its path, and that it runs with rudbman's rights.
    fn render_trust(
        &self,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let trust = self.trusting.as_ref()?;
        let this = cx.entity();
        let refuse = this.clone();
        let line = |text: SharedString, color| {
            div()
                .text_size(rugpui::TextSize::Sm.size(cx))
                .text_color(color)
                .child(text)
        };
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(10.))
                .border_1()
                .border_color(chrome.border)
                .rounded(px(6.))
                .child(
                    div()
                        .text_size(rugpui::TextSize::Sm.size(cx))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(chrome.text)
                        .child(ts!(
                            "driver.dialect_script_trust_title",
                            name = trust.profile.clone()
                        )),
                )
                .child(line(
                    ts!(
                        "driver.dialect_script_trust_file",
                        file = trust.script.name.clone()
                    ),
                    chrome.text,
                ))
                .child(line(
                    ts!(
                        "driver.dialect_script_trust_path",
                        path = trust.script.path.display().to_string()
                    ),
                    chrome.text,
                ))
                .child(line(
                    ts!("driver.dialect_script_trust_warning"),
                    chrome.danger,
                ))
                .child(line(
                    ts!("driver.dialect_script_trust_version"),
                    chrome.text_muted,
                ))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                "driver-trust-refuse",
                                ts!("driver.dialect_script_trust_refuse"),
                            )
                            .variant(ButtonVariant::Secondary)
                            .tab_index(tab::TRUST_REFUSE)
                            .on_click(move |_, _window, cx| {
                                refuse.update(cx, |manager, cx| {
                                    manager.trusting = None;
                                    cx.notify();
                                });
                            }),
                        )
                        .child(
                            Button::new(
                                "driver-trust-allow",
                                ts!("driver.dialect_script_trust_confirm"),
                            )
                            .variant(ButtonVariant::Danger)
                            .tab_index(tab::TRUST_ALLOW)
                            .on_click(move |_, _window, cx| {
                                this.update(cx, |manager, cx| manager.allow_script(cx));
                            }),
                        ),
                ),
        )
    }

    /// Opens the profiles' folder in the system's file manager, making it
    /// first: a user about to write their first profile has none yet.
    fn open_dialects_folder(&mut self, cx: &mut Context<Self>) {
        let made = dialects_dir().and_then(|directory| {
            std::fs::create_dir_all(&directory)
                .map(|()| directory.clone())
                .map_err(|error| anyhow::anyhow!("{}: {error}", directory.display()))
        });
        match made {
            Ok(directory) => cx.open_with_system(&directory),
            Err(error) => {
                let error = format!("{error:#}");
                self.report(ts!("driver.dialect_folder_failed", error = error), true, cx);
            }
        }
    }

    /// The dialect picker, its two buttons, and what the chosen dialect is:
    /// the profile's file and base, why it did not load, an update waiting
    /// beside it, or a name that is no dialect at all.
    fn render_dialect(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let choices = self.dialect_choices();
        let values: Vec<Option<String>> = choices.iter().map(|(value, _)| value.clone()).collect();
        let labels: Vec<SharedString> = choices.into_iter().map(|(_, label)| label).collect();

        let select = Select::new("driver-dialect")
            .chevron_icon(icons::CHEVRON_DOWN)
            .options(labels)
            .selected(Some(self.dialect_label()))
            .open(self.dialect_open)
            .tab_index(tab::DIALECT)
            .on_select({
                let this = this.clone();
                // By index: the labels are translated, the values are not.
                move |index, _label, _window, cx| {
                    let Some(value) = values.get(index).cloned() else {
                        return;
                    };
                    this.update(cx, |manager, cx| manager.pick_dialect(value, cx));
                }
            })
            .on_open_change({
                let this = this.clone();
                move |open, _window, cx| {
                    this.update(cx, |manager, cx| manager.toggle_dialects(open, cx));
                }
            });

        let export = {
            let this = this.clone();
            Button::new("driver-export-dialect", ts!("driver.dialect_export"))
                .variant(ButtonVariant::Secondary)
                .disabled(self.chosen_dialect().is_none())
                .tab_index(tab::EXPORT_DIALECT)
                .on_click(move |_, _window, cx| {
                    this.update(cx, |manager, cx| manager.export_dialect(cx));
                })
        };
        let folder = Button::new("driver-dialect-folder", ts!("driver.dialect_folder"))
            .variant(ButtonVariant::Secondary)
            .tab_index(tab::DIALECT_FOLDER)
            .on_click(move |_, _window, cx| {
                this.update(cx, |manager, cx| manager.open_dialects_folder(cx));
            });

        // What is worth a line under the picker, worst first.
        let mut notes: Vec<(SharedString, bool)> = Vec::new();
        match self.choice_of(&self.dialect) {
            Choice::Builtin(_) => {}
            Choice::Profile(at) => {
                let entry = &self.profiles.entries[at];
                let path = entry.path.display().to_string();
                match entry.failure() {
                    Some(error) => notes.push((
                        ts!(
                            "driver.dialect_profile_failed_hint",
                            path = path,
                            error = error.to_string()
                        ),
                        true,
                    )),
                    None => notes.push((
                        ts!(
                            "driver.dialect_profile_hint",
                            base = entry.base.clone().unwrap_or_default(),
                            path = path
                        ),
                        false,
                    )),
                }
                if !entry.pending.is_empty() {
                    let files = entry
                        .pending
                        .iter()
                        .map(|path| file_name_of(path))
                        .collect::<Vec<_>>()
                        .join(", ");
                    notes.push((ts!("driver.dialect_profile_pending", files = files), false));
                }
            }
            Choice::Unknown => notes.push((
                ts!(
                    "driver.dialect_unknown_hint",
                    name = self.dialect.trim().to_string()
                ),
                true,
            )),
        }
        if !self.profiles.problems.is_empty() {
            let error = self.profiles.problems.join("; ");
            notes.push((ts!("driver.dialect_profiles_problem", error = error), true));
        }
        // An icon file that is no image is drawn as another mark, which says
        // nothing of why; this does.
        let unreadable = self.current().cloned().and_then(|mut driver| {
            driver.dialect = self.dialect.clone();
            icons::unreadable_icon(&driver, cx)
        });
        if let Some(path) = unreadable {
            notes.push((
                ts!("driver.icon_unreadable", path = path.display().to_string()),
                true,
            ));
        }
        let script = self.render_script(chrome, cx);
        let trust = self.render_trust(chrome, cx);
        let notes = notes.into_iter().map(|(text, danger)| {
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(if danger {
                    chrome.danger
                } else {
                    chrome.text_muted
                })
                .child(text)
        });

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(select))
                    .child(export)
                    .child(folder),
            )
            .children(notes)
            .children(script)
            .children(trust)
    }

    /// One custom comment query: the box that switches it on, the statement,
    /// and the contract the statement has to keep.
    ///
    /// Inherited from jdbgen, and for the same reason: several products answer
    /// `DatabaseMetaData` with an empty `REMARKS` and keep their comments in a
    /// catalog view instead, so the only way to see them is to name the query.
    /// The flag is separate from the text on purpose — turning a query off must
    /// not mean deleting it.
    ///
    /// The statement is a one-line field because that is the only text control
    /// this dialog has; a long query still fits, it just scrolls.
    fn render_comment_query(
        &self,
        table: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity();
        let enabled = self.current().is_some_and(|driver| {
            if table {
                driver.use_table_comments
            } else {
                driver.use_column_comments
            }
        });

        let (id, label, hint_key, index, input) = if table {
            (
                "driver-use-table-comments",
                ts!("driver.use_table_comments"),
                ts!("driver.table_comments_hint"),
                tab::USE_TABLE_COMMENTS,
                self.table_comments_input.clone(),
            )
        } else {
            (
                "driver-use-column-comments",
                ts!("driver.use_column_comments"),
                ts!("driver.column_comments_hint"),
                tab::USE_COLUMN_COMMENTS,
                self.column_comments_input.clone(),
            )
        };

        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                Checkbox::new(id, label)
                    .checked(enabled)
                    .tab_index(index)
                    .on_toggle(move |checked, _window, cx| {
                        this.update(cx, |manager, cx| {
                            manager.toggle_comments(table, checked, cx);
                        });
                    }),
            )
            .child(input)
            .child(hint(hint_key, cx))
    }

    /// The detail pane for the selected driver.
    fn render_details(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if self.selected.is_none() {
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .justify_center()
                .text_size(rugpui::TextSize::Sm.size(cx))
                .text_color(chrome.text_muted)
                .child(ts!("driver.none_selected"))
                .into_any_element();
        }

        let class_row = self.render_class_row(chrome, cx);
        let jars = self.render_jars(chrome, cx);
        let maven = self.render_maven(chrome, cx);
        let dialect = self.render_dialect(chrome, cx);
        let table_comments = self.render_comment_query(true, cx);
        let column_comments = self.render_comment_query(false, cx);

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("driver-body")
                    .track_scroll(&self.body_scroll)
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .min_h_0()
                    .max_h(rugpui::scaled(BODY_MAX_HEIGHT, cx))
                    .overflow_y_scroll()
                    .smooth_scroll(&self.body_scroll)
                    .restrict_scroll_to_axis()
                    .child(
                        form_row(ts!("driver.name"), self.name_input.clone())
                            .label_width(self.label_width),
                    )
                    .child(form_row(ts!("driver.class"), class_row).label_width(self.label_width))
                    .child(
                        form_row(ts!("driver.url_template"), self.url_template_input.clone())
                            .label_width(self.label_width),
                    )
                    .child(
                        form_row(ts!("driver.default_port"), self.port_input.clone())
                            .label_width(self.label_width),
                    )
                    .child(form_row(ts!("driver.dialect"), dialect).label_width(self.label_width))
                    .child(form_row(ts!("driver.maven"), maven).label_width(self.label_width))
                    .child(form_row(ts!("driver.jars"), jars).label_width(self.label_width))
                    .child(
                        form_row(ts!("driver.table_comments"), table_comments)
                            .label_width(self.label_width),
                    )
                    .child(
                        form_row(ts!("driver.column_comments"), column_comments)
                            .label_width(self.label_width),
                    ),
            )
            .children(self.hovering_scrollbar(BODY_SCROLLBAR, cx).render(chrome))
            .into_any_element()
    }

    /// The message strip and the buttons.
    fn render_footer(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let has_selection = self.selected.is_some();

        let status = self
            .status
            .clone()
            .map(|message| (message, self.status_is_error))
            .or_else(|| self.load_error.clone().map(|message| (message, true)));
        let status = status.map(|(message, is_error)| {
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(if is_error {
                    chrome.danger
                } else {
                    chrome.success
                })
                .child(message)
        });

        let confirm = self.confirming.then(|| {
            let name = self
                .current()
                .map(|driver| driver.name.clone())
                .unwrap_or_default();
            let cancel = this.clone();
            let delete = this.clone();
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
                        .truncate()
                        .text_size(rugpui::TextSize::Sm.size(cx))
                        .child(ts!("driver.delete_confirm", name = name)),
                )
                .child(
                    Button::new("driver-delete-cancel", ts!("common.cancel"))
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            cancel.update(cx, |manager, cx| {
                                manager.confirming = false;
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("driver-delete-confirm", ts!("driver.delete"))
                        .variant(ButtonVariant::Danger)
                        .on_click(move |_, _window, cx| {
                            delete.update(cx, |manager, cx| manager.delete_driver(cx));
                        }),
                )
        });

        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(10.))
            .child(div().h(px(1.)).w_full().flex_none().bg(chrome.border))
            .children(status)
            .children(confirm)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("driver-new", ts!("driver.new"))
                            .variant(ButtonVariant::Secondary)
                            .tab_index(tab::NEW)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |manager, cx| manager.new_driver(cx));
                                }
                            }),
                    )
                    .child(
                        Button::new("driver-delete", ts!("driver.delete"))
                            .variant(ButtonVariant::Secondary)
                            .disabled(!has_selection || self.confirming)
                            .tab_index(tab::DELETE)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |manager, cx| {
                                        manager.confirming = true;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("driver-close", ts!("common.close"))
                            .variant(ButtonVariant::Secondary)
                            .tab_index(tab::CLOSE)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |_manager, cx| {
                                        cx.emit(DriverManagerEvent::Dismissed);
                                    });
                                }
                            }),
                    )
                    .child(
                        Button::new("driver-save", ts!("common.save"))
                            .variant(ButtonVariant::Primary)
                            .tab_index(tab::SAVE)
                            .on_click({
                                let this = this.clone();
                                move |_, _window, cx| {
                                    this.update(cx, |manager, cx| manager.save(cx));
                                }
                            }),
                    ),
            )
    }

    /// The manager's title, which the dialog puts in the modal's header.
    pub fn title(&self) -> SharedString {
        ts!("driver.title")
    }
}

impl EventEmitter<DriverManagerEvent> for DriverManager {}

impl Focusable for DriverManager {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DriverManager {
    /// Every label the form can show, for [`rugpui::fit_label_width`].
    fn form_labels(&self) -> Vec<SharedString> {
        vec![
            ts!("driver.name"),
            ts!("driver.class"),
            ts!("driver.url_template"),
            ts!("driver.default_port"),
            ts!("driver.dialect"),
            ts!("driver.maven"),
            ts!("driver.jars"),
            ts!("driver.table_comments"),
            ts!("driver.column_comments"),
        ]
    }
}

/// The dialect profiles of the configuration directory, read again.
///
/// A test reads none: `reload` reads the user's real `<config>/dialects` and
/// registers what it finds for the rest of the test binary, which would hand
/// every test after the first manager the profiles of whoever ran it. A test
/// that wants profiles points `profiles_dir` at a folder of its own.
fn profiles_now() -> Arc<Report> {
    if cfg!(test) {
        dialects::current()
    } else {
        dialects::reload()
    }
}

impl Render for DriverManager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.label_width = rugpui::fit_label_width(self.form_labels(), window, cx);
        self.watch_scroll(cx);
        let chrome = theme(cx);
        let list = self.render_list(&chrome, window, cx);
        let details = self.render_details(&chrome, cx);
        let footer = self.render_footer(&chrome, cx);

        div()
            .id("driver-manager")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(12.))
            .on_drag_move::<DraggedThumb>(cx.listener(
                |manager, event: &DragMoveEvent<DraggedThumb>, _window, cx| {
                    manager.drag_scrollbar(event, cx);
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|manager, _: &MouseUpEvent, _window, cx| {
                    manager.release_scrollbars(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|manager, _: &MouseUpEvent, _window, cx| {
                    manager.release_scrollbars(cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .min_h_0()
                    .gap(px(12.))
                    .child(list)
                    .child(details),
            )
            .child(footer)
    }
}

/// Reads the definitions from `file`, or from the application's own.
fn load_drivers(file: Option<&Path>) -> anyhow::Result<DriverStore> {
    match file {
        Some(path) => DriverStore::load_from(path),
        None => DriverStore::load(),
    }
}

/// Applies to `file` what turned `base` into `shown`, and nothing else: the
/// definitions added, the ones removed, and the fields changed in the rest.
///
/// Answers the id `selected` goes by in `file`, or `None` when it is not
/// there. That is another id where a new driver's was taken by one another
/// window added meanwhile.
fn apply_edits(
    file: &mut DriverStore,
    base: &DriverStore,
    shown: &DriverStore,
    selected: Option<&str>,
) -> Option<String> {
    let mut renamed = selected.map(ToString::to_string);
    for driver in shown.drivers() {
        let mut driver = driver.clone();
        match base.get(&driver.id) {
            Some(before) if *before == driver => continue,
            Some(before) => {
                if let Some(now) = file.get(&driver.id) {
                    driver = merge_edits(before, driver, now.clone());
                }
            }
            None if file.get(&driver.id).is_some() => {
                let id = unique_id("driver", file);
                if selected == Some(driver.id.as_str()) {
                    renamed = Some(id.clone());
                }
                driver.id = id;
            }
            None => {}
        }
        file.upsert(driver);
    }
    for driver in base.drivers() {
        if shown.get(&driver.id).is_none() {
            file.remove(&driver.id);
        }
    }
    renamed.filter(|id| file.get(id).is_some())
}

/// `now` with the fields that differ between `before` and `mine` as `mine`
/// has them.
///
/// Field by field, because the definition edited may not be the one in the
/// file: another window changed another part of it, or the file could not be
/// read and what was edited was the built-in shown in its place — whose empty
/// JAR list must not replace the user's.
fn merge_edits(before: &DriverDef, mine: DriverDef, now: DriverDef) -> DriverDef {
    fn pick<T: PartialEq>(before: &T, mine: T, now: T) -> T {
        if mine == *before { now } else { mine }
    }
    let mut jars = now.jars;
    jars.retain(|jar| !before.jars.contains(jar) || mine.jars.contains(jar));
    for jar in mine.jars {
        if !before.jars.contains(&jar) && !jars.contains(&jar) {
            jars.push(jar);
        }
    }
    DriverDef {
        id: now.id,
        name: pick(&before.name, mine.name, now.name),
        icon: pick(&before.icon, mine.icon, now.icon),
        class: pick(&before.class, mine.class, now.class),
        jars,
        maven: pick(&before.maven, mine.maven, now.maven),
        url_template: pick(&before.url_template, mine.url_template, now.url_template),
        default_port: pick(&before.default_port, mine.default_port, now.default_port),
        dialect: pick(&before.dialect, mine.dialect, now.dialect),
        use_table_comments: pick(
            &before.use_table_comments,
            mine.use_table_comments,
            now.use_table_comments,
        ),
        table_comments_sql: pick(
            &before.table_comments_sql,
            mine.table_comments_sql,
            now.table_comments_sql,
        ),
        use_column_comments: pick(
            &before.use_column_comments,
            mine.use_column_comments,
            now.use_column_comments,
        ),
        column_comments_sql: pick(
            &before.column_comments_sql,
            mine.column_comments_sql,
            now.column_comments_sql,
        ),
    }
}

/// An id nothing in `store` answers to yet.
fn unique_id(prefix: &str, store: &DriverStore) -> String {
    let mut index = 1;
    loop {
        let candidate = format!("{prefix}-{index}");
        if store.get(&candidate).is_none() {
            return candidate;
        }
        index += 1;
    }
}

/// A built-in's row in the dialect picker: the product's own name, which is
/// not translated, except for generic SQL, which is no product's.
fn builtin_label(dialect: Dialect) -> SharedString {
    if dialect == Dialect::GENERIC {
        ts!("driver.dialect_generic")
    } else {
        SharedString::new_static(dialect.product())
    }
}

/// The last component of a path, for a message that names a file.
fn file_name_of(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A muted paragraph under a control.
fn hint(text: SharedString, cx: &App) -> impl IntoElement + use<> {
    let chrome = theme(cx);
    div()
        .text_size(rugpui::TextSize::Xs.size(cx))
        .text_color(chrome.text_muted)
        .child(text)
}

/// Trimmed content of `input`.
fn text(input: &Entity<TextInput>, cx: &App) -> String {
    input.read(cx).content().trim().to_owned()
}

/// Replaces the contents of `input`.
fn set_text(input: &Entity<TextInput>, value: impl Into<SharedString>, cx: &mut App) {
    input.update(cx, |input, cx| input.set_content(value, cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_generated_driver_id_never_collides() {
        let mut store = DriverStore::default();
        assert_eq!(unique_id("driver", &store), "driver-1");
        store.upsert(DriverDef {
            id: "driver-1".into(),
            ..DriverDef::default()
        });
        assert_eq!(unique_id("driver", &store), "driver-2");
    }

    /// A manager over `path`, with every event it emits counted.
    fn manager_at(
        path: &Path,
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<DriverManager>, std::rc::Rc<std::cell::Cell<usize>>) {
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let manager = cx.new(|cx| DriverManager::over(Some(path.to_path_buf()), cx));
        let events = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|cx| {
            let events = events.clone();
            cx.subscribe(&manager, move |_, _: &DriverManagerEvent, _| {
                events.set(events.get() + 1);
            })
            .detach();
        });
        (manager, events)
    }

    /// While `drivers.json` cannot be read, nothing the manager does writes
    /// it: every way there is to a save says why and leaves the file as it is.
    /// Once the file is repaired, the next save goes through and adds to the
    /// user's definitions rather than putting the built-ins in their place.
    #[gpui::test]
    fn a_damaged_drivers_file_is_never_written_over(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("drivers.json");
        let damaged = r#"{ "drivers": [ { "id": "postgresql", "#;
        std::fs::write(&path, damaged).expect("write");
        let (manager, events) = manager_at(&path, cx);

        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                // Selecting clears the message strip, but not this.
                manager.show_driver("postgresql", cx);
                assert!(manager.load_error.is_some(), "the user is told");

                let refused = |manager: &mut DriverManager, what: &str| {
                    let now = std::fs::read_to_string(&path).expect("read");
                    assert_eq!(now, damaged, "{what}");
                    let status = manager.status.take().unwrap_or_default();
                    assert!(manager.status_is_error, "{what}: {status}");
                    assert!(status.contains("drivers.json"), "{what}: {status}");
                };
                manager.save(cx);
                refused(manager, "save");
                let listed = manager.store.len();
                manager.delete_driver(cx);
                refused(manager, "delete");
                assert_eq!(manager.store.len(), listed, "still in the list");
                assert_eq!(manager.selected.as_deref(), Some("postgresql"));
                assert!(!manager.install_jars(vec!["/opt/one.jar".into()], cx));
                refused(manager, "add JAR");
                manager.downloaded(Ok("/opt/two.jar".into()), cx);
                refused(manager, "download");
                manager.remove_jar(1, cx);
                refused(manager, "remove JAR");
            });
        });
        assert_eq!(events.get(), 0, "nothing changed and nothing closed");

        // Repaired: the user's own PostgreSQL, one more driver, and none of
        // the built-ins they had deleted.
        let mut mine = DriverStore::load_from(&dir.path().join("absent.json")).expect("built-ins");
        let all: Vec<String> = mine.drivers().iter().map(|d| d.id.clone()).collect();
        for id in all.iter().filter(|id| *id != "postgresql") {
            mine.remove(id);
        }
        let mut postgres = mine.get("postgresql").cloned().expect("built-in");
        postgres.name = "Ours".to_owned();
        postgres.jars = vec!["/opt/mine.jar".into()];
        mine.upsert(postgres);
        mine.upsert(DriverDef {
            id: "house".to_owned(),
            ..DriverDef::default()
        });
        mine.save_to(&path).expect("repaired");

        cx.update(|cx| manager.update(cx, |manager, cx| manager.save(cx)));
        assert_eq!(events.get(), 2, "changed, then closed");
        let store = DriverStore::load_from(&path).expect("reads");
        let ids: Vec<&str> = store.drivers().iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, ["postgresql", "house"]);
        let postgres = store.get("postgresql").expect("kept");
        assert_eq!(postgres.name, "Ours");
        assert_eq!(
            postgres.jars,
            [PathBuf::from("/opt/mine.jar"), "/opt/one.jar".into()]
        );
        cx.update(|cx| {
            let manager = manager.read(cx);
            assert!(manager.load_error.is_none());
            assert_eq!(manager.name_input.read(cx).content(), "Ours");
        });
    }

    /// Another window's changes survive a save here: only what this one
    /// changed, added or removed is applied to the file as it is now.
    #[gpui::test]
    fn a_save_keeps_what_another_window_wrote(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("drivers.json");
        DriverStore::default().save_to(&path).expect("write");
        let (here, _) = manager_at(&path, cx);
        let there = cx.new(|cx| DriverManager::over(Some(path.clone()), cx));

        cx.update(|cx| {
            there.update(cx, |manager, cx| {
                manager.show_driver("h2", cx);
                assert!(manager.install_jars(vec!["/opt/h2.jar".into()], cx));
                set_text(&manager.name_input, "H2 there", cx);
                manager.show_driver("sqlite", cx);
                manager.delete_driver(cx);
                manager.new_driver(cx);
                set_text(&manager.name_input, "Added there", cx);
                assert!(manager.persist(cx));
            });
            here.update(cx, |manager, cx| {
                manager.show_driver("h2", cx);
                set_text(&manager.class_input, "org.h2.Here", cx);
                manager.show_driver("mysql", cx);
                manager.delete_driver(cx);
                manager.new_driver(cx);
                set_text(&manager.name_input, "Added here", cx);
                assert!(manager.persist(cx));
                assert_eq!(
                    manager.current().expect("the new driver").name,
                    "Added here",
                    "still the one being edited, under the id it was given"
                );
            });
        });

        let store = DriverStore::load_from(&path).expect("reads");
        let h2 = store.get("h2").expect("h2");
        assert_eq!(h2.name, "H2 there");
        assert_eq!(h2.jars, [PathBuf::from("/opt/h2.jar")]);
        assert_eq!(h2.class, "org.h2.Here");
        assert!(store.get("sqlite").is_none(), "removed there");
        assert!(store.get("mysql").is_none(), "removed here");
        let name = |id: &str| store.get(id).map(|driver| driver.name.as_str());
        assert_eq!(name("driver-1"), Some("Added there"));
        assert_eq!(name("driver-2"), Some("Added here"));
    }

    /// The two custom comment queries survive the trip through the form.
    ///
    /// The box and the statement are two separate decisions, and the form has
    /// to keep both: turning a query off must leave the text where it was, so
    /// that turning it back on does not mean typing it again.
    #[gpui::test]
    fn the_comment_queries_and_their_boxes_round_trip_through_the_form(
        cx: &mut gpui::TestAppContext,
    ) {
        let manager = manager_over(Vec::new(), cx);
        let query = "SELECT TABLE_NAME, 'x' FROM META WHERE OWNER = '${schema}'";

        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                set_text(&manager.table_comments_input, query, cx);
                manager.toggle_comments(true, true, cx);
            });
        });
        cx.update(|cx| {
            let driver = manager.read(cx).current().expect("H2 is selected");
            assert!(driver.use_table_comments);
            assert_eq!(driver.table_comments_query(), Some(query));
            // The column query was never touched and stays off and empty.
            assert!(!driver.use_column_comments);
            assert!(driver.column_comments_sql.is_empty());
        });

        // Switching it off keeps the statement.
        cx.update(|cx| {
            manager.update(cx, |manager, cx| manager.toggle_comments(true, false, cx));
        });
        cx.update(|cx| {
            let driver = manager.read(cx).current().expect("H2 is selected");
            assert!(!driver.use_table_comments);
            assert_eq!(driver.table_comments_sql, query);
            assert_eq!(driver.table_comments_query(), None);
        });

        // And leaving the driver and coming back shows what was typed.
        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                manager.select("postgresql".to_string(), cx);
                manager.select("h2".to_string(), cx);
            });
        });
        cx.update(|cx| {
            assert_eq!(
                manager.read(cx).table_comments_input.read(cx).content(),
                query
            );
        });
    }

    /// The dialect picker lists the built-ins and every profile, stores a
    /// profile by its id, and never loses a value that is neither.
    #[gpui::test]
    fn the_dialect_picker_offers_profiles_and_keeps_what_it_does_not_know(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("tidb.yml"),
            "api: 1\nname: TiDB\nbase: mysql\n",
        )
        .expect("write");
        std::fs::write(
            dir.path().join("broken.yml"),
            "api: 1\nname: B\nbase: nowhere\n",
        )
        .expect("write");
        let manager = manager_over(Vec::new(), cx);
        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                // This directory's profiles rather than whatever is on this
                // machine; nothing is registered, the picker reads the report.
                manager.profiles = Arc::new(dialects::load_from(dir.path()));
                manager.fill_form(cx);
            });
        });

        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                assert_eq!(manager.choice_of(""), Choice::Builtin(Dialect::GENERIC));
                assert_eq!(
                    manager.choice_of(" PostgreSQL"),
                    Choice::Builtin(Dialect::POSTGRES),
                    "an alias is the built-in's row"
                );
                let values: Vec<Option<String>> = manager
                    .dialect_choices()
                    .into_iter()
                    .map(|(value, _)| value)
                    .collect();
                assert_eq!(values.len(), Dialect::ALL.len() + 2, "{values:?}");
                assert!(values.contains(&Some("tidb".to_string())));
                assert!(values.contains(&Some("broken".to_string())));

                manager.pick_dialect(Some("tidb".to_string()), cx);
                assert_eq!(manager.current().expect("H2").dialect, "tidb");
                assert!(
                    manager.chosen_dialect().is_some(),
                    "a loaded profile exports"
                );

                manager.pick_dialect(Some("broken".to_string()), cx);
                let driver = manager.current().cloned().expect("H2");
                assert!(
                    manager.profile_failure(&driver).is_some(),
                    "shown on its row"
                );
                assert_eq!(manager.chosen_dialect(), None, "nothing to export");

                // A value a hand-edited file holds stays as it was, row and all.
                manager.dialect = "informix".to_string();
                let last = manager.dialect_choices().pop().expect("a row");
                assert_eq!(last.0, None);
                manager.pick_dialect(None, cx);
                assert_eq!(manager.current().expect("H2").dialect, "informix");
            });
        });
    }

    /// A profile's script is off until the user answers its question, and
    /// what is allowed is the version the question was about.
    #[gpui::test]
    fn a_script_is_allowed_only_through_its_question(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("tidb.yml"),
            "api: 1\nname: TiDB\nbase: mysql\nbridge:\n  script: tidb.groovy\n",
        )
        .expect("write");
        std::fs::write(dir.path().join("tidb.groovy"), "// hooks\n").expect("write");
        let manager = manager_over(Vec::new(), cx);
        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                manager.profiles_dir = Some(dir.path().to_path_buf());
                manager.reload_profiles();
                manager.pick_dialect(Some("tidb".to_string()), cx);
                let allowed = |manager: &DriverManager| {
                    manager.chosen_script().map(|(_, script)| script.allowed)
                };
                assert_eq!(allowed(manager), Some(false), "a new script is off");

                manager.ask_trust(cx);
                let trust = manager.trusting.as_ref().expect("the question");
                assert_eq!(trust.profile, "TiDB");
                assert_eq!(trust.script.path, dir.path().join("tidb.groovy"));
                manager.escape(cx);
                assert!(manager.trusting.is_none(), "Escape keeps it off");
                assert_eq!(allowed(manager), Some(false));

                manager.ask_trust(cx);
                manager.allow_script(cx);
                assert_eq!(allowed(manager), Some(true));
                assert!(dir.path().join("allowed.json").is_file());
                assert!(!manager.status_is_error, "{:?}", manager.status);

                manager.turn_script_off(cx);
                assert_eq!(allowed(manager), Some(false), "turned off");
            });
        });
    }

    /// A throwaway file under the temp directory, removed with the test.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str, contents: &[u8]) -> TempFile {
            let path = std::env::temp_dir().join(format!("rudbman-app-probe-{name}"));
            std::fs::write(&path, contents).expect("the temp directory is writable");
            TempFile(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// The 22 bytes of an archive with no entries at all: a valid JAR holding no
    /// driver, which is what a sources or javadoc archive looks like here.
    const EMPTY_ZIP: [u8; 22] = [
        0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    /// Probes `jars` through the real JVM and the real bridge.
    fn probe(jars: &[PathBuf]) -> Result<DriverProbe, ProbeFailure> {
        let jvm = connection::start_jvm(&rudbman_core::AppSettings::default())
            .expect("the JVM starts; build the bridge with `cd bridge && ./gradlew jar`");
        jvm.probe_drivers(jars).map_err(ProbeFailure::from)
    }

    /// A manager whose selected driver is H2 with `jars` and no class name.
    fn manager_over(
        jars: Vec<PathBuf>,
        cx: &mut gpui::TestAppContext,
    ) -> gpui::Entity<DriverManager> {
        cx.update(|cx| {
            app_settings::init(cx);
            rugpui::init(cx);
        });
        let manager = cx.new(DriverManager::new);
        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                // The built-in definitions rather than whatever is on this
                // machine, so the test says the same thing everywhere.
                manager.store = DriverStore::default();
                let mut driver = manager.store.get("h2").cloned().expect("built-in H2");
                driver.jars = jars;
                driver.class = String::new();
                manager.store.upsert(driver);
                manager.selected = Some("h2".to_string());
                manager.fill_form(cx);
            });
        });
        manager
    }

    /// What the manager is currently showing under the form.
    fn status(
        manager: &gpui::Entity<DriverManager>,
        cx: &mut gpui::TestAppContext,
    ) -> (SharedString, bool) {
        cx.update(|cx| {
            let manager = manager.read(cx);
            (
                manager.status.clone().unwrap_or_default(),
                manager.status_is_error,
            )
        })
    }

    /// The whole point of the button, against the real H2 archive: the user
    /// registers a JAR and is told the class name instead of having to find it.
    #[gpui::test]
    fn detecting_the_class_of_a_real_driver_jar_fills_the_field(cx: &mut gpui::TestAppContext) {
        let jar = crate::connection::h2::jar();
        let manager = manager_over(vec![jar.clone()], cx);
        let probed = probe(&[jar]);

        cx.update(|cx| {
            manager.update(cx, |manager, cx| manager.probed(probed, cx));
        });

        cx.update(|cx| {
            let manager = manager.read(cx);
            assert_eq!(
                manager.class_input.read(cx).content(),
                "org.h2.Driver",
                "the declared service is what lands in the field"
            );
            // H2 ships exactly one driver, so there is nothing to choose.
            assert!(manager.probe.is_none());
        });
        let (message, is_error) = status(&manager, cx);
        assert!(!is_error, "{message}");
        assert!(message.contains("org.h2.Driver"), "{message}");
    }

    /// A sources or javadoc JAR: a perfectly good archive with no driver in it.
    /// Not an error from the bridge, and a sentence of its own here.
    #[gpui::test]
    fn an_archive_with_no_driver_says_so_rather_than_failing(cx: &mut gpui::TestAppContext) {
        let jar = TempFile::new("empty.jar", &EMPTY_ZIP);
        let manager = manager_over(vec![jar.0.clone()], cx);
        let probed = probe(std::slice::from_ref(&jar.0));
        assert!(
            probed.is_ok(),
            "an archive without a driver is not a failure"
        );

        cx.update(|cx| {
            manager.update(cx, |manager, cx| manager.probed(probed, cx));
        });

        let (message, is_error) = status(&manager, cx);
        assert!(is_error);
        assert_eq!(message, ts!("driver.probe_none"));
        // Nothing was written into the field on the way past.
        cx.update(|cx| {
            assert_eq!(manager.read(cx).class_input.read(cx).content(), "");
        });
    }

    /// A half-written download: the archive starts reading and then fails. It
    /// must not be reported as "no driver in it" — the file is right, the bytes
    /// are not, and the fix is to fetch it again.
    #[gpui::test]
    fn a_damaged_archive_is_reported_as_a_broken_download(cx: &mut gpui::TestAppContext) {
        let whole = std::fs::read(crate::connection::h2::jar()).expect("the H2 jar is readable");
        let jar = TempFile::new("truncated.jar", &whole[..whole.len() / 2]);
        let manager = manager_over(vec![jar.0.clone()], cx);

        let probed = probe(std::slice::from_ref(&jar.0));
        let Err(ProbeFailure::Damaged(reported)) = &probed else {
            panic!("the bridge answers `io` for a truncated archive, got {probed:?}");
        };
        let expected = ts!("driver.probe_damaged", error = reported.clone());

        cx.update(|cx| {
            manager.update(cx, |manager, cx| manager.probed(probed, cx));
        });

        let (message, is_error) = status(&manager, cx);
        assert!(is_error);
        assert_eq!(message, expected);
        assert_ne!(
            message,
            ts!("driver.probe_none"),
            "a broken file is not an empty one"
        );
    }

    /// A path the definition names and the disk does not have.
    #[gpui::test]
    fn a_jar_that_is_not_there_names_the_file_rather_than_the_archive(
        cx: &mut gpui::TestAppContext,
    ) {
        let missing = PathBuf::from("/nonexistent/rudbman/nope.jar");
        let manager = manager_over(vec![missing.clone()], cx);
        let probed = probe(&[missing]);
        assert!(
            matches!(probed, Err(ProbeFailure::Missing(_))),
            "expected a driver error"
        );

        cx.update(|cx| {
            manager.update(cx, |manager, cx| manager.probed(probed, cx));
        });
        let (message, is_error) = status(&manager, cx);
        assert!(is_error);
        assert!(message.contains("nope.jar"), "{message}");
    }

    /// Several drivers in one archive: nothing is chosen for the user, and the
    /// vendor's own declaration is what comes up preselected.
    #[gpui::test]
    fn several_drivers_are_offered_rather_than_guessed_between(cx: &mut gpui::TestAppContext) {
        let manager = manager_over(vec![PathBuf::from("/tmp/whatever.jar")], cx);
        // The shape a driver JAR with an internal second driver has: the scan
        // finds both, the declaration names one.
        let probed = DriverProbe {
            classes: vec![
                "com.example.LegacyDriver".to_string(),
                "com.example.Driver".to_string(),
            ],
            services: vec!["com.example.Driver".to_string()],
        };

        cx.update(|cx| {
            manager.update(cx, |manager, cx| manager.probed(Ok(probed), cx));
        });

        cx.update(|cx| {
            let manager = manager.read(cx);
            let Some(Probe::Choosing {
                candidates,
                recommended,
            }) = &manager.probe
            else {
                panic!("two drivers must be offered, not picked between")
            };
            // The declaration heads the list and is the default.
            assert_eq!(
                candidates,
                &vec![
                    "com.example.Driver".to_string(),
                    "com.example.LegacyDriver".to_string()
                ]
            );
            assert_eq!(recommended.as_deref(), Some("com.example.Driver"));
            // And nothing has been written into the field yet.
            assert_eq!(manager.class_input.read(cx).content(), "");
        });

        // Picking one fills the field and puts the chooser away.
        cx.update(|cx| {
            manager.update(cx, |manager, cx| {
                manager.take_class("com.example.LegacyDriver".to_string(), cx);
            });
        });
        cx.update(|cx| {
            let manager = manager.read(cx);
            assert_eq!(
                manager.class_input.read(cx).content(),
                "com.example.LegacyDriver"
            );
            assert!(manager.probe.is_none());
        });
    }

    #[test]
    fn the_declared_service_heads_the_candidate_list_and_duplicates_collapse() {
        let probe = DriverProbe {
            classes: vec!["a.B".to_string(), "a.C".to_string()],
            services: vec!["a.C".to_string()],
        };
        assert_eq!(
            candidates_of(&probe),
            vec!["a.C".to_string(), "a.B".to_string()],
            "the vendor's own declaration comes first and is not repeated"
        );

        // No declaration: the scan order stands.
        let scanned = DriverProbe {
            classes: vec!["a.B".to_string(), "a.C".to_string()],
            services: Vec::new(),
        };
        assert_eq!(
            candidates_of(&scanned),
            vec!["a.B".to_string(), "a.C".to_string()]
        );

        assert!(
            candidates_of(&DriverProbe {
                classes: Vec::new(),
                services: Vec::new()
            })
            .is_empty()
        );
    }

    #[test]
    fn the_four_probe_failures_read_as_four_different_things() {
        // Each names a different fix; one sentence for all four would leave the
        // user guessing which of them they are looking at.
        let messages = [
            probe_message(&ProbeFailure::Jvm("no runtime".into())),
            probe_message(&ProbeFailure::Missing("/nope.jar".into())),
            probe_message(&ProbeFailure::Damaged("unexpected end".into())),
            probe_message(&ProbeFailure::Other("something".into())),
        ];
        for message in &messages {
            assert!(!message.is_empty());
            assert!(!message.contains("driver."), "untranslated: {message:?}");
        }
        let mut unique: Vec<&str> = messages.iter().map(SharedString::as_ref).collect();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), 4, "two failures read the same: {messages:?}");
        // And none of them reads like the empty-archive case, which is not a
        // failure at all.
        assert!(!unique.contains(&ts!("driver.probe_none").as_ref()));
    }

    #[test]
    fn every_label_the_manager_draws_has_a_translation() {
        // `t!` answers with the key path when a key is missing, so a typo
        // reaches the screen as "driver.nmae".
        for label in [
            ts!("driver.title"),
            ts!("driver.name"),
            ts!("driver.class"),
            ts!("driver.class_hint"),
            ts!("driver.url_template"),
            ts!("driver.default_port"),
            ts!("driver.dialect"),
            ts!("driver.maven"),
            ts!("driver.jars"),
            ts!("driver.add_jar"),
            ts!("driver.add_jar_select"),
            ts!("driver.remove_jar"),
            ts!("driver.jar_missing"),
            ts!("driver.no_jar"),
            ts!("driver.no_jar_hint"),
            ts!("driver.jar_count", count = 2),
            ts!("driver.download"),
            ts!("driver.downloading", file = "x.jar"),
            ts!("driver.downloading_percent", file = "x.jar", percent = 40),
            ts!("driver.downloaded", file = "x.jar"),
            ts!("driver.download_canceled"),
            ts!("driver.bad_coordinate", coordinate = "x"),
            ts!("driver.not_found", url = "u"),
            ts!("driver.network_failed", error = "e"),
            ts!("driver.checksum_failed", expected = "a", actual = "b"),
            ts!("driver.load_failed", error = "e"),
            ts!("driver.save_failed", error = "e"),
            ts!("driver.new"),
            ts!("driver.new_name"),
            ts!("driver.delete"),
            ts!("driver.delete_confirm", name = "X"),
            ts!("driver.none_selected"),
            ts!("driver.detect"),
            ts!("driver.detecting"),
            ts!("driver.probe_found", class = "org.h2.Driver"),
            ts!("driver.probe_choose"),
            ts!("driver.probe_recommended"),
            ts!("driver.probe_none"),
            ts!("driver.probe_damaged", error = "e"),
            ts!("driver.probe_missing", error = "e"),
            ts!("driver.probe_jvm_failed", error = "e"),
            ts!("driver.probe_failed", error = "e"),
            ts!("driver.table_comments"),
            ts!("driver.use_table_comments"),
            ts!("driver.table_comments_hint"),
            ts!("driver.column_comments"),
            ts!("driver.use_column_comments"),
            ts!("driver.column_comments_hint"),
            ts!("driver.dialect_generic"),
            ts!("driver.dialect_profile", name = "TiDB", file = "tidb.yml"),
            ts!("driver.dialect_profile_failed", file = "tidb.yml"),
            ts!("driver.dialect_unknown", name = "x"),
            ts!("driver.dialect_profile_hint", base = "mysql", path = "p"),
            ts!(
                "driver.dialect_profile_failed_hint",
                path = "p",
                error = "e"
            ),
            ts!("driver.dialect_profile_pending", files = "tidb.yml.new"),
            ts!("driver.icon_unreadable", path = "p"),
            ts!("driver.dialect_unknown_hint", name = "x"),
            ts!("driver.dialect_profiles_problem", error = "e"),
            ts!("driver.dialect_export"),
            ts!("driver.dialect_folder"),
            ts!("driver.dialect_exported", path = "p"),
            ts!("driver.dialect_export_failed", error = "e"),
            ts!("driver.dialect_folder_failed", error = "e"),
            ts!("driver.dialect_failed_row"),
            ts!("driver.dialect_script_on", file = "tidb.groovy"),
            ts!("driver.dialect_script_off", file = "tidb.groovy"),
            ts!("driver.dialect_script_allow"),
            ts!("driver.dialect_script_disallow"),
            ts!("driver.dialect_script_trust_title", name = "TiDB"),
            ts!("driver.dialect_script_trust_file", file = "tidb.groovy"),
            ts!("driver.dialect_script_trust_path", path = "p"),
            ts!("driver.dialect_script_trust_warning"),
            ts!("driver.dialect_script_trust_version"),
            ts!("driver.dialect_script_trust_refuse"),
            ts!("driver.dialect_script_trust_confirm"),
            ts!("driver.dialect_script_allowed", file = "tidb.groovy"),
            ts!("driver.dialect_script_turned_off", file = "tidb.groovy"),
            ts!("driver.dialect_script_failed", error = "e"),
        ] {
            assert!(!label.is_empty(), "empty label");
            assert!(
                !label.starts_with("driver."),
                "untranslated label {label:?}"
            );
        }
    }
}
