# Contributing to rudbman

Contributions to SQL editing, database browsing, data grids, schema tools,
ER diagrams, translations, tests and documentation are welcome. Read the
[README](README.md) and [architecture](docs/architecture.md) before changing a
cross-cutting feature.

## Reporting a problem or proposing a change

Search the [issues](https://github.com/xcomart/rudbman/issues) first. A useful
report includes the application version or commit, OS, database and JDBC driver
versions, reproduction steps, expected behavior and actual behavior. Include a
minimal schema and SQL example for query, DDL, metadata or data-editing bugs.
Mention autocommit and transaction state when relevant.

Remove credentials, private data and identifying connection details from logs,
SQL and screenshots. Discuss substantial changes to SQL behavior, the bridge
protocol or the workspace UI before implementing them.

## Set up a development checkout

Use Git, stable Rust with `rustfmt` and `clippy` (CI and the release builds pin
Rust 1.100.0), a native compiler toolchain, and JDK 17 or newer. CI uses JDK 17.
Set `JAVA_HOME` and add its `bin` directory to `PATH`. Use the included Gradle
wrapper. Windows needs MSVC and the Windows SDK; macOS needs Xcode command line
tools.

On Debian or Ubuntu, install the native libraries used by CI:

```sh
sudo apt-get update
sudo apt-get install -y --no-install-recommends \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libfontconfig1-dev
```

From a checkout of `dev`, build the Java bridge first:

```sh
rustup component add rustfmt clippy
cd bridge
./gradlew build --no-daemon
cd ..
cargo build --workspace --locked
cargo run -p rudbman-app --locked
```

In Windows PowerShell, use `.\gradlew.bat build --no-daemon` inside `bridge`.
Initial builds download Cargo and Maven dependencies. Running the UI needs a
graphical session. Windows release builds also require the SDK's `fxc.exe`;
set `GPUI_FXC_PATH` if it cannot be discovered.

Cargo checks for `bridge/build/libs/rudbman-bridge.jar` and never runs Gradle.
Rebuild the JAR after Java changes to avoid testing stale bridge code. Source
builds discover Java through `RUDBMAN_JAVA_HOME`, then `JAVA_HOME`, then system
locations; only release archives include a runtime.

## Where changes belong

| Location | Responsibility |
| --- | --- |
| `crates/rudbman-app` | Workspace, explorer, SQL editor integration, result and structure panes |
| `crates/rudbman-core` | Profiles, settings, paths and secret storage |
| `crates/rudbman-sql` | SQL analysis, statement handling, dialects and DDL generation |
| `crates/rudbman-erd` | ER diagram model, layout and views |
| `crates/rudbman-jdbc` | Rust bridge client, result decoding and JDBC integration tests |
| `bridge` | Java JDBC sessions, metadata, cursors, LOBs and database jobs |
| `crates/rudbman-app/locales` | Interface translations |

Reusable widgets, grids, editor and shell belong in
[rugpui](https://github.com/xcomart/rugpui/blob/dev/CONTRIBUTING.md). Connection
validation, tunnel ownership and JVM startup belong in
[rudbkit](https://github.com/xcomart/rudbkit/blob/dev/CONTRIBUTING.md).
Use their contribution guides for local Cargo patch examples and consumer
checks. Keep each shared repository's Git references on one revision, including
the four gpui patches from rugpui. Include intentional `Cargo.lock` updates;
remove temporary local overrides before submitting.

## Validate a change

Run the baseline checks from the repository root:

```sh
cd bridge
./gradlew build --no-daemon
cd ..
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The bridge and Rust integration suites use real in-memory H2 databases. The
Gradle build fetches H2; if Rust cannot find it in the cache, set
`RUDBMAN_TEST_H2_JAR` to the driver's absolute JAR path. Resolve JVM, bridge and
driver setup failures before treating the integration suite as validated.

Use focused checks while iterating:

```sh
cargo test -p rudbman-sql --locked
cargo test -p rudbman-erd --locked
cargo test -p rudbman-jdbc --test h2 --locked
```

### Database-specific checks

H2 alone cannot verify a vendor's SQL syntax or metadata behavior. The container
tests return without contacting a database when its `RUDBMAN_TEST_*_URL` is
unset. For a PostgreSQL change, use a disposable server:

```sh
cd bridge
./gradlew jar drivers --no-daemon
cd ..
docker compose -f docker/compose.yml up -d postgres
docker compose -f docker/compose.yml ps
# Wait for postgres to become healthy before continuing.
export RUDBMAN_TEST_PG_URL='jdbc:postgresql://127.0.0.1:55432/rudbman'
cargo test -p rudbman-jdbc --test containers --locked -- --nocapture
docker compose -f docker/compose.yml down
```

These are POSIX shell commands; PowerShell uses `$env:NAME = 'value'` for
environment variables. [docker/compose.yml](docker/compose.yml) documents the
MySQL, MariaDB, SQL Server, Oracle and Db2 settings. Db2's first start creates
its database and takes several minutes before the container reports healthy.
[CI](.github/workflows/ci.yml) shows the full matrix and driver overrides such
as `RUDBMAN_TEST_PG_JAR`. These tests create and drop objects; use test databases,
not a connection holding real data. The rudbman and rudbgen Compose stacks use
the same host ports and should run one at a time. Both compose files sit in a
`docker/` directory and share service names, so each sets its own project name
(`name: rudbman` here, `name: rudbgen` there); without it Compose took both as
the project `docker`, and `up` in one replaced the other's container of the
same service. A container created before the name was set still belongs to the
project `docker`, and its fixed `container_name` makes `up` fail with
`The container name "/rudbman-test-db2" is already in use` until you remove it
with `docker rm rudbman-test-db2` (or whichever name the error gives). Its test
data goes with it; Db2 creates its database again on the next start.

For SQLite, download the drivers, set `RUDBMAN_TEST_SQLITE_URL` to
`jdbc:sqlite:/absolute/path/to/a/test.db` in a disposable directory, and run
`cargo test -p rudbman-jdbc --test sqlite --locked -- --nocapture`.
Use `RUDBMAN_TEST_SQLITE_JAR` if cache discovery fails. No Docker server is needed.

OS-keychain, Maven Central and real-bastion SSH tests are ignored by default.
Read their setup requirements and select only the relevant tests with
`--ignored`. The normal SSH suites start loopback servers.

## Adding a database product

A product supported from now on ships as a profile — YAML, and Groovy where
the bridge needs it — rather than as new code: a `<id>.yml` in rudbkit's
[`dialects/`](https://github.com/xcomart/rudbkit/tree/dev/dialects), whose
`driver` section brings its driver definition along, and which rudbgen ships
too; see [the profile design](docs/dialect-profiles.md), §4 for the format
and §12 for how it reaches users. The driver manager's **Export…** writes any
dialect out as a profile to start from. The steps below are what changing one
of the built-in products takes, and what a product took before profiles.

A product's habits live in one place per layer, and each layer's defaults are
chosen so that a missing answer is either a compile error or the portable
path. Start each file from the product it most resembles; Db2, the most recent
addition, touches every step below.

1. **Product facts** — add a `Product` to `rudbkit-core/src/products.rs` in
   [rudbkit](https://github.com/xcomart/rudbkit), and to its `ALL`. Push it to
   rudbkit's `dev`, then move every `rudbkit-*` entry in this repository's
   root `Cargo.toml` to that commit.
2. **SQL dialect** — write `crates/rudbman-sql/src/dialect/<product>.rs`, a
   unit struct and its `Vendor` implementation, and register it in
   `dialect.rs`: a `DialectId` variant, a `mod` line, a `Dialect` constant and
   an entry in `Dialect::ALL`. Every trait method without a default has to be
   answered, so the compiler lists what is left. The tests that hold for every
   dialect iterate `Dialect::ALL` and include the new one by themselves.
   A product whose command-line client reads scripts its own way also needs a
   `Client` in `script.rs`.
3. **Bridge** — write `bridge/src/main/java/comart/rudbman/bridge/meta/<Product>Vendor.java`,
   a subclass of `Vendor` that overrides what differs from the portable path,
   and give it a `Dialect` constant, a place in `Dialect`'s detection order
   (more specific product names first) and an id in `Dialect.byId`, the one a
   profile's base names it by. A connection property the driver
   needs before the product is known goes in `Session.java`, by driver class.
4. **Built-in driver** — add a `BuiltinDriver` at the end of
   `BUILTIN_DRIVERS` in `crates/rudbman-core/src/profile.rs`: its id, its
   product, its icon and the driver version to download. Leave
   `FIRST_BUILTINS` alone: `offered_builtins` offers the new definition once
   to an existing `drivers.json`.
5. **Container checks** — a service in `docker/compose.yml` on a port that
   does not shadow a developer's own server; a `Product` variant in
   `crates/rudbman-jdbc/tests/containers.rs`, whose exhaustive matches ask for
   its URL variable, driver class and JAR; a line in `on_every_product!`, so
   every shared suite runs against it; tests of its own, named after it, for
   what only it does; its driver in `bridge/build.gradle`'s `drivers`; its URL
   in `.github/workflows/ci.yml`, in a job of its own if its image is large;
   and a product in `BackupRoundTripTest` with its client's restore command and
   `src/test/resources/roundtrip/<short>-setup.sql` and `-catalog.sql`.
6. **Documents** — the product lists in `README.md`, `docs/architecture.md`,
   `docs/status.md` and `bridge/README.md`.

rudbgen takes the same product in four smaller steps; see its contribution
guide.

## Change guidelines

- Preserve SQL dialect differences. Cover identifier quoting, nulls, keys and
  the affected database's actual behavior when changing generated DDL or SQL.
- For data editing, test inserts, updates, deletes, commit/rollback, error paths
  and row identity as applicable. Use a temporary database for manual checks.
- Keep Java and Rust protocol changes in step. Update both sides' tests and the
  [bridge contract](bridge/README.md), and check whether the rudbgen bridge needs
  the same fix. Preserve the distinction between null, empty and large values.
- Keep database and file work off the UI thread. Preserve cancellation and
  resource cleanup for sessions, cursors, LOBs and background jobs.
- Keep secrets in the OS credential store and maintain compatibility with saved
  profiles and settings.
- Keep translation keys and placeholders aligned across all eight locale files.
  For UI changes, check keyboard navigation, focus after editing, long labels,
  light/dark themes and a non-English locale.
- Follow the surrounding style, format with `cargo fmt --all`, add regression
  tests for behavior changes and update affected documentation.

## Using AI coding agents

Parts of rudbman were generated with AI coding agents, and a contribution made
with one is welcome on the same terms as any other. You are its author: read
every line before submitting it and be ready to explain it in review. An agent
does the typing; it does not take the responsibility.

Start the agent from a checkout of `dev` and point it at this guide, the
[README](README.md), the [architecture](docs/architecture.md) and, for protocol
work, the [bridge contract](bridge/README.md), so that it works from the
documented design, the table in [Where changes belong](#where-changes-belong)
and the checks above rather than from guesses. Ask for one focused change at a
time and let it stop at a local commit you review. Pushing, opening or merging
pull requests, moving tags and publishing releases stay with a person.

- **Run the checks yourself.** An agent's report that the tests pass is not
  validation. Rebuild the bridge and run the commands in
  [Validate a change](#validate-a-change), plus the
  [database-specific checks](#database-specific-checks) the change calls for.
  For a UI change, launch the app and exercise the flow; an agent that cannot
  see the window has not checked it.
- **Give it disposable databases only.** An agent running tests or trying SQL
  creates, alters and drops objects and edits rows. Point it at the Compose
  containers, in-memory H2 or a throwaway SQLite file, never at a connection
  that holds real data.
- **Keep secrets away from the agent.** Most agents send what they read to a
  remote service. Do not give one your profiles, passwords, private keys,
  keychain entries, real connection details, production SQL or query results.
- **Review the diff for what agents tend to get wrong:** edits outside the task,
  reworded comments and reformatted code it had no reason to touch, tests
  deleted, weakened or marked `#[ignore]` to reach a green run, invented APIs
  or JDBC behavior, SQL that ignores a dialect's quoting or null handling, new
  dependencies, and a fix made in one platform's code but not in its Windows,
  macOS or Linux counterpart. A new Cargo or Gradle dependency needs the same
  discussion as any other, and `cargo deny --locked check` must still pass.
- **Hold it to the project's rules.** Java and Rust protocol changes land
  together with both sides' tests, the rudbgen bridge is checked for the same
  fix, new strings go into all eight locale files with matching keys and
  placeholders, and shared UI or connection fixes go to
  [rugpui](https://github.com/xcomart/rugpui) or
  [rudbkit](https://github.com/xcomart/rudbkit).

## Submit your contribution

`dev` is the integration branch. Fork if needed, branch from the latest upstream
`dev`, and open a focused pull request targeting `dev`. Maintainers working
directly in this workspace validate and commit on `dev`, then push to
`origin/dev`.

Use `type: summary` for new commit subjects, with a concise imperative summary.
Choose `feat`, `fix`, `docs`, `refactor`, `test`, `perf`, `build`, `ci` or `chore`
to describe the change, for example `fix: preserve inserted row selection`
or `docs: add contribution guide`. Release and merge commits also use a prefix,
such as `chore: release <version>` or `chore: merge dev into main`. This convention
applies across all five repositories; do not rewrite existing history to rename
older commits.

Describe the problem, resulting behavior, checks run and checks not run in the
pull request. Include database/driver versions for integration changes,
reproduction SQL for fixes and screenshots for visible changes. Review the diff
for unrelated formatting, credentials, build output and local configuration.

CI runs on pull requests and on pushes to `dev` and `main`. Run the local
checks before pushing. Routine work ends at
`origin/dev`. Releases are separate maintainer work: merge the `dev` → `main` PR
after required checks, fetch `origin/main`, then tag its verified latest commit
and publish. Do not move an existing release tag.

Contributions are covered by the [MIT license](LICENSE). Preserve third-party
notices when incorporating external code. When a change adds, removes or
updates a dependency, regenerate
[docs/third-party-licenses.md](docs/third-party-licenses.md) with
`python3 scripts/third-party-licenses.py`; a new bundled Java component goes
into that page, and a new built-in color theme into the README's
[color theme list](README.md#color-themes), by hand.
