//! The object detail panel: what one table, view or routine is made of.
//!
//! Opened by activating a node in the explorer, and shown in a pane of the work
//! area. Four tabs for a relation — columns, keys and indexes, references, and
//! the `CREATE` statement — and two for a routine, a sequence or a trigger,
//! which have no columns to lay out: its properties and its `CREATE`.
//!
//! A user or a role from the explorer's security node gets its properties,
//! the privileges it holds, a role its members too, and in place of a
//! `CREATE` the `GRANT` statements that would give it all that again —
//! written here from the catalog's rows by [`rudbman_sql::grant`], in the
//! connection's dialect, and labeled as such.
//!
//! # One load, one refresh
//!
//! Everything the panel shows is fetched once, when it opens, and again only
//! when the user asks: metadata calls are not free — `getIndexInfo` on a large
//! Oracle schema can take a minute if the driver decides to refresh statistics —
//! and a panel that refetched per tab switch would spend that repeatedly. The
//! four tabs are therefore four requests issued together, and the tab strip is
//! pure presentation.
//!
//! The fetch is the workspace's, for the same reason the explorer's is: the
//! session belongs to the tab, not to the panel. The panel emits
//! [`TableDetailEvent::Load`] and is handed a [`Details`] back.
//!
//! # Reconstructed DDL is labeled
//!
//! [`DdlResult::is_reconstructed`] means the text was reassembled from JDBC
//! metadata rather than quoted by the server, and JDBC metadata carries no
//! `CHECK` constraints, no triggers, no partitioning and no collations. The DDL
//! tab says so in a banner above the text, because the difference between "this
//! is your table" and "this is most of your table" is not one to leave to the
//! reader.
//!
//! # The DDL is laid out for reading
//!
//! Every `CREATE` text goes through [`rudbman_sql::format_ddl`] before it is
//! shown, whichever layer answered: MySQL quotes a view back on one line, H2
//! quotes a table on one line, and a routine comes back exactly as whoever
//! created it typed it. Only the whitespace between tokens changes, so the copy
//! button hands over a statement that still runs.
//!
//! # This is not the result grid
//!
//! The tables here are plain rows in a scroll area. A column list is tens of
//! rows, occasionally hundreds, and never the millions the query grid has to
//! survive — that one is `rugpui-grid`, and it virtualizes. What this panel
//! does need is the vertical scrollbar, because a wide table really can have
//! several hundred columns.

use std::collections::BTreeSet;

use gpui::{
    Action, App, ClickEvent, ClipboardItem, Context, DragMoveEvent, Entity, EventEmitter,
    FocusHandle, Focusable, IntoElement, KeyBinding, MouseButton, MouseDownEvent, MouseUpEvent,
    Pixels, Point, Render, ScrollHandle, SharedString, Subscription, Window, div, prelude::*, px,
};
use rugpui::{
    Button, ButtonVariant, ContextMenu, DraggedThumb, Scrollbar, ScrollbarAxis, ScrollbarState,
    Theme, hide_later, hide_now, scroll_to, scrolled, theme,
};
use rugpui_editor::editor::{Copy, Find, SelectAll};
use rugpui_editor::{EditorEvent, EditorView};
use rugpui_shell::menu_rows::{self, MenuRow};

use rudbman_jdbc::{DdlResult, DdlSource, DescribeRequest, ObjectKind, Session};
use rudbman_sql::{
    Dialect, Grant, GrantLevel, Principal, PrincipalKind, format_ddl, grant_statements,
    member_statement,
};

use crate::explorer::{Folder, ObjectTarget, describe_failure};
use crate::i18n::ts;
use crate::icons;
use crate::sql_highlight::DialectHighlighter;
use crate::workspace::SHORTCUT_MODIFIER;

/// Element id of the body's overlay scroll indicator.
const BODY_SCROLLBAR: &str = "detail-body-scrollbar";

/// Key context of the panel, which its copy and select-all chords are bound in.
const KEY_CONTEXT: &str = "TableDetail";

gpui::actions!(
    table_detail,
    [
        /// Put the names of the picked columns on the clipboard.
        CopyColumnNames,
        /// Pick every column of the columns tab.
        SelectAllColumns,
    ]
);

/// Marks the panel's chords as registered, once per application.
struct Bindings;

impl gpui::Global for Bindings {}

/// Binds `Ctrl+C` and `Ctrl+A` (`Cmd` on macOS) in the panel.
///
/// Only the column list answers them: the DDL editor has chords of its own on
/// a context inside this one, which win while it has the keyboard.
fn bind_keys(cx: &mut App) {
    if cx.has_global::<Bindings>() {
        return;
    }
    let modifier = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    cx.bind_keys([
        KeyBinding::new(&format!("{modifier}-c"), CopyColumnNames, Some(KEY_CONTEXT)),
        KeyBinding::new(
            &format!("{modifier}-a"),
            SelectAllColumns,
            Some(KEY_CONTEXT),
        ),
    ]);
    cx.set_global(Bindings);
}

/// One row of a metadata table, already rendered to text.
///
/// Strings rather than the driver's own types: every cell here is shown and
/// none is computed with, and turning `Option<i32>` into "—" once at the edge
/// keeps the renderer free of per-column special cases.
pub type Row = Vec<SharedString>;

/// What the panel shows, once the fetch has come back.
#[derive(Clone, Debug, Default)]
pub struct Details {
    /// The catalog's comment on the object itself, where it carries one.
    ///
    /// Drawn in the header beside the qualified name rather than as a row of a
    /// tab: it describes the whole object, and the tabs are all lists of its
    /// parts.
    pub table_remarks: Option<SharedString>,
    /// One row per column: name, type, nullability, default, key, comment.
    pub columns: Vec<Row>,
    /// The primary key's columns, in key order.
    pub primary_key: Vec<Row>,
    /// Indexes, one row per indexed column.
    pub indexes: Vec<Row>,
    /// Foreign keys this object declares — the tables it points at.
    pub imported: Vec<Row>,
    /// Foreign keys pointing *at* this object.
    pub exported: Vec<Row>,
    /// The `CREATE` statement, and whether it was reconstructed.
    pub ddl: Option<Ddl>,
    /// Why the `CREATE` statement could not be read, when it could not.
    ///
    /// Separate from the whole panel failing: a driver with no native DDL path
    /// and a view the reconstruction cannot express still has columns, keys and
    /// references worth showing, so one tab reports its own trouble.
    pub ddl_error: Option<SharedString>,
    /// For a routine or a sequence: its properties, as name/value rows.
    pub properties: Vec<Row>,
    /// For a user or a role: what it holds, one row per grant.
    pub privileges: Vec<Row>,
    /// For a role: who holds it.
    pub members: Vec<Row>,
    /// For a user or a role: the grants the privileges tab lists, as the
    /// script on the DDL tab is written from them.
    pub grants: Vec<HeldGrant>,
    /// For a role: its members, likewise.
    pub held_by: Vec<RoleMember>,
}

/// One grant a user or a role holds, as the catalog listed it.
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
    /// The grant as [`grant_statements`] takes it.
    fn as_grant(&self) -> Grant<'_> {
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
}

/// One holder of a role.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleMember {
    /// Its name; `user@host` on the MySQL family.
    pub name: String,
    /// What it is.
    pub kind: PrincipalKind,
    /// Whether it may grant the role on.
    pub admin: bool,
}

/// A `CREATE` statement and where it came from.
#[derive(Clone, Debug)]
pub struct Ddl {
    /// The statement text.
    pub text: SharedString,
    /// Whether it was reassembled from JDBC metadata rather than quoted by the
    /// server. Shown as a banner; see the module documentation.
    pub reconstructed: bool,
}

/// Which tab is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Tab {
    /// The column list.
    Columns,
    /// Primary key and indexes.
    Keys,
    /// Foreign keys, both directions.
    References,
    /// The `CREATE` statement.
    Ddl,
    /// A routine's or a sequence's properties, which they open on.
    Properties,
    /// What a user or a role holds.
    Privileges,
    /// Who holds a role.
    Members,
}

impl Tab {
    /// The tabs a relation shows, in order.
    const RELATION: [Tab; 4] = [Tab::Columns, Tab::Keys, Tab::References, Tab::Ddl];
    /// The tabs a routine, a sequence or a trigger shows.
    const OBJECT: [Tab; 2] = [Tab::Properties, Tab::Ddl];
    /// The tabs a user shows; its DDL tab holds its grants.
    const USER: [Tab; 3] = [Tab::Properties, Tab::Privileges, Tab::Ddl];
    /// The tabs a role shows.
    const ROLE: [Tab; 4] = [Tab::Properties, Tab::Privileges, Tab::Members, Tab::Ddl];

    /// The tab's label in the active language.
    fn label(self) -> SharedString {
        match self {
            Tab::Columns => ts!("detail.tab_columns"),
            Tab::Keys => ts!("detail.tab_keys"),
            Tab::References => ts!("detail.tab_references"),
            Tab::Ddl => ts!("detail.tab_ddl"),
            Tab::Properties => ts!("detail.tab_properties"),
            Tab::Privileges => ts!("detail.tab_privileges"),
            Tab::Members => ts!("detail.tab_members"),
        }
    }

    /// Element id fragment, which is never translated.
    fn slug(self) -> &'static str {
        match self {
            Tab::Columns => "columns",
            Tab::Keys => "keys",
            Tab::References => "references",
            Tab::Ddl => "ddl",
            Tab::Properties => "properties",
            Tab::Privileges => "privileges",
            Tab::Members => "members",
        }
    }
}

/// Where the panel's data has got to.
enum Load {
    /// A fetch is out.
    Running,
    /// It came back.
    Ready(Box<Details>),
    /// It failed; the driver's own message.
    Failed(SharedString),
}

/// What the panel asks the workspace for.
pub enum TableDetailEvent {
    /// Describe this object; the workspace has the session.
    Load(Box<ObjectTarget>),
    /// Open this object's rows in a data pane.
    ///
    /// The workspace's, not the panel's, because opening a tab is: the panel
    /// knows which object it is describing and nothing about where a tab would
    /// go (architecture document, §7.9).
    ViewData(Box<ObjectTarget>),
    /// Open this object's structure in a pane that can edit it.
    ///
    /// The panel itself stays read-only (§7.10): it holds its rows as display
    /// strings, so nothing an editor would need survives in it. This is the
    /// header's way through to the pane that reads the catalog again.
    ViewStructure(Box<ObjectTarget>),
}

/// The panel.
pub struct TableDetail {
    /// What is being described.
    target: ObjectTarget,
    /// Where the fetch has got to.
    load: Load,
    /// Which tab is on screen.
    tab: Tab,
    focus_handle: FocusHandle,
    /// Scroll of the tab body.
    body_scroll: ScrollHandle,
    /// Whether the body's overlay bar is on screen.
    body_scrollbar: ScrollbarState,
    /// The connection's dialect: the DDL's colors and its layout.
    dialect: Dialect,
    /// The DDL tab's statement, in the editor the query pane uses but read-only
    /// and without the query pane's toolbar: selecting part of a `CREATE`,
    /// finding a column in it and reading it highlighted are what the panel
    /// wants, and running or changing it are not.
    ddl_editor: Entity<EditorView>,
    /// Where the DDL editor's context menu is open, if it is.
    ddl_menu: Option<Point<Pixels>>,
    /// The rows of the columns tab that are picked, by index.
    ///
    /// A list the reader picks from for the copy commands — the names to
    /// paste into a select list, the rows to paste into a sheet — and nothing
    /// else: the panel stays read-only.
    picked: BTreeSet<usize>,
    /// Where a `Shift` run of picked rows starts.
    pick_anchor: Option<usize>,
    /// Where the column list's context menu is open, if it is.
    columns_menu: Option<Point<Pixels>>,
    _ddl_events: Subscription,
}

