# rudbman architecture

A database workbench that wraps JDBC drivers in JNI and puts a Rust + gpui GUI
on top. Browsing databases, building and running queries, generating ERDs,
extracting and running scripts, backing up, and moving data from one database
to another all happen in a single window.

This document exists to fix the boundaries before any code is written. What it
does not decide, the implementer may decide; what it does decide never changes
without changing this document.

---

## 1. Decision summary

| # | Decision | Why |
|---|---|---|
| D1 | **Copy** logman's gpui widget kit into `rudbman-ui` and let it evolve on its own | Early speed comes first. Extracting a shared crate waits until both sides are stable. **Done, and extracted since**: the kit, the grid and the editor are now [rugpui](https://github.com/xcomart/rugpui), shared by the three applications that had been carrying byte-identical copies (§3.2) |
| D2 | **Vendor logman's patched gpui** and use it as is | The Korean IME infinite loop, the X11 re-entrancy panic and the KWin blur patch are all just as necessary here. **Since D1's extraction**: rugpui vendors the four crates and rudbman's patch table points at that copy, so there is one patched gpui for all three applications rather than three. rugpui has since added a fifth patch, a macOS 26 blur fix, that rudbman gets for free the same way |
| D3 | The JNI boundary is **one coarse-grained bridge JAR**, with exactly **one** static method as its entry point | A per-cell JNI round trip becomes tens of millions of calls at 100k rows × 20 columns. Unusable |
| D4 | The **data plane** of backup and DB-to-DB transfer **completes inside the JVM** | Gigabytes never get ferried across JNI. Rust only issues commands and polls progress |
| D5 | Every connection gets a **dedicated Rust worker thread** that stays attached to the JVM | JDBC connections are not thread-safe and the gpui UI thread must never block |
| D6 | Every driver is **isolated** in a child `URLClassLoader` | Prevents class conflicts between the Oracle, MySQL and MSSQL drivers. jdbgen already works this way |
| D7 | A **jlink bundled runtime** ships inside the platform package | Users are never asked to install a JRE |
| D8 | Result batches use a **custom columnar binary codec**; metadata is JSON | Arrow Java demands 40MB+ of dependencies and `--add-opens`. What the grid needs is far less than that |
| D9 | The **UI theme and the editor theme are separate** token sets | The 11 colors of the window chrome and the twenty-odd colors of syntax highlighting are different axes |
| D10 | **SSH local port forwarding is in scope for M1** | Production databases usually sit behind a bastion. Bolting it on later means fixing the connection profile schema and session lifetime management twice |
| D11 | The **application shell** — window chrome, self-updater, about and update dialogs, split-pane tree, palette catalog and editor, settings-form pieces — is **`rugpui-shell`**, not code in this repository | D1's reasoning one layer up. None of it is about a database, and all of it had been written once here and copied twice; a fix to a resize grip or a staged-update swap should be one fix. Everything specific to rudbman is injected by `app_identity.rs` — the name, the version, the release endpoints, the words, the ignored-release tag (§3.2) |

---

## 2. Inherited assets

### 2.1 logman (`~/Work/logman`) — the entire UI

What gets copied (paths relative to `crates/logman-app/src/`):

