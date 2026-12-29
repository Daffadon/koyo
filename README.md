<div align="center">

<img src="koyo/assets/koyo.png" width="120" alt="Koyo logo" />

# Koyo

**One calm window for every database you work in.**

[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-4C6EF5?style=flat-square)](#install)
[![Engines](https://img.shields.io/badge/engines-9%20databases-2F9E44?style=flat-square)](#engines)
[![Native](https://img.shields.io/badge/runtime-native%20%C2%B7%20no%20webview-000000?style=flat-square)](#why-koyo)

[Install](#install) · [Features](#features) · [Engines](#engines) · [Security](#private-by-default) · [Build](#build-from-source)

</div>

## Why Koyo

Koyo is a desktop database client for people who spend their day in SQL. It opens like a native app, because it is one: no browser engine, no JavaScript runtime, no web frontend between you and your data.

Keep PostgreSQL, CockroachDB, MySQL, MariaDB, ClickHouse, SQL Server, Oracle, SQLite, and Cloudflare D1 connections open side by side. Switch between them in one window, keep a query next to the table it reads, and let the assistant answer schema questions without ever seeing your rows.

It is built for long sessions: compact, quiet, and fast enough that the interface never becomes the work.

## Features

### Move at the speed of thought

- SQL editor with schema, table, column, and alias completion.
- Run the selection or the whole editor, format SQL, explain the current query, and commit or roll back transactions from the editor header.
- Persistent query history you can search, collapse, and replay, plus a saved-query library.
- Connection colors, read-only connection profiles, and paste-a-URL autofill in the connection dialog.
- Group saved connections into collapsible folders, with optional groups in both the connection dialog and sidebar.
- Split panes, tab drag between panes, quick open, and every shortcut rebindable from Settings.

### See the whole picture

- A sidebar that lists only live connections, with the schema tree for the selected one directly below.
- Browse tables, views, functions, and triggers per schema, with server-side filtering (including parenthesized groups), multi-column sorting, and paging.
- Foreign-key diagram for the open table, plus CSV export for a page, a range, or every page.
- Dump databases from the explorer toolbar: PostgreSQL via `pg_dump`, MySQL/MariaDB via `mysqldump`/`mariadb-dump`, and SQLite with a built-in SQL dump.
- “Why is this empty?” probes a zero-row `SELECT` to show which `WHERE` condition filtered everything out, using bounded read-only queries and static hints.
- Results as a data grid or pretty JSON, with copy as CSV, JSON, or TSV.

### Change data without fear

- Stage inserts, updates, and deletes, then apply the whole batch in one transaction.
- Stale rows roll the batch back instead of overwriting someone else's edit.
- Plain unfiltered `DELETE`, `UPDATE`, `TRUNCATE`, and `DROP` ask before they run.
- Tables without a primary key stay read-only, by design.
- Run uploaded `.sql` files, folders, or `.zip` archives against the active connection with drag and drop, with `.up.sql` / `.down.sql` detection, SQL preview, optional transaction wrapping, cancellation, and clear partial-apply warnings.

### Ask for help without handing over your data

- Optional assistant panel for OpenAI, Anthropic, Gemini, OpenCode, OpenCode Go, and Ollama.
- Schema metadata is read on demand through tools scoped to the active connection; no rows, credentials, hosts, or file paths are sent.
- The assistant is advisory. It cannot run SQL or read data; generated SQL runs through the normal confirmation flow.
- Optional Agent Bridge exposes only the schema and connection tools you enable over a loopback-only MCP endpoint, off by default, with a bearer token you can generate or regenerate in Settings. See the [user guide](user_guide.md) for generic MCP client configuration.

## Engines

| Database | Driver | Notes |
| --- | --- | --- |
| PostgreSQL | `tokio-postgres` + rustls | Server identity verified, cancel supported |
| SQLite | `rusqlite` (bundled) | File based, one statement per run |
| MySQL | `mysql_async` + rustls | Server-side filters, paging, staged edits |
| MariaDB | `mysql_async` + rustls | Same workflow as MySQL |
| SQL Server | `tiberius` + rustls | SQL authentication; cancel ends the session |
| Oracle | `oracledb` (beta) | No Instant Client needed; no cancel |
| Cloudflare D1 | REST API | Read-only table grid; run writes from SQL |
| ClickHouse | HTTP JSONCompact interface | Read-only table grid, query, explain; no cancel or transactions |
| CockroachDB | `tokio-postgres` + rustls | PostgreSQL wire protocol; read-only table grid, query, explain, transactions |

## Install

### Linux x64

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/Daffadon/koyo/main/install.sh | sh
```

Installs the binary, desktop entry, and icon under `~/.local`. The installer verifies the release checksum before installing.

Koyo needs the `libxkbcommon`, Wayland or X11, and fontconfig runtime libraries.

### Windows x64

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/Daffadon/koyo/main/install.ps1 | iex"
```

Installs per-user under `%LOCALAPPDATA%\Programs\Koyo`, creates a Desktop shortcut, and launches Koyo; no administrator rights are needed. Windows PowerShell 5.1 is enough.

### Other downloads

Download the latest build from [Releases](https://github.com/Daffadon/koyo/releases).

- **Windows**: run `koyo-windows-x64-setup.exe`, or unzip the portable build.
- **macOS (Apple Silicon)**: open `koyo-macos-arm64.dmg` and drag Koyo to Applications.
- **Linux x64**: extract `koyo-linux-x64.tar.gz`, then run `./install.sh`.

> [!WARNING]
> Builds are unsigned. Windows SmartScreen and macOS Gatekeeper will warn. The install scripts verify downloads against `SHA256SUMS`.

## Build from source

You need [Rust](https://www.rust-lang.org/tools/install) 1.100 or newer.

```sh
git clone https://github.com/Daffadon/koyo.git
cd koyo
cargo run -p koyo
```

<details>
<summary>Platform prerequisites</summary>

- **Linux**: `build-essential`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libx11-xcb-dev`, `libwayland-dev`, `libxcb1-dev`, and `mold` for the default linker.
- **macOS**: Xcode Command Line Tools.
- **Windows**: MSVC Rust toolchain and Visual Studio Build Tools with the Windows SDK.

Checks and database integration tests are documented in [CONTRIBUTING.md](CONTRIBUTING.md).

</details>

### Build release assets locally

GitHub Actions is intentionally manual-dispatch only. Build the same archives yourself.

**Linux or WSL:**

```sh
scripts/release-local.sh
```

This produces `dist/koyo-linux-x64.tar.gz`, `dist/install.sh`, `dist/install.ps1`, `dist/SHA256SUMS`, and `dist/release-notes.md`. Pass `--skip-tests` to skip the test run, or `OUT_DIR=out scripts/release-local.sh` to change the output directory.

**Windows:**

```powershell
powershell -ExecutionPolicy Bypass -File scripts/release-local.ps1
```

Windows PowerShell is built into Windows; PowerShell 7 (`pwsh`) is not required.

This produces `dist/koyo-windows-x64.zip`, the installer `dist/koyo-windows-x64-setup.exe` when NSIS is installed, `dist/install.sh`, `dist/install.ps1`, `dist/SHA256SUMS`, and `dist/release-notes.md`. Pass `-SkipTests` or `-SkipInstaller` to skip those steps.

**macOS:**

```sh
scripts/release-local.sh --targets macos
```

This produces `dist/koyo-macos-arm64.tar.gz` and `dist/koyo-macos-arm64.dmg`.

Build each platform on its own host. A Windows release cannot be cross-compiled from Linux because the GPUI renderer compiles HLSL with `fxc.exe` from the Windows SDK; likewise the macOS app needs Xcode tooling. Upload the files from `dist/` to a GitHub release.

## Private by default

- Passwords live in Windows Credential Manager, macOS Keychain, or Linux Secret Service.
- Profiles and workspace state are encrypted at rest with XChaCha20-Poly1305.
- TLS uses rustls with certificate verification, preferring post-quantum key exchange when the server supports it.
- If the credential store is unavailable, Koyo stops persisting state instead of writing plaintext.
- Remote assistant endpoints must use HTTPS; plain HTTP is accepted only for loopback.

> [!NOTE]
> Oracle support is beta because it uses the official pre-1.0 pure-Rust driver. The driver, profile surface, and SQL behavior may change.

## Known limits

- Keyed tables page with stable keyset cursors; keyless tables and nullable sort columns still use offset paging, which can skip or repeat rows when data changes during the read.
- SSH tunnels, client certificates, and schema editing are not implemented.
- Explain plans are not supported for Oracle beta yet.
- Query results are capped at 1,000 rows; table pages at 100 rows.
- SQL Server cancel closes the session; reconnect to continue.
- ClickHouse tables, D1 tables, and CockroachDB tables open read-only in the grid; use SQL for writes.
- ClickHouse does not support transactions or query cancellation.
- Binary editing is not supported.

## Documentation

- [User guide](user_guide.md): connections, queries, parameters, tables, editing, exports, settings, and shortcuts.

Found a bug or want a feature? [Open an issue](https://github.com/Daffadon/koyo/issues/new/choose).