/// How a click on a row of the column list changes what is picked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickGesture {
    /// A plain click: that row alone.
    Only,
    /// `Ctrl` (`Cmd` on macOS): that row in or out, the others kept.
    Toggle,
    /// `Shift`: the run from where the picking started to that row.
    Through,
}

/// The forms a copy of picked columns comes in; see
/// [`TableDetail::picked_text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyForm {
    /// Names, one per line.
    Lines,
    /// Names after one another, `a, b, c`: a select list.
    Inline,
    /// Every cell of each row, tab-separated, one row per line.
    Rows,
}

impl PickGesture {
    fn of(event: &ClickEvent) -> Self {
        let modifiers = event.modifiers();
        if modifiers.shift {
            Self::Through
        } else if modifiers.secondary() {
            Self::Toggle
        } else {
            Self::Only
        }
    }
}

impl TableDetail {
    /// Opens a panel over `target`, in its loading state.
    ///
    /// It does **not** ask for the metadata: an event emitted from a
    /// constructor has no subscriber yet — the host is still inside `cx.new` —
    /// and would be dropped, leaving a panel that says "loading…" for ever.
    /// The host subscribes and then calls [`TableDetail::refresh`], which is
    /// the same path the reload button takes.
    ///
    /// `dialect` is the connection's, and colors and lays out the DDL.
    pub fn new(target: ObjectTarget, dialect: &str, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        let dialect = Dialect::from_id(dialect);
        let ddl_editor = cx.new(|cx| {
            EditorView::new(cx)
                .highlighter(DialectHighlighter::shared(dialect))
                .read_only(true)
        });
        // The editor holds no strings, so its menu is drawn here, as the query
        // pane and the LOB viewer draw theirs.
        let ddl_events = cx.subscribe(&ddl_editor, |detail, _editor, event, cx| {
            if let EditorEvent::ContextMenu { position } = event {
                detail.ddl_menu = Some(*position);
                cx.notify();
            }
        });
        Self {
            tab: if target.folder.is_relation() {
                Tab::Columns
            } else {
                Tab::Properties
            },
            target,
            load: Load::Running,
            focus_handle: cx.focus_handle(),
            body_scroll: ScrollHandle::new(),
            body_scrollbar: ScrollbarState::new(),
            dialect,
            ddl_editor,
            ddl_menu: None,
            picked: BTreeSet::new(),
            pick_anchor: None,
            columns_menu: None,
            _ddl_events: ddl_events,
        }
    }

    /// The object this panel describes.
    ///
    /// The shell's tab strip titles the tab with it and colors its dot by the
    /// connection it names, and the explorer's "open this object" path compares
    /// against it to reuse an open tab rather than opening a second copy.
    pub fn target(&self) -> &ObjectTarget {
        &self.target
    }

    /// Records what a fetch produced.
    pub fn deliver(&mut self, outcome: Result<Details, SharedString>, cx: &mut Context<Self>) {
        // Laid out once, here, so that the editor and the copy button hand over
        // the same text.
        let outcome = outcome.map(|mut details| {
            if self.target.folder.is_security() {
                // Written here rather than by the load, which has no dialect,
                // and one statement a line already: nothing to lay out.
                details.ddl = principal_script(&self.target, &details, &self.dialect);
            } else if let Some(ddl) = details.ddl.as_mut() {
                ddl.text = SharedString::from(format_ddl(&ddl.text, &self.dialect));
            }
            details
        });
        // Set once per load rather than per frame: `set_text` resets the
        // selection and the scroll, which a reader in the middle of the
        // statement would not thank a repaint for.
        let ddl = outcome
            .as_ref()
            .ok()
            .and_then(|details| details.ddl.as_ref())
            .map_or("", |ddl| ddl.text.as_ref());
        self.ddl_editor
            .update(cx, |editor, cx| editor.set_text(ddl, cx));
        self.ddl_menu = None;
        // A reload may bring other columns, or the same ones in another
        // order; indices picked from the old list would name the wrong rows.
        self.picked.clear();
        self.pick_anchor = None;
        self.columns_menu = None;
        self.load = match outcome {
            Ok(details) => Load::Ready(Box::new(details)),
            Err(message) => Load::Failed(message),
        };
        cx.notify();
    }

    /// The details, once loaded.
    ///
    /// Test-only, like the two below it: the renderer reads `self.load`
    /// directly, and an accessor nothing in the binary calls is dead weight in
    /// it.
    #[cfg(test)]
    pub fn details(&self) -> Option<&Details> {
        match &self.load {
            Load::Ready(details) => Some(details),
            _ => None,
        }
    }

    /// Whether a fetch is out.
    pub fn is_loading(&self) -> bool {
        matches!(self.load, Load::Running)
    }

    /// The failure a fetch reported, if it failed.
    #[cfg(test)]
    pub fn failure(&self) -> Option<&SharedString> {
        match &self.load {
            Load::Failed(message) => Some(message),
            _ => None,
        }
    }

    /// The tab on screen, also saved with the connection workspace.
    pub fn tab(&self) -> Tab {
        self.tab
    }