| Source | Destination | Notes |
|---|---|---|
| `ui/`, 14 files, 6.5k lines | `crates/rudbman-ui/src/` | Rename the `logman_input` action namespace to `rudbman_input` |
| `theme_store.rs` | `crates/rudbman-ui/src/theme_store.rs` | Extended to also load an editor-theme directory |
| `theme_editor.rs` | `crates/rudbman-app/src/theme_editor.rs` | Adds an editor-theme tab |
| `pane_tree.rs` | `crates/rudbman-app/src/pane_tree.rs` | Made generic so it holds editor/grid/ERD panes instead of terminals |
| `caption.rs` | `crates/rudbman-app/src/caption.rs` | As is |
| `i18n.rs` + `locales/*.yml` | same | Keys replaced |
| `icons.rs` | same | Database icons added |
| `about_dialog.rs` | same | Strings replaced |
| all of `logman-core/` | `crates/rudbman-core/` | `settings`/`profile`/`secrets`/`paths`. Only the profile schema is replaced |
| `logman-ssh/` | `rudbkit-ssh` in [rudbkit](https://github.com/xcomart/rudbkit), used directly by `rudbman-app` | M1. Only transport, auth and host keys are inherited; shell and SFTP dropped, forwarding added (§9). Written here first, then moved to rudbkit with the profile's tunnel block and the JVM bootstrap (§3.3) |
| `known_hosts.rs`, `verifier.rs` | `rudbman-core` / `rudbman-app` | Host key storage and the confirmation dialog |
| `vendor/gpui/`, `vendor/gpui_platform_linux/`, `vendor/gpui_platform_macos/`, `vendor/gpui_platform_windows/` | `vendor/` in [rugpui](https://github.com/xcomart/rugpui) (§3.2) | **Leave the `RULOGMAN PATCH` comments exactly where they are** — rugpui's copy is now the single one rulogman and rudbman both take. Do not remove them before upstream grows its own answer |

What is not brought over: `logman-pty`, `logman-term`, `terminal_view.rs`,
`file_panel.rs`, `connection.rs` (SSH shell only), `files.rs`, and
`logman-ssh`'s `sftp.rs`.

The table above is the record of the port as it was made, and several of its
destinations have moved on since. `rudbman-ui`, and the editor and grid that
grew on top of it, are now [rugpui](https://github.com/xcomart/rugpui), and the four
vendored gpui crates went with them; `theme_editor.rs`, `caption.rs` and
`pane_tree.rs`'s generic core followed into `rugpui-shell` (D11), which is also
where the self-updater and the about and update dialogs now live. §3.2 has the
shape that resulted; the rows are left as written because they are what was
copied, from where, and when.

`ui/scheme_picker.rs` previews terminal color schemes, but its shape carries
over almost unchanged as an editor-theme preview. Copy it, then rework it.

### 2.2 jdbgen (`~/Work/jdbgen`) — the Java layer

This is where the bridge JAR starts. What is inherited:

- `types/db/DBMeta.java` (417 lines) — the per-driver `URLClassLoader`, the
  direct `Driver.connect` call that bypasses `DriverManager` (avoiding the
  global driver registry), `ReentrantLock`-based connection serialization, the
  keep-alive scheduler, and schema/table/column lookups
- `types/db/SqlTypes.java`, `DBColumn`, `DBTable`, `DBSchema`, `DBMetaModel`
- `utils/ClassUtils.java` — scans a JAR for classes implementing
  `java.sql.Driver` (driver class auto-detection in the driver registration UI)
- `utils/MavenREST.java`, `ui/MavenExplorer.java` — driver JAR downloads from
  Maven Central. **The logic is ported to Rust** (HTTP is better done in Rust)
- `template/TemplateManager.java` — the script extraction template engine. M4
  settled that it stays in Java and rides in the bridge (§12.3)
- `resources/icons/*.png`, 13 of them — driver icons

**What DBMeta does not have and has to be written fresh**: foreign keys
(`getImportedKeys`/`getExportedKeys`), indexes (`getIndexInfo`), primary keys
(`getPrimaryKeys`), views/procedures/sequences, DDL reconstruction, and query
result schemas from `ResultSetMetaData`.

---

## 3. Repository layout

```
rudbman/
├── Cargo.toml                  workspace. gpui from crates.io, patched
│                            from rugpui's vendor/ by [patch.crates-io]
├── docs/architecture.md        this document
├── bridge/                     Gradle project → rudbman-bridge.jar
│   ├── build.gradle
│   └── src/main/java/comart/rudbman/bridge/
├── runtime/                    jlink output (produced at build time, .gitignore)
├── assets/                     icons
├── packaging/                  linux/macos/windows packaging
└── crates/
    ├── rudbman-core/           settings, profiles, secrets, paths, known_hosts;
    │                            the tunnel block is rudbkit-core's
    ├── rudbman-jdbc/           JNI. Session workers, wire codec, LOBs; the JVM
    │                            bootstrap is rudbkit-jdbc's, under rudbman's name
    ├── rudbman-sql/            SQL lexer, dialects, formatter, completion index
    ├── rudbman-erd/            ERD model, layout, canvas, SVG export
    └── rudbman-app/            the binary
```

and, beside it rather than inside it:

```
rugpui/                           github.com/xcomart/rugpui
├── vendor/gpui{,_linux,_macos,_windows}/
│                            rulogman's patched copies
└── crates/
    ├── rugpui/                   gpui widget kit + UI theme + editor theme
    ├── rugpui-grid/              virtualized result grid widget
    ├── rugpui-editor/            multi-line code editor widget
    └── rugpui-shell/             the layer above the widgets: window chrome,
                                self-updater, about/update dialogs, pane tree,
                                palette catalog + editor, form pieces
```

and the database half of the same idea:

```
rudbkit/                          github.com/xcomart/rudbkit
└── crates/
    ├── rudbkit-core/             TunnelConfig/TunnelAuth, URL helpers, the
    │                            validate-then-save order of a connection dialog
    ├── rudbkit-ssh/              SSH local port forwarding: transport, auth,
    │                            host key verification, the lease pool
    └── rudbkit-jdbc/             JVM discovery and start-up, the bridge JAR path
```

### 3.1 Crate dependency direction

```
rudbman-app
 ├─→ rudbman-erd ─┐
 ├─→ rugpui-grid    │
 ├─→ rugpui-editor  ┼─→ rugpui ─→ gpui
 ├─→ rugpui-shell ──┘
 ├─→ rudbman-sql
 ├─→ rudbman-jdbc ─┬→ rudbkit-jdbc
 │                 └→ rudbman-core
 ├─→ rudbkit-ssh ──→ rudbkit-core
 └─→ rudbman-core ──→ rudbkit-core
```

`rudbman-app` also names `rudbkit-core` directly, for the save order its
connection dialog shares with the other applications' (`rudbkit_core::save`),
and for the URL placeholder helpers (`rudbkit_core::url`).

`rudbkit-ssh` and `rudbman-jdbc` (with `rudbkit-jdbc` beneath it) **know
nothing about each other**. The tunnel only opens a local port, and a JDBC session is an ordinary connection aimed at
that port. What ties them together is the session orchestration in
`rudbman-app` (§9.3).

There are no reverse dependencies. `rudbman-jdbc` **knows nothing about gpui**
— it exposes a purely synchronous API, and coupling it to the UI thread is
`rudbman-app`'s job. That boundary is what lets the JNI layer be unit-tested
without gpui.

`rugpui` knows nothing about databases, and neither does `rugpui-shell`. Same
discipline that kept logman's `ui/` modules ignorant of SSH — and the reason the
kit, and then the shell above it, could be lifted out of this repository at all.

### 3.2 The widget kit is a repository of its own

`rugpui`, `rugpui-grid`, `rugpui-editor` and `rugpui-shell` live in
[rugpui](https://github.com/xcomart/rugpui), because rudbman was the third
application carrying byte-identical copies of them. Nothing there knows what an
application does: the grid is pointed at a `GridSource` the host implements, and
the editor at a `Highlighter` — a line lexer the host supplies. That is the one
seam this move cut.

`rudbman-editor` used to call `rudbman_sql::lex_line` itself and used to hold a
`Dialect`. It no longer can: `rugpui-editor` is also the log viewer's editor and
the template editor's. So the call turned around, and
`crates/rudbman-app/src/sql_highlight.rs` is what stands where the dependency
edge used to be — a `Highlighter` that lexes with `rudbman-sql` in the dialect
of the session's driver and maps its tokens onto the palette's twelve slots.
Two things traveled with it: the comment toggle's `--`, and the fact that a
statement is `;`-terminated. What did *not* travel is
`rudbman_sql::statement_at`: the editor now cuts statements out of the spans it
is drawing anyway, stepping over a `;` the highlighter called part of a string
or a comment. That module's tests hold the two answers together across the
dialects where they could drift.

`rudbman-sql` gained one thing for the move, in `src/state.rs`: a `LineState` is
sixteen bytes and the editor stores four per line, so `LineStateCodec` packs one
into the other. Three of the four carries fit in a `u32`; a PostgreSQL dollar
quote's tag does not, so the codec keeps a side table and the code holds an
index into it.

`rugpui-shell` came out the same way and one layer up. It is not a widget: it is
the *application* pieces that turned out not to be about the application — a
window that draws its own title bar (the drag, the resize grips, the caption
buttons, the shadow band), an updater that downloads a GitHub release and
renames it over the installed copy, the about and update dialogs, a tree of
split panes, an editor for a palette, and the parts a settings form is built out
of. Every one of them was written here and then copied into the log viewer and
the generator.

Its contract with rudbman is three calls, all in
`crates/rudbman-app/src/app_identity.rs`, after
`rugpui_shell::init_process_identity(IDENTITY)`, which `workspace/bootstrap.rs`
makes before gpui starts:

- `rugpui_shell::init(IDENTITY, cx)` — the constants. The version is deliberately
  the *application's* `env!("CARGO_PKG_VERSION")`; the shell has one of its own
  and it is not this one. `IDENTITY` also carries the Windows uninstall key,
  which is a published identifier of rudbman and one corner of a triangle with
  `packaging/windows/rudbman.iss` and the winget manifests — the test beside it
  is what keeps two of those corners together.
- `rugpui_shell::set_strings(…)` — one line over `rust-i18n`. The shell looks its
  words up by the keys `locales/*.yml` already carried, so adopting it changed
  no translation; interpolation is the shell's, which is what lets it fill a
  `%{app}` into a line whose key never mentioned one.
- `rugpui_shell::set_update_policy(…)` — reading and writing `ignored_update` in
  rudbman's own `settings.json`.

What stayed here is what the shell cannot know: the `Workspace`, what a tab is
(`PaneItem` and the `PaneLookup` extension over `Pane::position`), the body of
the settings form, rudbman's own icon table, the `i18n!` invocation and its
locale files, the grid's context-menu rows, and the packaging comparison. So is
the restart after an update: the shell reports `UpdateDialogEvent::Installed`
and the `Workspace` decides that means `cx.restart()`.

Two spellings of one setting survive the split. `rudbman_core::TitlebarStyle`
has to stay free of gpui because `rudbman-core` reads and writes
`settings.json`; `rugpui_shell::TitlebarStyle` cannot, because the chrome around
it is gpui. `workspace/bootstrap.rs`'s `chrome_titlebar` is the one line between
them, and a test in `workspace/tests/settings.rs` asserts that both serialize to
the same two `snake_case` words.

The four patched gpui crates went to rugpui with the widgets, and rudbman's
`[patch.crates-io]` table points at that copy. Cargo reads only the
root workspace's patch table, so rugpui's own does not reach this build.

### 3.3 The database plumbing is a repository of its own too

What rugpui did for the widgets, [rudbkit](https://github.com/xcomart/rudbkit)
does for the parts of a database client that are not about this one: the SSH
tunnel (`rudbkit-ssh`), the profile's tunnel block and the order a connection
dialog validates and saves in (`rudbkit-core`), and finding and starting a JVM
with a bridge JAR on its class path (`rudbkit-jdbc`). All three are pinned to
one revision in the root `Cargo.toml` and bumped together.

rudbman names them directly; no rudbman crate re-exports one of them under its
own name:

- `rudbkit-ssh` is a dependency of `rudbman-app`. The tunnel's integration
  tests — the hermetic `tunnel.rs` and the in-process bastion of `e2e.rs` —
  live in rudbkit with the code. §9 describes what the crate does.
- `TunnelConfig` and `TunnelAuth` are imported from `rudbkit-core` wherever
  they are used, and so are the URL helpers (`rudbkit_core::url`). The
  profile's tunnel block is `rudbkit_core::TunnelConfig`; `rudbman-core` keeps
  everything rudbman persists: settings, profiles, drivers, the keychain slots
  and `known_hosts`.
- `rudbman-jdbc` wraps `rudbkit_jdbc::Jvm` and `JvmConfig` with rudbman's
  `RuntimeIdentity` (`src/jvm.rs`) — its name, the bridge's entry class and
  the `RUDBMAN_JAVA_HOME`/`RUDBMAN_BRIDGE_JAR` overrides — and owns everything
  above the VM: the session workers, the
  wire codec, LOB files and the bridge protocol.

---

## 4. The JNI layer (`rudbman-jdbc`)

### 4.1 JVM lifecycle

- **One** JVM instance per process, held in a `OnceLock<Jvm>` in `rudbkit-jdbc`
  (the `JavaVM` plus the cached method ID).
- `jni = { version = "0.22", features = ["invocation"] }`.
- **`DestroyJavaVM` is never called.** It cannot be trusted, and process exit
  cleans up anyway.
- The JVM is created on a **dedicated background thread**. On macOS gpui owns
  the main thread, and the creating thread has to stay alive.
- Runtime location is resolved in this order:
  1. The bundled runtime beside the executable — `<exe_dir>/runtime` (the flat
     distribution folder on Windows and Linux), then `<exe_dir>/../runtime`
     (`Contents/runtime` inside a macOS `.app`)
  2. The `RUDBMAN_JAVA_HOME` environment variable
  3. `JAVA_HOME`
  The resolved runtime's `libjvm` is loaded directly (`JavaVM::with_libjvm`);
  the process's `JAVA_HOME` is never changed. When no candidate holds a JVM
  library, `JavaVM::new()` falls back on its own lookup.

JVM options (fixed):

```
-Djava.class.path=<bridge.jar>
-Djava.awt.headless=true
-Xrs                      # Keeps the JVM from intercepting SIGINT/SIGTERM handlers.
                          # Without it, Ctrl-C and closing the window get swallowed.
-Xss2m                    # Deep stacks in some drivers, Oracle above all
-Xms32m                   # Starts small. Left alone, the heap starts with a 64th of the
                          # machine's memory, and no collection runs until much of that is used.
-XX:MinHeapFreeRatio=10
-XX:MaxHeapFreeRatio=30   # Gives back what a large result no longer needs.
                          # Left out when the user's extra arguments name the same options
-XX:+UseSerialGC          # A desktop tool's heap is small. Parallel GC threads are waste.
                          # Left out when the user's extra arguments name a collector
-Duser.language / -Duser.country   # Match the app locale so driver error messages match
```

`-Xmx` is exposed as a setting (default 1g). A large result-set fetch hits the
JVM heap first.

### 4.2 Thread model

```
gpui UI thread
    │  Command + oneshot reply channel
    ▼
Session worker thread  ──  stays attached for its whole life (one attach_current_thread)
    │  Bridge.call(op, handle, arg, req)
    ▼
Java: session object (one Connection + a child ClassLoader)
```

- One worker thread per connection. The worker drains its command queue
  serially. The thread-unsafety of a JDBC connection is structurally resolved
  right here.
- The worker stays attached. Attaching and detaching per command makes the JVM
  build a thread structure every time.
- **Cancellation is the one exception**: `CANCEL` has to arrive on another
  thread while the worker is blocked. The cancellation path attaches and
  detaches per call — it is a rare event. The panes of a connection share its
  session, so each run of a query tab and each load of a data tab takes a
  `CancelToken` of its own: its number travels in `arg` with `EXECUTE` and
  `CANCEL`, and a cancel stops that run's statement and no other pane's. Once
  the token is stopped nothing more starts under it — neither a statement still
  waiting behind another pane's nor the rest of a script.
- The UI awaits worker replies via `cx.background_spawn`. The UI thread never
  blocks.
- A worker thread panic kills the session but not the process. JNI calls happen
  inside a `catch_unwind` boundary.

### 4.3 The bridge entry point

The Java side has **exactly one static method**:

```java
package comart.rudbman.bridge;

public final class Bridge {
    /**
     * @param op     operation code (§4.4)
     * @param handle session/cursor/job handle. Its meaning depends on the operation. 0 = none
     * @param arg    integer argument for hot paths (FETCH's max rows, etc). Avoids JSON parsing
     * @param req    request body. JSON UTF-8, or null
     * @return       response envelope (§4.5). Never null, never throws
     */
    public static byte[] call(int op, long handle, long arg, byte[] req);
}
```

Rust caches a single `jmethodID`. The Java side wraps every body in try/catch
and turns exceptions into the error tag of the response envelope — **which
removes JNI exception checks from the happy path entirely.** `ExceptionCheck`
only fires in fatal situations such as OOM.

New features arrive as new operation codes. The JNI signature stays the same
forever.

### 4.4 Operation codes

| Code | Name | handle | arg | req | resp |
|---|---|---|---|---|---|
| `0x01` | `OPEN_SESSION` | — | — | JSON connection spec | JSON `{session}` |
| `0x02` | `CLOSE_SESSION` | session | — | — | — |
| `0x03` | `PING` | session | — | — | JSON `{ok, elapsed_ms}` |
| `0x04` | `SESSION_INFO` | session | — | — | JSON DB product, version, feature flags |
| `0x10` | `DESCRIBE` | session | — | JSON `{kind, …}` | JSON |
| `0x20` | `EXECUTE` | session | request, 0 = none | JSON `{sql, params, fetch_size, max_rows, timeout_s, server_cursor}` | JSON `{cursor, columns[], update_count, has_result_set, has_more}` |
| `0x21` | `FETCH` | cursor | max rows | — | **binary batch** (§4.6) |
| `0x22` | `MORE_RESULTS` | cursor | — | — | JSON, same shape as `EXECUTE` |
| `0x23` | `CLOSE_CURSOR` | cursor | — | — | — |
| `0x24` | `CANCEL` | session | request, 0 = all | — | JSON `{canceled}` |
| `0x25` | `LOB_READ` | cursor | — | JSON `{id, offset, length}` | binary |
| `0x30` | `SET_AUTOCOMMIT` | session | 0/1 | — | — |
| `0x31` | `COMMIT` | session | — | — | — |
| `0x32` | `ROLLBACK` | session | — | — | — |
| `0x40` | `JOB_START` | session | — | JSON job spec (§6) | JSON `{job}` |
| `0x41` | `JOB_POLL` | job | — | — | JSON progress |
| `0x42` | `JOB_CANCEL` | job | — | — | JSON `{canceled}` |
| `0x50` | `PROBE_DRIVER` | — | — | JSON `{jars[]}` | JSON `{classes[], services[]}` |

`DESCRIBE`'s `kind`: `catalogs`, `schemas`, `tables`, `columns`,
`primary_keys`, `imported_keys`, `exported_keys`, `indexes`, `procedures`,
`functions`, `sequences`, `triggers`, `ddl`, `type_info`, `users`, `roles`,
`privileges`, `role_members`.

The default response shape is `{kind, items[]}`, but **`ddl` alone is
`{kind, ddl, source}`** — the DDL of one table is one document, and a
one-element array only adds an unwrap on the receiving side. A `ddl` request
takes `source: auto|native|metadata`: `native` is the path where the database
hands over its own DDL (MySQL's `SHOW CREATE TABLE`, H2's `SCRIPT`),
`metadata` is the fallback that reconstructs it from JDBC metadata, and `auto`
(the default) tries native and falls back. Reconstructed DDL is a display aid —
CHECK constraints, triggers and partitions are not in JDBC metadata and do not
come out. Items of `procedures`/`functions` carry `parameters[]` inline (so a
schema with 200 routines does not cost 200 round trips). `sequences` has no
standard JDBC API, so it is a per-dialect catalog query, and a database that
is not known yields an empty list rather than an error. Neither have the four
security kinds (`meta/Security.java`): each product's catalog views, several
queries a kind whose results are merged, so that a login without the rights
to the administrator's views still lists what it can see. `users` and
`roles` items carry `name` (`user@host` on the MySQL family), `remarks` and
`properties` as `[label, value]` pairs; `privileges` takes the principal in
`name` and `principal: user|role`, and answers one grant an item at one of six
levels; `role_members` answers who holds the role in `name`. `SESSION_INFO`'s
`security` says whether the product has any of this, which is what offers
**Users and roles…** on a connection. That dialog (`security_dialog.rs`, over
the model in `security.rs`) lists them and changes them: every edit is staged
as a `Change`, `plan` orders the statements (creates, password and lock
changes, revokes, grants, drops) and writes them on the Rust side —
`rudbman-sql`'s `grant` (`GRANT`/`REVOKE`, `GrantSpelling` per dialect) and
`account` (`CREATE`/`ALTER`/`DROP USER` and `ROLE`, `AccountSpelling`) — and
they run through `struct_pane::apply_alter`, one at a time, each committed,
as the explorer's drops do. A password is held as a `Secret`, masked in the
review, revealed only in the plan that runs, and masked again in a failure's
message; none of it passes through the query history or the log.

Why `DESCRIBE` branches on request JSON: the kinds of metadata will keep
growing, and adding an operation code for each one lets the Rust and Java
tables drift apart. Metadata is called rarely, so the JSON parsing cost is
negligible.

Operations and `kind`s that are not implemented yet answer with a
`kind: "protocol"` error saying **"not implemented"**. **That has to be
distinguishable from "unknown"** — the first is something you can wait for, the
second means the two tables have drifted apart.

#### `has_more` is a hint

JDBC has no non-destructive lookahead. There is **no** way to learn whether
another result exists without consuming the current one. So `has_more` on the
wire, despite its name, is only a conservative hint that "`MORE_RESULTS` might
return something". The Rust side therefore reads the field under the name
`may_have_more` — a name that promises a guarantee is a name callers will
believe.

**Do not trust a single value; loop until it comes back `false`.** Exhaustion
is a response where all three hold at once: `has_more: false`,
`update_count: -1`, and no `columns`.

#### `EXECUTE`'s `params`

A bind parameter takes one of two forms:

```json
"params": [42, "text", true, null,
           {"type": "decimal",   "value": "123456789012.12345678"},
           {"type": "timestamp", "value": "2026-08-04 09:30:00"},
           {"type": "bytes",     "value": "<base64>"}]
```

Bare JSON scalars are used only for integers, strings, booleans and null.
`f64`, `decimal`, `date`, `time`, `timestamp` and `bytes` **must be sent in the typed
form.** The reason is the same one §4.6 gives for forbidding it in the other
direction — send a `DECIMAL(20,8)` as a JSON number and it arrives rounded, and
that cannot be undone.

LOB bind parameters use `{"type":"blob_file"|"clob_file","value":"<snapshot path>","length":N}`.
The length is bytes for binary data or UTF-16 code units for character data;
the bridge uses length-bearing JDBC stream overloads for driver compatibility.
`Param::Lob` owns the immutable `LobFile` for the entire execution. The in-process
bridge opens binary or UTF-8 character streams, binds them to the prepared
statement, and closes them on success or failure. File replacements are copied
to private snapshots before staging, so later changes to the selected file
cannot alter the value approved in Apply. Apply previews show type and byte
length without embedding a large body or an internal path in SQL.

### 4.5 Response envelope

```
u8  tag       0 = OK, 1 = ERROR
    payload   on OK, the per-operation body (JSON or binary); on ERROR, JSON
```

Error JSON:

```json
{
  "kind": "sql | driver | io | protocol | interrupted | internal",
  "sql_state": "42S02",
  "vendor_code": 942,
  "message": "ORA-00942: table or view does not exist",
  "causes": ["…"],
  "stack": "…"
}
```

`sql_state` and `vendor_code` have to be there for the UI to tell "no such
table" from "no permission" and guide the user differently. `stack` goes only
into the debug log and is never shown to the user.

**Branch on the first two characters of `sql_state` — the class — not on the
whole code.** Even standards-abiding drivers disagree on the last two: for a
missing table H2 says `42S04` while others say `42S02`. Class `42` (syntax
error or access rule violation) is as far as the reliable part goes.

### 4.6 The result batch binary codec (`RDB1`)

Little-endian throughout.

```
Batch  := Header Column*
Header := "RDB1"(4B) | u32 col_count | u32 row_count | u8 flags
          flags bit0 = this is the last batch
Column := u8 kind | u32 payload_len | payload
```

`payload` always starts with a **validity bitmap**: `ceil(row_count/8)` bytes,
where a set bit means non-null. The per-kind values follow.

| kind | Name | Value layout |
|---|---|---|
| 0 | `NULLS` | none. every row is NULL |
| 1 | `I64` | `row_count × i64` |
| 2 | `F64` | `row_count × f64` |
| 3 | `BOOL` | packed bits |
| 4 | `STR` | `u32 offsets[row_count+1]` + UTF-8 bytes |
| 5 | `BIN` | same layout as `STR`, raw bytes |
| 6 | `LOB` | `row_count × (u64 lob_id, u64 size)`. The body comes from `LOB_READ` |

**`DECIMAL`, `DATE`, `TIME`, `TIMESTAMP`, `UUID`, `INTERVAL`, arrays and other
vendor types all travel as `STR`, carrying their canonical text
representation.** Because:

- what the grid ultimately does is display text
- flattening a `BigDecimal`'s precision and scale into an f64 cannot be undone
- time zone hell does not get moved into Rust. The text the driver gave is the
  truth
- sorting is the server's job via `ORDER BY`. No client-side numeric sort is
  needed

Logical types (the `java.sql.Types` value, type name, precision, scale,
nullability, auto-increment) ride in `columns[]` of the `EXECUTE` response
JSON. The codec's `kind` is **physical encoding only**; presentation decisions
such as right alignment, NULL rendering and copy format come from the logical
type.

LOB bodies are never inlined into a batch. The bridge snapshots each fetched
BLOB/CLOB into a private temporary file before advancing the JDBC row, because
LOB locators can expire on the next row. `LOB_READ` uses an opaque `id` within
the current cursor result, with byte offsets and a length from 1 to 1,048,576.
It returns raw bytes, or an empty payload at EOF; character bodies are UTF-8,
and a chunk may end inside a character. Invalid ids and ranges are rejected.
The Rust fetch path copies these chunks into reference-counted `LobFile`
snapshots before `MORE_RESULTS` or cursor closure. This uses bounded memory
and requires temporary disk space for fetched LOBs, including values the user
never opens. It deliberately preserves the fetched value instead of re-running
SQL against data that may have changed. Bridge files are released at result
advance/closure; Rust files live until the last result, edit, dialog or apply
parameter releases them, including after disconnection.

#### Codec norms — what the encoder and the decoder must agree on

These are the places the spec leaves open. Diverge on any of them and it
silently draws the wrong data.

- **Bitmap bit order is LSB first.** Row `i` → byte `i >> 3`, bit `i & 7`.
  Packed `BOOL` values follow the same rule.
- **The validity bitmap is always present.** Even `NULLS` (kind 0) carries an
  all-zero bitmap; what is omitted is only the value area.
- **The kind of a given column may differ from batch to batch.** Any column
  that is all NULL within a batch collapses to `NULLS`. **The decoder must
  re-read the kind on every batch, not once per cursor.** `columns[].kind` in
  the `EXECUTE` response is only a hint.
- **NULL rows still occupy their slot in a fixed-width value area** (zero
  filled). No rank computation counting preceding non-nulls is needed.
- **In `STR`/`BIN`, NULL and the empty string are both zero-length slices.**
  Only the bitmap tells them apart.
- **When `row_count == 0`, every column is `NULLS`.** That makes the edge case
  where `STR` would need `offsets[1]` disappear.
- **The last-batch flag (bit0) is set only when the driver has exhausted the
  rows.** A batch that fills the requested maximum exactly has `flags = 0`, and
  the next `FETCH` returns 0 rows with bit0 set.
- **`payload_len` covers the bitmap and the value area together.**
- **The unit of a LOB's `size`** is octets for a binary LOB and characters for
  a character LOB. `0xFFFFFFFFFFFFFFFF` means the driver did not report a size.

#### Where type mapping took a judgment call

- **`BIT` splits on precision.** `≤1` becomes `BOOL`, anything larger becomes
  `BIN` — MySQL's `BIT(n)` returns a byte string.
- **`LONGVARCHAR`, `LONGNVARCHAR` and `LONGVARBINARY` use `LOB` references.**
  These include drivers that report large text/binary columns without JDBC
  Blob/Clob wrappers. Stream getters preserve bounded fetch memory.
- **`REAL` travels as `F64`.** A 32-bit float is widened to 64 bits, so unless
  Rust displays it at f32 precision, `0.1` shows up as `0.10000000149011612`.

### 4.7 Driver isolation

One child `URLClassLoader` per driver (parent = the bridge's own loader).
`DriverManager` is not used; `Class.forName(cls, true, child)` →
`Driver.connect(url, props)` is called directly. `DriverManager` is a global
registry, so when two drivers both claim the same URL prefix there is no
telling which one wins.

When `Driver.connect` returns `null`, the JDBC spec means "I do not understand
this URL". That is not an exception, so it is checked explicitly and reported
to the user as "the driver does not accept this URL" (jdbgen already does this).

Sessions that use the same driver share a loader. Building a new loader per
session repeats the driver's static initialization and leaks memory. Loaders
are cached keyed by their ordered list of canonical JAR paths, and closed when
the last session
using them closes.

---

## 5. The Java bridge JAR

```
comart.rudbman.bridge/
├── Bridge.java          the sole JNI entry point. op dispatch + exception → error envelope
├── Registry.java        handle ↔ object table (AtomicLong issuance, ConcurrentHashMap)
├── Session.java         Connection + ClassLoader + keep-alive  (inherited from DBMeta)
├── Loaders.java         URLClassLoader cache
├── Cursor.java          Statement + ResultSet + batch encoder
├── codec/BatchWriter    the §4.6 encoder
├── meta/Describe.java   DatabaseMetaData lookups → JSON
├── meta/Ddl.java        DDL reconstruction (per dialect)
├── meta/Vendor.java     what the bridge does differently per product; one
│                        meta/<Product>Vendor.java each, held by its Dialect constant
├── job/Jobs.java        shared frame for job threads, progress and cancellation (§6). Introduced in M4
├── job/ExtractJob.java  script extraction (§6, M4)
├── job/BackupJob.java   §6, M6
├── job/TransferJob.java §6, M6
├── template/            jdbgen's TemplateManager, inherited (§12.3 resolved — it stays in Java)
└── Json.java            Gson wrapper (§12.1 resolved — Gson is merged into the JAR)
```

Dependencies stay minimal. The heavier the bridge JAR gets, the heavier the
jlink image and the startup time get with it. The only runtime dependency is
Gson (§12.1), merged into the JAR.

`Session` **keeps** jdbgen `DBMeta`'s connection lock. The Rust worker already
serializes commands, but the keep-alive timer still runs concurrently.

---

## 6. The data plane — backup and DB-to-DB transfer (D4)

This is the most important design decision. **Row data never crosses the JNI
boundary.**

```
JOB_START { kind: "transfer", ... }   (handle = the source session)
   ↓
Java: source ResultSet → target PreparedStatement.addBatch → executeBatch
      the whole thing completes inside the JVM, on a separate job thread
   ↓
JOB_POLL → { state, rows_done, rows_skipped, rows_total, bytes, phase,
             errors[], eta_s }
```

Rust calls `JOB_POLL` periodically (around 200ms) and draws the progress card (phase plus row/byte counters).
Cancellation goes through `JOB_CANCEL`, which sets the job's cancel flag and
interrupts the statements in flight — with `Statement.cancel()`, or as
**streaming** below has it.

The transfer spec (settled in M6 — `JOB_START` is called with the source
session handle):

```
JOB_START { kind: "transfer",
            source_sql: "SELECT …",            // the query to run on the source session
            target_session: <i64>,             // a handle issued by OPEN_SESSION
            target_table: {catalog?, schema?, name},
            mode: "insert|upsert|truncate_insert",
            batch_size: 500,                   // the addBatch → executeBatch unit
            commit_every: 10000,               // target commit interval in rows. 0 = once at the end
            column_map: [{from, to}],          // omitted = source result column names verbatim
            on_error: "abort|skip|log" }
```

Transfer semantics (settled in M6):

- **Locking**: the source and target session locks are taken **in ascending
  `Session.handle()` order** and held for the whole stream. Releasing them
  mid-stream breaks the source ResultSet and the target transaction. The same
  session on both sides (a transfer into itself) is safe for the locks through
  `ReentrantLock` re-entrancy, and for the ResultSet as **streaming** below
  describes. `EXECUTE` on those sessions waits for the
  duration. The UI runs every job on the connection tab's one shared session,
  so that connection's queries wait until the job ends (a second session would
  be the way around it, as for extraction). `CLOSE_SESSION` first cancels any job that **uses that session on
  either side** — a job has to answer "do you use this session?" (looking only
  at the source makes closing the target session wait forever).
- **There are two things to cancel**: the source SELECT statement and the
  target batch statement are alive at once. Cancellation interrupts both.
- **Transactions**: auto-commit is turned off on the target and a commit
  happens every `commit_every` rows, plus once on normal completion. The
  original auto-commit state is restored on exit. On failure or cancellation
  the uncommitted tail is rolled back, and **the rows already committed stay
  committed** — `rows_done` shows that fact. If that rollback itself fails,
  the target session is marked unusable and must be reconnected. The UI also
  refuses to start a transfer into a session holding a query editor's
  uncommitted manual-commit writes.
- **A read-only target is refused twice.** The dialog lists a connection whose
  profile is read-only and disables "Transfer" with the reason under the form;
  the bridge rejects a target session that was opened with `read_only`
  synchronously, because several drivers take `setReadOnly` as a hint. A
  read-only source is read as any other.
- **The dialog never starts pointed at its own source.** The target connection
  defaults to the first open connection that is not the source's — one that can
  be written into before one that is read-only — and to none when the source's
  is the only one open; a target on the source's session
  naming the source's schema and table (compared case-insensitively, a blank
  schema counting as the same) disables "Transfer" with the reason under the
  form. The bridge has no such check: the guard is the UI's, because only the
  UI knows that two handles are one tab.
- **`truncate_insert` empties the table with `DELETE FROM`.** TRUNCATE is a
  minefield of dialect, privilege and transactionality. DELETE means the same
  thing everywhere and rolls back in the same transaction. The dialog asks
  before it starts one, naming the target connection and table and — once a
  `COUNT(*)` on the target session answers — how many rows will go.
- **upsert**: the conflict key is read from the target table's PK metadata. If
  there is no PK, `JOB_START` rejects synchronously. It branches by dialect —
  `ON CONFLICT … DO UPDATE` for PostgreSQL/SQLite, `ON DUPLICATE KEY UPDATE`
  for MySQL/MariaDB, `MERGE` for H2/Oracle/SQL Server/DB2. Any other (OTHER)
  dialect has no portable upsert, so it is rejected synchronously — better than
  quietly building a wrong statement.
- **`column_map`**: when omitted, the source result set's column names are used
  verbatim as target column names (quoted by the target dialect's rules).
  Malformed specs are rejected synchronously, but **errors that depend on the
  source result structure** (a map `from` that is not in the result, and the
  like) can only be known once the source query runs, so they are reported as
  a `failed` state early in execution.
- **`on_error`**: `abort` (the default) fails the job on the first row error.
  `skip` drops the row and counts it without recording it. `log` records the
  dropped row's error in `errors[]` — but **capped at 100** (past that it only
  counts; the `errors[]` of a job where a million rows all fail cannot come
  across JNI). Either way the number of dropped rows is reported as
  `rows_skipped` in the progress (always 0 for extraction and backup).
- **Binding uses `getObject`/`setObject`.** Type coercion is the target
  driver's business, and exotic types (arrays, vendor structs) failing to cross
  is a known edge — those rows take the `on_error` policy.
- **phase**: `"starting"` → `"transfer"` → `"done"`. `bytes` stays at 0 since
  there is no file. `rows_total` is `null` for the same reason as extraction.

Backup uses the same frame. `kind: "backup"` writes every table in a scope to
a file. Java does the file I/O too — on the side where the data is. The backup
spec (settled in M6):

```
JOB_START { kind: "backup",
            scope:    {catalog?, schema?},     // every TABLE-type table, name-sorted
            output:   {path, charset, newline},
            compress: "none|gzip",
            ddl:      {include, include_drop, constraints},
            objects:  {sequences, views, routines, triggers},
            data:     {include, insert_batch_rows} }
```

- A backup is **an extraction without object enumeration**: the `TABLE`-type
  tables in the scope are enumerated in name order and written by the same core
  as extraction. `objects: {sequences, views, routines, triggers}` (all off when
  absent) adds the other kinds, each through `DESCRIBE`/`ddl`, so the file is a
  schema dump: session settings → DROPs (with `include_drop`; FKs taken off
  first) → PostgreSQL extensions and enum/domain types → sequences → tables →
  routines and Oracle packages → views (ordered by the names their texts
  mention) → rows → FK ALTERs → counters (identity and sequence values) →
  materialized views → triggers. Routine and trigger bodies carry each client's
  statement delimiter (`DELIMITER ;;`, Oracle's `/`, SQL Server's `GO`, Db2's
  `--#SET TERMINATOR`). An object whose DDL cannot be read is left out and named
  in `errors[]`, and the job still ends `done`.
- **The INSERT section is topologically sorted by FK** (cycles fall back to name
  order), and the FKs are added after it, as pg_dump does: two tables that
  reference each other load at all only then. Enumeration and DDL order stay
  alphabetical.
- The catalog written into the script is not the one the driver reported but
  **the request's `scope.catalog`.** H2 answers with the live database name,
  and using it nails the script to a database of that name and gets in the way
  of restoring.
- The data mode is **INSERT only**. Many tables go into one file, CSV has no
  table boundary, and a template means something different per table. That use
  case is already served by extraction.
- With `compress: "gzip"` the output stream is wrapped in gzip. Progress
  `bytes` is **bytes written to the file after compression** (it has to match
  the file size).
- The phase, cancellation and partial-file rules are the same as extraction.

**Script extraction (M4) is the first tenant of the same frame.** It is a job
where row data flows into a file, so per §12.3's conclusion it lives on the JVM
side together with the template engine:

```
JOB_START { kind: "extract",
            objects: [{catalog?, schema?, name}],
            output:  { path, charset: "UTF-8", newline: "\n|\r\n" },
            ddl:     { include: true|false, include_drop: false,
                       constraints: "inline|alter" },   // FKs are always pushed to the end as ALTERs
            data:    { include: true|false, mode: "insert|csv|template",
                       template_path?, insert_batch_rows: 1,
                       where?: "…" },                   // valid only for a single object
          } → { job }
```

- DDL applies `meta/Ddl` over the object list, but writes it in the order
  **all CREATEs → all FK ALTERs**. Schemas exist whose circular references
  cannot be untangled by creation order.
- `mode: "insert"` follows the dialect's identifier quoting and literal
  escaping, and with `insert_batch_rows > 1` it groups rows into multi-VALUES.
  `mode: "template"` runs rows through the `template/` engine inherited from
  jdbgen — the template is a file the user picks in the extract dialog; no
  templates ship with the bridge.
- Progress and cancellation are `JOB_POLL`/`JOB_CANCEL`, exactly as for
  transfer.
- **Output file**: the job writes into a hidden sibling of the target and
  renames it into place only on success, so a failed or canceled job leaves an
  existing file untouched and no partial file behind.

Semantics the implementation settled (M4 — the contract the Rust side codes
against):

- **Streaming**: all three jobs read through `job/StreamingRead`, which has the
  driver hand rows over as the server sends them, so a table may be larger than
  the heap. What that takes differs per product and is `Vendor.streaming`'s to
  say; by default it is a fetch size. pgjdbc streams only inside a transaction,
  so on PostgreSQL auto-commit is off while one table is read and on again after
  it, whichever way the read ends; if it cannot be turned on again the session
  is marked unusable. A session in manual-commit mode keeps its transaction: the
  read is fenced with a savepoint and neither commits nor rolls back.
  Connector/J streams only at a fetch size of `Integer.MIN_VALUE`, and its
  connection does nothing else until the last row is read, which closing the
  result does too. Neither driver's `Statement.cancel()` reaches a query once
  its first rows are in: PostgreSQL's is canceled through
  `PGConnection.cancelQuery()`, MySQL's and MariaDB's by a `KILL QUERY` over a
  second connection, opened for it and checked to be on the same server.
- **A transfer into its own session** commits on the connection it reads from,
  which on PostgreSQL ends the read, and which MySQL refuses. There the source
  query runs on a second connection, opened as the session was and pointed at
  the session's database or search path, role, time zone and SQL mode. When
  there is none to be had, or the query fails on it — a temporary table is the
  session's alone — the session reads the result whole, into the heap.
- **Handle lifetime**: the `JOB_POLL` that first reports a terminal state
  (`done|failed|canceled`) unregisters the handle within that same call.
  Polls and cancels after that are `protocol` errors — once you have read a
  terminal state, stop polling. `CLOSE_SESSION` first cancels and releases that
  session's jobs (the job thread holds the connection lock, so without
  canceling, closing is blocked).
- **Spec errors are synchronous**: a bad `objects`/`mode`/`charset` and the
  like are rejected by `JOB_START` immediately with an error envelope. They do
  not become a failed job you have to poll for.
- **Locking**: a running job holds the session's connection lock for the
  duration of each section (one table's stream). `EXECUTE` on the same session
  waits meanwhile, so a UI that needs to query during an extraction opens a
  second session.
- **Progress**: `phase` goes `"starting"` → `"ddl"` →
  `"data:<schema>.<table>"` → `"done"`. `rows_total` and `eta_s` are `null`
  (there is no COUNT). `bytes` lags by up to a buffer (≤64KB) while running and
  is exact at the end. Elements of `errors[]` are §4.5 error envelope objects.
- **`ddl.constraints`**: `"alter"` (the default) keeps the FKs out of the
  creation order's way and **uses native DDL wherever that needs no parsing of
  vendor SQL**: H2 writes each FK as a statement of its own, Oracle's
  `DBMS_METADATA` omits them on request (`REF_CONSTRAINTS`) and scripts each
  one, and MySQL/MariaDB/SQLite keep them inline under `FOREIGN_KEY_CHECKS = 0`
  (SQLite checks no reference at `CREATE`). Other products are reconstructed,
  with each one's catalog filling in what JDBC metadata cannot carry — declared
  types, CHECK/UNIQUE constraints, computed columns and indexes on PostgreSQL,
  SQL Server and Db2, plus SQL Server's alias types, clustering, filtered
  indexes and extended properties (see `bridge/README.md`). `"inline"` prefers
  native with keys inline, like display DDL does.
- **CSV**: NULL is an empty unquoted field, the empty string is `""`
  (PostgreSQL's `COPY … CSV` convention — the two are distinguishable). A
  column-name header row is written. Newlines inside values pass through, and
  `output.newline` applies only to the record terminator.
- **Literals**: dates and times are quoted strings (the `DATE '…'` form is
  rejected by SQL Server), except on Oracle, where they are `TO_DATE`,
  `TIMESTAMP '…'` and `INTERVAL '…'` literals that no NLS setting reads
  differently. Booleans are `1/0` on Oracle/SQL Server/SQLite/MySQL/MariaDB and
  `TRUE/FALSE` elsewhere; a MySQL `BIT(n)` wider than one bit is `b'…'`.
  Binaries use per-dialect hex (`0x…`/`'\x…'`/`HEXTORAW`/`BX'…'`/`X'…'`). MySQL
  and MariaDB strings escape backslashes, and a `YEAR` is its four digits. Db2
  strings spell a line break as `CHR(10)`, because the CLP folds a statement's
  lines into one. SQLite values are written by their storage class, not the
  column's declared type. H2 arrays and JSON are `ARRAY[…]` and `JSON '…'`.
  Oracle has no multi-VALUES, so `insert_batch_rows` is forced to 1 there.
- **`include_drop`**: all DROPs come first, in reverse order, with `IF EXISTS`
  only on dialects that support it (Oracle and DB2 excluded, so a first run
  onto an empty target reports each missing object). Foreign keys come off
  before the tables, so a circular schema drops in any order.
- **The template model (per row)**: `table`/`schema`/`catalog`/`qualified`/
  `row_no`/`columns[]` (`name`/`value`/`literal`/`type_name`/`jdbc_type`), plus
  each column directly under its own name. `${a.b}` is not a nested path but a
  processor chain (jdbgen's rule).
- **Packaging note**: the template engine's EUC-KR padding width calculation is
  only correct when the jlink image contains the `jdk.charsets` module (without
  it, a heuristic fallback takes over).

The execute direction (script file → DB) needs no new operation. The file is
opened in the editor, run through `rudbman-sql`'s statement splitting, and
executed sequentially through the existing `EXECUTE` pipeline; per-statement
error reporting is already what the query pane's multi-result handling does.

`rows_total` is usually unknown. No up-front `COUNT(*)` is run; the progress
card shows the phase and a processed-row count.

---

## 7. The UI layer

### 7.1 Window structure

logman's self-drawn title bar and pane tree were inherited as they were, and
both have since moved to `rugpui-shell` (§3.2, D11): the chrome is
`rugpui_shell::chrome` and the split layout `rugpui_shell::pane`, instantiated here
as `PaneTree<Pane<PaneItem>>`. What a tab *is* stays in
`crates/rudbman-app/src/pane_tree.rs`, along with the lookups that decide
whether opening an object makes a tab or brings one forward.

```
┌ Title bar (tabs = connection sessions) ─────┬ Window buttons ┐
├─────────────┬────────────────────────────────────────────────┤
│ Explorer    │  pane_tree (splittable)                        │
│ tree        │  ┌────────────────────────────────┐            │
│             │  │ SQL editor                     │            │
│ Server      │  ├────────────────────────────────┤            │
│ └ Schema    │  │ Result grid / messages / plan  │            │
│   ├ Tables  │  └────────────────────────────────┘            │
│   ├ Views   │  or table detail / ERD canvas / query builder  │
│   └ Procs   │                                                │
├─────────────┴────────────────────────────────────────────────┤
│ Status bar (connection, transaction state, rows, elapsed)    │
└──────────────────────────────────────────────────────────────┘
```

The shape the implementation settled on (M3–M4): the work area is **a document
per connection**. Every connection tab along the top carries its own
`WorkArea` (pane tree, split ratios, active pane, query numbering), and
switching tabs swaps the entire document. Each pane holds not a single piece of
content but **a list of mini-tabs** (`PaneItem::TableDetail | Query | Erd |
TableData | TableStruct | QueryBuilder`), and activating the same object again moves to the open tab
instead of adding a new one. The explorer keeps tree data for every connection
but draws only the active connection's roots — switching is a pure filter, so
there is no round trip. A connection that opens has its root expanded and the
tree walks down to the catalog and schema the session landed in
(`SESSION_INFO`'s `catalog`/`schema`), opening each level as it arrives and
selecting it unless the user has picked something meanwhile. **Closing** a connection tab saves its workspace and tears the live document
down (panes releasing their session handles and cursors is the cleanup path of
§9.3), and when a connection **drops**, the tab stays but query panes detach:
the SQL and the rows already received remain readable, only execution is
refused.

One discipline runs through this whole structure: gpui does not clean up focus
when the focused element leaves the render tree, and it resolves actions and
key bindings against the focused element of the **last frame it drew**. Every
path that hides or removes a subtree (sidebar toggle, closing a tab or pane,
switching connections) has to take focus back within the same update, or every
menu and shortcut afterwards is silently dropped.

A second discipline guards work against gestures that do not mean to destroy
it. Every dialog is a child of the workspace root, so a chord pressed inside one
still matches the `Workspace` key context; the workspace's own commands are
registered through `unless_held`, which ignores them while a dialog — or a sheet
the active pane has put up over itself, such as an apply preview — is on
screen. A dialog that wants one of those chords binds it in a key context of its
own, which gpui prefers for being deeper. The extraction, transfer and backup
dialogs are never closed under a running job: a press on the backdrop does
nothing (`Modal::backdrop_dismisses(!running)`), `Escape` asks whether to stop
the job, and `close_overlays` leaves the card standing and reports that the
screen is not clear, so no other dialog opens over it.

Dialogs say what `Enter` and `Escape` mean through `rugpui::Modal`'s options
rather than through key handlers of their own. A question about a write — the
write confirmation, the data and structure apply previews, the discard
question — puts the keyboard on Cancel when it opens (`initial_focus`), so an
`Enter` meant for the editor or grid behind it answers no rather than yes, and
lets `Escape` decline (`escape_dismisses`); the close question does the same
with Save over a file and Cancel over a connection. The connection dialog's
`Escape` and backdrop both go through one `dismiss_guard` that peels whatever
is layered on the form (driver manager, driver list, delete confirmation) and
then asks over unsaved edits, and `Enter` in one of its fields is Connect
(`on_confirm`) while nothing is asking. The job dialogs' `Enter` starts from a
complete form and closes a finished job. The workspace's own `Escape` binding
(`DismissDialog`) stays as the way in for a focus outside a card.

Every close — a tab, several tabs, a pane, a connection tab, the application —
goes through `Workspace::request_close` (`workspace/closing.rs`). A tab with
staged edits refuses, bringing itself forward to say why, whichever door the
close came through; a query tab bound to a file with changes the file lacks
asks Save / Don't save / Cancel, one tab at a time; a connection with an
uncommitted transaction (which the bridge rolls back as the session closes) or a
running statement asks once. Quitting, closing the window — the caption's
button, Alt+F4, the platform's own title bar, macOS's red button — and the
restart an update ends in all go through the window's close guard
(`rugpui_shell::CloseGuard`, the last child of the root), which lists
everything at stake (`Workspace::unsaved_work`) and offers Save all for the
file-bound tabs (`Workspace::save_all_files`); the guard reads state only,
since the platform asks it synchronously. After each answer the close is run again
from the top rather than resumed, so a tab saved meanwhile is not asked about
and a tab gone meanwhile is not closed twice. On Linux and Windows `Ctrl+W`
closes the tab on top; on macOS `Cmd+W` remains "close pane" for now.

Menus open from the keyboard as well as the pointer. `F10` (off macOS, where
the ☰ button is) opens the application menu, and the button itself is a tab
stop. `Shift+F10` and the Menu key (`rugpui::OpenContextMenu`) open the menu of
the surface that has the keyboard — the explorer's selected node, the SQL
editor at its caret (`EditorView::caret_bounds`), a data or result grid over
its cursor cell, a focused saved connection on the welcome screen — and every
menu opened that way starts on its first row (`highlight_first`). Neither the
tree nor the grid says where its rows are, so those menus hang just inside the
surface's top edge, read from a `canvas` drawn over it. The tab strips and the
ERD and builder canvases are pointer-only: a strip never holds the keyboard,
and a canvas menu is about whatever is under the pointer. A middle click on a
tab closes it through the same `request_close` as its × button.

The **Interface size** setting is the scale every widget is drawn at
(`rugpui::set_ui_scale(ui_font_size / 14)`, applied with the palettes at
start-up, on apply and in the live preview). The shell's own sizes follow it:
text through `rugpui::TextSize` (11/12/13/14 → `Xs`/`Sm`/`Body`/`Title`) or
`rugpui::scaled` for the odd one, and the heights that hold text — the toolbar
(which must match the tab strip's own scaled height), the status bar, pane
toolbars, log and completion rows — through `rugpui::scaled`. So do the
icons the app draws itself (`icons::icon`, the query toolbar's buttons and
their glyphs, the explorer's object marks and status dot, the panel headers,
the notice's close button, the caption's app icon), the swatches and tags that
stand beside text, the widths that hold text (list columns, the welcome list,
the completion popup, short fields such as a port or a batch size, the
structure editor's columns, the query builder's pickers and form) and the
panel widths handed to `modal` — which rugpui caps at the window. Borders,
gaps, paddings, corner radii, scroll bar and divider thickness, resize grips
and the user-dragged explorer width stay fixed; so do the SQL and DDL editors'
heights, which hold text in the editor's own font size, and the ERD and query
builder canvases, which have a zoom of their own. At the default 14 pt the
scale is 1.0 and nothing moves. The macOS traffic-light offset is still the
1.0 one.

The connection, driver, settings, extraction, transfer and backup forms size
their label column to the widest label in the language on screen
(`rugpui::fit_label_width`, measured each frame from the dialog's
`form_labels`, between 96 and 200 px at scale 1.0), so a German or Russian
label is not broken mid-word and every row of a form lines up. A new row needs
its label added to that list.

Feedback that belongs to no pane goes to a toast (`rugpui_shell::show_toast`,
drawn by `toast_stack()` as the root's last child, above the status bar): a
chord that opens a tab over no session (`Workspace::say_not_live` — no
connection, still connecting, failed or ended), a `.sql` file that could not be
read, a builder table whose columns could not be read, and a keychain that is
unavailable at start-up. A pane's own messages stay in its notice band
(`crate::notice`), where they sit beside what they are about.

Workspaces are saved as `workspaces/<profile-uuid>.json` in the configuration
directory. The versioned snapshot holds all six tab kinds, tab order and custom
names, the selected tab in each pane, the active pane, nested splits and ratios,
query/builder counters, SQL drafts with their selections and editor split,
the file a query tab is bound to and whether its draft held unsaved changes,
table-data sorting, detail sub-tabs, and the builder's query and box positions.
Splitting a pane copies its selected tab into a distinct view in the new pane,
including its draft and custom name. Object clones bypass the normal navigation
lookup, and each copy survives a restart. Closing a pane's last tab removes that
pane and collapses its split, except that the final pane stays empty. Closing a
background pane does not steal focus from the foreground pane. Tabs are
dragged to reorder a strip or to move into another pane (a drop on a pane body
lands after its last tab, and an emptied source pane collapses), and connection
tabs are reordered by dragging along the title bar.

Tab names are changed from the tab context menu; a blank name restores the
default title. Names follow the tab's entity identity while it is open.

Changes are coalesced into an autosave, with atomic replacement on a background
thread. Closing a connection, closing the window, and quitting flush the latest
snapshot before its views disappear. Restore happens only after a successful
connection, binds targets to the new session identity, and preserves foreground
focus when another connection finishes opening. A bound query tab whose draft
was saved clean, or empty because it was past the draft size limit, is refilled
from its file, and saves wait until that read is in. A failed connection cannot
replace an existing workspace. An unreadable or newer-version snapshot is left
intact. With multiple sessions on one profile, changed workspaces replace that
profile's saved state; when several change together, the foreground one wins.

Restoring SQL never executes it. Database results, cursors, transactions and
unapplied row/schema edits are not serialized; object tabs reload their current
data or metadata. Closing an individual tab deliberately removes it from the
next snapshot; the last ten query and builder tabs closed on each connection are
kept in memory only, as the snapshot of them a restart would restore, for
"Reopen closed tab" (`Ctrl`/`Cmd+Shift+T`). ERD positions continue to use the existing per-profile layout
file (§7.6).

### 7.2 The UI theme

logman's 11 color tokens (`background`, `surface`, `surface_hover`,
`surface_active`, `border`, `text`, `text_muted`, `accent`, `danger`,
`success`, `overlay`) are used unchanged. The file format, registry, editor and
user-directory loading are all inherited.

A few grid tokens are added: `grid_header`, `grid_row_alt`, `grid_selection`,
`grid_null` (the dimmed rendering of a NULL cell) and `grid_pk` (primary key
column emphasis). Their defaults derive from the existing tokens so that a
hand-written theme file that knows nothing about them still loads — exactly how
logman's `icon` slot works.

### 7.3 The editor theme (D9)

A **different file, a different directory and a different token set** from the
UI theme. `~/.config/rudbman/editor-themes/<id>.json`.

Ten editor themes ship built in, under the same ten ids and names as the ten UI
themes — One Dark, One Light, Solarized Dark, Solarized Light, Gruvbox Dark,
Dracula, and Catppuccin Frappé, Macchiato, Mocha and Latte — so that every
built-in UI theme has a syntax palette drawn by whoever drew the window around
it. The two tables stay independent all the same: an id
means nothing across them, and a theme of the user's own can exist on one side
and not the other. The example below is one such palette — folke's Tokyo Night,
which rudbman does *not* ship — because a file named after a built-in id would
be skipped by the loader rather than loaded.

```json
{
  "version": 1,
  "name": "Tokyo Night",
  "dark": true,
  "colors": {
    "background": "#1a1b26",  "foreground": "#a9b1d6",
    "cursor": "#c0caf5",      "selection": "#33467c",
    "line_highlight": "#1f2335",
    "gutter": "#3b4261",      "gutter_active": "#737aa2",
    "keyword": "#bb9af7",     "string": "#9ece6a",
    "number": "#ff9e64",      "comment": "#565f89",
    "function": "#7aa2f7",    "type": "#2ac3de",
    "operator": "#89ddff",    "identifier": "#c0caf5",
    "punctuation": "#a9b1d6", "bracket_match": "#f7768e",
    "error": "#f7768e",       "warning": "#e0af68"
  }
}
```

Loading reuses `theme_store.rs`'s `load_dir` generic verbatim (a third
directory, differing only in format). The theme editor gets one more tab.

The UI theme and the editor theme are chosen independently, but a "follow the
UI theme" option in the settings prevents the accident of a light UI dragging a
dark editor along with it.

### 7.4 The SQL editor (`rugpui-editor`)

logman's `TextInput` is single-line only (it replaces `\n` with a space). This
was written fresh, as `rudbman-editor`, and has since moved to `rugpui-editor`
(§3.2) — which is why the lexer below is now handed *in* rather than reached
for.

- Buffer: `ropey`. Editing stays O(log n) even with a 100MB script open
- Rendering: a custom gpui element that virtualizes by hand (`uniform_list`
  cannot place a caret against shaped text). Only the lines on screen get
  shaped
- Input: implements `EntityInputHandler`. **IME composition follows exactly
  what logman's `text_input.rs` already solved** — byte offset to UTF-16 offset
  conversion, and caret handling during composition
- Syntax highlighting: `rudbman-sql`'s lexer, reaching the widget as the
  `Highlighter` that `rudbman-app`'s `sql_highlight` module implements — the
  widget knows no dialects, and no SQL. Tree-sitter is not adopted (SQL grammar
  splits per dialect, and what highlighting needs is the token level)
- Features: line numbers, current-line highlight, bracket matching,
  statement-at-cursor execution (detecting the statement under the caret), find
  and replace, auto-indent, comment toggling, and SQL formatting
  (Ctrl/Cmd+Shift+F, the toolbar or the context menu; the selection or the
  whole script, as one undo step)
- Files: a query pane is bound to the `.sql` file it was opened from, when the
  file read as UTF-8, or to the file it was last saved to. Ctrl/Cmd+S writes
  the editor's text back to that file, and asks where only for an unbound pane;
  "Save as" (Ctrl+Shift+S, no chord on macOS, where `Cmd+Shift+S` splits the
  pane) always asks. A bound tab is titled with the file name, a save that
  binds a new file replaces a name the user gave the tab, and a dot behind the
  title marks text the file does not hold. A file that did not read as UTF-8
  opens unbound, so a save never writes replacement characters over it. The
  binding also records the file's length and modification time; a save in
  place first checks them, and a file written since — by another program, a
  split copy, or the same script open on another connection — is left alone
  while the save dialog asks where to write instead
- Completion: dialect keywords and types, built-in aggregate/scalar functions,
  schemas, tables/views, and columns
  resolved through names and table aliases in the current query block. Typing
  a name or a dot opens suggestions; `Ctrl+Space` and the editor context menu
  open them explicitly. Up/Down selects, Enter/Tab inserts, and Escape closes.
  Comments, strings and selections do not trigger completion. The query pane
  loads table metadata in the background after a 150 ms typing pause, caches
  it for 30 seconds, and fetches columns only for referenced tables. Metadata
  failure leaves keyword completion available; late responses never reopen a
  dismissed popup or modify editor text.
- Write confirmation and sortable-result eligibility use a conservative token
  classifier. It follows `WITH` bodies, `EXPLAIN` targets and `SELECT INTO`;
  malformed or vendor-specific input is not treated as a read. This is an
  accident guard, not an authorization boundary: lexer-changing server modes
  and side-effecting functions inside `SELECT` cannot be proved safe locally.
  Database permissions and JDBC read-only mode remain the final guard.

### 7.5 The result grid (`rugpui-grid`)

- `uniform_list` virtualization plus horizontal virtualization (tables with
  hundreds of columns exist)
- Column resize, auto-fit and hide (pinning and reordering are not implemented
  yet); sorting is a server round trip
  (re-running with `ORDER BY`)
- Cell selection, range selection, copy (TSV/CSV/INSERT statements/JSON)
- NULL and the empty string are visually distinguished. Far too many tools
  cannot do this
- Cell editing is enabled when the table and its primary key can be identified
  (§7.9), in table data and eligible query results. Other results remain read-only.
- Multiline scalar text is painted from its first line with visible `\n`
  separators (CRLF is one separator). The source retains the original text for
  copy and parameters. These cells use the shared value viewer, including when
  Tab moves from an inline field, and stage `StagedCell::Text` / `Param::Str`.
- A LOB cell shows its size and opens a shared viewer on activation, also for
  NULL BLOB/CLOB columns. CLOB is UTF-8 text; BLOB is hexadecimal byte pairs.
  The viewer displays at most 1 MiB and disables direct edits to a partial
  preview. Complete exports and file replacements stream from disk at any size.
  Replacements are staged using the same per-cell writability/primary-key gates
  and Apply confirmation as ordinary edits. NULL and zero-length LOBs differ.
- Infinite scroll: hitting the bottom fetches another `FETCH` batch. Default
  batch size 500 rows. Paging stops at 200,000 rows (the batch that crosses it
  is kept) and the grid says the result has more

### 7.6 ERD (`rudbman-erd`)

- Model: a graph over the results of `DESCRIBE imported_keys`. exported_keys is
  only the same edge queried in the other direction, so it is not called. FKs
  are collected with one `imported_keys` call per table (JDBC has no
  schema-wide bulk lookup). Columns take one call per schema. Edges pointing at
  tables outside the scope are not drawn
- Layout: grid placement by default, manual dragging with saved positions, and
  a hand-written Sugiyama for auto-layout (§12.4 resolved). All of it is pure
  modules — tested without a window
- Rendering: gpui `canvas`. Entity boxes, orthogonally routed relationship
  lines and cardinality notation. Hit testing is arithmetic, not listeners
  (the same call as in rugpui-grid)
- Widget/pane separation: `rudbman-erd`'s `ErdView` is a widget that knows only
  drawing, dragging, zooming and panning, while loading state, the toolbar,
  i18n and persistence are wrapped by `rudbman-app`'s `ErdPane` — the same
  discipline as `GridView`/`QueryPane`. It emits a `LayoutChanged` event when a
  drag ends, and saving is the host's business
- Layout persistence: `erd/<profile-uuid>.json` (§8). Table name → position,
  per scope (catalog and schema). Written once per drag gesture — not per event
- Entry point: select a node that has a scope in the explorer and use the
  `OpenErd` action (wired the same way as `ExtractScript`). Opening the same
  scope again moves to the open tab
- Export: SVG is generated directly (gpui's offscreen render path is rough
  going). It uses the current theme's colors. PNG goes through SVG or waits
- The canvas, drag, zoom and pan code is shared with the query builder (§7.7)

### 7.7 The query builder

Drop tables on the ERD canvas, draw joins, and SQL comes out. Column selection,
WHERE condition rows, GROUP BY and ordering are edited in a form, and the
result is sent to the editor. The reverse direction (SQL → builder) is not
done — the parser complexity would exceed the entire rest of the tool.

The implemented shape (settled in M7):

- **Sharing the canvas means sharing code.** `rudbman-erd` extracts the
  viewport (pan, zoom, coordinate transforms), gestures and box render assembly
  into an internal `canvas` module, and a second widget, `BuilderView`, stands
  on top of it. The ERD side's behavior and SVG output must remain
  byte-identical. The newly needed geometry is per-column: a row's y
  coordinate, the reverse y→row hit test, the row anchor a join line attaches
  to, and a generalization of `route` that takes anchor y values.
- **The view is a projection; the state belongs to the host.** `BuilderView`
  receives a table list (reusing `ErdTable`), a set of selected columns and
  join edges, draws them, and hands gestures back as events: clicking a column
  → `ColumnToggled`, dragging from column to column → `JoinDrawn`, moving a box
  → `LayoutChanged`. Editing a join's type and deleting it happen in the row
  list of the panel below, not on the canvas — simpler than hit-testing line
  clicks, and testable without a window.
- **A builder document is a per-connection pane**: `PaneItem::QueryBuilder`
  (numbered like a query pane, several allowed). Tables get onto it either by
  selecting one in the explorer and using the "add to builder" action or by
  **dragging the row onto the builder canvas** (same gate, same load path — a
  drop goes into whichever builder the pointer is over). The column list is
  filled with a single `DESCRIBE columns` round trip. Adding the same table
  twice attaches a `name_2` alias (self-joins). The editable query, column
  appearance and canvas positions are saved with the connection workspace (§7.1).
- **The form**: the join list (type INNER/LEFT/RIGHT/FULL plus delete), WHERE
  condition rows (free text, ANDed together), GROUP BY (a toggle per selected
  column), ORDER BY (none/ASC/DESC per selected column). The SQL preview always
  reflects the current state, and "open in editor" opens a new query pane
  through the existing `open_query` gate. Execution, cancellation and results
  are handled by that pane's existing pipeline.
- **Identifier quoting is done by a new `rudbman-sql` API** that quotes only
  when it must: non-identifier characters, a leading digit, a keyword clash, or
  a name that disagrees with the dialect's unquoted case folding (Oracle and H2
  upper, PostgreSQL lower, MySQL/SQL Server/SQLite preserving). The quote
  character is a backtick on the MySQL family and a double quote elsewhere. The
  always-quoting helper and the unquoted `qualified()` SQL assembly that used to
  live in the app converge on this API.

### 7.8 Context menus

The right-click menu exists on every major surface: explorer tree rows,
connection tabs, pane mini-tabs, the result grid (cells and headers
separately), the SQL editor, the detail panel's DDL view, the LOB viewer, the ERD and
builder canvases, and the welcome list. The discipline:

- **Widgets detect the right click and emit an event, nothing more** (window
  coordinates, plus hit information). Rendering the menu, its labels and
  running the commands are the host's business — an extension of the standing
  rule that the widget layer holds no strings. Menu state (open, coordinates)
  is owned by the host view that receives the event.
- Presentation comes from `rugpui`'s `ContextMenu` (deferred + anchored,
  anchored to the pointer and snapped inside the window). Items support
  disabled and checked states, and the width follows the content.
- **A right click moves the selection but does not select tabs**: tree rows and
  the grid move the selection to the right-clicked target (the grid keeps it if
  the click lands inside the existing selection), while tab strips leave the
  selection alone (the menu differs for active and inactive tabs — a decision
  documented on TabBar).
- `Escape` closes an open context menu or the app dropdown **first of all**.
  `rugpui`'s menus take the key themselves, ahead of every binding, so
  `DismissDialog` never sees it while a menu is open. Context menus and the app
  dropdown are mutually exclusive.
- The menu items are everything that surface can do: what already exists as an
  action or a public API (the four copy formats, sorting, column hide and
  auto-fit, edit and execute, zoom/arrange/export, the explorer's object and scope actions)
  is exposed, and what only the menu needs (close other tabs, close tabs to the
  right, remove a builder table, show all columns) is added to that surface's
  API.

### 7.9 Table data editing

Reading a table's rows, and changing them in place, is **a pane of its own** —
`PaneItem::TableData`, a sibling of the query pane — rather than a fifth tab of
the detail panel. The detail panel is one load and one refresh of presentation:
it fetches everything it shows the moment it opens, holds no cursor, and owns
nothing of the session (§7.5's grid is where rows live). A surface that pages a
result set, re-runs it to sort it, keeps edits the user has not applied yet and
then runs a transaction is none of those things, and hanging it off the panel
would give every metadata tab the lifetime of an open `ResultSet`. The ways in
are the explorer's "view data" row on a table or a view and the same row on the
detail panel's header; opening the same object twice moves to the tab already
open, exactly as activating an object does.

The rows arrive through the pipeline that already exists: `SELECT * FROM
<qualified name>` at the settings' fetch size, paged on the grid's `NearEnd`
event by the same cursor walk the query pane uses — which is why that walk lives
in `query_source` rather than in `query`. Every identifier is written by
`rudbman-sql`'s quoting API (§7.7) and never by hand. Sorting appends an
`ORDER BY` instead of wrapping the statement in a derived table the way the
query pane must: this statement is the pane's own, so there is no `ORDER BY`
underneath for a second one to collide with.

- **Staging is keyed by the base row index.** The source under the grid is
  append-only — a page adds a batch and nothing already in it moves — so a row's
  index is stable for as long as that source is, and an edit is recorded as
  (row, column) → value *beside* the rows rather than written into them. Rows
  the user inserts are a list of their own after the last fetched row, and a
  deleted row is a marker rather than a hole: the grid goes on drawing it,
  struck through, until the change is applied or discarded.
- **A sort or a refresh replaces that source wholesale**, which is the one thing
  those indices cannot survive, so both ask first while anything is staged.
  Edits are not carried across a reload by primary key: an edit that comes back
  attached to a different row than the one it was typed on is worse than being
  asked to apply or discard.
- **Staleness is treated optimistically, and the update count is the guard.**
  The `WHERE` clause of a generated `UPDATE` or `DELETE` names the primary key
  and nothing else. The alternative — repeating every column the row was read
  with — cannot be written for a NULL or a LOB and is a different statement on
  every product. What makes the short clause safe is that each statement is
  checked as it runs: an `UPDATE` or a `DELETE` whose update count is not
  exactly 1 has reached a row somebody else has already moved, and the whole
  apply is abandoned. That case is said in a line of its own, apart from any
  driver's refusal, because nothing was written wrongly — the row simply is not
  the row that was read, and the answer is to refresh.
- **The apply is one transaction**, over the session calls that already exist:
  `set_auto_commit(false)`, one `execute` per statement, then `commit`, then
  autocommit back to whatever the profile opened the session with — *restored*
  rather than set to `true`, since a profile with `auto_commit` off asked for a
  connection that stays in a transaction. Any failure — a driver error, or a
  count that is not 1 — rolls back **before** autocommit is restored, because
  putting autocommit back first is what commits the half-applied batch on
  several products. A product whose `SESSION_INFO` reports no transaction
  support runs the same statements under autocommit with the same count checks:
  what is missing is the undo, and the confirmation says so before the user
  reaches it. Under manual commit, the apply refuses while a query editor on
  the same connection holds uncommitted writes: every pane shares one session,
  and the apply's commit or autocommit flip would end that transaction behind
  the user's back. Success clears the staging buffer and re-runs the `SELECT` in full
  — which is how a generated key and a trigger's work become visible — while a
  failure leaves every staged change exactly where it was.
- **Every statement is shown before any of them runs**, each over the values its
  `?`s will take. That preview *is* the write confirmation: it is always raised,
  which satisfies the profile's `confirm_writes` (§8) by superset, and it is
  deliberately literal. The question worth asking before a write is not "are you
  sure" but "is this what you meant", and only the `WHERE` clause can answer it.
- **Statements are generated with bind parameters** by a new `rudbman-sql::dml`
  module: one typed value per column (§4.4's `params`, with `decimal`, `date`,
  `time`, `timestamp` and `bytes` in their typed form), never a literal spliced
  into the text. The bridge's `Literals.java` already writes literals for the
  extract and backup jobs; a second copy of that judgment in Rust would be a
  second place for a quoting bug to live, and the wire already carries the form
  that does not ask the question. Which form a column takes is resolved once from
  its `java.sql.Types` constant, and conservatively: anything not in the table is
  bound as text, and anything numeric that is not an integer is a decimal, since
  routing a typed `0.1` through a double would round it on the way out.
- **A value is checked against its column's bind form before anything is
  planned**, so that a refusal can name the column: by the time a batch exists a
  value is a `?` in a string, and "the third parameter of statement two" is not
  something to show anybody. Only whether the text can *become* the bound form
  is checked — an integer that parses, hex of an even length. Whether the server
  will accept it is the server's judgment, and its refusal says more than a
  guess made here would.
- **A table with no primary key stays read-only**, and says so in one line above
  the grid rather than by refusing a keystroke later: with no key there is no
  `WHERE` clause that names exactly one row. A profile marked `read_only` (§8)
  refuses in the same words and in the same place. A view is browsed like a
  table and edited only where the driver reports a key for it.

#### Editing a query result

A `SELECT` somebody wrote has no single table behind it in general, which is
why the pane above is the one that edits. But the cases that *do* have one are
recognizable from metadata the wire already carries — `ColumnInfo` holds a
`table`, `schema` and `catalog` per column — and a result grid that can fix the
row it is showing is worth having. So a query result becomes editable, under a
gate with three clauses, and the machinery underneath is the data pane's own,
**moved rather than copied**.

- **The gate.** Every column that names a source table must name the *same*
  one; at least one must; and the table's primary key must be present in the
  result, every column of it. Each clause earns its place. One table, because an
  `UPDATE` names one. The key in full, because the `WHERE` is built out of the
  row's own values and a key column that was never selected has no value to be
  found by — which is also what quietly disqualifies most aggregates, since
  `SELECT dept, COUNT(*) FROM emp GROUP BY dept` names `emp` in one column but
  does not carry `emp`'s key. A column that names no table is **read-only rather
  than disqualifying**: refusing the whole result because one column was
  computed would refuse `SELECT id, name, name || '!' FROM users`, where the
  first two are perfectly writable.
- **The metadata is a hint, and is allowed to be.** JDBC answers the *empty
  string*, not null, for a column with no source table, so both spellings mean
  "unknown" and a filter for them is the first thing any of this does. Beyond
  that the answer is a particular driver's rather than a fact. None of it has to
  be trusted, because every way out of a wrong hint is a refusal — a table name
  that is wrong finds no primary key and the result stays read-only, and a name
  that is right over rows that are not is caught by the update count of exactly
  1 that every generated `UPDATE` and `DELETE` is already checked against. The
  hint is only ever allowed to *offer* editing, never to make a statement safe.
- **What the drivers actually answer**, measured rather than assumed
  (`crates/rudbman-jdbc/tests/containers.rs` pins all of it, against all five
  products the suite runs: pgjdbc 42.7.15, Connector/J 26.10.0, MariaDB
  Connector/J 4.0.0, mssql-jdbc 13.6.2, and ojdbc11 23.26.4):
  * pgjdbc answers `""` for **both** schema and catalog on an ordinary column of
    an ordinary `public` table, so the gate can never lean on the schema, and
    only the MySQL family (MySQL and MariaDB) supplies a catalog at all.
  * Connector/J does **not** report a table alias where the table was asked
    for — `FROM t b` answers `t`. It only answers `b` under the legacy
    `useOldAliasMetadataBehavior=true`. An earlier draft of this section said
    otherwise; the claim is true of a connection property, not of the product.
  * pgjdbc reports a column's **alias** as `getColumnName`, so `name` and
    `label` are both the alias, where Connector/J keeps the two apart. This is
    why aliasing a *key* column silently turns editing off on PostgreSQL and not
    on MySQL: the catalog name the key is matched against is gone. It fails to
    the read-only side, which is the right direction, but it is a real
    difference in what the same query offers on two products.
  * mssql-jdbc 12.8.1 and ojdbc11 23.6 answer `""` for the **table itself** —
    not just schema and catalog — on an ordinary column of an ordinary table.
    Nothing a query against SQL Server or Oracle returns ever satisfies "at
    least one column names a table", so the gate's first clause fails before
    the other two are even reached and query-result editing stays off for
    both products, unconditionally. That is not a gap in the gate; it is the
    gate doing exactly what it is for. The design never asked a driver to be
    trustworthy, only to be checkable, and a driver that volunteers nothing is
    handled by the same rule as one that volunteers something wrong: no table
    name, no editing.
  * MariaDB Connector/J 3.5.1 answers like Connector/J for MySQL rather than
    like either of the above: it tells `name` and `label` apart, reports the
    real table (not an alias, without needing a legacy switch), and answers a
    catalog rather than an empty string for it — only schema comes back
    `""`. Query-result editing on MariaDB works the same way it does on
    MySQL.
- **Updates and deletes only; no inserts.** A result carries the columns the
  user selected, not the columns the table requires, so a row typed into a
  `SELECT id, name FROM users` is missing every `NOT NULL` column that was not
  selected and is refused by the server every time. And a row that did insert
  need not satisfy the query's own `WHERE`, so the reload would not show it —
  an apply that looks as though it failed. Inserting is what the data pane on
  that table is for; this is the surface for changing rows you are already
  looking at.
- **One copy of the apply.** The staging buffer, the planner, the batch, the
  transaction, the preview that is the confirmation and the update-count guard
  are all §7.9's, and they now live where both panes reach them rather than
  being written twice. The transaction ordering in particular — the rollback
  *before* autocommit is restored, which is what stops several products
  committing the half-applied batch — is the last thing this codebase should
  hold two copies of.
- **A failed rollback poisons the session.** Autocommit is not restored after
  rollback fails because many drivers would commit the uncertain transaction
  while doing so. The bridge rejects later commands and keep-alives on that
  session; the UI says the result is uncertain and requires reconnection before
  inspection or any manual retry. Closing the poisoned session remains allowed.
- **A sort or a re-run replaces the source**, exactly as above, and the query
  pane's sort wraps the statement in a derived table rather than appending an
  `ORDER BY`, so it re-runs. The rule is unchanged: ask first while anything is
  staged, and never carry an edit across by key.

### 7.10 Structure editing (`ALTER TABLE`)

Changing a table's *shape* — adding a column, retyping one, dropping a
constraint — is a second generator (`rudbman-sql::ddl`, a sibling of §7.9's
`dml`) and a second surface. It is not an extension of the row editor, and the
reason is that almost nothing carries over. Row editing has one statement
grammar that every product spells the same way and a value model the wire
already carries; structure editing has six grammars that disagree on every
clause, no bind parameters anywhere, and no undo on two of the six.

- **A statement is a string, and there are no parameters.** No server accepts a
  `?` in a DDL statement — not for a type, not for a default, not for a name —
  so `plan_alter` returns `Vec<String>` where `plan_edits` returns SQL plus
  values. §7.9's rule that a value is never spliced into text does not lapse
  here so much as it does not apply: there are no values, only names (through
  `Dialect::quote_ident`, as everywhere) and fragments the user wrote.
- **Types and defaults are the user's own SQL, passed through unread.** This
  crate has no type model and is not getting one: `VARCHAR2(30)`,
  `character varying(30)`, `NVARCHAR(30)` and `TEXT` are four products' answers
  to one question, and a mapping table between them would be a guess made in
  the one place that cannot see the server. So a column's type is a string the
  user typed into a field pre-filled from the catalog, a default is a string in
  the same shape, and the generator's whole contribution is deciding which
  clause they land in. What makes that safe is the same thing that makes §7.9's
  short `WHERE` clause safe — the batch is shown in full before any of it runs,
  and a type nobody can parse is visible there.
- **The input is a diff that carries both sides**, not a target state: every
  changed column arrives as the definition that was read *and* the definition
  that is wanted. Two dialects need the old side. MySQL's `MODIFY COLUMN` and
  `CHANGE COLUMN` restate the entire definition, so a change of type that did
  not also restate `NOT NULL` would quietly drop it; SQL Server's `ALTER COLUMN`
  restates the type even when only nullability changed, and — the trap — resets
  the column to nullable when the clause is omitted. The old side is also what
  lets a column rename be spelled `CHANGE a b <definition>` on MySQL, which is
  the form that works before 8.0 as well as after, since the client cannot see
  the server's version. **Restating means restating everything**, and a
  column is more than the four fields the pane edits: an `AUTO_INCREMENT`, an
  `ON UPDATE`, a comment, a character set and an `ENUM`'s values all go unless
  they are written again — and JDBC reports an `enum('a','b')` as `ENUM` and a
  string default without its quotes, so even the four fields cannot be sent
  back as read. On the MySQL family the pane therefore reads each column out
  of the server's own `SHOW CREATE TABLE`: type, nullability and default from
  the clause, and the rest carried, unread, after every definition written for
  that column. A column whose clause could not be read is not restated at
  all: the change is refused by name rather than sent short. A default
  changed alone is `ALTER COLUMN ... SET DEFAULT` there, and needs none of it.
- **Where the products differ is a table, not a pile of branches.** Four
  families: the standard one (PostgreSQL, H2, generic) with an independent
  clause per attribute — `SET DATA TYPE`, `SET`/`DROP NOT NULL`,
  `SET`/`DROP DEFAULT`; MySQL, which restates the definition; Oracle's
  `MODIFY (...)`, which restates *only what changed*, because naming `NOT NULL`
  on a column that already has it is ORA-01442; and SQL Server, whose
  `ALTER COLUMN` carries type and nullability together. Even the spellings that
  look universal are not — `ADD COLUMN` is a syntax error on Oracle and SQL
  Server, which want a bare `ADD`, and the order of `DEFAULT` and `NOT NULL`
  inside one definition is a per-dialect field rather than a constant, since
  Oracle takes the default first and MySQL documents the reverse.
- **A refusal names the product and the reason.** SQLite can add, drop and
  rename a column and rename a table, and has no `ALTER` for anything else: a
  type change there is a table rebuild — new table, copy, drop, rename — which
  is a data-moving operation wearing a schema operation's clothes, and it is not
  what a user who typed a new type asked for. SQL Server keeps defaults as named
  constraints rather than column attributes, so changing one is a drop and an
  add of a constraint whose name JDBC's `getColumns` does not report. Both are
  refused, in a line that says which product and why, before anything is
  planned. A generated statement that fails on the server would say less: the
  driver's message names a syntax error, not the fact that the product cannot do
  this at all.
- **Dropping a constraint needs to know its kind.** Everywhere but the MySQL
  family it is `DROP CONSTRAINT <name>`; MySQL has no generic form and spells
  each kind separately (`DROP PRIMARY KEY`, `DROP FOREIGN KEY`, `DROP INDEX`,
  `DROP CHECK`). The kind travels with the name, which costs the caller nothing:
  the detail panel's keys and references tabs already know which is which.
  **MariaDB takes three of those four and refuses the fourth**, which is why it
  is a dialect of its own rather than an alias for MySQL's. A container test
  sent `ALTER TABLE t DROP CHECK c` to a MariaDB 11 and got *"[SQLSTATE 42000,
  code 1064] You have an error in your SQL syntax"*; the same server takes
  `DROP CONSTRAINT c`, which MariaDB has had since 10.2.22 and MySQL did not
  have at all before 8.0.19. Neither spelling covers both, so the difference is
  a row in the per-dialect table — MariaDB's is MySQL's with one word replaced —
  and no emitter asks which of the two it is writing for.
- **Adding a constraint to a table that exists is the `CREATE` clause after
  `ALTER TABLE t ADD`.** The same `TableConstraint` and the same clause writer
  serve both paths (see "Creating a table" below), so a key, a unique
  constraint or a reference added later is spelled exactly as one written into
  the table's `CREATE`, including the MySQL family's refusal of a reference
  with no column list. SQLite, whose `ALTER TABLE` has no constraint clause in
  either direction, refuses the add by name as it refuses the drop.
- **A constraint or an index that exists is edited as a drop and an add**,
  since no product alters one in place, and the edit starts from everything
  the catalog said of it. For a foreign key that includes its `ON DELETE`
  and `ON UPDATE` actions, read from `imported_keys`' rules: an edit that
  started without them would silently take a `CASCADE` off. The actions are
  part of the generator's foreign key, and each product takes a different
  set — Oracle has `ON DELETE CASCADE` and `SET NULL` and no `ON UPDATE` at
  all, SQL Server has no `RESTRICT`, Db2's `ON UPDATE` can only refuse,
  InnoDB refuses `SET DEFAULT`, Firebird has no `RESTRICT` — so a row of the
  per-dialect table lists them, a profile's `alter.on_delete` and
  `alter.on_update` replace them, the dialog offers only those, and the
  generator refuses any other by name. `NO ACTION` is read as writing
  nothing, and so is a `RESTRICT` the product has no word for, which is how
  Oracle and SQL Server report their only refusal.
- **The pane edits keys the way DDL tools do**: a list per kind, a selected
  row, a toolbar with Add…, Edit… and Drop, and a dialog that is a working
  copy until OK. The dialog shows a key's columns as a numbered list in key
  order, with the arrows that reorder them, because the order is half of
  what a key or an index is and a set of ticked boxes cannot show it.
- **An index is a statement of its own**, `CREATE [UNIQUE] INDEX` or
  `DROP INDEX`, never a clause of an `ALTER` — so SQLite, which can add no
  constraint to a table that exists, makes and drops indexes like every other
  product. The products agree that an index lives in its table's schema and
  disagree about which name says so: PostgreSQL, SQL Server and the MySQL
  family take the index's name bare and refuse a qualified one; Oracle, Db2 and
  H2 read a bare name as one in the session's current schema, so there it is
  qualified with the table's; SQLite puts that qualifier on the index and
  refuses it on the table. A drop is `DROP INDEX s.i`, or `DROP INDEX i ON t`
  on SQL Server and the MySQL family, where an index is named within its table.
  Two rows of the per-dialect table, and two profile keys. An index is a name,
  its columns in key order and `UNIQUE` or not, and nothing else: a sort
  direction, an expression, a predicate, a method and included columns are
  each spelled differently by every product that has them. Its name is
  required, where a constraint's is not, since every product but PostgreSQL
  refuses a `CREATE INDEX` without one and a drop has nothing else to go by.
- **Only the indexes no constraint owns are offered for a drop.** A key's, a
  unique constraint's and — on H2, Firebird and the MySQL family, which make
  one for every reference — a foreign key's index cannot be dropped while the
  constraint stands, and goes with the constraint in the pane. Where the
  bridge reads the product's dictionary (the vendor hook that names each
  index's constraint, which on H2 and Firebird answers for the references
  too), the row says so; where it cannot, a unique index is the unique
  constraint the pane already lists, and an index carrying a constraint's name
  is that constraint's — the name the MySQL family gives the index it makes
  for a named reference. An unnamed reference there gets an index named after
  its column, which nothing marks, and the server's refusal to drop it is the
  answer the user gets.
- **A column is moved only where a statement does it**, and by as few
  statements as there are. The batch hands the generator the order its other
  statements leave and the order wanted; the columns of the longest run
  already in order stay, and each of the rest is moved, in wanted order, to
  just after the column it is wanted after — every move rewrites the table,
  so the count matters. The MySQL family's statement is `MODIFY COLUMN
  <definition> FIRST | AFTER p`, which **restates the whole column**, and a
  restatement built from the four fields the pane models would drop an
  `AUTO_INCREMENT`, a comment, a character set or a generation expression
  from a column the user only asked to move. So the pane reads each column's
  clause out of the server's own `SHOW CREATE TABLE` at load and a column the
  batch does not otherwise change is restated from that; where the clauses
  could not be read, it offers no move. Firebird's statement is
  `ALTER COLUMN c POSITION n` and names only the place. Every other product
  would have to rebuild the table, and a move there is refused by name. A
  table being created is ordered on every product, since its order is just
  the `CREATE TABLE`'s, and the staging keeps the order as a list of row
  slots, so a moved column keeps its selection and its staged edits.
- **Order within a batch**: constraint drops, then index drops, then column
  adds, then column changes, then column drops, then column moves, then index
  creates, then constraint adds, then the table rename. Constraints are dropped first
  because one naming a column blocks that column's drop, and an index after
  them because the MySQL family will not drop the index a reference still
  uses; SQL Server will not drop a column an index covers, which is why both
  come before any column statement. Indexes and constraints are made once
  every column is in its final shape — a primary key wants its columns
  `NOT NULL` already, and a key or an index over a renamed column names it by
  its new name — the indexes first, so that a reference added on the MySQL
  family uses the index made for it rather than making a second. On Db2 both
  come after the `REORG` too, since a table in reorg pending refuses an index,
  including the one a key is built on. The renames go
  last — a column's inside its change, the table's at the very end — so that
  every statement before them names its target the way the catalog still holds
  it, which is the same rule twice.
- **No transaction is pretended.** MySQL and Oracle commit implicitly at every
  DDL statement, so a batch cannot be rolled back there, and wrapping one in
  `setAutoCommit(false)` would produce a rollback that silently does nothing on
  a third of the products rudbman supports. The batch therefore runs under
  autocommit on every product alike, stops at the first failure, and reports
  **how many statements were committed before it stopped** — which is a fact the
  user can act on, where "the transaction was rolled back" would have been a
  guess. §7.9's model is the opposite one for the opposite reason: DML is
  transactional everywhere, so there a rollback is a promise that can be kept.
- **The surface is a pane of its own** — `PaneItem::TableStruct`, a sibling of
  `TableData` — and the detail panel stays read-only. The panel is one load and
  one refresh of presentation, and it keeps its rows as display strings: a
  column's type, size and scale are folded into `VARCHAR(255)` and its
  nullability into the word `NOT NULL` by the time they are stored, so nothing
  an editor needs survives in it. The structure pane issues its own
  `DESCRIBE columns` / `primary_keys` / `imported_keys` / `indexes` and keeps what it reads.
  The way in is the detail header and the explorer row, beside "view data".
- **Success reloads rather than patches.** What a server did with a DDL
  statement is not always what it was asked — a type widened, a default
  normalized, a column added at the end regardless of where it was typed — so
  the pane re-reads the catalog and shows that, exactly as §7.9's apply re-runs
  its `SELECT`.
- **A failure reloads too, and discards what was staged**, which is where this
  parts company with §7.9. There a failed apply leaves every staged change
  where it was, because the rollback means nothing was written; here the
  statements before the one that failed are committed and cannot be taken back,
  so the catalog has moved and the staging — keyed, like the row editor's, to
  indices into the reading it was staged against — is describing a table that no
  longer exists in that shape. Replaying it would apply the committed half
  twice. What the user is told instead is exactly how far the batch got: which
  statement failed, the driver's reason, and how many before it were committed.
  The whole batch was on screen a moment earlier, so that number locates the
  work still to do.

#### Creating a table

A table being created is a table whose current shape is empty, so it is **the
same pane in a second mode** rather than a surface of its own. The column list,
the one-column-at-a-time form, the live batch preview and the apply are already
what a person filling in a new table wants, and duplicating them into a dialog
would be duplicating the largest part of the pane to change the verb. The way in
is the explorer's context menu on a schema — the place a table would appear —
and the pane opens with nothing staged but its name field focused.

- **The generator is a second entry point, not a special case of the first.**
  `plan_create` takes a `TableCreate` and answers with the `CREATE TABLE` and,
  after it, a `CREATE INDEX` for each index the table is made with. Sharing
  `ColumnDef` with `plan_alter` is most of what they have in common, the index
  statement the rest: an `ALTER` is a batch of amendments to something that
  exists and has to be ordered against itself, and a `CREATE` is one sentence
  with its indexes after it.
- **The table-level constraint clauses are written here first.** The create
  path carries `PRIMARY KEY`, `UNIQUE` and `FOREIGN KEY` clauses, and
  `plan_alter` reuses the same clause after `ALTER TABLE t ADD` for a table
  that exists. They are also the easy half of the problem: unlike `ALTER`, whose
  every clause is spelled differently per product, a table-level constraint in
  a `CREATE TABLE` is standard everywhere rudbman speaks — **with one exception,
  and it was found by running it rather than by reading**. A `FOREIGN KEY` that
  omits the referenced column list is resolved by PostgreSQL to the parent's
  primary key, and refused outright by MySQL and MariaDB alike, which answer
  *"Key reference and table reference don't match"* — a message that names
  neither the omission nor the fix. This document previously claimed every
  product took the short form. It does not, so that shape is now refused for
  both of them by name and reason, like the other per-product refusals above.
- **Auto-increment is not modeled.** It is spelled at least five ways —
  `SERIAL`, `AUTO_INCREMENT` after the type, `IDENTITY`, `GENERATED BY DEFAULT
  AS IDENTITY`, `AUTOINCREMENT` — and some of those are a type, some a column
  attribute and some a clause. Since a column's type here is already the user's
  own SQL passed through unread, all five reach the server exactly as typed and
  the module needs to know about none of them. That is the same rule that keeps
  a type table out of §7.10 generally, applied where it would have been most
  tempting to break it.
- **No `IF NOT EXISTS`.** Oracle has no such form, so it would be a per-product
  refusal for a clause whose whole purpose is to say nothing when it matters.
  A table that already exists is a message the server phrases better than a
  statement that silently did nothing.
- **Success turns the pane into the editor for the table it just made.** The
  reload that follows every apply (above) finds a table where there was none,
  and the pane goes on as the structure editor for it. That is also what proves
  the server accepted the shape rather than a shape near it, and it means the
  common sequence — create a table, then notice a column needs a default — is
  one surface and no re-navigation.
- **A refused create keeps what was typed**, which is the one place the discard
  rule above does not reach — and it does not reach it for the same reason it
  exists. That rule discards because the statements before the failure are
  committed and the snapshot's indices no longer describe anything. The
  `CREATE TABLE` is a create's first statement: when it is refused nothing was
  committed, the snapshot is the empty one it always was, and the staging was
  never keyed to it — a table being defined is all additions. So a mistyped
  type in a thirty-column definition costs the line it is on rather than the
  definition. The rule is about what a committed statement invalidates, not
  about failure as such, and that is also why a batch stopped at one of the
  `CREATE INDEX`es after it ends as a successful create does: the table is
  made, a create sent again would be refused for that alone, and the pane
  becomes the table's editor with the stopped statement reported like any
  alter's.

---

## 8. Settings, profiles and secrets

logman-core's structure is inherited and only the schema changes.

```
~/.config/rudbman/            (macOS: ~/Library/Application Support/rudbman; Windows: %APPDATA%\rudbman\config)
├── settings.json             app settings
├── connections.json          connection profiles (passwords excluded)
├── drivers.json              driver definitions
├── known_hosts               trusted SSH host keys (§9.3)
├── themes/*.json             UI themes
├── editor-themes/*.json      editor themes
├── snippets/*.sql            user SQL snippets
├── erd/<uuid>.json           ERD layout (per connection profile, per scope table positions)
├── workspaces/<uuid>.json    saved workspace, per connection profile (§7.1)
├── history/<uuid>.json       query history, per connection profile (§12, question 2)
└── drivers/                  downloaded driver JARs
```

A connection profile:

```json
{
  "id": "uuid",  "name": "Production Oracle",  "folder": "Production",
  "color": "#e06c75",
  "driver_id": "oracle-thin",
  "url": "jdbc:oracle:thin:@//host:1521/ORCLPDB",
  "username": "app",
  "props": { "oracle.jdbc.ReadTimeout": "30000" },
  "keep_alive": { "enabled": true, "interval_s": 300, "query": "select 1 from dual" },
  "read_only": false,
  "auto_commit": true,
  "confirm_writes": true,
  "remember_password": true
}
```

Passwords are **never stored in a file.** They go into the `keyring`
(rudbman-core's `secrets.rs`) under service `rudbman`, account `<profile-id>` —
unless the profile's `remember_password` is off (it defaults on, and is on for
every profile written before it existed). Off, saving writes nothing to the
keychain and deletes what was there, and connecting asks: the dialog opens over
the profile with the password field focused, its Connect hands the typed
secrets straight to the attempt, and the tab holds them for nothing longer.
A keychain write that fails while connecting no longer stops the connection:
the profile is saved, the attempt uses the typed secrets, and the dialog stays
up to say the password was not kept.

`read_only` and `confirm_writes` guard against accidents on production
databases. With `read_only`, the session is opened with
`Connection.setReadOnly(true)` and DDL/DML is blocked before it runs.

A driver definition:

```json
{
  "id": "oracle-thin",  "name": "Oracle Thin",  "icon": "oracle",
  "class": "oracle.jdbc.OracleDriver",
  "jars": ["~/.config/rudbman/drivers/ojdbc11-23.4.0.24.05.jar"],
  "maven": "com.oracle.database.jdbc:ojdbc11:23.4.0.24.05",
  "url_template": "jdbc:oracle:thin:@//{host}:{port}/{service}",
  "default_port": 1521,
  "dialect": "oracle"
}
```

`dialect` selects `rudbman-sql`'s keyword set, identifier quoting rules, DDL
generator and paging syntax (`ROWNUM` vs `LIMIT` vs `FETCH FIRST`).

Each dialect is one file, `crates/rudbman-sql/src/dialect/<product>.rs`: its
lexical rules, word tables, completion functions and `ALTER TABLE` spellings,
and the `Vendor` implementation that answers everything else asked per
product — name folding, paging, plans, empty inserts, how statements and
scripts are split, how the explorer spells a `DROP` or `TRUNCATE`
(`DropSpelling`), the statement a restore enters its scope with, and the
property a driver reads its login timeout from. The lexer, splitter,
formatter and SQL writers, and the application's explorer, restore and
connection code, ask the dialect rather than testing which product it is. A new product is a new file
plus its registration in `dialect.rs` (an id, a constant and an entry in
`Dialect::ALL`); the trait has no default for any answer that is not safe to
assume, so the compiler lists what is left to decide.

The bridge has the same arrangement on the Java side:
`bridge/.../meta/<Product>Vendor.java`, held by the product's `Dialect`
constant, answers what the catalog readers, DDL reconstruction, literals,
scripts and backup job do differently per product. Its defaults are the
portable path an unrecognized product already gets, which every caller has
to stay useful under, so a new product overrides only where it differs.

Profiles — products a user describes in `<config>/dialects/*.yml` on top of a
built-in, with Groovy for the bridge's hooks data cannot express — are
designed in [dialect-profiles.md](dialect-profiles.md) and not implemented
yet.

The built-in definitions are H2, PostgreSQL, MySQL, MariaDB, SQLite, Oracle
Thin, SQL Server and IBM Db2. They are written to `drivers.json` the first
time, and afterwards the file is taken at its word — a deleted built-in stays
deleted. Its `offered_builtins` list is what tells a deleted one from one
released after the file was written: a built-in not on it is appended once on
load and recorded, so Db2 reaches a configuration that predates it. A file
without the list is read as having been offered the first seven.

The definitions themselves are data: rudbkit's `drivers.yml`, compiled in and
read through `rudbkit_core::builtins`. Each product — its name, driver class,
Maven coordinate, URL template, port, dialect id and icon — is written there
once for rudbman and rudbgen both, with the keys a dialect profile's `driver`
section uses, and each application's list says which products it offers, in
its picker's order and under which id. Both download the same driver version,
and a rudbkit test holds a shipped profile that uses the same driver to it.

---

## 9. SSH tunnels (`rudbkit-ssh`)

Production databases usually sit behind a bastion host. A connection profile
optionally carries a tunnel, and JDBC attaches to the local port that results.

The implementation lives in `rudbkit-ssh` (§3.3), which `rudbman-app` depends
on directly. What stays in this repository is the orchestration in
`crates/rudbman-app/src/connection.rs` (§9.3) and the host key store in
`rudbman-core`.

### 9.1 What is inherited from logman-ssh and what is written fresh

**Inherited**: `SshConfig`/`SshAuth` (password, key and agent auth, with
secrets auto-masked in `Debug`), the dedicated thread plus own Tokio runtime
structure (the design that lets the GUI thread hold a handle safely), the
`HostKeyVerifier` trait and `known_hosts` storage, the `SshEvent` stream (now `TunnelEvent`), and
the russh configuration (ring backend, keepalive, connection timeout).

**Written fresh**: logman-ssh only opens shell channels and SFTP through
`channel_open_session`. There is no port forwarding. What is needed:

- `channel_open_direct_tcpip(remote_host, remote_port, origin_host, origin_port)`
- A local `TcpListener` accept loop. Each accept opens one channel and copies
  bidirectionally
- A connection path that requests no PTY. A tunnel does not need a shell, and
  bastions that allow forwarding only, with shell-less accounts, are common
- Channel multiplexing: when a connection pool opens several sockets at once,
  that means several channels

`sftp.rs` is not brought over.

### 9.2 The profile schema

A connection profile (§8) gains an optional `tunnel` block:

```json
"tunnel": {
  "enabled": true,
  "host": "bastion.example.com", "port": 22,
  "username": "ops",
  "auth": "agent | key | password",
  "key_path": "~/.ssh/id_ed25519",
  "remote_host": "db.internal", "remote_port": 5432,
  "local_port": 0,
  "jumps": [
    { "id": "<uuid>", "host": "edge.example.com", "port": 22,
      "username": "ops", "auth": { "kind": "password" } }
  ]
}
```

With `local_port: 0` the OS picks a free port — that is the default. A fixed
port collides as soon as two sessions ask for the same one. The port that was
actually bound is substituted into the `{host}:{port}` slot of the JDBC URL.

`jumps` — left out when empty — lists SSH hosts to pass through before the
bastion, in order, as OpenSSH's `ProxyJump` does. The first is reached over
TCP, every later one and then the bastion through a `direct-tcpip` channel the
host before opens, and each is logged in to with its own method. Every host key
is checked under its own host and port.

The tunnel's password and key passphrase also go into the `keyring`
(service `rudbman`, account `<profile-id>:tunnel`), and each jump host's under
`<profile-id>:jump:<hop-id>`.

### 9.3 Lifetime management

The tunnel and the JDBC session are two resources that know nothing about each
other, and `rudbman-app` is responsible for the order.

```
connect    → establish tunnel → read the bound port → substitute the URL → OPEN_SESSION
disconnect → CLOSE_SESSION → tear the tunnel down
```

- **The tunnel stands up first and lies down last.** If the tunnel closes while
  a JDBC session is still alive, the driver sees nothing but an unexplained
  socket error
- Several sessions share one tunnel (same bastion and login, same target, same
  requested local port, same authentication — method, key file and secret, the last compared only by an
  in-process fingerprint). It is reference counted and torn down when the last
  session closes
- If the tunnel drops mid-flight, every lease's `TunnelLease::watch` channel
  fires with the tunnel's reason, and each connection tab over it goes to
  `ConnectionState::Dead`, which closes its session. It never silently
  reconnects — there may have been a transaction in flight, and the user needs
  to know
- A tab that is not open says so in its work area rather than only in the
  status bar's cell: a card while connecting (with Cancel, which drops the
  attempt's task and leaves the tab failed), and for a failed or ended
  connection the whole message, the same hint the connection dialog's Test
  gives (`connection_dialog::error_hint`), and Reconnect, Edit connection… and
  Copy message. A dead tab that still shows its detached tabs draws the same as
  a band above them. Reconnect is the user's explicit act and reuses the tab:
  the profile is read afresh (an edit made through "Edit connection…" reaches
  the new attempt), and a dead tab's work area is snapshotted first and
  restored once the new session is in
- The settings' connection timeout (default 30 s, `0` for the driver's own)
  goes to every attempt as `login_timeout_s`, which the bridge sends as
  `loginTimeout`; Connector/J and MariaDB Connector/J get `connectTimeout` and
  Oracle's thin driver `oracle.net.CONNECT_TIMEOUT`, in milliseconds, unless the
  profile sets those properties itself
- A host key `known_hosts` does not hold is refused during the key exchange,
  because the verifier cannot block on a dialog. The connection error names the
  algorithm and fingerprint, and the connection dialog's Test result offers
  "Trust this key", which writes `known_hosts` and nothing else; the user then
  tests again. A tab that failed this way offers "Trust the key and reconnect"
  on its card, which does both. A key that contradicts a stored one, including a new algorithm
  for a known host, is reported as a mismatch and gets no button

---

## 10. Build and packaging

### 10.1 The bridge JAR

Gradle builds `bridge/` into `bridge/build/libs/rudbman-bridge.jar`.

`cargo build` does not invoke Gradle. `crates/rudbman-jdbc/build.rs` only checks
that the JAR exists and, if it does not, produces a clear error telling you to
run `cd bridge && ./gradlew jar`. Having a JVM start every time you fix a line of Rust
would be intolerable.

The full build is orchestrated in one place, `.github/workflows/release.yml`:
`./gradlew jar` → `jlink` → `cargo build --release` → packaging (§10.3).

### 10.2 The jlink runtime

```
jlink --add-modules \
    java.base,java.sql,java.sql.rowset,java.naming,java.transaction.xa,\
    java.security.jgss,java.security.sasl,java.management,java.logging,\
    java.desktop,jdk.charsets,jdk.crypto.ec,jdk.crypto.cryptoki,jdk.unsupported,jdk.net \
    --strip-debug --strip-native-commands --no-header-files --no-man-pages --compress=2 \
    --output runtime/
```

`--compress=2` is JDK 17's spelling (zip compression). The `zip-6` syntax
arrived in JDK 21 and errors out on the JDK 17 the release pins.

- `jdk.unsupported` is **required**. A great many drivers use `sun.misc.Unsafe`
- `jdk.charsets` is **required** too. The template engine's EUC-KR padding
  width calculation needs the extended charsets (§6, packaging note) — without
  it the code silently falls back to a heuristic and fixed-width Korean output
  comes out misaligned
- `java.naming` is JNDI/LDAP authentication
- `java.security.jgss`/`sasl` are Kerberos integrated authentication
- `java.transaction.xa` is referenced at load time by XA-capable drivers
- `java.desktop` is for the Groovy runtime a dialect profile's script runs on
  (`docs/dialect-profiles.md`, §5.3): Groovy's meta-classes read every class
  through `java.beans`, and without it the first script fails with
  `NoClassDefFoundError: java/beans/BeanInfo`
- `--strip-native-commands` drops the launcher binaries (`java`, `keytool`,
  …). rudbman never runs them — the JVM is loaded in-process through the
  shared library (`bin/server/jvm.dll` / `lib/server/libjvm.*`, §4.1,
  `jvm.rs`) — and shipping them is actively harmful on Windows: winget-pkgs
  validation launches every installed executable with no arguments, and
  `java.exe` exits 1, which is flagged as `Validation-Executable-Error`

A missing module only shows up as a `NoClassDefFoundError` at connect time.
The release build checks that the image's `MODULES` include `jdk.charsets`,
`jdk.unsupported` and `java.desktop` (§10.3); the per-driver container tests
run on a full JDK 17, not on this image.

Target output size: around 50MB per platform.

### 10.3 Distribution shapes

logman's `packaging/` is inherited. Linux gets a tar plus `install.sh` plus a
`.desktop` file, macOS gets an `.app` bundle (`Contents/runtime/`), and Windows
gets two things for the same tree: a zipped folder and an Inno Setup installer
(`packaging/windows/rudbman.iss`). In every shape the executable is the
launcher.

The archive layout is dictated by §4.1's search order. Relative to the
executable, the bridge JAR goes to `lib/rudbman-bridge.jar` (`<exe_dir>/lib`,
or `<exe_dir>/../lib` inside the macOS bundle) and the runtime goes beside it
(`<exe_dir>/runtime`, or `<exe_dir>/../runtime` on macOS):

```
rudbman-vX.Y.Z-<target>/          # Windows (zip and installer) and Linux
├── rudbman(.exe)
├── lib/rudbman-bridge.jar
├── runtime/                      # jlink output (§10.2)
└── README.md (+ Linux: install.sh, .desktop, icons/)
                                  # Windows installer only: unins000.exe,
                                  # written into %LOCALAPPDATA%\Programs\rudbman

rudbman.app/                      # macOS
└── Contents/
    ├── MacOS/rudbman
    ├── lib/rudbman-bridge.jar
    ├── runtime/
    ├── Resources/rudbman.icns
    └── Info.plist
```

On macOS the JAR must not sit under `Contents/MacOS/`: everything in that
directory is nested code to `codesign`, and sealing the bundle fails on an
unsigned JAR. `Contents/lib/` is sealed as a plain resource instead — the
first v0.1.0 release run failed exactly this way.

**Why Windows ships twice.** The zip is not redundant and cannot be dropped:
the in-app updater (`rugpui-shell`, told what to fetch by
`crates/rudbman-app/src/app_identity.rs`) downloads that asset by name and
unpacks it over the running install. What the zip cannot do is tell
Windows anything. Unzipping leaves no entry under *Apps & features*, and that
entry — the uninstall key the installer writes under
`HKCU\…\CurrentVersion\Uninstall` — is precisely what the Windows Package
Manager reads to decide which version is installed, whether an upgrade exists,
and how to remove it. Without it a winget package cannot be validated, let
alone upgraded. So the installer exists for winget, and the zip stays for the
updater.

The installer lays down the *same tree*, byte for byte, into
`%LOCALAPPDATA%\Programs\rudbman` — a single recursive `[Files]` entry over the
staged directory, not a curated list. That is forced by §4.1: `rudbman.exe` is a
launcher that resolves `lib/rudbman-bridge.jar` and `runtime/` relative to
`current_exe()`, so an installer that shipped only the executable would produce
a program that opens its window and then dies on the first connection. It
installs per user (`PrivilegesRequired=lowest`), so there is no UAC prompt and
no elevated winget install, and it uninstalls only what it installed — settings,
themes and the credential-store entries live outside `{app}` and survive. The
`AppId` GUID in the script is pinned forever: winget records it as the package's
`ProductCode`, and changing it would orphan every copy already on disk.

Shipping twice means the two halves have to agree about what is installed, and
they would not on their own: the in-app updater replaces files, while winget
reads the `DisplayVersion` in that uninstall key. So after a successful update
rugpui-shell's `update.rs` rewrites that one value, and does it under a guard — only when the
key's `InstallLocation` canonicalizes to the directory the running executable is
in. A copy unpacked from the zip has no key and none is created; an installed
copy and a portable copy on one machine cannot bump each other's recorded
version. Without the guard a self-updating portable copy would mark the
installed one up to date and remove it from `winget upgrade` permanently.

Unlike logman's, the Linux `install.sh` installs not a single binary but **the
whole tree** into `~/.local/share/rudbman/`, then creates a `~/.local/bin/rudbman`
symlink. Because `current_exe()` resolves symlinks to their real path, the
relative search for the runtime and the JAR keeps working.

CI (`ci.yml`, on pushes to `dev` and `main` and on pull requests) is a
three-platform matrix: JDK setup → Gradle (`./gradlew build`) → cargo
fmt/clippy/test on the pinned toolchain (`RUST_TOOLCHAIN`, 1.100.0). Beside it
run a Linux `containers` job, a non-blocking `latest-stable` clippy and
`cargo deny` (advisories non-blocking). `release.yml` first runs `verify` (the
tag must equal `v` + `[workspace.package] version` and be contained in
`origin/main`) and a Linux `test` job; its build matrix runs JDK setup → Gradle
→ jlink → cargo, in that order, and each build job packages and then smoke-checks the
runtime by reading the `MODULES` line of the `release` file jlink writes at
the runtime root — there is no launcher to run any more (§10.2) — confirming
it contains `jdk.charsets` and `jdk.unsupported`, and separately checks that
the JVM shared library, the JAR and the executable are in their places —
because a missing module does not surface until connect time (§10.2).

The Windows installer gets the same treatment for the same reason, one step
further: it is built from the tree that just passed, signed with the same
self-signed certificate as the executable (`packaging/windows/sign.ps1`, shared
by both so the retry-and-cleanup logic exists once), and then actually run —
`/VERYSILENT` into a scratch directory — to confirm the three load-bearing
paths arrived and that the uninstall key really is in the registry with this
release's version. Everything the installer exists for is a side effect no file
listing would show. After publishing (the archives, the installer and a
`SHA256SUMS` file), a `winget` job hands the installer URL to
`wingetcreate`, which opens the pull request against `microsoft/winget-pkgs`;
it skips silently without a `WINGET_PAT` secret, because the very first
submission has to be made by hand from the manifests kept in
`packaging/winget/` (see the README there).

### 10.4 Branches and releases

logman's flow is followed exactly.

- Work happens on `dev`. `main` moves **only through a merge commit** via
  `gh pr merge --merge`, after CI has passed on all three platforms
- A release is cut by pushing an annotated tag `vX.Y.Z` pointing at a merge
  commit on `main`. `.github/workflows/release.yml` builds the artifacts and
  the GitHub release from that tag
- Before pushing the tag, bump `[workspace.package] version` and `Cargo.lock`
  (`cargo update --workspace`) in a separate `chore:` commit
- **The release notes are the body of the annotated tag** (`release.yml` reads
  `%(contents:body)`, and GitHub's generated notes are appended). The subject
  is `chore: release X.Y.Z`; the body is a one-line
  introduction followed by **one bullet per user-visible change**. Prose
  paragraphs become a wall on the release page. Write from the user's point of
  view, not the implementation's, and wrap at 72 columns
- An already-published release tag is never moved or deleted: a late change
  goes into the next release. If re-issuing one is unavoidable, first check
  what the published assets and the winget manifests pointing at it would lose

`.github/workflows/ci.yml` and `release.yml` are taken from logman with the
Gradle steps added (and jlink, in `release.yml` only).

---

## 11. Milestones

Status (2026-08-06): **every planned milestone, M0 through M7, is complete and
merged**, and the first release, v0.1.0, is tagged. Handoff across sessions is
the job of [status.md](status.md).

| | Scope | Done when |
|---|---|---|
| **M0** | Workspace, vendored gpui, `rudbman-ui`/`rudbman-core` ported, theme/settings/i18n | An empty window opens, theme switching and settings persistence work. `cargo test` passes |
| **M1** | Minimal bridge JAR, JVM bootstrap, session workers, driver manager, connection dialog, **SSH tunnel** | Connect/disconnect/PING round trips on H2, PostgreSQL and MySQL. The error envelope shows up in the UI. PostgreSQL over a bastion |
| **M2** | Explorer tree, every kind of `DESCRIBE`, table detail (columns, keys, indexes, FKs, DDL) | Schema browsing and DDL display on all three databases |
| **M3** | `rudbman-sql`, `rudbman-editor`, `rudbman-grid`, execution/cancellation/multiple results | A million-row result scrolls without a stutter. Canceling mid-execution works. IME input behaves |
| **M4** | Script extraction (DDL/DML), script execution, the template engine | Table → CREATE/INSERT script, running a script file with error reporting |
| **M5** | ERD model, layout, canvas, SVG export | An ERD of a schema with FKs, saved drag layout, SVG output |
| **M6** | Backup, DB-to-DB transfer (§6) | A million rows moved from PostgreSQL to MySQL, with progress, cancellation and error reporting |
| **M7** | The visual query builder | A three-table join query built in the GUI and executed |

M3 is somewhere around 40% of the total work. M0 through M3 is the minimum bar
for "a usable tool".

### Testing strategy

- `rudbman-jdbc` does not depend on gpui, so pure integration tests are
  possible. **H2 in-memory is the reference database** — jdbgen already has a
  `sample_h2.db.mv.db`
- The codec gets round-trip property tests across the Java encoder and the Rust
  decoder
- Widgets use `gpui/test-support`'s headless platform, as in logman
- PostgreSQL, MySQL, MariaDB, SQL Server, Oracle and Db2 (plus SQLite, a
  file) get opt-in container-backed tests
  (`crates/rudbman-jdbc/tests/containers.rs`, `docker/compose.yml`). They pass
  by doing nothing unless `RUDBMAN_TEST_*_URL` is set, so a plain `cargo test`
  skips them, and CI's `containers` job runs them against service containers —
  Db2 in a `containers-db2` job of its own, whose image alone would crowd the
  others off the runner's disk

---

## 12. Open questions

1. **The JSON library in the bridge JAR** — **resolved (M1): Gson.** A proven
   230KB is cheaper than hand-writing escaping and introducing bugs with it.
   It is merged into the JAR and ships with it.
2. **Query history storage** — **resolved: one JSON file per connection
   profile, bounded.** `history/<profile-uuid>.json` holds at most 1 000
   statements and 4 MiB of SQL, oldest dropped first, so the whole history of
   a profile is read into memory once and searched there in well under a
   frame; nothing needs an index at that size, and SQLite would have been a
   native dependency for a list. Written like the workspaces: atomically, off
   the UI thread, half a second after a change, and once more on quit.
3. **The script extraction template engine** — **resolved (M4): it stays in
   Java and ships in the bridge.** Extraction is a §6 data plane job, so it has
   to run on the JVM side where the rows flow, and compatibility with jdbgen's
   template assets comes for free when the engine (885 lines, same author, MIT)
   is inherited as is. Porting it to Rust would only add the risk of subtle
   parser incompatibilities.
4. **The ERD auto-layout algorithm** — **resolved (M5): a small hand-written
   implementation.** ERD nodes are boxes whose size varies with column count,
   and FK graphs commonly contain cycles and self-references; the crates
   surveyed (rust-sugiyama centers on uniform vertex coordinates, dagre-rs is a
   young port) add failure modes outside our control under those conditions.
   The quality needed is "a starting point for manual dragging", so the
   standard four-stage heuristic (greedy cycle removal → longest-path ranking →
   median crossing reduction → per-rank coordinate assignment) is enough, and
   it fits the minimal-dependency principle (the same call as D8). It lives as
   a pure module in `rudbman-erd`.
5. **PNG export** — gpui's offscreen render path needs checking. Start with SVG
   only.
6. **SSH agent forwarding and multi-hop jump hosts (jump hosts resolved)** —
   a profile's tunnel lists jump hosts before the bastion, as OpenSSH's
   `ProxyJump` does: `rudbkit-ssh` logs in to each through a `direct-tcpip`
   channel the one before opens, checks every host key under its own host and
   port, and keys the shared tunnel by the whole chain. Each hop's secret has a
   keychain slot of its own, `<id>:jump:<hop-id>`. Agent forwarding is still
   not offered.
7. **LOB re-read strategy (resolved)** — fetch-time disk snapshots, as described
   in §4.6. The cursor may advance or close without invalidating displayed
   results. No key is needed for viewing/export, while writes retain §7.9's
   existing key, read-only and transaction rules.

---

## Appendix A. Traps to respect

Things logman and jdbgen already paid for.

- **Deleting the gpui vendor patches** → the title-bar setting stops applying
  to a live window, closing a window on X11 can panic, and a self-decorated X11
  window loses both its transparent shadow band and its blur. The four trees
  now live in rugpui rather than here; do not delete or rename the
  `RULOGMAN PATCH` comments in them — rugpui's copy is the single origin that
  rulogman takes too, and the markers are what lets a diff against upstream
  show the whole of what is carried
- **Dropping rudbman's `[patch.crates-io]` table** → the widgets are built
  against the published gpui, which has none of the patches they call, and the
  build fails inside rugpui. The table's revision and the four `rugpui`
  dependencies' revision have to match: all eight entries move together
- **Calling `apply_pending` or `clean_leftovers` before
  `rugpui_shell::init_process_identity`** → both read the identity through a
  process-wide slot that call fills, and answer as if there were nothing to do
  rather than panicking without one — silent, not loud, so the mistake is easy
  to miss. `workspace::run` (called from `main`) calls `init_process_identity`
  first, ahead of
  `gpui_platform::application()`, which is what quietly loads a JVM into the
  process; `apply_pending` and `clean_leftovers` follow it, both still before
  an `App` exists, so the renames they may do never race that load.
  `app.run`'s `app_identity::install` calls `rugpui_shell::init` again — safe to
  repeat — which additionally installs the gpui global the rest of the shell
  (`ignored_release`, `remember_ignored`, the dialogs) reads through `cx`;
  *those* calls still panic without it, because by the time they run an `App`
  always exists to install it into
- **Letting a test build a `Workspace` without turning the start-up check off**
  → gpui's test executor runs background tasks inline whenever a test parks, so
  every workspace a suite builds makes a live request to github.com.
  `Workspace::new` calls `rugpui_shell::update::set_startup_check_enabled(false)`
  under `cfg(test)`; the shell's own `cfg!(test)` cannot help, because it is
  about the shell's tests
- **Using `DriverManager`** → when two drivers claim the same URL prefix there
  is no telling who wins. Call `Driver.connect` directly
- **Ignoring a `null` return from `Driver.connect`** → per the spec that means
  "I do not understand the URL". It is not an exception
- **Starting the JVM without `-Xrs`** → the JVM intercepts SIGINT/SIGTERM and
  closing the window stops working
- **A fresh `URLClassLoader` per session** → repeated driver static
  initialization and a memory leak
- **Fetching results on the UI thread** → the window freezes. Do not cross the
  worker thread boundary
- **`DECIMAL` as `f64`** → cannot be undone. Send it as text
- **Inlining LOBs into a batch** → one row with a 100MB BLOB crosses JNI
- **Calling another callback while holding a `RefCell` inside a gpui callback**
  → a re-entrancy panic on the X11 backend. logman hit it twice
