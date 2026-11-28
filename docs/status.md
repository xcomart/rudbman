# Progress and handoff

This document exists so that another session — or another person — can pick
the work up. The design and the contracts all live in
[architecture.md](architecture.md); what is kept here is only **how far the
work has come, what is left, and how work is done in this repository**. It is
updated whenever a milestone ends.

Last updated: 2026-10-30 (the usability review's rudbman items that need
only rudbman's own code: close guards, job and dialog guards, the
failed-connection card, keyboard navigation, and the rest listed below).

## Where things stand

| Milestone | State | What went in |
|---|---|---|
| M0 | done | Workspace shell, gpui from a pinned revision of Zed's monorepo (four crates vendored and patched, kept byte-identical with rulogman), 16 rudbman-ui widgets, theme/editor-theme/settings/i18n in eight languages, an icon of its own |
| M1 | done | The bridge JAR (a single JNI entry point, `Bridge.call`, an error envelope, Gson merging), the JVM bootstrap (-Xrs, a dedicated thread, no DestroyJavaVM), the session worker, the driver manager (Maven download, class auto-detection), the connection dialog, SSH tunnels (russh, a bastion without a PTY, loopback binds), OS-keychain secret storage, URL/property masking |
| M2 | done | The explorer tree (multiple roots, level-skipping rules), DESCRIBE for every kind, the four-tab table detail (columns, keys, references, DDL), DDL reconstruction (native and metadata, in that order) |
| M3 | done | rudbman-sql (an incremental lexer, seven dialects, statement splitting), rudbman-editor (ropey, IME — with the composition-caret bug in the gpui example fixed), rudbman-grid (virtualized on both axes, a million rows), the query pipeline (run/cancel/generation guard/NearEnd paging/multiple results/write confirmation), the RDB1 codec on both ends |
| M4 | done | Bridge job frames (0x40–42) and `ExtractJob` (DDL as every CREATE first, then every FK ALTER; insert/csv/template), the jdbgen template engine carried over (with an asset-compatibility canary test), the Rust job API, the extraction dialog, opening a SQL file (Ctrl+O) into the existing run pipeline |
| M5 | done | The rudbman-erd crate (model, grid and hand-written Sugiyama layouts, orthogonal routing, SVG export, canvas widget — pure and gpui modules kept apart), `PaneItem::Erd` plus `ErdPane` (loading, toolbar), the FK loader (imported_keys per table, deterministic ordering), arrangements saved to `erd/<uuid>.json` (once per gesture), `OpenErd` from the explorer (Ctrl/Cmd+E, per scope) |
| M6 | done | The bridge's `TransferJob` (two session locks taken in handle order, two cancel slots, a `uses(Session)` hook, three upsert dialect families with PK/OTHER sync refused, on_error abort/skip/log — batches isolated with savepoints, errors capped at 100), `BackupJob` (scope enumeration, INSERTs topologically sorted by FK, gzip) and `meta/Upsert`, `rows_skipped` in progress, the Rust `TransferSpec`/`BackupSpec` with `start_transfer`/`start_backup`, and the transfer and backup dialogs (the extraction polling pattern, a target-connection select) |
| M7 | done | The rudbman-erd canvas made shareable (a `canvas` module — viewport, gestures, per-column geometry, four paint layers, with the ERD's SVG bytes demonstrably unchanged) plus `BuilderView` (column clicks toggle, column-to-column drags join, state owned by the host), rudbman-sql `quote_ident`/`qualify` (quoting only when it must — keywords, non-identifier characters, per-dialect case folding), `PaneItem::QueryBuilder` plus `BuilderPane` (join/WHERE/GROUP BY/ORDER BY forms, a SQL preview, `open_query` into an editor), and the quoting defect in `open_query_for` fixed |
| Interim UI work | done | Mini-tabs (a tab list per pane, opening a duplicate moves to it), **per-connection work areas** (switching the top tab switches everything below it — the design the user settled), the focus-reclaim discipline (see "pitfalls" below), editor font settings wired through |

### After the milestones

| Work | State | What went in |
|---|---|---|
| Builder drag-and-drop and a welcome screen (PR #6) | done | An explorer row naming a table or a view can be dragged onto a query builder canvas — the same gate and the same one-round-trip column load as the menu action, except the drop lands on the builder under the pointer. With no connections, the explorer sidebar stays out of the frame (without touching the saved preference) and a welcome screen offers the connection dialog and the saved connections, one click to connect |
| Context menus (PR #7) | done | A right-click menu on every surface: the widgets learn only the gesture and emit an event, while the app owns the menu, the labels and the commands, because the widget layer carries no user-facing strings (§7.8). Rows that cannot run right now are drawn grayed rather than left out, so the menu doubles as the surface's documentation. Menus are described as MenuRow lists before they are drawn, and the tests read the description instead of clicking computed pixels. Escape closes a menu ahead of everything else — which uncovered and fixed the editor's find-bar binding swallowing the key with the bar shut |
| Monospace font fix | done | The literal family `monospace` is a fontconfig generic that only Linux resolves; on Windows every surface asking for it logged an error and fell back to the proportional system font. The app now resolves the first installed candidate per OS (Windows: Cascadia Mono through Courier New) and falls back to the alias where nothing matches |
| Table data editing, phase 1 (§7.9) | done | `PaneItem::TableData` plus `DataPane` — `SELECT *` at the settings' fetch size, paged by the query pane's own cursor walk (moved into `query_source` so both use one), sorted by an appended `ORDER BY`, opened from the explorer row and the detail header. `rudbman-sql::dml` (`plan_edits`: one `UPDATE`/`DELETE`/`INSERT` per row, deletes then updates then inserts, every value a bind parameter and every name through `quote_ident`). `data_edit` — the staging buffer keyed by base row index, the overlay the grid draws through, the `java.sql.Types` → bind-form table, and the planner that turns one into the other. The apply: the whole batch shown before any of it runs (which is the write confirmation, by superset), then autocommit off, one `execute` each, a row count of exactly 1 required of every `UPDATE` and `DELETE`, commit, reload — and on any failure a rollback *before* autocommit is restored. Proved end to end against H2 on both sides: the pane's own suite, and `rudbman-jdbc`'s `tests/h2.rs` for the wire mechanics |
| Container verification, all five products | done | `docker/compose.yml` grew from two services to five — `postgres:17`, `mysql:8.4`, `mariadb:11`, `mcr.microsoft.com/mssql/server:2022-latest` and `gvenzl/oracle-free:23-slim-faststart`, on 55432/33306/53306/51433/51521 so a developer's own servers are never shadowed — and `crates/rudbman-jdbc/tests/containers.rs` grew with it, from 15 tests to 38, every §7.10 DDL claim now checked against all five by writing the statement and reading the catalog back. CI's `containers` job runs all five services. **Two bugs turned up and were fixed, not just documented**: MariaDB rejects `ALTER TABLE ... DROP CHECK` outright (error 1064) where MySQL accepts it, so the generator gained a `DialectId::MariaDb` distinct from MySQL — `DropStyle::PerKind { check }` now carries a MariaDB row that spells the same drop `DROP CONSTRAINT` instead (`ddl.rs`). Separately, the bridge was reading JDBC metadata `ResultSet`s out of column order, which every driver tried so far tolerated except Oracle's: describing a table with a defaulted column threw `ORA-17027`. Eight read paths in `bridge/src/main/java/comart/rudbman/bridge/meta/` (`Describe`'s columns, three in `Routines`, four in `Ddl`, and `Sequences`) now read every `ResultSet` by ascending ordinal. §7.9's driver-metadata picture is now complete rather than PostgreSQL/MySQL-only: pgjdbc answers `""` for schema *and* catalog and reports a column's alias as `getColumnName`; Connector/J does *not* report a table alias by default; MariaDB Connector/J behaves like Connector/J, not like pgjdbc; and mssql-jdbc and ojdbc11 answer `""` for the **table** itself on an ordinary column, so query-result editing's gate (§7.9) can never offer editing at all on SQL Server or Oracle — which is the gate's read-only default working as designed, not a hole in it |
| Editing a query result (§7.9, "Editing a query result") | done | The apply machinery lifted out of `data_pane` into `row_apply` first, so the staging buffer, the planner, the batch, the preview and the transaction ordering (rollback *before* autocommit is restored) exist once rather than twice — `apply_batch` and `unwind` moved byte for byte. Then the gate in `query.rs`: a pure `source_table(&[ColumnInfo])` over metadata normalized for JDBC's empty-string-means-unknown, every naming column agreeing on the whole `(catalog, schema, table)` triple, at least one naming, and the primary key present in full through the same `key_index` the statement writer uses. Rows draw immediately; the key is a second round trip that flips the grid writable, guarded by the generation *and* the result tab's id. Updates and deletes only. Whether a column the driver named no table for is writable became `TableSource::{Known, Inferred}` — the data pane names its catalog table in the statement whatever the columns say, so a nameless column stays writable there, and only an inferred table makes one a computed column. Fixed on the way: `mark_primary_keys` matched the heading where `plan_apply` matched the catalog name, so `SELECT id AS pk` drew the key unmarked and wrote a `WHERE` from it anyway; they now ask one function |
| Table creation (§7.10, "Creating a table") | done | `plan_create` beside `plan_alter` — one statement, multi-line because it is read before it is run, and the only place a `PRIMARY KEY`, `UNIQUE` or `FOREIGN KEY` is born, since `plan_alter` drops constraints and never adds one. A table-level constraint turned out byte-identical on all seven dialects, so `AlterStyle` gained no row. No auto-increment flag and no `IF NOT EXISTS` (Oracle has neither). The pane takes a second mode rather than a second surface — a table being created is a table whose current shape is empty, so the column list, the form, the live batch and the apply are the ones already there, diverging in eight named places. Two calls worth knowing: the "no name"/"no columns" refusals are held until the apply is asked for, because a pane just opened is in both states; and a refused create *keeps* what was typed, where a refused alter discards it — the discard rule is about what a committed statement invalidates, and a create that failed committed nothing. On success the pane becomes the editor for the table it made |
| Structure editing (§7.10) | done | `rudbman-sql::ddl` — `plan_alter` over a diff that carries **both sides** of every changed column, because MySQL's `MODIFY`/`CHANGE` restates a whole definition and SQL Server's `ALTER COLUMN` resets nullability when the clause is omitted. Statements are plain strings (no server takes a `?` in DDL) and a type or a default is the user's own SQL, passed through unread. The per-product spellings are one flat record per dialect in the shape `Syntax` is one; what a product cannot express is refused by name and reason (SQLite's type/nullability/default and constraint drops, SQL Server's defaults) rather than generated and rejected. `struct_edit` — the staging model, pure and unit-tested: a draft equal to its snapshot is dropped rather than refused, and a dropped column discards any change staged against it. `PaneItem::TableStruct` plus `StructPane` — its own four `DESCRIBE`s (the panel keeps display strings, so nothing an editor needs survives in it), the PK's own backing index matched away by name *and* by covering the key's columns, one column edited at a time in a form rather than an input per cell, and the batch shown live and read-only before it can be run. The apply forces autocommit on and never calls rollback — MySQL and Oracle commit at every DDL statement — stops at the first refusal, and on **either** outcome discards and reloads, saying how far it got |
| Constraint adds and table drop in the structure pane (§7.10) | done | `TableAlter.add_constraints` writes the `CREATE TABLE` clause after `ALTER TABLE t ADD`, ordered after every column statement (and after Db2's `REORG`) and before the table rename; SQLite refuses it as `Unsupported::ConstraintAdd`. The pane's constraint form now works on an existing table and offers columns by the names the batch leaves them with. The header's **Drop table…** hands the target to the explorer's typed-name drop question, and a successful drop closes the dropped object's detail, data and structure tabs unless one holds staged edits. Checked against every container product |
| First release, v0.1.0 (PR #8) | done | `release.yml` (every build job runs Gradle, then jlink, then cargo — in that order, because rudbman-jdbc's build script refuses to compile without the bridge JAR — plus a smoke step over the staged tree before anything is published), `packaging/` (a Linux desktop entry and an `install.sh` that installs the whole tree and symlinks it, a macOS `Info.plist`), `<exe_dir>/runtime` added to the bundled-runtime search, `jdk.charsets` in the jlink module list (with `--compress=2`, the JDK 17 spelling), and a README brought fully up to date with three screenshots (captured through the temporary env-gated hook, reverted before the commit) |
| The widget kit extracted as rugpui | done | `rudbman-ui`, `rudbman-grid` and `rudbman-editor` are gone from this repository. They are [rugpui](https://github.com/xcomart/rugpui) — `rugpui`, `rugpui-grid`, `rugpui-editor` — extracted because rudbman was the third application carrying byte-identical copies of them, and the four vendored gpui crates went with them; rudbman's patch table now points at rugpui's `vendor/`, which is what keeps one gpui in the binary. The one seam that had to be cut is the editor's: it used to `use rudbman_sql` and hold a `Dialect`, and a widget three applications share cannot. So the call turned around. `crates/rudbman-app/src/sql_highlight.rs` is rudbman's `Highlighter` — `lex_line` in the session's dialect, `TokenKind` onto the palette's twelve slots, `--` for the comment toggle — and `rudbman-sql`'s new `state` module packs the lexer's sixteen-byte `LineState` into the four bytes the widget keeps per line (a dollar quote's tag is 96 bits, hence a codec with a side table rather than a pair of shifts). `statement_at` did not travel: the editor cuts statements out of the spans it is drawing, stepping over a `;` the highlighter called part of a string or a comment, and `sql_highlight`'s tests hold that against `rudbman_sql::statement_at` across H2, MySQL's `#`, PostgreSQL's `$$` and SQL Server's `[..]`. **One disagreement is known and pinned by a test**: a `;` inside a *quoted identifier* (`"a;b"`, `` `a;b` ``, `[a;b]`) splits a statement in the editor and not in the splitter, because the palette has no quoted-identifier slot for the editor to step over. The fix belongs in rugpui. All seven dependencies (three crates, four patched gpui) are now `git`+`rev` dependencies on `https://github.com/xcomart/rugpui`, at the same revision, so CI runs green on a fresh runner with no sibling checkout |
| The application shell taken from rugpui-shell | done | One layer above the widget kit, and for the same reason: `caption.rs`, `about_dialog.rs`, `update.rs`, `update_dialog.rs`, `theme_editor.rs`, `main.rs`'s window-chrome block, `pane_tree.rs`'s generic core, `context_menu.rs`'s `MenuRow`, `icons.rs`'s asset source and the four caption glyphs, `app_settings.rs`'s geometry/monospace/tint helpers, `i18n.rs`'s tag arithmetic and `settings_dialog.rs`'s catalog management and form pieces are all gone from this repository. They are `rugpui-shell`, at the same revision as the other three rugpui crates — eight `git`+`rev` entries that move together. What rudbman hands it is three calls in the new `crates/rudbman-app/src/app_identity.rs`: `init` (name, version — the *application's* `CARGO_PKG_VERSION`, never the shell's — release endpoints, payload, the Windows uninstall GUID, and `must_defer`, which is `cfg!(windows) && Jvm::get().is_some()` because a loaded JVM holds the files a swap renames), `set_strings` (one line over `rust-i18n`; the shell looks its words up by the keys `locales/*.yml` already carried, so no translation changed — only `update.available` did, from a literal "rudbman" to `%{app}`, and two new editor-palette slots arrived with the shell's `Token::{Key,Variable}`), and `set_update_policy` (`ignored_update` in `settings.json`). What stayed: the `Workspace`, `PaneItem` and the `PaneLookup` extension over `Pane::position`, the settings form itself, rudbman's own icon table, the `i18n!` invocation, the grid's context-menu rows, and the `.iss` comparison test. Two seams are worth knowing. The restart after an update is the application's: the shell emits `UpdateDialogEvent::Installed` and the `Workspace` calls `cx.restart()`. And `apply_pending` now runs as the *first* statement inside `app.run` rather than before it, because every path in the updater reads the injected identity and the only way to install one is with an `App` in hand |
| IBM Db2 as a built-in driver | done | A ninth dialect id, `db2`, and an eighth built-in definition (`com.ibm.db2:jcc:12.1.5.0`, `jdbc:db2://{host}:{port}/{database}`, port 50000). `drivers.json` gained `offered_builtins`, so a configuration written before Db2 existed gains it once and keeps every built-in its user deleted. The dialect folds up like Oracle's, nests block comments, has no `0x` literals and pages with `OFFSET … ROWS FETCH FIRST … ROWS ONLY`. Everything else was found by sending it to `icr.io/db2_community/db2:12.1.2.0` (`docker/compose.yml`, port 55000) and reading the catalog back, 15 container tests in all: `ALTER TABLE` has no rename clause (`RENAME TABLE t TO n`); a changed type, a changed nullability or a dropped column leaves the table in *reorg pending*, readable but refusing writes with SQL0668N reason code 7, so such a batch ends with `CALL SYSPROC.ADMIN_CMD('REORG TABLE t')` (a widened `VARCHAR`, an add, a default, a rename or a constraint drop do not need it); `DEFAULT VALUES` is a syntax error, so a row of defaults is `INSERT INTO t (c) VALUES (DEFAULT)`; a `UNIQUE` column must be `NOT NULL`; `DROP VIEW IF EXISTS` is a syntax error where `DROP TABLE IF EXISTS` is not. The bridge gained Db2's sequences (`SYSCAT.SEQUENCES`, identity sequences left out), triggers (`SYSCAT.TRIGGERS`) and the native text of views and triggers (`TEXT`), and the routine DDL it already had was confirmed. **Three driver habits turned up and were fixed**: an implicitly created schema is stored blank-padded to eight characters (`'RUDBMAN '`), which SQL compares equal and Java does not, so the catalog queries trim it and so does the result metadata; JCC reports the database as a result column's catalog while its own metadata calls find nothing under that name, so the bridge drops it and the query pane's edit gate finds the key; and JCC's error text is codes only (`SQLCODE=-204, SQLSTATE=42704, SQLERRMC=…`) unless `retrieveMessagesFromServerOnGetMessage` is set, which the bridge now sets on every JCC session that has not. The DDL layout learned SQL PL's trigger shape (`REFERENCING NEW AS n FOR EACH ROW`, whose `AS` opens nothing) and the multi-word characteristics (`NO EXTERNAL ACTION`, `ALLOW PARALLEL`, `PARAMETER STYLE SQL`), and the query pane stopped appending a page clause after a top-level `WITH` — Db2's `WITH UR` |
| Usability review, rudbman's own half (2026-10-30) | done | From `USABILITY_REVIEW.md` at the workspace root. **Closing**: every close — tab, `Ctrl+W` (Linux/Windows), close others/right, pane, connection tab, quit — goes through `Workspace::request_close` (`workspace/closing.rs`): staged edits refuse wherever the close came from, a `.sql`-bound tab with unsaved changes asks Save / Don't save / Cancel, a connection with an uncommitted transaction or a running statement asks, quit lists everything (`unsaved_work`); `Ctrl/Cmd+Shift+T` reopens the last ten closed query/builder tabs. **Dialogs**: workspace commands are held while a dialog or a pane sheet is up (`unless_held`); a running extraction/transfer/backup ignores the backdrop, asks on `Escape`, and is never closed by another dialog; the connection dialog asks Save/Discard/Keep editing over unsaved edits and binds its own `Ctrl+N`/`Ctrl+S`; dialogs give the keyboard back where they took it. **Transfer**: never starts pointed at its source, refuses source = target, asks before emptying the target (with a row count), remembers the last target and policies. **Connections**: a failed/ended tab shows a card (message, hint, Reconnect in place, Edit connection, Copy, trust-and-reconnect for an unknown host key; Cancel while connecting); a connection timeout setting; `remember_password` per profile; a keychain failure no longer blocks Connect; new profiles start with no driver; Download beside the missing-JAR warning. **Query pane**: a failed script is a log row (k/N, SQL, error) with earlier results kept and the statement selected; leveled notices drawn as a band with close and auto-hide (`crate::notice`); transaction indicator (status bar, tab dot, lit buttons, refusals naming the tab); `Esc` cancels, `F11`/`F12` commit/roll back; "N+ rows" and affected-row counts; copyable errors and log rows. **Keyboard**: tab/connection/region keys (`Ctrl+PgDn/PgUp`, `Ctrl+1–9`, `Ctrl+Alt+PgDn/PgUp`, `F6`), `Alt+]/[` carry the keyboard, data-grid commands (`Delete`, `Ctrl+0`, `Alt+Insert`, `Ctrl+S`, `F5`), structure-form tab order, the LOB find bar takes `Escape` first. **Also**: ERD load progress and cancel, data load cancel, remembered output folder, builder hints and an "Add join" form, a grouped app menu with pane rows, a README shortcut table. The halves that belong to rugpui (window-close guard, modal focus/Enter, menu keyboard, toast, UI scale, grid edit events) are wired in the second pass below |
| Usability review, rugpui's half (2026-10-30) | done | On rugpui 877d8ac. **Close guard**: `rugpui_shell::CloseGuard` over `Workspace::unsaved_work` for quit (`request_quit`), the window's own close and the update restart (`request_restart`), with Save all for file-bound tabs (`save_all_files`); the shell's own quit question is gone. **Dialogs**: write/apply/discard questions open on Cancel and take `Escape` (`initial_focus`, `escape_dismisses`), the close question on Save or Cancel; the connection dialog's `Escape` and backdrop share one `dismiss_guard` and `Enter` in a field is Connect; job dialogs ignore the backdrop while running (`backdrop_dismisses`) and take `Enter` as Start/Close. **Grid**: `key_requests(true)` on the data grid and editable results — `Delete` marks the selection, `F2`/typing edits, `Ctrl+V` pastes TSV (`data_edit::{parse_tsv, paste_targets}`). **Menus**: `F10` (off macOS), the ☰ button is a tab stop, `Shift+F10`/Menu on the explorer, SQL editor, grids and welcome rows, all opening on the first row; middle-click closes tabs through `request_close`. **Toasts**: unconnected-tab chords (`say_not_live`), `.sql` read failure, builder column failure, keychain at start-up. **Scale**: Interface size → `set_ui_scale`; the app's text uses `TextSize`/`scaled` and text-holding heights are scaled. **Forms**: label columns fitted per language. **macOS**: commit/rollback are `Ctrl+Cmd+C`/`R` (F11 is Show Desktop). Not done: tab strips are not keyboard-focusable (no `Shift+F10` there), the ERD/builder canvas menus stay pointer-only, and the macOS traffic lights keep their 1.0 offset at other sizes |
| Data tab filter (2026-10-31) | done | A `WHERE` strip under the data pane's toolbar (`DataPane::render_filter`): `Enter` or **Filter** applies, `Esc` (bound in its own `DataFilter` key context, so the grid's cell `Escape` is never in the way) or **Clear** removes it, `Ctrl/Cmd+F` focuses it. The condition is a clause of `Select::ordered` — parenthesized and on lines of its own, ahead of the `ORDER BY` and the page clause, so an `OR` or a trailing `--` comment cannot reach either; `filter_condition` strips a habitual leading `WHERE` and trailing `;`, and a condition `split_statements` cuts in two is refused before anything is sent. What was *applied* (`DataPane::filter`) is kept apart from what the field holds, and every path that replaces the rows — refresh, sort, filter — asks `may_reload` first, so a change refused over staged edits changes nothing. Saved in the workspace as `SavedContent::Data::filter` (skipped when empty, so older files read the same) and therefore copied by a split |
| Explain plan (2026-10-31) | done | `rudbman_sql::explain` writes, per dialect, the statements that read a plan without running the statement — `before`, `plan`, `after` and the `shown` log line: `EXPLAIN` (PostgreSQL, MySQL, MariaDB, H2, generic), `EXPLAIN QUERY PLAN` (SQLite), `EXPLAIN PLAN FOR` + `DBMS_XPLAN.DISPLAY()` (Oracle), `SET SHOWPLAN_TEXT ON`/statement/`OFF` (SQL Server); Db2 answers `None`. `query/explain.rs` takes the selection or the caret statement (one only), goes through the run guards but not the write guards, and shares the run's set-up with `start` through `begin_run` (generation, clock, cancel). `read_plan` sends `after` whatever happened and returns its failure apart, drawn as an error notice; the plan is read in one batch of up to 10 000 rows and its cursor closed before `after`. Plan tabs (`RowsTab::plan`, "Plan n") skip the editability lookup and refuse sorting. `Ctrl/Cmd+Shift+E` in the pane (`query::ExplainStatement`) and in the window (`ExplainQuery`, for the ☰ and macOS menus), the editor menu and a toolbar button. Not marked as uncommitted work, Oracle's `PLAN_TABLE` row included |
| Query history (2026-10-31) | done | `query_history.rs`: a gpui global holding each profile's entries (id, epoch ms, SQL, elapsed, outcome — rows/affected/done/failed/canceled), read lazily from `history/<profile-uuid>.json`, written 500 ms after a change off the UI thread through the workspace's pending-plus-writer-lock scheme, flushed on quit; an unreadable file is blocked and never overwritten. Bounded at 1 000 entries and 4 MiB of SQL per profile (oldest first) and 256 KiB per statement. `QueryPane::deliver` records each statement of a run whose `begin_run` had no `sort_base` — so sorts and apply re-runs are not recorded — and `explain` turns recording off; refused writes and declined confirmations never reach `deliver`. `AppSettings::query_history` (default on) gates recording, with a checkbox in Settings → Database. `workspace/history.rs` is the dialog (`Ctrl/Cmd+Shift+H`, ☰ and macOS menus, connection tab menu): search field with `↑`/`↓` taken from `rugpui::text_input::{Up, Down}` as they propagate, `Enter`/double-click opens a new query tab without running, Copy SQL / Delete / Clear history (inline confirmation), a row menu through the shell's `ContextTarget::History`, a preview of the whole statement and its error. `chrono` (already in the build through gpui) formats local times |
| Explorer filter, phase 1 (2026-11-04) | done | A box over the tree (`Explorer::render_filter`) and a button naming the folders it narrows, whose menu ticks folders one at a time or all at once and stays out while ticking. `explorer_filter.rs` holds the rule as pure functions: a plain term is a case-insensitive substring, a term with `*`/`?` a whole-name wildcard, a comma is "or", a leading `!` leaves a name out. `ExplorerSource` keeps each connection's `ExplorerFilter` and, beside the fetched `children`, the `shown` list of every loaded folder the filter narrows, recomputed on `set_filter` and `set_children` — so typing never re-reads, the badge reads "found/all", and a status line under the tree counts what passed of what has been read (a folder nobody opened has not been filtered). One box serves every tab: `Explorer::show_root`, which `sync_visible_root` now calls, swaps each connection's text in. `Ctrl/Cmd+F` focuses the box, `Enter` opens the drawn folders that hold a match or have not been read and hands the keyboard to the tree, `Esc` (its own `ExplorerFilter` key context) clears it and then goes back to the tree. Next: combined conditions and a per-profile filter history, then per-profile hide lists |
| Explorer filter, phase 2 (2026-11-04) | done | **Conditions**: a panel under the strip (`Explorer::render_conditions`) of rows — field (name, comment, schema; schema falls back to the catalog on products without a schema level), comparison (contains, does not contain, starts/ends with, is, wildcard, regex, empty, not empty), value — taken all together or any one (`Combine`), and always *and*-ed with the box. A row with no value yet, or a regex that does not compile, narrows nothing; the latter is marked. **Regex box**: `.*` or `Alt+R` reads the box as one case-insensitive expression matched anywhere, marked when it does not compile. **Database**: by default the filter narrows only the database the session landed in (`ExplorerSource::landed`, set by `Explorer::reveal` from `SESSION_INFO`) — the catalog where the product has catalogs, the schema where it has none (Oracle) — and the folder menu switches to all databases. **History**: `explorer_history.rs`, the query history's scheme for `explorer-filters/<profile-uuid>.json` (newest first, 20, deduplicated on the `FilterSnapshot` of what decides the filter), written when a filter is used — `Enter`, the panel closed, the tab left, an entry picked — and listed by the strip's History menu, which restores text, mode, folders, scope and conditions. `regex` is now a direct dependency (it was in the lock already). Next: per-profile hide lists for schemas, catalogs and objects |
| Explorer filter, phase 3 (2026-11-04) | done | **Hide lists** per profile (`ConnectionProfile::explorer`, an `ExplorerHide` of three `HideList`s — catalogs, schemas, objects — plus the folders the object list applies to), written only when set, so older files read unchanged. Each list is regular expressions matched against the whole name, case ignored, or turned around to show only what it matches (SQL Workbench/J's inclusion filter). `explorer_hide.rs` compiles them into `HideRules`; `load_children`/`next_level` apply them *before* the layer-skipping count, so one schema left lands on its folders, and a level whose members are all hidden is empty rather than skipped onto unqualified folders. A connection gets its rules in `sync_explorer_root`; saving the profile while it is open hands the new lists to the open tabs (`Workspace::sync_hide_lists`) and reloads their trees, keeping expansion. The connection dialog has a folded "Hide in the explorer" section (open when it holds anything, with a pattern count on its header): a three-line field per list, "show only", the object list's folders, and a line that does not compile named under its field and refused on save |
| Explorer filter reset and history entries (2026-11-05) | done | **Reset**: a button at the end of the strip's second line (`Explorer::reset_filter`) puts the filter on screen back to `ExplorerFilter::default()` — box empty and read as terms, every folder, the landed database, no conditions, panel shut — greyed out while it already is. The history is left alone, and is first given the filter being thrown away, so it is one pick back. **One entry at a time**: rugpui's menu rows can now be removable (`MenuEntry::on_remove`, `MenuRow::on_remove`): a × on the row under the pointer or the keys, and `Delete`, both leaving the menu open. The History menu gives every entry one (`Explorer::history_rows`, `FilterHistory::remove`); "Clear this connection's history" still empties it all |
| Explorer filter across reconnects (2026-11-05) | done | Closing a connection tab dropped its filter with its root (`ExplorerSource::remove_root`), and the next connection of the profile — a new `ConnectionId` — started bare. The filter now travels with the profile's saved workspace: `SavedWorkspace::explorer_filter` (a `FilterSnapshot`, omitted when it narrows nothing, so older files read unchanged), filled by `Workspace::connection_snapshot` from `Explorer::saved_filter` at every checkpoint — tab close and quit included — and put back by `restore_connection_workspace_from` through `Explorer::restore_filter`, which also fills the box and the panel's rows when the tree is on screen. A reconnect of a dead tab keeps the same connection and so its filter, and hands in a work area with no filter, which restores none over it |


- Repository: <https://github.com/xcomart/rudbman> (public, MIT).
- The branch flow is logman's: **work on dev, main takes PR merge commits
  only**. CI is a three-platform matrix and runs the bridge (Java) suite
  before the Rust one.
- Test count (2026-08-25): roughly 800 Rust plus 141 Java. It fell by 256 and
  rose by 17 when the widget kit left — `rudbman-ui`'s 121, `rudbman-editor`'s
  82 and `rudbman-grid`'s 53 are rugpui's suite now, against the dialect
  adapter's 10 and the line-state codec's 7 that came back — and fell by 89
  more when the shell followed: the updater's 38, the theme editor's 20, the
  pane tree's 24 mechanics tests, and the locale, geometry and management-row
  tests that went with their code. The Rust figure still includes the
  integration tests, which boot a real JVM and a real H2, and the opt-in
  container tests (`crates/rudbman-jdbc/tests/containers.rs`), 71 of them
  since Db2 joined.

## What is next

The planned milestones (M0–M7) are all finished, and the first release is
out. What remains can be taken in any order:

1. **Verification against real databases**: **all five products the workspace
   targets are now done for the DDL generator** — PostgreSQL, MySQL, MariaDB,
   SQL Server and Oracle, not just the original two. `docker/compose.yml`
   plus `crates/rudbman-jdbc/tests/containers.rs` (38 tests, opt-in through
   `RUDBMAN_TEST_PG_URL`/`RUDBMAN_TEST_MYSQL_URL`/`RUDBMAN_TEST_MARIADB_URL`/
   `RUDBMAN_TEST_MSSQL_URL`/`RUDBMAN_TEST_ORACLE_URL` — unset, every one of
   them passes by doing nothing, which is what keeps `cargo test --workspace`
   green without Docker) run continuously by CI's Linux-only `containers` job.
   They send what `rudbman-sql` writes to a real server and read the catalog
   back, and they earned their keep: see the container-verification entry
   above for the two bugs that surfaced only once Oracle and MariaDB joined
   the suite — a syntax error MariaDB throws that MySQL does not, and a
   metadata-ordering bug in the bridge that only Oracle's driver was strict
   enough to expose. **Db2** joined as a sixth product (see the Db2 entry
   above), in a CI job of its own. What is still unverified against a live
   server: the **transfer and backup** paths on the first five (only Db2's
   upsert `MERGE` is driven through a `TransferJob` against a server; how
   Oracle and SQL Server spell theirs remains a known gap, named in the bridge
   README), and `BackupJob` on all six.
2. **Open features**: the list below.

BLOB/CLOB viewing, full file export, text/hex editing and file replacement now
work in both table data and query results. Edits use the existing Apply preview,
primary-key guard and transaction. Fetch-time disk snapshots keep values usable
after cursor closure; 1 MiB display previews prevent loading large values into
the editor. Large values can be replaced from a file. Chunk reads, UTF-8,
NULL/empty values, streaming writes and the two UI paths are covered by H2 and
GPUI tests. SQLite's stream-only BLOB reads and length-bearing file parameters
also pass real-driver round trips. LONG binary/text types use the same viewer;
other vendor-specific LOB behavior has not yet been verified against the
container databases.

Multiline scalar text uses that same viewer and still binds as an ordinary
string. Grids display line breaks as `\n` from the first line; copying, editing
and Apply preserve the actual line breaks. The shared window frame clips its
shadow outside the body, keeping configured background opacity independent of
active/inactive shadow intensity.

### Open items not tied to a milestone

- **Editing a query result is updates and deletes, never inserts**, and only
  where the result maps to one table. A row typed into a `SELECT id, name` is
  missing every `NOT NULL` column that was not selected, and one that did insert
  need not satisfy the query's own `WHERE`, so the reload would not show it —
  inserting is what the data pane on that table is for. The gate itself is a
  heuristic on purpose (§7.9): a driver can report an alias where the table was
  asked for, and several report `""` for schema and catalog unconditionally, so
  what makes it safe is that every way out of a wrong hint is a refusal rather
  than a wrong statement. If a product turns up where the offer appears and the
  apply then fails, the gate is where to look.
- **Structure editing covers one table at a time and nothing around it.** A
  table can be created — columns, a primary key, unique constraints and foreign
  keys — and an existing one can have a column added, retyped, renamed, made
  null or not, given or denied a default and dropped, a reported constraint
  dropped or a primary key, unique constraint or foreign key added, and itself
  renamed or dropped. What is *not* there: indexes, reordering columns, and
  check constraints — JDBC's `DatabaseMetaData` does not report them, so the
  pane has no source for one even though the generator can write the drop. Auto-increment is deliberately unmodelled: a column's
  type is the user's own SQL passed through unread, so `SERIAL`, `INT
  AUTO_INCREMENT` and `GENERATED BY DEFAULT AS IDENTITY` all reach the server
  as typed. Two refusals
  are per-product and would each need real work rather than a spelling: SQL
  Server's defaults are separately named constraints whose names the catalog
  does not give, and SQLite needs a table rebuild (new table, copy, drop,
  rename) for anything but add/drop/rename, which is a data-moving job wearing
  a schema job's clothes and belongs with the §6 data plane if it is ever done.
- PL/SQL blocks and MySQL DELIMITER are not handled by statement splitting
  (the limit is pinned by rudbman-sql tests).
- A failed file read only reaches the log — the shell has no transient
  message strip. Wire it up once a shared notification UI exists.
- Mini-tab polish: scrolling the active tab into view.
- Connection A's write-confirmation modal stays up after switching to
  connection B (it still responds and it is still correct, but it looks
  wrong — low priority).
- Settling the level of formality in the Spanish and German UI (waiting on
  the user's answer), plus other terminology flags.
- The macOS bundle is ad-hoc signed, so macOS 15's Local Network permission
  is often denied silently — no prompt, and the app is never listed in
  System Settings. The README documents the Terminal-launch workaround; the
  real fix is Developer ID signing.

## How work is done in this repository

- **Documents first.** Wire contracts and design decisions are changed in
  architecture.md before they are changed in code. The goal was for the
  bridge (Java) and the Rust codec and bindings to fit together even when
  written from the document alone by different hands, and that is how they
  were built.
- **Commit subjects use `type: summary`** (`feat:`, `fix:`, `docs:` and so on;
  see [CONTRIBUTING.md](../CONTRIBUTING.md)), in English, with a body that
  carries the "why". No Co-authored-by.
- **Merge with a merge commit once CI is green on all three platforms**
  (`gh pr merge --merge`).
- The four patched gpui crates are rugpui's now, not this repository's, and
  rugpui is their **single origin**: rulogman takes the same copy, so a fix
  is made once there. Do not edit them here — and do not drop rudbman's
  `[patch."https://github.com/zed-industries/zed"]` table, which is what points
  at them: without it two gpui crates end up in one binary and nothing draws.
- Verification commands: `cargo test --workspace`, `cargo clippy --workspace
  --all-targets -- -D warnings`, `cargo fmt --check`, `cd bridge &&
  ./gradlew build`. The bridge JAR is regenerated with `cd bridge &&
  ./gradlew jar`.
- The JVM/H2 integration tests find the H2 driver JAR in the Gradle cache by
  themselves. When they cannot, point `RUDBMAN_TEST_H2_JAR` at it (this is
  what CI does — and the lesson of the first CI run was that on Windows the
  path has to be converted to its native spelling with `cygpath -w`). The
  automatic search locates the Gradle home through `HOME` (or
  `GRADLE_USER_HOME`), so it **fails under Windows PowerShell**, where there
  is no `HOME` — under Git Bash it simply works; under PowerShell, set
  `RUDBMAN_TEST_H2_JAR`.

## Development-environment pitfalls (machine-specific notes included)

- **A release build on Windows needs `fxc.exe` from the Windows SDK**, which
  gpui invokes for its shaders. This development machine has no SDK, so
  `cargo build --release` fails here; debug builds are unaffected, and the
  release binaries are produced by CI.
- **jlink `--compress`**: JDK 17 wants `--compress=2`. The `zip-N` syntax is
  JDK 21 and newer, and 17 errors on it.
- **GUI checks** are done with (1) a temporary hook gated by an environment
  variable (`RUDBMAN_DEV_AUTOCONNECT` — auto-connect to an in-memory H2 and
  open the screens needed from code) and (2) screenshots. The hook is **always
  reverted before a commit, and the revert confirmed in the diff**. This is
  worth doing rather than skipping: driving the panes for real is what turned
  up §7.10's partial-failure path behaving exactly as designed (statement 1 of
  2 committed, statement 2 refused by the server, the strip naming both), which
  no unit test had shown end to end. **On Windows** launch from Git Bash — the
  hook finds the H2 JAR through `HOME` — and capture with PowerShell plus
  `System.Drawing`; the app takes synthetic clicks through `user32`
  `mouse_event` normally. Two harness traps, neither an app bug: `SendKeys`
  treats `(` and `)` as grouping and needs `{(}`/`{)}`, and a negative mouse
  wheel delta has to be passed as its unsigned two's complement.
- **On the Linux/X11 development machine** — *not* this Windows one — a gpui
  app sometimes receives no keyboard or mouse input (the pointer device
  disappears and XInput2 initialization fails), which is why the hook above
  exists at all. Runs there isolate `XDG_CONFIG_HOME` so the real settings are
  not polluted.
- Screenshots on that X display: `xwd` dies on X_QueryColors. Capture with a
  small C tool that uses XGetImage instead (see xshot.c in the scratchpad —
  link against libX11).
- **Never `pkill -f`** — it matches command lines and kills your own shell
  too. Always kill by PID.
- The user may be building something else, such as logman, on this machine at
  the same time — cargo lock contention can make a build slow.