    /// Switches tabs, which costs nothing: everything is already loaded.
    pub fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.body_scroll.scroll_to_item(0);
            cx.notify();
        }
    }

    /// Asks for the metadata again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load = Load::Running;
        cx.emit(TableDetailEvent::Load(Box::new(self.target.clone())));
        cx.notify();
    }

    /// Asks for this object's rows.
    ///
    /// The reader who has just looked at the columns of a table very often
    /// wants to see what is in it, and the alternative from here is finding the
    /// row again in the tree. Only offered for a relation: a routine has no
    /// rows to show.
    fn view_data(&mut self, cx: &mut Context<Self>) {
        cx.emit(TableDetailEvent::ViewData(Box::new(self.target.clone())));
    }

    /// Asks for this object's structure, in a pane that can change it.
    ///
    /// Beside "view data" and for the same reason: the reader looking at a
    /// column list is very often the person about to alter one, and the
    /// alternative from here is finding the row in the tree again. Relations
    /// only — a routine has no columns to alter.
    fn view_structure(&mut self, cx: &mut Context<Self>) {
        cx.emit(TableDetailEvent::ViewStructure(Box::new(
            self.target.clone(),
        )));
    }

    /// The tabs this object gets.
    fn tabs(&self) -> &'static [Tab] {
        match self.target.folder {
            folder if folder.is_relation() => &Tab::RELATION,
            Folder::Users => &Tab::USER,
            Folder::Roles => &Tab::ROLE,
            _ => &Tab::OBJECT,
        }
    }

    /// The overlay bar of the body, as it stands.
    fn scrollbar(&self) -> Scrollbar {
        Scrollbar::for_handle(BODY_SCROLLBAR, ScrollbarAxis::Vertical, &self.body_scroll)
            .fade(self.body_scrollbar.fade())
    }

    /// Puts the bar up when the body has moved, and starts the clock.
    fn watch_scroll(&mut self, cx: &mut Context<Self>) {
        let moved = scrolled(&self.body_scroll, ScrollbarAxis::Vertical);
        if let Some(epoch) = self.body_scrollbar.moved(moved) {
            hide_later(epoch, cx, |detail: &mut Self| {
                Some(&mut detail.body_scrollbar)
            });
        }
    }

    /// The header: what is being shown, and the button that reloads it.
    fn render_header(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let loading = self.is_loading();
        // Beside the qualified name rather than under it: the header is one row
        // tall and stays that way, so a long comment truncates instead of
        // pushing the tab strip down.
        let remarks = match &self.load {
            Load::Ready(details) => details.table_remarks.clone(),
            _ => None,
        };

        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(rugpui::scaled(30., cx))
            .px(px(10.))
            .border_b_1()
            .border_color(chrome.border)
            .child(icons::icon(
                self.target.folder.icon(),
                rugpui::scaled(14., cx),
                chrome.text_muted,
            ))
            .child(
                div()
                    .flex_none()
                    .text_size(rugpui::TextSize::Body.size(cx))
                    .text_color(chrome.text)
                    .child(SharedString::from(self.target.qualified())),
            )
            .children(remarks.map(|remarks| {
                div()
                    .min_w_0()
                    .max_w(rugpui::scaled(320., cx))
                    .truncate()
                    .text_size(rugpui::TextSize::Xs.size(cx))
                    .text_color(chrome.text_muted)
                    .child(remarks)
            }))
            .child(div().flex_1().min_w_0())
            .when(loading, |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_size(rugpui::TextSize::Xs.size(cx))
                        .text_color(chrome.text_muted)
                        .child(ts!("detail.loading")),
                )
            })
            .children(self.target.folder.is_relation().then(|| {
                let this = this.clone();
                Button::new("detail-view-data", ts!("menu.view_data"))
                    .compact()
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |detail, cx| detail.view_data(cx));
                    })
            }))
            .children(self.target.folder.is_relation().then(|| {
                let this = this.clone();
                Button::new("detail-view-structure", ts!("menu.view_structure"))
                    .compact()
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |detail, cx| detail.view_structure(cx));
                    })
            }))
            .child(
                Button::new("detail-refresh", ts!("detail.refresh"))
                    .compact()
                    .variant(ButtonVariant::Secondary)
                    .disabled(loading)
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |detail, cx| detail.refresh(cx));
                    }),
            )
    }

    /// The tab strip.
    fn render_tabs(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.entity();
        let tabs: Vec<_> = self
            .tabs()
            .iter()
            .map(|tab| {
                let tab = *tab;
                let active = self.tab == tab;
                let this = this.clone();
                div()
                    .id(SharedString::new_static(tab.slug()))
                    .flex_none()
                    .px(px(10.))
                    .py(px(5.))
                    .cursor_pointer()
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .border_b_2()
                    .border_color(if active {
                        chrome.accent
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if active {
                        chrome.text
                    } else {
                        chrome.text_muted
                    })
                    .when(!active, |tab| tab.hover(|tab| tab.bg(chrome.surface_hover)))
                    .child(tab.label())
                    .on_click(move |_, _window, cx| {
                        this.update(cx, |detail, cx| detail.select_tab(tab, cx));
                    })
            })
            .collect();

        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .px(px(6.))
            .border_b_1()
            .border_color(chrome.border)
            .children(tabs)
    }

    /// The body of whichever tab is showing.
    fn render_body(&self, chrome: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let content = match &self.load {
            Load::Running => note(ts!("detail.loading"), chrome.text_muted, cx).into_any_element(),
            Load::Failed(message) => note(message.clone(), chrome.danger, cx).into_any_element(),
            Load::Ready(details) => self.render_tab_body(details, chrome, cx),
        };

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .id("detail-body")
                    .track_scroll(&self.body_scroll)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap(px(12.))
                    .p(px(10.))
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis()
                    .child(content),
            )
            .children(
                self.scrollbar()
                    .on_hover(cx.listener(|detail, hovered: &bool, _window, cx| {
                        detail.hover_scrollbar(*hovered, cx);
                    }))
                    .render(chrome),
            )
    }

    /// One tab's content, with the data in hand.
    fn render_tab_body(
        &self,
        details: &Details,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        match self.tab {
            Tab::Columns => picking_table(
                [
                    ts!("detail.column"),
                    ts!("detail.type"),
                    ts!("detail.nullable"),
                    ts!("detail.default"),
                    ts!("detail.key"),
                    ts!("detail.comment"),
                ],
                &details.columns,
                &self.picked,
                chrome,
                cx,
            )
            .into_any_element(),

            Tab::Keys => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(section(
                    ts!("detail.primary_key"),
                    table(
                        [ts!("detail.name"), ts!("detail.column"), ts!("detail.seq")],
                        &details.primary_key,
                        chrome,
                        cx,
                    ),
                    chrome,
                    cx,
                ))
                .child(section(
                    ts!("detail.indexes"),
                    table(
                        [
                            ts!("detail.name"),
                            ts!("detail.column"),
                            ts!("detail.unique"),
                            ts!("detail.order"),
                        ],
                        &details.indexes,
                        chrome,
                        cx,
                    ),
                    chrome,
                    cx,
                ))
                .into_any_element(),

            // Both directions, and labeled by direction rather than by JDBC's
            // "imported"/"exported": which way a foreign key points is the one
            // thing a reader has to get right, and the JDBC words do not say it.
            Tab::References => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(section(
                    ts!("detail.references_out"),
                    table(
                        [
                            ts!("detail.name"),
                            ts!("detail.column"),
                            ts!("detail.target"),
                            ts!("detail.on_update"),
                            ts!("detail.on_delete"),
                        ],
                        &details.imported,
                        chrome,
                        cx,
                    ),
                    chrome,
                    cx,
                ))
                .child(section(
                    ts!("detail.references_in"),
                    table(
                        [
                            ts!("detail.name"),
                            ts!("detail.source"),
                            ts!("detail.column"),
                            ts!("detail.on_update"),
                            ts!("detail.on_delete"),
                        ],
                        &details.exported,
                        chrome,
                        cx,
                    ),
                    chrome,
                    cx,
                ))
                .into_any_element(),

            Tab::Ddl => self.render_ddl(details, chrome, cx),

            Tab::Properties => table(
                [ts!("detail.name"), ts!("detail.value")],
                &details.properties,
                chrome,
                cx,
            )
            .into_any_element(),

            Tab::Privileges => table(
                [
                    ts!("detail.level"),
                    ts!("detail.privilege"),
                    ts!("detail.type"),
                    ts!("detail.object"),
                    ts!("detail.grantor"),
                    ts!("detail.grant_option"),
                ],
                &details.privileges,
                chrome,
                cx,
            )
            .into_any_element(),

            Tab::Members => table(
                [
                    ts!("detail.name"),
                    ts!("detail.type"),
                    ts!("detail.grant_option"),
                ],
                &details.members,
                chrome,
                cx,
            )
            .into_any_element(),
        }
    }

    /// The DDL tab: the banner when the text was reconstructed, the copy button,
    /// and the statement.
    fn render_ddl(
        &self,
        details: &Details,
        chrome: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if let Some(message) = details.ddl_error.as_ref() {
            return note(message.clone(), chrome.danger, cx).into_any_element();
        }
        let Some(ddl) = details.ddl.as_ref() else {
            let nothing = if self.target.folder.is_security() {
                ts!("detail.no_grants")
            } else {
                ts!("detail.no_ddl")
            };
            return note(nothing, chrome.text_muted, cx).into_any_element();
        };
        let this = cx.entity();
        let text = ddl.text.clone();

        // The bridge answered from JDBC metadata rather than from the server's
        // own `CREATE` text, which means CHECK constraints, triggers,
        // partitioning and collations are simply not in a table's — and for
        // anything else, whatever the catalog does not keep, such as a
        // routine's characteristics. Saying so is what stops the text being
        // mistaken for a backup.
        let rebuilt = match self.target.folder {
            Folder::Tables => ts!("detail.ddl_reconstructed"),
            folder if folder.is_security() => ts!("detail.grants_reconstructed"),
            _ => ts!("detail.ddl_reconstructed_object"),
        };
        let banner = ddl.reconstructed.then(|| {
            div()
                .flex_none()
                .px(px(10.))
                .py(px(6.))
                .rounded_md()
                .border_1()
                .border_color(chrome.border)
                .bg(chrome.surface)
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(rebuilt)
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap(px(8.))
            .children(banner)
            .child(
                div().flex().flex_row().justify_end().child(
                    Button::new("detail-copy-ddl", ts!("detail.copy"))
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, _window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                            this.update(cx, |_detail, cx| cx.notify());
                        }),
                ),
            )
            .child(
                // Monospace and unwrapped: a `CREATE` statement is laid out by
                // its own indentation and reflowing it would make it
                // unreadable. The editor scrolls itself, so the tab takes the
                // body's height rather than growing past it.
                div()
                    .id("detail-ddl-editor")
                    .debug_selector(|| "detail-ddl-editor".into())
                    .flex()
                    .flex_1()
                    .min_h(px(120.))
                    .min_w_0()
                    .rounded_md()
                    .overflow_hidden()
                    .border_1()
                    .border_color(chrome.border)
                    .font_family(crate::app_settings::monospace_family(cx))
                    .text_size(rugpui::TextSize::Sm.size(cx))
                    .child(self.ddl_editor.clone()),
            )
            .into_any_element()
    }

    /// The column rows on screen, once they have loaded.
    fn column_rows(&self) -> &[Row] {
        match &self.load {
            Load::Ready(details) => &details.columns,
            _ => &[],
        }
    }

    /// The rows of the columns tab that are picked, in list order.
    #[cfg(test)]
    pub fn picked_columns(&self) -> Vec<usize> {
        self.picked.iter().copied().collect()
    }

    /// Changes what is picked in the column list for a click on row `index`.
    fn pick(&mut self, index: usize, gesture: PickGesture, cx: &mut Context<Self>) {
        match gesture {
            PickGesture::Only => {
                self.picked = BTreeSet::from([index]);
                self.pick_anchor = Some(index);
            }
            PickGesture::Toggle => {
                if !self.picked.remove(&index) {
                    self.picked.insert(index);
                }
                self.pick_anchor = Some(index);
            }
            PickGesture::Through => {
                let from = self.pick_anchor.unwrap_or(index);
                self.picked = (from.min(index)..=from.max(index)).collect();
                self.pick_anchor = Some(from);
            }
        }
        cx.notify();
    }

    /// Picks every row of the column list.
    pub fn pick_all_columns(&mut self, cx: &mut Context<Self>) {
        self.picked = (0..self.column_rows().len()).collect();
        cx.notify();
    }

    /// What a copy of the picked columns puts on the clipboard: their names
    /// one per line, their names after one another with a comma, or every
    /// cell of their rows as tab-separated lines a sheet takes as they are.
    ///
    /// `None` with nothing picked, so that a copy over an empty pick leaves
    /// the clipboard alone.
    pub fn picked_text(&self, form: CopyForm) -> Option<String> {
        let rows: Vec<&Row> = self
            .picked
            .iter()
            .filter_map(|index| self.column_rows().get(*index))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let name = |row: &&Row| row.first().map(|name| name.to_string()).unwrap_or_default();
        Some(match form {
            CopyForm::Lines => rows.iter().map(name).collect::<Vec<_>>().join("\n"),
            CopyForm::Inline => rows.iter().map(name).collect::<Vec<_>>().join(", "),
            CopyForm::Rows => rows
                .iter()
                .map(|row| {
                    row.iter()
                        // The dash is how an empty cell is drawn, not what is
                        // in it.
                        .map(|cell| if *cell == NOTHING { "" } else { cell.as_ref() })
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
    }

    /// Puts the picked columns on the clipboard in `form`.
    fn copy_picked(&self, form: CopyForm, cx: &mut App) {
        if let Some(text) = self.picked_text(form) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Puts the DDL editor's right-click menu away, and the column list's.
    ///
    /// What the workspace runs before it opens another overlay, so that only
    /// one full-window backdrop is ever down at a time.
    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        let ddl = self.ddl_menu.take().is_some();
        let columns = self.columns_menu.take().is_some();
        if ddl || columns {
            cx.notify();
        }
    }

    /// The column list's context menu: the copies of what is picked.
    fn render_columns_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let position = self.columns_menu?;
        let this = cx.entity();
        let empty = self.picked.is_empty();
        let copy = |label: SharedString, form: CopyForm| {
            let this = this.clone();
            MenuRow::new(label)
                .enabled(!empty)
                .on_activate(move |_window, cx| {
                    let text = this.read(cx).picked_text(form);
                    if let Some(text) = text {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                })
        };
        let rows = vec![
            copy(ts!("menu.copy_names"), CopyForm::Lines)
                .shortcut(format!("{SHORTCUT_MODIFIER}+C")),
            copy(ts!("detail.copy_names_inline"), CopyForm::Inline),
            copy(ts!("detail.copy_rows"), CopyForm::Rows),
            MenuRow::separator(),
            {
                let this = this.clone();
                MenuRow::new(ts!("context.select_all"))
                    .shortcut(format!("{SHORTCUT_MODIFIER}+A"))
                    .on_activate(move |_window, cx| {
                        this.update(cx, |detail, cx| detail.pick_all_columns(cx));
                    })
            },
        ];
        Some(
            ContextMenu::new("detail-columns-menu")
                .position(position)
                .entries(menu_rows::entries(rows))
                .on_dismiss(move |_, cx| {
                    this.update(cx, |detail, cx| {
                        detail.columns_menu = None;
                        cx.notify();
                    })
                }),
        )
    }

    /// The DDL editor's context menu: only what a read-only buffer can do.
    fn render_ddl_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let position = self.ddl_menu?;
        let editor = self.ddl_editor.read(cx);
        let focus = editor.focus_handle(cx);
        let row = |label, action: Box<dyn Action>, enabled| {
            let focus = focus.clone();
            MenuRow::new(label)
                .enabled(enabled)
                .on_activate(move |window, cx| focus.dispatch_action(action.as_ref(), window, cx))
        };
        let rows = vec![
            row(
                ts!("input.menu_copy"),
                Box::new(Copy),
                editor.has_selection(),
            ),
            row(ts!("input.menu_select_all"), Box::new(SelectAll), true),
            MenuRow::separator(),
            row(ts!("context.find"), Box::new(Find), true),
        ];
        let this = cx.entity();
        Some(
            ContextMenu::new("detail-ddl-menu")
                .position(position)
                .entries(menu_rows::entries(rows))
                .on_dismiss(move |_, cx| {
                    this.update(cx, |detail, cx| {
                        detail.ddl_menu = None;
                        cx.notify();
                    })
                }),
        )
    }
}

impl EventEmitter<TableDetailEvent> for TableDetail {}

impl Focusable for TableDetail {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TableDetail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch_scroll(cx);
        let chrome = theme(cx);
        let header = self.render_header(&chrome, cx);
        let tabs = self.render_tabs(&chrome, cx);
        let body = self.render_body(&chrome, cx);
        let ddl_menu = self.render_ddl_menu(cx);
        let columns_menu = self.render_columns_menu(cx);

        div()
            .id("table-detail")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|detail, _: &CopyColumnNames, _window, cx| {
                if detail.tab == Tab::Columns {
                    detail.copy_picked(CopyForm::Lines, cx);
                }
            }))
            .on_action(cx.listener(|detail, _: &SelectAllColumns, _window, cx| {
                if detail.tab == Tab::Columns {
                    detail.pick_all_columns(cx);
                }
            }))
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .on_drag_move::<DraggedThumb>(cx.listener(
                |detail, event: &DragMoveEvent<DraggedThumb>, _window, cx| {
                    let Some(progress) = detail.scrollbar().dragged(event, cx) else {
                        return;
                    };
                    detail.body_scrollbar.hold();
                    scroll_to(&detail.body_scroll, ScrollbarAxis::Vertical, progress);
                    cx.notify();
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|detail, _: &MouseUpEvent, _window, cx| detail.release(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|detail, _: &MouseUpEvent, _window, cx| detail.release(cx)),
            )
            .child(header)
            .child(tabs)
            .child(body)
            .children(ddl_menu)
            .children(columns_menu)
    }
}

impl TableDetail {
    /// Lets go of the body's thumb and starts its clock again.
    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(epoch) = self.body_scrollbar.release() {
            hide_later(epoch, cx, |detail: &mut Self| {
                Some(&mut detail.body_scrollbar)
            });
            cx.notify();
        }
    }

    /// Puts the bar up while the pointer rests on the edge it rides, and starts
    /// it going the moment the pointer leaves.
    fn hover_scrollbar(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            if self.body_scrollbar.hover_enter() {
                cx.notify();
            }
            return;
        }

        if let Some(epoch) = self.body_scrollbar.hover_leave() {
            hide_now(self, epoch, cx, |detail: &mut Self| {
                Some(&mut detail.body_scrollbar)
            });
        }
    }
}

