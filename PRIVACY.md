# rudbman Privacy Policy

Effective date: December 14, 2026

rudbman is an open-source desktop application maintained by Dennis Soungjin Park
([xcomart](https://github.com/xcomart)). This policy covers every build of
rudbman: the releases on GitHub, the packages installed through the Windows
Package Manager (winget) or the Homebrew tap, and copies built from this
repository's source.

## Summary

- **rudbman collects no information.** There is no telemetry, no usage
  statistics, no crash reporting, no advertising, no account and no sign-in.
- **Nothing is sent to the developer.** The project runs no server, and no data
  about you, your computer, your databases or your queries ever reaches it.
- **What rudbman saves stays on your computer**: settings, connection profiles
  and query history in a configuration directory, passwords in the operating
  system's credential store.
- **rudbman connects only to** the databases and SSH hosts you configure,
  GitHub to check for and download updates, and Maven Central when you ask it
  to download a JDBC driver.

## Information the developer collects

None. rudbman does not collect, transmit, sell or share personal information,
usage data, device identifiers, your queries or the contents of your databases.
It contains no analytics or tracking code, and no third party processes data on
the developer's behalf.

## What rudbman stores on your computer

rudbman keeps its data in one configuration directory:

| Platform | Directory |
|:---|:---|
| Windows | `%APPDATA%\rudbman\config` |
| macOS | `~/Library/Application Support/rudbman` |
| Linux | `~/.config/rudbman` (or `$XDG_CONFIG_HOME/rudbman`) |

| Entry | What it holds |
|:---|:---|
| `settings.json` | Interface and editor settings, window size and position, and the release you chose to ignore in the update dialog |
| `connections.json` | Saved connections: name, JDBC URL, user name, driver, connection options, and SSH tunnel and jump host settings (host, port, user name, authentication method and private key path) |
| `drivers.json`, `drivers/` | JDBC driver definitions and driver JAR files |
| `workspaces/` | Per connection, the open tabs and their layout, unsaved query drafts and the explorer's filter, so they reopen after a restart |
| `history/` | Per connection, the statements you ran in query tabs, with when they ran, how long they took and how they ended |
| `explorer-filters/` | Per connection, the explorer filters you have used |
| `snippets/`, `erd/`, `dialects/` | SQL snippets, diagram layouts and dialect profiles |
| `themes/`, `editor-themes/` | Theme files |
| `known_hosts` | Host keys of the SSH servers you have accepted |

**Passwords are never written to these files.** Query results, staged edits,
open transactions and database sessions are held in memory only and never
saved; data you export, back up or extract is written only to the files you
choose. Statements you run can contain sensitive values, so the query history
can be turned off with **Keep a history of the statements query tabs run** in
Settings, and entries or a whole history can be deleted from the **Query
history** dialog.

rudbman writes no log files. Diagnostic messages go to the standard error
stream of the process only, and passwords in JDBC URLs and connection
properties are masked out of them.

## Passwords and the credential store

When **Remember password in the system keychain** is on for a connection,
rudbman saves the database password, the SSH tunnel's password or key
passphrase, and each jump host's secret in the operating system's credential
store, under the service name `rudbman`:

| Platform | Store |
|:---|:---|
| Windows | Credential Manager |
| macOS | Keychain |
| Linux | the freedesktop Secret Service (GNOME Keyring, KWallet, …) |

The operating system protects these entries with your own login. When the
option is off, nothing is saved, any entry the connection had is removed, and
rudbman asks for the password on every connect. When no credential store is
available, rudbman does not save secrets at all; it never falls back to writing
them to disk.

For SSH, rudbman stores only the *path* of a private key file and reads the key
when it connects. With SSH agent authentication the key never leaves the agent.

## Network connections

rudbman makes network connections only in these cases:

| Destination | When | What is sent |
|:---|:---|:---|
| The database servers, SSH bastions and jump hosts you configure | When you connect | Your credentials and the statements you run or rudbman needs to browse the database, directly between your computer and those servers |
| GitHub (`api.github.com`, `github.com` and GitHub's release download servers) | Once per launch, and when you choose **Check for updates** | A request for the latest release, identified only by the `User-Agent` header `rudbman/<version>` |
| GitHub release download servers | When you choose **Update and restart** | A request for the release file built for your platform and its published checksum |
| Maven Central (`repo1.maven.org`) | Only when you download a driver in the driver manager | A request for the driver JAR and its `.sha1` checksum |

No request carries an identifier, your settings, your connection details, your
queries or anything read from a database. As with any request on the internet,
GitHub and Maven Central receive your IP address and handle it under their own
privacy statements: the [GitHub General Privacy
Statement](https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement)
and [Sonatype's privacy policy](https://www.sonatype.com/privacy-policy). The
developer receives none of it.

JDBC drivers are third-party software that rudbman loads to talk to your
database. They connect to the database you configure, and their behavior is
the responsibility of their vendors. Links in the application, such as the user
guide or a release page, open in your web browser.

Package managers you install rudbman with, such as winget or Homebrew, contact
their own services under their own privacy terms.

## Retention and deletion

Everything rudbman stores stays on your computer until you delete it.

- Deleting a connection in rudbman removes it from `connections.json` and
  removes its entries from the credential store.
- The query history keeps at most 1,000 statements and 4 MiB of SQL per
  connection, dropping the oldest first; you can delete entries or clear it at
  any time.
- Uninstalling rudbman removes the program but deliberately keeps your
  configuration directory and credential entries, so a reinstall finds your
  connections again.
- To remove everything, delete the configuration directory listed above and
  the credential entries under the service name `rudbman` (Credential Manager →
  Windows Credentials on Windows, Keychain Access on macOS, or your desktop's
  keyring manager on Linux).

Because the developer receives no data, there is nothing to request, export or
delete from the developer.

## Children

rudbman is a developer tool and is not directed at children. It collects no
information from anyone.

## Changes to this policy

Changes to this policy are published in this file, and its history is visible
in the repository. The effective date above changes with each revision.

## Contact

Questions about this policy can be asked in the project's [issue
tracker](https://github.com/xcomart/rudbman/issues).