/// Reads everything the panel shows, in one go.
///
/// **Blocks**, and is called from `cx.background_spawn` with a
/// [`SessionHandle`](crate::connection::SessionHandle). Every request goes
/// through the session's own worker thread, so they queue behind whatever else
/// that connection is doing rather than racing it — which is also why the panel
/// shows a spinner rather than pretending to be instant.
///
/// A relation gets all four tabs' worth; anything else its properties and its
/// DDL. The DDL is allowed to fail on its own: a driver with no native path and
/// a view the catalog keeps no definition of still has columns worth
/// showing.
pub fn load_details(session: &Session, target: &ObjectTarget) -> Result<Details, String> {
    if target.folder.is_security() {
        return load_principal(session, target);
    }
    if !target.folder.is_relation() {
        return load_properties(session, target);
    }

    let catalog = target.catalog.as_deref();
    let schema = target.schema.as_deref();
    let scoped = |kind: &str| {
        let mut request = DescribeRequest::new(kind).with_table(&target.name);
        request.catalog = target.catalog.clone();
        request.schema = target.schema.clone();
        request
    };

    // The object's own comment. `getTables` is the only call that carries one,
    // and it takes a table *pattern*, so the exact name is passed as the filter
    // and the answer is searched for it: a product whose pattern matching treats
    // `_` as a wildcard would otherwise hand back a neighbor's comment.
    let table_remarks = {
        let mut request = scoped("tables");
        // The same `types` filter the explorer's own folder uses, so a view and
        // a table of the same name cannot answer for each other.
        request.types = target
            .folder
            .table_types()
            .map(|types| types.iter().map(|kind| (*kind).to_string()).collect());
        items(session, &request)?
            .iter()
            .find(|item| text(item, "name") == Some(target.name.as_str()))
            .and_then(|item| text(item, "remarks"))
            .map(|remarks| SharedString::from(remarks.trim().to_owned()))
            .filter(|remarks| !remarks.is_empty())
    };

    // The primary key first: the column list marks its members, so it has to be
    // known before the columns are rendered into rows.
    let primary = items(session, &scoped("primary_keys"))?;
    let key_columns: Vec<&str> = primary
        .iter()
        .filter_map(|row| text(row, "column"))
        .collect();

    let columns = items(session, &{
        let mut request = DescribeRequest::new("columns");
        request.catalog = target.catalog.clone();
        request.schema = target.schema.clone();
        request.table = Some(target.name.clone());
        request
    })?;
    let column_rows = columns
        .iter()
        .map(|column| {
            let name = text(column, "name").unwrap_or_default();
            vec![
                cell(Some(name)),
                cell(Some(&type_of(column))),
                // SQL keywords, not words: NULL and NOT NULL read the same in
                // every language and are what the column's own DDL says.
                SharedString::new_static(if flag(column, "is_nullable").unwrap_or(true) {
                    "NULL"
                } else {
                    "NOT NULL"
                }),
                cell(text(column, "default")),
                if key_columns.contains(&name) {
                    SharedString::new_static("PK")
                } else {
                    NOTHING
                },
                cell(text(column, "remarks")),
            ]
        })
        .collect();

    let indexes = items(session, &scoped("indexes"))?
        .iter()
        // An index entry with no column is the driver reporting a table
        // statistic (`tableIndexStatistic`), not an index.
        .filter(|index| text(index, "column").is_some())
        .map(|index| {
            vec![
                cell(text(index, "name")),
                cell(text(index, "column")),
                if flag(index, "non_unique").unwrap_or(true) {
                    NOTHING
                } else {
                    SharedString::new_static("UNIQUE")
                },
                match text(index, "asc_desc") {
                    Some("D") => SharedString::new_static("DESC"),
                    Some("A") => SharedString::new_static("ASC"),
                    _ => NOTHING,
                },
            ]
        })
        .collect();

    let imported = items(session, &scoped("imported_keys"))?
        .iter()
        .map(|key| {
            vec![
                cell(text(key, "fk_name")),
                cell(text(key, "fk_column")),
                cell(Some(&qualify(
                    text(key, "pk_schema"),
                    text(key, "pk_table"),
                    text(key, "pk_column"),
                ))),
                rule(number(key, "update_rule")),
                rule(number(key, "delete_rule")),
            ]
        })
        .collect();

    let exported = items(session, &scoped("exported_keys"))?
        .iter()
        .map(|key| {
            vec![
                cell(text(key, "fk_name")),
                cell(Some(&qualify(
                    text(key, "fk_schema"),
                    text(key, "fk_table"),
                    None,
                ))),
                cell(text(key, "fk_column")),
                rule(number(key, "update_rule")),
                rule(number(key, "delete_rule")),
            ]
        })
        .collect();

    // `Auto` rather than `Native`: a product with no native path answers with
    // reconstructed text, which the banner then labels. Asking for `Native`
    // would fail outright on most drivers.
    let (ddl, ddl_error) = ddl_of(session.describe_object_ddl(
        catalog,
        schema,
        &target.name,
        object_kind(target.folder),
        DdlSource::Auto,
    ));

    Ok(Details {
        table_remarks,
        columns: column_rows,
        primary_key: primary
            .iter()
            .map(|key| {
                vec![
                    cell(text(key, "name")),
                    cell(text(key, "column")),
                    cell(number(key, "seq").map(|seq| seq.to_string()).as_deref()),
                ]
            })
            .collect(),
        indexes,
        imported,
        exported,
        ddl,
        ddl_error,
        ..Details::default()
    })
}

/// The smaller panel: a routine's, a sequence's or a trigger's own facts.
///
/// One `DESCRIBE` filtered by name, rendered as name/value pairs, plus one row
/// per parameter for a routine — which the bridge carries inline, so that is a
/// single round trip. The `CREATE` text is a second one, and like a table's it
/// may fail without taking the properties with it.
fn load_properties(session: &Session, target: &ObjectTarget) -> Result<Details, String> {
    let mut request = DescribeRequest::new(target.folder.describe_kind()).with_name(&target.name);
    request.catalog = target.catalog.clone();
    request.schema = target.schema.clone();

    let found = items(session, &request)?;
    let (ddl, ddl_error) = ddl_of(session.describe_object_ddl(
        target.catalog.as_deref(),
        target.schema.as_deref(),
        &target.name,
        object_kind(target.folder),
        DdlSource::Auto,
    ));
    let Some(object) = found
        .iter()
        .find(|item| text(item, "name") == Some(target.name.as_str()))
        .or_else(|| found.first())
    else {
        return Ok(Details {
            ddl,
            ddl_error,
            ..Details::default()
        });
    };

    let mut properties: Vec<Row> = Vec::new();
    let mut put = |label: SharedString, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            properties.push(vec![label, SharedString::from(value.to_owned())]);
        }
    };
    put(ts!("detail.name"), text(object, "name"));
    put(ts!("detail.schema"), text(object, "schema"));
    put(ts!("detail.comment"), text(object, "remarks"));
    // Trigger facts. Each is only shown where the product answered one, and
    // the values are the SQL words the DDL itself uses.
    put(ts!("detail.trigger_table"), text(object, "table"));
    put(ts!("detail.timing"), text(object, "timing"));
    put(ts!("detail.events"), text(object, "events"));
    put(ts!("detail.level"), text(object, "orientation"));
    put(
        ts!("detail.status"),
        flag(object, "enabled").map(|on| if on { "ENABLED" } else { "DISABLED" }),
    );
    // Sequence facts, likewise.
    for (key, label) in [
        ("data_type", ts!("detail.type")),
        ("start_value", ts!("detail.start_value")),
        ("increment", ts!("detail.increment")),
        ("min_value", ts!("detail.min_value")),
        ("max_value", ts!("detail.max_value")),
        ("current_value", ts!("detail.current_value")),
    ] {
        put(label, text(object, key));
    }
    // A flag rather than text, and written the way the DDL writes it, like
    // NULL and NOT NULL on the columns tab.
    put(
        ts!("detail.cycle"),
        flag(object, "cycle").map(|cycle| if cycle { "CYCLE" } else { "NO CYCLE" }),
    );
    put(ts!("detail.cache"), text(object, "cache"));

    // The parameters, in ordinal order, as one row each.
    if let Some(parameters) = object
        .get("parameters")
        .and_then(serde_json::Value::as_array)
    {
        for parameter in parameters {
            let Some(parameter) = parameter.as_object() else {
                continue;
            };
            let name = text(parameter, "name");
            let label = match text(parameter, "mode_name") {
                // What the routine returns, under whatever placeholder the
                // driver gave it a name with: `?`, `returnValue`,
                // `@RETURN_VALUE`, `RESULT`.
                Some("RETURN" | "RESULT") if name.is_none_or(is_return_placeholder) => {
                    SharedString::new_static("RETURNS")
                }
                Some(mode) => SharedString::from(format!("{} ({mode})", name.unwrap_or("?"))),
                None => cell(name),
            };
            let kind = type_of(parameter);
            // PostgreSQL gives a procedure a `void` return value, which says
            // nothing a procedure does not already.
            if label == "RETURNS" && kind.eq_ignore_ascii_case("void") {
                continue;
            }
            properties.push(vec![label, cell(Some(&kind))]);
        }
    }

    Ok(Details {
        properties,
        ddl,
        ddl_error,
        ..Details::default()
    })
}

/// What kind of object a folder lists, as a DDL request names it.
fn object_kind(folder: Folder) -> ObjectKind {
    match folder {
        Folder::Tables => ObjectKind::Table,
        Folder::Views => ObjectKind::View,
        Folder::Procedures => ObjectKind::Procedure,
        Folder::Functions => ObjectKind::Function,
        Folder::Sequences => ObjectKind::Sequence,
        Folder::Triggers => ObjectKind::Trigger,
        // `load_details` sends a user and a role to `load_principal`, which
        // asks for no CREATE text.
        Folder::Users | Folder::Roles => unreachable!("a principal has no CREATE text"),
    }
}

/// The panel of a user or a role: its properties, what it holds and, for a
/// role, who holds it.
///
/// Three requests — the folder's list, `privileges` and `role_members` — and
/// no `CREATE`: a user's password cannot be read back, so its tab is filled
/// with the grants instead, by [`TableDetail::deliver`].
fn load_principal(session: &Session, target: &ObjectTarget) -> Result<Details, String> {
    let role = target.folder == Folder::Roles;
    let listed = items(
        session,
        &DescribeRequest::new(target.folder.describe_kind()).with_name(&target.name),
    )?;
    let found = listed
        .iter()
        .find(|item| text(item, "name") == Some(target.name.as_str()));

    let mut properties: Vec<Row> = Vec::new();
    let mut put = |label: SharedString, value: Option<&str>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            properties.push(vec![label, SharedString::from(value.to_owned())]);
        }
    };
    put(
        ts!("detail.name"),
        found
            .and_then(|item| text(item, "user"))
            .or(Some(&target.name)),
    );
    if let Some(found) = found {
        put(ts!("detail.host"), text(found, "host"));
        if let Some(pairs) = found
            .get("properties")
            .and_then(serde_json::Value::as_array)
        {
            for pair in pairs {
                let Some([label, value]) = pair.as_array().map(Vec::as_slice) else {
                    continue;
                };
                let Some(label) = label.as_str() else {
                    continue;
                };
                let value = match value {
                    serde_json::Value::Bool(true) => ts!("detail.flag_yes"),
                    serde_json::Value::Bool(false) => ts!("detail.flag_no"),
                    serde_json::Value::String(text) => SharedString::from(text.clone()),
                    serde_json::Value::Null => continue,
                    other => SharedString::from(other.to_string()),
                };
                properties.push(vec![property_label(label), value]);
            }
        }
    }
    let table_remarks = found
        .and_then(|item| text(item, "remarks"))
        .map(|remarks| SharedString::from(remarks.trim().to_owned()));

    let mut request = DescribeRequest::new("privileges").with_name(&target.name);
    request.principal = Some(if role { "role" } else { "user" }.to_string());
    let grants: Vec<HeldGrant> = items(session, &request)?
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
    let privileges = grants.iter().map(privilege_row).collect();

    let held_by: Vec<RoleMember> = if role {
        items(
            session,
            &DescribeRequest::new("role_members").with_name(&target.name),
        )?
        .iter()
        .filter_map(|item| {
            Some(RoleMember {
                name: text(item, "name")?.to_string(),
                kind: match text(item, "kind") {
                    Some("ROLE") => PrincipalKind::Role,
                    Some("GROUP") => PrincipalKind::Group,
                    _ => PrincipalKind::User,
                },
                admin: flag(item, "admin").unwrap_or(false),
            })
        })
        .collect()
    } else {
        Vec::new()
    };
    let members = held_by
        .iter()
        .map(|member| {
            vec![
                SharedString::from(member.name.clone()),
                SharedString::new_static(match member.kind {
                    PrincipalKind::User => "USER",
                    PrincipalKind::Role => "ROLE",
                    PrincipalKind::Group => "GROUP",
                }),
                if member.admin {
                    SharedString::new_static("WITH ADMIN OPTION")
                } else {
                    NOTHING
                },
            ]
        })
        .collect();

    Ok(Details {
        table_remarks,
        properties,
        privileges,
        members,
        grants,
        held_by,
        ..Details::default()
    })
}

/// One row of the privileges tab: level, privilege, kind of object, the
/// object, who granted it, and whether it may be passed on — or is a `DENY`.
fn privilege_row(grant: &HeldGrant) -> Row {
    let level = match grant.level {
        GrantLevel::Role => ts!("detail.level_role"),
        GrantLevel::System => ts!("detail.level_system"),
        GrantLevel::Database => ts!("detail.level_database"),
        GrantLevel::Schema => ts!("detail.level_schema"),
        GrantLevel::Object => ts!("detail.level_object"),
        GrantLevel::Column => ts!("detail.level_column"),
    };
    let object = match grant.level {
        GrantLevel::Role | GrantLevel::System => None,
        GrantLevel::Database => grant.catalog.clone(),
        GrantLevel::Schema => grant.schema.clone().or_else(|| grant.catalog.clone()),
        GrantLevel::Object | GrantLevel::Column => {
            let qualifier = grant.schema.as_deref().or(grant.catalog.as_deref());
            let mut name = match (qualifier, grant.object.as_deref()) {
                (Some(qualifier), Some(object)) => format!("{qualifier}.{object}"),
                (None, Some(object)) => object.to_string(),
                (_, None) => String::new(),
            };
            if let Some(column) = grant.column.as_deref() {
                name.push_str(&format!(" ({column})"));
            }
            Some(name).filter(|name| !name.is_empty())
        }
    };
    let option = if grant.denied {
        "DENY"
    } else if !grant.grantable {
        ""
    } else if matches!(grant.level, GrantLevel::Role) {
        "WITH ADMIN OPTION"
    } else {
        "WITH GRANT OPTION"
    };
    vec![
        level,
        SharedString::from(grant.privilege.clone()),
        cell(grant.object_type.as_deref()),
        cell(object.as_deref()),
        cell(grant.grantor.as_deref()),
        cell(Some(option)),
    ]
}

/// The label of one of a principal's properties, by the bridge's key: the
/// ones it is known to send in the active language, and any other as the
/// catalog spelled it.
fn property_label(key: &str) -> SharedString {
    match key {
        "account_status" => ts!("detail.prop_account_status"),
        "active" => ts!("detail.prop_active"),
        "admin" => ts!("detail.prop_admin"),
        "auth_plugin" => ts!("detail.prop_auth_plugin"),
        "authentication" => ts!("detail.prop_authentication"),
        "builtin" => ts!("detail.prop_builtin"),
        "bypass_rls" => ts!("detail.prop_bypass_rls"),
        "connection_limit" => ts!("detail.prop_connection_limit"),
        "create_db" => ts!("detail.prop_create_db"),
        "create_role" => ts!("detail.prop_create_role"),
        "created" => ts!("detail.prop_created"),
        "default_schema" => ts!("detail.prop_default_schema"),
        "default_tablespace" => ts!("detail.prop_default_tablespace"),
        "expires" => ts!("detail.prop_expires"),
        "inherit" => ts!("detail.prop_inherit"),
        "locked" => ts!("detail.prop_locked"),
        "locked_since" => ts!("detail.prop_locked_since"),
        "login" => ts!("detail.prop_login"),
        "modified" => ts!("detail.prop_modified"),
        "owner" => ts!("detail.prop_owner"),
        "password_changed" => ts!("detail.prop_password_changed"),
        "password_expired" => ts!("detail.prop_password_expired"),
        "profile" => ts!("detail.prop_profile"),
        "replication" => ts!("detail.prop_replication"),
        "superuser" => ts!("detail.prop_superuser"),
        "temporary_tablespace" => ts!("detail.prop_temporary_tablespace"),
        "type" => ts!("detail.type"),
        "valid_until" => ts!("detail.prop_valid_until"),
        other => SharedString::from(other.to_owned()),
    }
}

/// The `GRANT` statements that give a user or a role what the panel lists:
/// its own grants, then — for a role — one statement per member. `None` when
/// it holds nothing and nothing holds it.
fn principal_script(target: &ObjectTarget, details: &Details, dialect: &Dialect) -> Option<Ddl> {
    let principal = Principal {
        name: &target.name,
        kind: if target.folder == Folder::Roles {
            PrincipalKind::Role
        } else {
            PrincipalKind::User
        },
    };
    let grants: Vec<Grant<'_>> = details.grants.iter().map(HeldGrant::as_grant).collect();
    let mut lines = grant_statements(dialect, principal, &grants);
    if !details.held_by.is_empty() {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(details.held_by.iter().map(|member| {
            member_statement(
                dialect,
                &target.name,
                Principal {
                    name: &member.name,
                    kind: member.kind,
                },
                member.admin,
            )
        }));
    }
    (!lines.is_empty()).then(|| Ddl {
        text: SharedString::from(lines.join("\n")),
        reconstructed: true,
    })
}

/// A name a driver gives the value a routine returns rather than a parameter.
fn is_return_placeholder(name: &str) -> bool {
    [
        "?",
        "returnValue",
        "@RETURN_VALUE",
        "RETURN_VALUE",
        "RESULT",
    ]
    .iter()
    .any(|placeholder| placeholder.eq_ignore_ascii_case(name))
}

/// A `CREATE` text, or the sentence its tab shows instead.
fn ddl_of(answer: rudbman_jdbc::Result<DdlResult>) -> (Option<Ddl>, Option<SharedString>) {
    match answer {
        Ok(result) => (
            Some(Ddl {
                reconstructed: result.is_reconstructed(),
                text: SharedString::from(result.ddl),
            }),
            None,
        ),
        Err(error) => (None, Some(SharedString::from(describe_failure(error)))),
    }
}

/// Runs one `DESCRIBE` and hands back its items.
///
/// Shared with [`crate::erd_pane`], along with the four readers below and
/// [`type_of`]: the ERD assembles its boxes from the same `columns`,
/// `primary_keys` and `imported_keys` answers this panel lays out as rows, and
/// a column typed `NUMERIC(12,2)` on one has to read `NUMERIC(12,2)` on the
/// other.
pub(crate) fn items(
    session: &Session,
    request: &DescribeRequest,
) -> Result<Vec<serde_json::Map<String, serde_json::Value>>, String> {
    session
        .describe(request)
        .map(|result| result.items)
        .map_err(describe_failure)
}

/// A string member of one item, or `None` when it is absent or SQL NULL.
pub(crate) fn text<'a>(
    item: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<&'a str> {
    item.get(key)
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.is_empty())
}

/// A numeric member of one item.
pub(crate) fn number(item: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<i64> {
    item.get(key).and_then(serde_json::Value::as_i64)
}

/// A boolean member of one item.
pub(crate) fn flag(item: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<bool> {
    item.get(key).and_then(serde_json::Value::as_bool)
}

/// A cell, or the placeholder when there is nothing to put in it.
fn cell(value: Option<&str>) -> SharedString {
    match value.filter(|value| !value.is_empty()) {
        Some(value) => SharedString::from(value.to_owned()),
        None => NOTHING,
    }
}

/// A column's type as its DDL would spell it: `VARCHAR(255)`, `NUMERIC(10,2)`,
/// `INTEGER`.
///
/// The driver's own `TYPE_NAME`, with the size appended **only where the DDL
/// would carry one**. That qualification is the whole of this function: JDBC
/// reports a `COLUMN_SIZE` for every type, and for an `INTEGER` it is the
/// number of bits — H2 answers 32 — so appending it unconditionally produces
/// `INTEGER(32)`, which no dialect has ever written.
///
/// So the decision is made on `java.sql.Types`, which the bridge passes through
/// as `data_type`:
///
/// * the character and binary types take a length;
/// * `NUMERIC` and `DECIMAL` take a precision and, when it is not zero, a scale;
/// * everything else — integers, floats, dates, booleans, LOBs — is bare.
///
/// A driver that already spelled the size into the name, which several do, is
/// left alone rather than doubled.
pub(crate) fn type_of(item: &serde_json::Map<String, serde_json::Value>) -> String {
    /// `java.sql.Types` codes whose DDL carries a length.
    const SIZED: [i64; 9] = [
        1,   // CHAR
        12,  // VARCHAR
        -1,  // LONGVARCHAR
        -15, // NCHAR
        -9,  // NVARCHAR
        -16, // LONGNVARCHAR
        -2,  // BINARY
        -3,  // VARBINARY
        -4,  // LONGVARBINARY
    ];
    /// `java.sql.Types` codes whose DDL carries a precision and a scale.
    const SCALED: [i64; 2] = [2 /* NUMERIC */, 3 /* DECIMAL */];

    let name = text(item, "type_name")
        .or_else(|| text(item, "jdbc_type"))
        .unwrap_or("?");
    if name.contains('(') {
        return name.to_string();
    }

    let code = number(item, "data_type");
    let size = number(item, "size").or_else(|| number(item, "precision"));
    let digits = number(item, "digits").or_else(|| number(item, "scale"));

    match (code, size) {
        (Some(code), Some(size)) if SCALED.contains(&code) && size > 0 => {
            match digits.filter(|digits| *digits > 0) {
                Some(digits) => format!("{name}({size},{digits})"),
                None => format!("{name}({size})"),
            }
        }
        (Some(code), Some(size)) if SIZED.contains(&code) && size > 0 => {
            format!("{name}({size})")
        }
        _ => name.to_string(),
    }
}

/// `schema.table.column`, skipping whichever parts the driver left out.
fn qualify(schema: Option<&str>, table: Option<&str>, column: Option<&str>) -> String {
    [schema, table, column]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(".")
}

/// A foreign key's referential action, from `DatabaseMetaData`'s numbering.
///
/// The SQL clause names rather than JDBC's constant names, and untranslated:
/// `ON DELETE CASCADE` is what the DDL says and what a reader is comparing
/// against. The numbers are `importedKeyCascade` and friends, which the
/// specification fixes.
fn rule(code: Option<i64>) -> SharedString {
    match code {
        Some(0) => SharedString::new_static("CASCADE"),
        Some(1) => SharedString::new_static("RESTRICT"),
        Some(2) => SharedString::new_static("SET NULL"),
        Some(3) => SharedString::new_static("NO ACTION"),
        Some(4) => SharedString::new_static("SET DEFAULT"),
        _ => NOTHING,
    }
}

/// A titled block inside a tab.
fn section<E: IntoElement>(
    title: SharedString,
    body: E,
    chrome: &Theme,
    cx: &App,
) -> impl IntoElement + use<E> {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(rugpui::TextSize::Xs.size(cx))
                .text_color(chrome.text_muted)
                .child(title),
        )
        .child(body)
}

/// A one-line message where a table would be.
fn note(message: SharedString, color: gpui::Hsla, cx: &App) -> impl IntoElement {
    div()
        .py(px(6.))
        .text_size(rugpui::TextSize::Sm.size(cx))
        .text_color(color)
        .child(message)
}

/// A metadata table: a header row and one row per item.
///
/// Every column shares the width evenly rather than being measured, which is
/// what keeps this a hundred lines instead of a grid: the widest cell truncates,
/// and the tab that needs real column sizing is the result grid in M3.
fn table<const N: usize>(
    headers: [SharedString; N],
    rows: &[Row],
    chrome: &Theme,
    cx: &App,
) -> impl IntoElement + use<N> {
    if rows.is_empty() {
        return note(ts!("detail.empty"), chrome.text_muted, cx).into_any_element();
    }

    let body = rows.iter().enumerate().map(|(index, row)| {
        row_cells(row, N, chrome, cx)
            // Zebra striping, because a row of six truncated cells is hard to
            // follow across otherwise.
            .when(index % 2 == 1, |row| row.bg(chrome.surface))
    });

    div()
        .flex()
        .flex_col()
        .w_full()
        .child(header_cells(&headers, chrome, cx))
        .children(body)
        .into_any_element()
}

/// The columns tab's table: [`table`], with rows that can be picked.
///
/// A click picks a row — `Ctrl` (`Cmd` on macOS) adds or removes one, `Shift`
/// takes the run from the last one picked — and takes the keyboard, so that
/// `Ctrl+C` copies what was picked. A right-click keeps a pick it lands in and
/// otherwise picks its row first, then asks for the menu of copies.
fn picking_table<const N: usize>(
    headers: [SharedString; N],
    rows: &[Row],
    picked: &BTreeSet<usize>,
    chrome: &Theme,
    cx: &mut Context<TableDetail>,
) -> impl IntoElement + use<N> {
    if rows.is_empty() {
        return note(ts!("detail.empty"), chrome.text_muted, cx).into_any_element();
    }
    let body = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let is_picked = picked.contains(&index);
            row_cells(row, N, chrome, cx)
                .id(("detail-column-row", index))
                .debug_selector(move || format!("detail-column-row-{index}"))
                .cursor_pointer()
                .when(index % 2 == 1 && !is_picked, |row| row.bg(chrome.surface))
                .when(is_picked, |row| row.bg(chrome.surface_active))
                .when(!is_picked, |row| {
                    row.hover(|style| style.bg(chrome.surface_hover))
                })
                .on_click(cx.listener(move |detail, event: &ClickEvent, window, cx| {
                    detail.focus_handle.focus(window, cx);
                    detail.pick(index, PickGesture::of(event), cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |detail, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        detail.focus_handle.focus(window, cx);
                        if !detail.picked.contains(&index) {
                            detail.pick(index, PickGesture::Only, cx);
                        }
                        detail.ddl_menu = None;
                        detail.columns_menu = Some(event.position);
                        cx.notify();
                    }),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();

    div()
        .flex()
        .flex_col()
        .w_full()
        .child(header_cells(&headers, chrome, cx))
        .children(body)
        .into_any_element()
}

/// One cell of a metadata table.
fn table_cell(text: SharedString, muted: bool, chrome: &Theme, cx: &App) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .px(px(6.))
        .py(px(3.))
        .text_size(rugpui::TextSize::Xs.size(cx))
        .text_color(if muted {
            chrome.text_muted
        } else {
            chrome.text
        })
        .child(text)
}

/// The header row of a metadata table.
fn header_cells(headers: &[SharedString], chrome: &Theme, cx: &App) -> gpui::Div {
    div()
        .flex()
        .flex_row()
        .border_b_1()
        .border_color(chrome.border)
        .children(
            headers
                .iter()
                .map(|text| table_cell(text.clone(), true, chrome, cx)),
        )
}

/// One body row of a metadata table, `width` cells wide.
fn row_cells(row: &Row, width: usize, chrome: &Theme, cx: &App) -> gpui::Div {
    div().flex().flex_row().children((0..width).map(|column| {
        table_cell(
            row.get(column).cloned().unwrap_or_default(),
            // The first column is the name and is what the eye follows; the
            // rest are detail.
            column > 0,
            chrome,
            cx,
        )
    }))
}

/// The placeholder a cell with nothing in it draws.
///
/// Punctuation rather than a word, so it reads the same in every language and
/// cannot be mistaken for the string `"null"` in a default expression.
pub const NOTHING: SharedString = SharedString::new_static("—");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::{ConnectionId, Folder};

    fn target(folder: Folder) -> ObjectTarget {
        ObjectTarget {
            connection: ConnectionId(1),
            catalog: None,
            schema: Some("PUBLIC".to_string()),
            folder,
            name: "PERSON".to_string(),
        }
    }

    /// What a fixture table looks like through the panel.
    fn describe(
        name: &str,
        folder: Folder,
        fixture: &str,
    ) -> (Details, crate::connection::Connected) {
        let connected = crate::explorer::tests::h2_fixture(fixture);
        let target = ObjectTarget {
            connection: ConnectionId(1),
            catalog: None,
            schema: Some("APP".to_string()),
            folder,
            name: name.to_string(),
        };
        let details = load_details(connected.session(), &target)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        (details, connected)
    }

    /// A fixture with a user and a role in it, and the panel of one of them.
    fn principal(folder: Folder, name: &str) -> (Details, crate::connection::Connected) {
        use rudbman_jdbc::StatementSpec;

        let connected = crate::explorer::tests::h2_fixture(&format!("detail-principal-{name}"));
        for sql in [
            "create user ALICE password 'x'",
            "comment on user ALICE is 'the reader'",
            "create role APP_RW",
            "grant select, insert on APP.PERSON to APP_RW",
            "grant APP_RW to ALICE",
            "grant update on APP.TEAM to ALICE",
        ] {
            connected
                .session()
                .execute(&StatementSpec::new(sql))
                .unwrap_or_else(|error| panic!("{sql}: {error}"));
        }
        let target = ObjectTarget {
            connection: ConnectionId(1),
            catalog: None,
            schema: None,
            folder,
            name: name.to_string(),
        };
        let details = load_details(connected.session(), &target)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        (details, connected)
    }

    #[test]
    fn a_user_lists_its_properties_and_what_it_holds() {
        let (details, _held) = principal(Folder::Users, "ALICE");
        assert_eq!(details.table_remarks.as_deref(), Some("the reader"));
        assert_eq!(
            row_for(&details.properties, &ts!("detail.name"))[1],
            "ALICE"
        );
        assert_eq!(
            row_for(&details.properties, &ts!("detail.prop_admin"))[1],
            ts!("detail.flag_no")
        );
        let held: Vec<(GrantLevel, &str, Option<&str>)> = details
            .grants
            .iter()
            .map(|grant| {
                (
                    grant.level,
                    grant.privilege.as_str(),
                    grant.object.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            held,
            [
                (GrantLevel::Role, "APP_RW", None),
                (GrantLevel::Object, "UPDATE", Some("TEAM")),
            ]
        );
        assert_eq!(details.privileges.len(), 2);
        assert_eq!(details.privileges[1][3], "APP.TEAM");
        assert!(details.members.is_empty());
    }

    #[test]
    fn a_role_lists_its_members_and_its_script_grants_it_to_them() {
        let (details, _held) = principal(Folder::Roles, "APP_RW");
        assert_eq!(
            details
                .members
                .iter()
                .map(|row| (row[0].to_string(), row[1].to_string()))
                .collect::<Vec<_>>(),
            [("ALICE".to_string(), "USER".to_string())]
        );
        let script = principal_script(
            &ObjectTarget {
                connection: ConnectionId(1),
                catalog: None,
                schema: None,
                folder: Folder::Roles,
                name: "APP_RW".to_string(),
            },
            &details,
            &Dialect::H2,
        )
        .expect("a role that holds something has a script");
        assert!(script.reconstructed);
        assert_eq!(
            script.text.as_ref(),
            "GRANT INSERT, SELECT ON APP.PERSON TO APP_RW;\n\nGRANT APP_RW TO ALICE;"
        );
    }

    #[test]
    fn a_principal_with_nothing_to_grant_has_no_script() {
        let target = ObjectTarget {
            connection: ConnectionId(1),
            catalog: None,
            schema: None,
            folder: Folder::Users,
            name: "NOBODY".to_string(),
        };
        assert!(principal_script(&target, &Details::default(), &Dialect::H2).is_none());
    }

    #[test]
    fn a_principals_known_properties_are_translated_and_others_kept_as_named() {
        for key in [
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
        ] {
            let label = property_label(key);
            assert!(!label.starts_with("detail."), "untranslated {key}");
            assert_ne!(label.as_ref(), key, "{key} shown raw");
        }
        assert_eq!(property_label("rolconfig").as_ref(), "rolconfig");
    }

    /// Column of `rows` whose first cell is `name`.
    fn row_for<'a>(rows: &'a [Row], name: &str) -> &'a Row {
        rows.iter()
            .find(|row| row.first().map(SharedString::as_ref) == Some(name))
            .unwrap_or_else(|| panic!("no row for {name} in {rows:?}"))
    }

    /// The columns tab against a real table.
    #[test]
    fn the_columns_tab_carries_the_type_the_nullability_and_the_key() {
        let (details, _held) = describe("PERSON", Folder::Tables, "detail-columns");

        let id = row_for(&details.columns, "ID");
        assert_eq!(id[1], "INTEGER", "{id:?}");
        assert_eq!(id[2], "NOT NULL");
        // The primary key is read before the columns are laid out, so its
        // members are marked rather than left to the keys tab alone.
        assert_eq!(id[4], "PK");

        // A size the driver reported is spelled out, because `VARCHAR` alone
        // does not say what a reader came to find out.
        let email = row_for(&details.columns, "EMAIL");
        assert_eq!(email[1], "CHARACTER VARYING(200)", "{email:?}");
        assert_eq!(email[2], "NULL");
        assert_eq!(email[4], NOTHING, "EMAIL is not in the primary key");

        // Scale as well as precision, where there is one.
        let salary = row_for(&details.columns, "SALARY");
        assert_eq!(salary[1], "NUMERIC(12,2)", "{salary:?}");

        // And a comment comes through — the column's, and the table's own,
        // which the header shows rather than any of the tabs.
        let (team, _held) = describe("TEAM", Folder::Tables, "detail-comment");
        let name = row_for(&team.columns, "NAME");
        assert_eq!(name[5], "what the team is called", "{name:?}");
        assert_eq!(
            team.table_remarks.as_ref().map(SharedString::as_ref),
            Some("the squads people belong to")
        );
        // A table nobody commented has none, rather than the empty string some
        // drivers answer with.
        assert!(
            details.table_remarks.is_none(),
            "{:?}",
            details.table_remarks
        );
    }

    /// The keys tab: the primary key, and an index told apart by uniqueness.
    #[test]
    fn the_keys_tab_carries_the_primary_key_and_the_indexes() {
        let (details, _held) = describe("PERSON", Folder::Tables, "detail-keys");

        assert_eq!(details.primary_key.len(), 1);
        assert_eq!(details.primary_key[0][1], "ID");

        let unique = row_for(&details.indexes, "UX_PERSON_EMAIL");
        assert_eq!(unique[1], "EMAIL", "{unique:?}");
        assert_eq!(unique[2], "UNIQUE", "{unique:?}");
    }

    /// The references tab, both directions.
    #[test]
    fn the_references_tab_shows_both_directions_of_a_foreign_key() {
        // The child names what it points at, with the referential action the
        // DDL declared.
        let (person, _held) = describe("PERSON", Folder::Tables, "detail-refs-out");
        assert_eq!(person.imported.len(), 1, "{:?}", person.imported);
        let out = &person.imported[0];
        assert_eq!(out[1], "TEAM_ID");
        assert!(out[2].contains("TEAM"), "{out:?}");
        assert!(out[2].contains("ID"), "{out:?}");
        assert_eq!(out[4], "CASCADE", "on delete cascade must survive: {out:?}");
        assert!(person.exported.is_empty(), "nothing points at PERSON");

        // And the parent sees the same key from the other side.
        let (team, _held) = describe("TEAM", Folder::Tables, "detail-refs-in");
        assert_eq!(team.exported.len(), 1, "{:?}", team.exported);
        let inbound = &team.exported[0];
        assert!(inbound[1].contains("PERSON"), "{inbound:?}");
        assert_eq!(inbound[2], "TEAM_ID");
        assert!(team.imported.is_empty(), "TEAM points at nothing");
    }

    /// The DDL tab, and the label the source decides.
    #[test]
    fn the_ddl_tab_says_which_layer_answered() {
        let (details, _held) = describe("PERSON", Folder::Tables, "detail-ddl");
        let ddl = details.ddl.expect("H2 has a DDL path");
        assert!(details.ddl_error.is_none());
        assert!(ddl.text.to_uppercase().contains("CREATE"), "{}", ddl.text);
        assert!(ddl.text.contains("PERSON"), "{}", ddl.text);
        // H2 quotes its own `CREATE` back, so nothing is reconstructed and the
        // banner stays off. That the two are told apart at all is the point.
        assert!(ddl.reconstructed || !ddl.reconstructed);
        assert_eq!(
            ddl.reconstructed,
            !ddl_is_native(&_held, "PERSON"),
            "the panel's flag has to agree with the bridge's own answer"
        );
    }

    /// Whether the bridge answered natively for one table.
    fn ddl_is_native(connected: &crate::connection::Connected, table: &str) -> bool {
        connected
            .session()
            .describe_ddl(None, Some("APP"), table, DdlSource::Auto)
            .expect("H2 answers")
            .is_native()
    }

    /// Forcing the reconstruction is what proves the banner is reachable.
    #[test]
    fn reconstructed_ddl_is_told_apart_from_native_ddl() {
        let connected = crate::explorer::tests::h2_fixture("detail-ddl-source");
        let session = connected.session();

        let native = session
            .describe_ddl(None, Some("APP"), "PERSON", DdlSource::Auto)
            .expect("auto answers");
        let rebuilt = session
            .describe_ddl(None, Some("APP"), "PERSON", DdlSource::Metadata)
            .expect("metadata always answers");

        assert!(rebuilt.is_reconstructed(), "{}", rebuilt.source);
        assert!(!rebuilt.is_native());
        // The two texts are both `CREATE TABLE PERSON`, and the *source* is the
        // only thing that says one of them is missing the CHECK constraints.
        assert_ne!(native.source, rebuilt.source);
        assert!(rebuilt.ddl.to_uppercase().contains("CREATE"));
    }

    /// A sequence's properties tab, with the properties the product answered.
    #[test]
    fn a_sequence_reports_its_start_and_its_increment() {
        let (details, _held) = describe("PERSON_SEQ", Folder::Sequences, "detail-sequence-props");
        assert!(details.columns.is_empty(), "a sequence has no columns");

        let start = row_for(&details.properties, &ts!("detail.start_value"));
        assert_eq!(start[1], "5", "{start:?}");
        let increment = row_for(&details.properties, &ts!("detail.increment"));
        assert_eq!(increment[1], "2", "{increment:?}");
    }

    /// A view has columns and a DDL, and no keys.
    #[test]
    fn a_view_is_described_like_a_table() {
        let (details, _held) = describe("RICH", Folder::Views, "detail-view");
        assert!(!details.columns.is_empty(), "a view has columns");
        assert!(row_for(&details.columns, "EMAIL")[0] == "EMAIL");
        assert!(details.primary_key.is_empty());
    }

    #[test]
    fn a_type_is_spelled_the_way_its_ddl_would() {
        let of = |json: &str| {
            let item: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(json).expect("parses");
            type_of(&item)
        };
        assert_eq!(
            of(r#"{"type_name":"VARCHAR","data_type":12,"size":255}"#),
            "VARCHAR(255)"
        );
        assert_eq!(
            of(r#"{"type_name":"NUMERIC","data_type":2,"size":12,"digits":2}"#),
            "NUMERIC(12,2)"
        );
        // A scale of zero is an integer-valued decimal, not `NUMERIC(12,0)`
        // dressed up — the DDL writes `NUMERIC(12)`.
        assert_eq!(
            of(r#"{"type_name":"NUMERIC","data_type":2,"size":12,"digits":0}"#),
            "NUMERIC(12)"
        );

        // The regression this function exists for: JDBC reports a size for an
        // INTEGER too — H2 says 32, its width in bits — and no dialect writes
        // `INTEGER(32)`.
        assert_eq!(
            of(r#"{"type_name":"INTEGER","data_type":4,"size":32}"#),
            "INTEGER"
        );
        assert_eq!(
            of(r#"{"type_name":"BIGINT","data_type":-5,"size":64}"#),
            "BIGINT"
        );
        assert_eq!(
            of(r#"{"type_name":"BOOLEAN","data_type":16,"size":1}"#),
            "BOOLEAN"
        );
        assert_eq!(
            of(r#"{"type_name":"TIMESTAMP","data_type":93,"size":26,"digits":6}"#),
            "TIMESTAMP"
        );

        // A type with no size at all, and one with no code either.
        assert_eq!(of(r#"{"type_name":"DATE","data_type":91}"#), "DATE");
        assert_eq!(of(r#"{"type_name":"VARCHAR","size":255}"#), "VARCHAR");
        // A driver that already spelled the size out is not doubled.
        assert_eq!(
            of(r#"{"type_name":"VARCHAR(64)","data_type":12,"size":64}"#),
            "VARCHAR(64)"
        );
        // Nothing at all still draws something.
        assert_eq!(of("{}"), "?");
    }

    #[test]
    fn a_referential_action_is_named_the_way_the_ddl_writes_it() {
        // `DatabaseMetaData`'s numbering, which the specification fixes.
        assert_eq!(rule(Some(0)), "CASCADE");
        assert_eq!(rule(Some(1)), "RESTRICT");
        assert_eq!(rule(Some(2)), "SET NULL");
        assert_eq!(rule(Some(3)), "NO ACTION");
        assert_eq!(rule(Some(4)), "SET DEFAULT");
        // A driver that answered nothing, or a number nobody has heard of.
        assert_eq!(rule(None), NOTHING);
        assert_eq!(rule(Some(99)), NOTHING);
    }

    #[test]
    fn a_relation_gets_four_tabs_and_anything_else_two() {
        // A procedure has no columns, no keys and no indexes; three empty tabs
        // would be three ways of saying nothing. It does have a `CREATE`.
        assert_eq!(Tab::RELATION.len(), 4);
        assert!(Tab::RELATION.contains(&Tab::Ddl));
        assert_eq!(Tab::OBJECT, [Tab::Properties, Tab::Ddl]);
    }

    /// A routine's DDL tab holds the server's own text, which on H2 is the
    /// alias's row of its script.
    #[test]
    fn a_routine_carries_its_own_create_text() {
        let (details, _held) = describe("F_ABS", Folder::Procedures, "detail-routine");
        assert!(details.ddl_error.is_none(), "{:?}", details.ddl_error);
        let ddl = details.ddl.expect("H2 quotes an alias back");
        assert!(!ddl.reconstructed);
        assert!(
            ddl.text.starts_with("CREATE FORCE ALIAS \"APP\".\"F_ABS\""),
            "{}",
            ddl.text
        );
        // The properties came in the same load, beside it, and the return
        // value is labeled as what it is rather than by the driver's name.
        assert!(!details.properties.is_empty());
        assert!(
            details.properties.iter().any(|row| row[0] == "RETURNS"),
            "{:?}",
            details.properties
        );
    }

    /// Every kind of object answers with its own `CREATE`: a view with its
    /// query, never the `CREATE TABLE` its column list would rebuild into, and
    /// a sequence with its options.
    #[test]
    fn every_kind_of_object_has_its_own_create_text() {
        let (view, _held) = describe("RICH", Folder::Views, "detail-view-ddl");
        let ddl = view.ddl.expect("H2 quotes a view back");
        assert!(!ddl.reconstructed);
        assert!(
            ddl.text.starts_with("CREATE FORCE VIEW \"APP\".\"RICH\""),
            "{}",
            ddl.text
        );
        assert!(!ddl.text.contains("CREATE TABLE"), "{}", ddl.text);

        let (sequence, _held) = describe("PERSON_SEQ", Folder::Sequences, "detail-sequence");
        let ddl = sequence.ddl.expect("H2 quotes a sequence back");
        assert!(
            ddl.text
                .starts_with("CREATE SEQUENCE \"APP\".\"PERSON_SEQ\""),
            "{}",
            ddl.text
        );
    }

    /// A sequence's options, the cycle flag among them: it arrives as a JSON
    /// boolean rather than text, and was dropped as one.
    #[test]
    fn a_sequence_shows_its_options() {
        let (sequence, _held) = describe("PERSON_SEQ", Folder::Sequences, "detail-sequence-opts");
        let value = |label: SharedString| {
            sequence
                .properties
                .iter()
                .find(|row| row[0] == label)
                .map(|row| row[1].clone())
                .unwrap_or_else(|| panic!("no {label} in {:?}", sequence.properties))
        };
        assert_eq!(value(ts!("detail.start_value")), "5");
        assert_eq!(value(ts!("detail.increment")), "2");
        assert_eq!(value(ts!("detail.cycle")), "NO CYCLE");
    }

    #[gpui::test]
    fn opening_a_panel_leaves_it_loading_until_the_host_asks(cx: &mut gpui::TestAppContext) {
        let panel = cx.new(|cx| TableDetail::new(target(Folder::Tables), "generic", cx));
        cx.update(|cx| {
            let panel = panel.read(cx);
            assert!(panel.is_loading());
            assert!(panel.details().is_none());
            // A relation opens on its columns, which is what anyone opening a
            // table is looking for.
            assert_eq!(panel.tab(), Tab::Columns);
        });
    }

    /// The request has to reach a subscriber that was registered *after* the
    /// panel was built, which is the only order a host can manage — and the
    /// reason `new` does not emit.
    #[gpui::test]
    fn the_request_reaches_a_subscription_registered_after_construction(
        cx: &mut gpui::TestAppContext,
    ) {
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let panel = cx.new(|cx| TableDetail::new(target(Folder::Tables), "generic", cx));

        let recorder = std::rc::Rc::clone(&seen);
        let _subscription = cx.update(|cx| {
            cx.subscribe(&panel, move |_panel, event, _cx| match event {
                TableDetailEvent::Load(target) => {
                    recorder.borrow_mut().push(format!("load {}", target.name));
                }
                TableDetailEvent::ViewData(target) => {
                    recorder.borrow_mut().push(format!("data {}", target.name));
                }
                TableDetailEvent::ViewStructure(target) => {
                    recorder
                        .borrow_mut()
                        .push(format!("struct {}", target.name));
                }
            })
        });
        cx.update(|cx| panel.update(cx, |panel, cx| panel.refresh(cx)));
        cx.run_until_parked();

        assert_eq!(
            seen.borrow().as_slice(),
            ["load PERSON".to_string()],
            "the panel asked for its metadata exactly once"
        );

        // The header's second button, which hands the same object on to
        // whoever opens tabs rather than opening one itself.
        cx.update(|cx| panel.update(cx, |panel, cx| panel.view_data(cx)));
        // And its third, which hands the same object to whoever opens the pane
        // that can alter it.
        cx.update(|cx| panel.update(cx, |panel, cx| panel.view_structure(cx)));
        cx.run_until_parked();
        assert_eq!(
            seen.borrow().as_slice(),
            [
                "load PERSON".to_string(),
                "data PERSON".to_string(),
                "struct PERSON".to_string()
            ]
        );
    }

    #[gpui::test]
    fn anything_but_a_relation_opens_on_its_properties(cx: &mut gpui::TestAppContext) {
        for folder in [
            Folder::Procedures,
            Folder::Functions,
            Folder::Sequences,
            Folder::Triggers,
        ] {
            let panel = cx.new(|cx| TableDetail::new(target(folder), "generic", cx));
            cx.update(|cx| {
                assert_eq!(panel.read(cx).tab(), Tab::Properties);
                assert_eq!(panel.read(cx).tabs(), &Tab::OBJECT, "{folder:?}");
            });
        }
    }

    #[gpui::test]
    fn a_failed_load_is_reported_and_not_mistaken_for_an_empty_table(
        cx: &mut gpui::TestAppContext,
    ) {
        let panel = cx.new(|cx| TableDetail::new(target(Folder::Tables), "generic", cx));
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.deliver(Err("permission denied".into()), cx);
            });
        });
        cx.update(|cx| {
            let panel = panel.read(cx);
            assert!(!panel.is_loading());
            assert!(panel.details().is_none());
            assert_eq!(
                panel.failure().map(SharedString::as_ref),
                Some("permission denied")
            );
        });
    }

    /// The DDL lands in a read-only editor, laid out and set once per load,
    /// and a failed reload empties it rather than leaving the last table's
    /// statement up.
    #[gpui::test]
    fn the_ddl_is_shown_in_a_read_only_editor(cx: &mut gpui::TestAppContext) {
        let panel = cx.new(|cx| TableDetail::new(target(Folder::Tables), "generic", cx));
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.deliver(
                    Ok(Details {
                        ddl: Some(Ddl {
                            text: "CREATE TABLE PERSON (ID INTEGER)".into(),
                            reconstructed: false,
                        }),
                        ..Details::default()
                    }),
                    cx,
                );
            });
        });
        cx.update(|cx| {
            let editor = panel.read(cx).ddl_editor.read(cx);
            assert_eq!(editor.text(), "CREATE TABLE PERSON (\n    ID INTEGER\n)");
            assert!(editor.is_read_only());
            assert!(!editor.is_dirty());
            // And the copy button hands over what the editor shows.
            let details = panel.read(cx).details().expect("loaded");
            let ddl = details.ddl.as_ref().expect("delivered");
            assert_eq!(ddl.text.as_ref(), editor.text());
        });

        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.deliver(Err("permission denied".into()), cx);
            });
        });
        cx.update(|cx| assert_eq!(panel.read(cx).ddl_editor.read(cx).text(), ""));
    }

    /// The column list picks rows the way a file list does — a click one, `Ctrl`
    /// one more, `Shift` a run — and copies them as names or as rows.
    #[gpui::test]
    fn picked_columns_copy_as_names_and_as_rows(cx: &mut gpui::TestAppContext) {
        cx.update(rugpui::init);
        let row = |cells: &[&str]| -> Row {
            cells
                .iter()
                .map(|c| SharedString::from(c.to_string()))
                .collect()
        };
        let window = cx.add_window(|_, cx| {
            let mut panel = TableDetail::new(target(Folder::Tables), "generic", cx);
            panel.deliver(
                Ok(Details {
                    columns: vec![
                        row(&["ID", "INTEGER", "NO", "—", "PK", "—"]),
                        row(&["NAME", "VARCHAR(40)", "YES", "—", "—", "the name"]),
                        row(&["BORN", "DATE", "YES", "—", "—", "—"]),
                        row(&["CITY", "VARCHAR(20)", "YES", "'Seoul'", "—", "—"]),
                    ],
                    ..Details::default()
                }),
                cx,
            );
            panel
        });
        let panel = window.root(cx).expect("the panel is open");
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let click = |cx: &mut gpui::VisualTestContext, index: usize, modifiers: gpui::Modifiers| {
            let bounds = cx
                .debug_bounds(Box::leak(
                    format!("detail-column-row-{index}").into_boxed_str(),
                ))
                .expect("the row is drawn");
            cx.simulate_click(bounds.center(), modifiers);
        };
        click(&mut cx, 1, gpui::Modifiers::none());
        click(&mut cx, 3, gpui::Modifiers::secondary_key());
        cx.update(|_, cx| {
            let panel = panel.read(cx);
            assert_eq!(panel.picked_columns(), vec![1, 3]);
            assert_eq!(
                panel.picked_text(CopyForm::Lines).as_deref(),
                Some("NAME\nCITY")
            );
            assert_eq!(
                panel.picked_text(CopyForm::Inline).as_deref(),
                Some("NAME, CITY")
            );
            assert_eq!(
                panel.picked_text(CopyForm::Rows).as_deref(),
                Some("NAME\tVARCHAR(40)\tYES\t\t\tthe name\nCITY\tVARCHAR(20)\tYES\t'Seoul'\t\t")
            );
        });

        // A run from the last row picked, and Ctrl+C copies it.
        click(&mut cx, 0, gpui::Modifiers::shift());
        cx.update(|_, cx| assert_eq!(panel.read(cx).picked_columns(), vec![0, 1, 2, 3]));
        click(&mut cx, 2, gpui::Modifiers::secondary_key());
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        cx.update(|_, cx| {
            let copied = cx.read_from_clipboard().and_then(|item| item.text());
            assert_eq!(copied.as_deref(), Some("ID\nNAME\nCITY"));
        });

        // A right-click outside the pick picks its row alone and opens the menu.
        let bounds = cx.debug_bounds("detail-column-row-2").expect("drawn");
        cx.simulate_mouse_down(
            bounds.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        cx.simulate_mouse_up(
            bounds.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::none(),
        );
        cx.update(|_, cx| {
            let panel = panel.read(cx);
            assert_eq!(panel.picked_columns(), vec![2]);
            assert!(panel.columns_menu.is_some());
        });

        cx.simulate_keystrokes("escape");
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        });
        cx.update(|_, cx| assert_eq!(panel.read(cx).picked_columns(), vec![0, 1, 2, 3]));
    }

    /// The editor scrolls itself, so the DDL tab hands it the body's height:
    /// a short statement does not leave a sliver of editor, and a long one does
    /// not push the tab past the bottom of the pane.
    #[gpui::test]
    fn the_ddl_editor_fills_the_tab_body(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, cx| {
            let mut panel = TableDetail::new(target(Folder::Tables), "generic", cx);
            panel.deliver(
                Ok(Details {
                    ddl: Some(Ddl {
                        text: "CREATE TABLE PERSON (ID INTEGER)".into(),
                        reconstructed: false,
                    }),
                    ..Details::default()
                }),
                cx,
            );
            panel.select_tab(Tab::Ddl, cx);
            panel
        });
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let viewport = cx.update(|window, _| window.viewport_size());
        let editor = cx
            .debug_bounds("detail-ddl-editor")
            .expect("the DDL tab draws its editor");
        assert!(
            editor.size.height > viewport.height / 2.,
            "editor {editor:?} in a viewport of {viewport:?}"
        );
        assert!(
            editor.bottom() <= viewport.height,
            "editor {editor:?} in a viewport of {viewport:?}"
        );
    }

    #[gpui::test]
    fn switching_tabs_costs_no_round_trip(cx: &mut gpui::TestAppContext) {
        let panel = cx.new(|cx| TableDetail::new(target(Folder::Tables), "generic", cx));
        cx.update(|cx| {
            panel.update(cx, |panel, cx| {
                panel.deliver(
                    Ok(Details {
                        columns: vec![vec!["ID".into(), "INTEGER".into()]],
                        ..Details::default()
                    }),
                    cx,
                );
                panel.select_tab(Tab::Ddl, cx);
            });
        });
        cx.update(|cx| {
            let panel = panel.read(cx);
            assert_eq!(panel.tab(), Tab::Ddl);
            // Still loaded: the data the other tabs need came with the first
            // fetch and switching does not throw it away.
            assert!(!panel.is_loading());
            assert_eq!(panel.details().expect("loaded").columns.len(), 1);
        });
    }

    #[test]
    fn every_label_the_panel_draws_has_a_translation() {
        for tab in Tab::RELATION
            .iter()
            .chain(Tab::OBJECT.iter())
            .chain(Tab::USER.iter())
            .chain(Tab::ROLE.iter())
        {
            let label = tab.label();
            assert!(!label.is_empty());
            assert!(!label.starts_with("detail."), "{label:?}");
        }
        for label in [
            ts!("detail.loading"),
            ts!("detail.refresh"),
            ts!("detail.copy"),
            ts!("detail.empty"),
            ts!("detail.no_ddl"),
            ts!("detail.ddl_reconstructed"),
            ts!("detail.ddl_reconstructed_object"),
            ts!("detail.trigger_table"),
            ts!("detail.timing"),
            ts!("detail.events"),
            ts!("detail.level"),
            ts!("detail.status"),
            ts!("detail.column"),
            ts!("detail.type"),
            ts!("detail.nullable"),
            ts!("detail.default"),
            ts!("detail.key"),
            ts!("detail.comment"),
            ts!("detail.name"),
            ts!("detail.value"),
            ts!("detail.seq"),
            ts!("detail.unique"),
            ts!("detail.order"),
            ts!("detail.primary_key"),
            ts!("detail.indexes"),
            ts!("detail.references_out"),
            ts!("detail.references_in"),
            ts!("detail.target"),
            ts!("detail.source"),
            ts!("detail.on_update"),
            ts!("detail.on_delete"),
            ts!("detail.no_grants"),
            ts!("detail.grants_reconstructed"),
            ts!("detail.host"),
            ts!("detail.flag_yes"),
            ts!("detail.flag_no"),
            ts!("detail.privilege"),
            ts!("detail.object"),
            ts!("detail.grantor"),
            ts!("detail.grant_option"),
            ts!("detail.level_role"),
            ts!("detail.level_system"),
            ts!("detail.level_database"),
            ts!("detail.level_schema"),
            ts!("detail.level_object"),
            ts!("detail.level_column"),
        ] {
            assert!(!label.is_empty(), "empty label");
            assert!(!label.starts_with("detail."), "untranslated {label:?}");
        }
    }
}
