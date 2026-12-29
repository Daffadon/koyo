# Koyo Handbook

**A practical guide to the native database client**

Edition 1 · December 2026 · For Koyo 0.3

---

## Contents

### Part I — Getting Started

1. [Installation](#chapter-1-installation)
2. [Connections](#chapter-2-connections)
3. [The Workspace](#chapter-3-the-workspace)

### Part II — Queries

4. [Writing and Running SQL](#chapter-4-writing-and-running-sql)
5. [Query Parameters](#chapter-5-query-parameters)
6. [Results](#chapter-6-results)

### Part III — Data

7. [Tables](#chapter-7-tables)
8. [Filtering and Sorting](#chapter-8-filtering-and-sorting)
9. [Editing Rows](#chapter-9-editing-rows)
10. [Exporting Data](#chapter-10-exporting-data)

### Part IV — Navigation and Configuration

11. [Query History](#chapter-11-query-history)
12. [Tabs, Panes, and Quick Open](#chapter-12-tabs-panes-and-quick-open)
13. [Settings](#chapter-13-settings)
14. [AI Assistant](#chapter-14-ai-assistant)

### Part V — Reference

15. [Keyboard Shortcuts](#chapter-15-keyboard-shortcuts)
16. [Privacy and Security](#chapter-16-privacy-and-security)
17. [Limits and Troubleshooting](#chapter-17-limits-and-troubleshooting)
18. [Appendix: Glossary](#appendix-glossary)
19. [Colophon](#colophon)

---

## Preface

Koyo is a desktop client for PostgreSQL, CockroachDB, SQLite, MySQL, MariaDB, ClickHouse, SQL Server, Oracle, and Cloudflare D1. It is built for people who spend their day in SQL: open a connection, inspect its schema, run statements, edit rows deliberately, and move on.

This handbook follows the work rather than the source tree. Part I gets Koyo installed and connected. Part II covers queries and their results. Part III covers tables, filters, edits, and exports. Part IV covers navigation and configuration. Part V is reference material for shortcuts, security, limits, and troubleshooting.

Two conventions appear throughout:

- **`Ctrl/Cmd`** means `Ctrl` on Windows and Linux, and `Cmd` on macOS.
- **Placeholders** such as `{{name}}` or `$1` are query inputs entered in Koyo, not values stored in the database.

The guide describes Koyo 0.3. Exact labels may change as the interface evolves.

---

# Part I — Getting Started

## Chapter 1. Installation

### Linux x64

Run the installer:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/Daffadon/koyo/main/install.sh | sh
```

It downloads the latest release, verifies `SHA256SUMS`, and installs the binary, desktop entry, and icon under `~/.local`. If `~/.local/bin` is not on your `PATH`, add it or run `~/.local/bin/koyo` directly.

### Windows x64

Run the installer in Windows PowerShell:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://raw.githubusercontent.com/Daffadon/koyo/main/install.ps1 | iex"
```

It verifies the release checksum, installs per-user under `%LOCALAPPDATA%\Programs\Koyo`, creates a Desktop shortcut, and launches Koyo. No administrator rights are needed.

### Manual installation

Download the latest build from [Releases](https://github.com/Daffadon/koyo/releases).

- **Windows**: run `koyo-windows-x64-setup.exe`, or unzip the portable build.
- **macOS (Apple Silicon)**: open the `.dmg` and drag Koyo to Applications.
- **Linux x64**: extract `koyo-linux-x64.tar.gz`, then run `./install.sh`.

Builds are unsigned. Windows SmartScreen and macOS Gatekeeper will warn. Verify manual downloads against `SHA256SUMS`.

To build from source, see [README.md](README.md#build-from-source).

---

## Chapter 2. Connections

A connection profile is the saved address of one database. Profiles are grouped by engine and listed in the sidebar once they are live. You can also assign a profile to an optional **Group** (for example `Project A`) to organize related connections into folders.

### Making the first connection

1. Click **Connect** in the sidebar, or the plus button in the tab bar.
2. Choose an engine: PostgreSQL, CockroachDB, SQLite, MySQL, MariaDB, ClickHouse, SQL Server, Oracle, or Cloudflare D1.
3. Enter a **Connection name**. This is the label used in the sidebar and tab titles.
4. Optionally enter a **Group** to place the connection in a folder.
5. Fill in the connection fields, or paste a connection URL into **Connection URL (optional)**. A supported URL immediately fills the engine and the fields below it; `postgres://`, `postgresql://`, `mysql://`, `mariadb://`, `sqlserver://`, `mssql://`, `oracle://`, `clickhouse://`, `clickhouses://`, `cockroachdb://`, `cockroach://`, and `crdb://` are accepted.
6. Optionally click **Test connection** to check the target without saving the profile or opening a tab.
7. Click **Save and connect**.

For server databases, the form asks for:

| Field | Meaning |
| --- | --- |
| Group | Optional folder name for organizing related saved connections. |
| Connection URL | Optional. Example: `postgres://user:password@host:5432/database?sslmode=require`. Overrides the fields below. |
| Host | Server hostname or IP address. |
| Port | Server port. |
| Database | Database name. Oracle calls this **Service name**. |
| Username | Login name. |
| Password | Login password. Stored in the operating system credential store, not in the profile file. |
| Disable TLS | Only for trusted local connections. Traffic will not be encrypted. |
| Connection color | Optional accent shown on the saved profile, sidebar row, tab, and editor header. |
| Read-only connection | Blocks writes, DDL, SQL scripts, staged table edits, and agent mutations. Read-only SELECT queries still run. |

For SQLite, choose a database file with **Browse**, or type its path.

For Cloudflare D1, enter the Cloudflare **Account ID**, the **Database ID**, and an **API token** with D1 read and edit permission. D1 tables open read-only; run `INSERT`, `UPDATE`, and `DELETE` from the SQL tab. D1 cannot cancel a running statement.

ClickHouse connects over HTTP (`8123` by default) with TLS off and the `default` user and database prefilled. Use `clickhouses://` or enable TLS on port `8443` for HTTPS. ClickHouse tables open read-only; run mutations from the SQL tab. ClickHouse has no transactions or query cancellation.

CockroachDB connects over the PostgreSQL wire protocol (`26257` by default) with the `defaultdb` database and `root` user prefilled. CockroachDB tables open read-only for now; run writes from the SQL tab.

A successful connection opens a SQL tab. The connection appears in the sidebar, with its schema tree below it.

### Saved connections

The connection dialog lists saved profiles for the selected engine, grouped into collapsible folders when profiles have a group.

- **Connect** opens a saved profile.
- The settings icon edits the profile.
- The copy icon duplicates the profile, including its group.
- The trash icon removes the profile.
- Search filters profiles by name, group, host, database, username, or SQLite path.
- Live connections in the sidebar use the same group folders; profiles with no group appear under **Ungrouped**.

A profile can stay connected without a visible tab. Settings → Connections shows these live connections and provides **Disconnect unused**.

### Transactions

Use the **Begin**, **Commit**, and **Rollback** buttons in the SQL editor header, or run `BEGIN` / `COMMIT` / `ROLLBACK` in SQL. The header shows **Transaction open** until the transaction ends. Oracle opens transactions implicitly, so it shows Commit and Rollback but no Begin button. ClickHouse has no transactions, so those controls are hidden there.

While a transaction is open:

- Statements in tabs on the same connection share the transaction.
- Commit or roll back before applying staged table edits.
- Connection loss discards the open transaction.

---

## Chapter 3. The Workspace

The window has four working areas:

- **Sidebar** — live connections, schema explorer, query history, and status.
- **Tab bar** — SQL tabs and table tabs.
- **Workspace** — the active SQL editor or table view.
- **Status bar** — connection, engine, database, row count, and encoding information.

An empty workspace offers **New SQL tab**. You can also use **New tab** or the `Ctrl/Cmd + T` shortcut.

Tabs are independent views, but tabs connected to the same profile share that live database connection and its transaction.

---

# Part II — Queries

## Chapter 4. Writing and Running SQL

Open or create a SQL tab, write a statement, and click **Run query** or press `Ctrl/Cmd + Enter`.

When a statement is ready:

- With text selected, only the selection runs.
- With no selection, the statement under the cursor runs. Statements end at `;` or at a blank line, like DBeaver's default delimiter.
- **Format** formats the selection or the whole editor.
- **Explain** shows the query plan for the selected statement where supported (not yet for Oracle beta). SQL Server Explain only accepts read-only statements.
- **Cancel** stops a running query where the engine supports it.

The editor keeps the usual working conveniences:

- `Ctrl/Cmd + /` toggles a line comment.
- `Alt + Up/Down` moves the current line.
- `Shift + Alt + Down` duplicates the current line.
- `Ctrl/Cmd + Shift + K` deletes the current line.

Completion suggests schemas, tables, columns, and aliases. Press `Tab` to complete a filter suggestion when the table filter is focused.

SQLite accepts one statement per run. Other engines may accept multi-statement scripts according to their normal rules.

Plain `DELETE` or `UPDATE` without a `WHERE` clause, and destructive DDL such as `TRUNCATE` or `DROP`, asks for confirmation first.

### Running SQL files

For migration-style batches, use **Run SQL files** from the explorer toolbar next to ERD. The dialog targets the connection that owns the explorer and is stateless: files are not added to a migration history, and uploading the same files again runs them again.

- Drag `.sql` files, a folder, or a `.zip` archive anywhere onto the dialog, or click **Browse...** to pick files.
- `.zip` archives are read in memory; directories, macOS metadata, unsafe paths, and non-`.sql` entries are skipped. Archives with one shared root folder have that folder stripped.
- Files ending in `.up.sql` or `.down.sql` are detected as migrations. **Run Up** runs them in ascending version order; **Run Down** runs them in reverse version order. Other files get a plain **Run** action in name order. A mixed batch shows every applicable button.
- Mismatched up/down names and duplicate versions for one direction block those files until removed. A missing pair is only a note; a `.down.sql` without an `.up.sql` can still run for recovery.
- Select a file to preview its SQL, statement count, size, and any risk. Destructive statements ask for confirmation before the run.
- **Run in a transaction** is on by default for PostgreSQL, CockroachDB, SQLite, and SQL Server. MySQL, MariaDB, Oracle, D1, and ClickHouse commit DDL immediately, so the option is disabled and a failure can leave partial changes. The outer transaction is also disabled automatically when a file contains `BEGIN`, `COMMIT`, `ROLLBACK`, or `SET autocommit`.
- Files run in order and stop at the first error. The result banner names the failing file and statement and says whether the batch rolled back or may have partially applied. The connection catalog refreshes after statements run.
- **Cancel run** stops the current statement where the engine supports it. Oracle beta, D1, and ClickHouse cannot cancel. Closing the dialog requires cancelling an active run first.

Limits: up to 200 files, 2 MB per `.sql` file, 20 MB total, and 64 MB per `.zip` archive. SQL files must be UTF-8.

---

## Chapter 5. Query Parameters

Koyo prompts for values before running a statement containing placeholders.

Supported placeholder styles:

| Syntax | Example | Notes |
| --- | --- | --- |
| Named braces | `{{status}}` | One field per distinct name, every engine. |
| Named brackets | `[[sort_column]]` | Same as braces; useful visually for fragments. |
| Positional | `$1`, `$2` | One field per position, every engine. |
| MySQL `?` | `WHERE id = ?` | MySQL and MariaDB; numbered in appearance order. |
| SQLite `?` | `WHERE id = ?`, `?3` | SQLite and D1. Bare `?` takes the next index. |
| Colon binds | `:id`, `:1` | Oracle, SQLite, and D1; `:=` and `::` are ignored. |
| At binds | `@id` | SQL Server, SQLite, and D1. SQL Server `@@` system variables and `DECLARE @name` variables are skipped. |
| Dollar binds | `$id` | SQLite and D1 when `$` starts a token; `$1` stays positional. |

A general example:

```sql
SELECT *
FROM your_table
WHERE status = {{status}}
  AND name = {{name}}
ORDER BY [[sort_column]] DESC
LIMIT [[limit]];
```

Replace `your_table` with your relation. The placeholders are resolved before execution.

Click **Run query**. Koyo opens a **Query parameters** dialog with one field per placeholder. Fill the values and click **Run**, or press `Enter`. `Esc` or **Cancel** closes the dialog without running.

### Values and quoting

By default, values are inserted as SQL literals and escaped for the active engine:

- `42` and `1.5` stay numeric.
- `true` / `false` become the engine's boolean form, or `1` / `0` for SQL Server and Oracle.
- `null` becomes `NULL`.
- Everything else is quoted and escaped. For example, `O'Brien` becomes `'O''Brien'` (or the engine-specific equivalent).

Use **Raw SQL** when the value must be inserted exactly:

- Identifiers: `[[sort_column]]` with value `created_at`.
- SQL fragments such as `DESC`, `NULLS LAST`, or `LIMIT` values.
- Expressions that must not be quoted.

Raw SQL bypasses escaping. Only use it with values you control.

### Details

- Placeholders inside strings, comments, quoted identifiers, and PostgreSQL dollar-quoted bodies are ignored.
- PostgreSQL `?`, `?|`, and `?&` jsonb operators are not placeholders.
- MySQL `@name` session variables are not placeholders; MySQL binds use `?`.
- Repeated names share one field.
- Only the selected SQL is scanned.
- Values are substituted before execution; `$1` is not sent as a native driver bind parameter.
- Parameter values are not saved to disk.

---

## Chapter 6. Results

Query results open below the editor.

- **Table** shows rows in a grid.
- **JSON** shows the active result as JSON. **Prettify** switches between compact one-row-per-item output and indented output.
- Click **CSV** to download the active result as CSV.
- The copy button copies the active result as CSV.
- The options menu offers **Copy as CSV**, **Copy as JSON**, **Download as CSV...**, and **Expand/Collapse results**.

Results are capped at 1,000 rows and a memory budget. A **Truncated** badge means the server returned more data than Koyo kept; copy includes the rows that were returned.

Multiple result sets appear as result tabs above the grid.

### Why is this empty?

When a single read-only `SELECT` returns no rows, the results pane offers **Why is this empty?**. Table view shows the probe panel; JSON view keeps the raw `[]` output and places the action in the results header. Clicking it runs bounded, read-only probes and reports which `WHERE` condition removed the rows. For example:

- **Without WHERE** matches rows, while one condition alone matches none → that condition is the likely cause.
- Removing a single condition lets rows through → that condition is blocking the result.
- Hints flag `= NULL` / `<> NULL`, quoted numbers compared to numeric columns, zero row limits, and paging that probes ignore.

Probes are limited to one row and five seconds each, split top-level `AND` conditions (up to 8), and use the engine's own row-limit syntax. The feature is unavailable while a transaction is open. It does not run for non-`SELECT` or multi-statement SQL, `GROUP BY`/`HAVING`, or set operations. `OR` expressions are not split; only removing the whole `WHERE` clause is compared. Probes do not change the editor, results, history, or transaction state, and a failed probe is reported without discarding the others. A probe timeout follows the normal cancel path: on SQL Server, cancelling closes the session, so reconnect to continue.

---

# Part III — Data

## Chapter 7. Tables

Open a table from the sidebar schema tree. Table tabs are titled with the connection and relation name.

The table view has two modes:

- **Data** — the paged row grid.
- **Diagram** — a relationship canvas with pan, zoom (`Ctrl/Cmd + =` and `Ctrl/Cmd + -`), and fit (`Ctrl/Cmd + 0`), plus indexes, constraints, and a **Create table** DDL panel. Copy the generated DDL with the copy icon.

The table toolbar provides:

- **Refresh** — reload the current page (`F5`).
- **CSV** — export the table.
- **Add row** — stage a new row.
- **Apply changes** (`Ctrl/Cmd + S`), **Discard**, and **Cancel** for staged edits.
- **Select all**, **Delete selected**, and **Clear** when rows are selected.
- Previous and next page controls. Keyed tables page with keyset cursors so rows are not skipped or duplicated when data changes between pages; keyless tables and nullable sort columns fall back to offset paging.

The filter bar shows the active condition count. Staged edits lock filtering until you apply or discard them.

---

## Chapter 8. Filtering and Sorting

The filter syntax is compact and server-side. Separate conditions with `AND` or `OR`.

General examples:

```text
name contains 'value'
quantity >= 100
note is null
archived_at is not null
code = 'ABC-123'
```

Supported forms:

- `column contains value`
- `column = value`, `!=`, `<>`, `>`, `>=`, `<`, `<=`
- `column is null`, `is not null`
- Boolean columns use `= true` / `= false`, or `is true` / `is false`

Quote values containing spaces, `AND`, or `OR`:

```text
name contains 'A OR B' OR quantity >= 30
```

Group conditions with parentheses, for example `(status = 'open' OR status = 'pending') AND total >= 100`.

Press `Enter` in the filter field or click **Apply**. **Clear** resets the filter.

Click a sortable column header to sort ascending or descending. **Shift-click** (or Shift+Enter on a focused header) adds or toggles another sort column; numbered arrows show the sort order. Primary-key columns break ties. Columns without a safe ordering operator stay unsortable.

---

## Chapter 9. Editing Rows

Table editing is available only when the relation has a primary key and the connection is live. Views, materialized views, keyless tables, read-only connections, and D1, ClickHouse, and CockroachDB tables are read-only.

### Update a cell

Click an editable cell. Generated and identity columns cannot be edited. The cell editor can set a value, `NULL`, or the column default where supported.

### Add a row

Click **Add row**. A pending row appears at the top of the grid. Click its cells to enter values. Multiple pending inserts stay in insertion order.

### Delete rows

- Right-click a row and choose **Delete row**, or
- Select rows with the checkboxes and click **Delete selected**.

A staged delete is marked in the grid. Use the same menu to restore it before applying.

### Apply or discard

- **Apply changes** runs every staged insert, update, and delete in one transaction.
- **Discard** drops all staged edits.
- **Cancel** stops an in-flight page load or apply when the engine supports cancellation.

If another user changed a row since it was loaded, the stale-row check fails and the batch rolls back. Refresh the table before retrying.

---

## Chapter 10. Exporting Data

### Query results

Use the result toolbar to copy or download the active result as CSV. The options menu also copies JSON.

### Table data

Click **CSV** in a table toolbar to open the export dialog. Choose:

- **Current page**
- **Page** — one specific page number
- **Range** — start and end page
- **All pages**

Choose the destination path and export. The file has one header row and respects the current filter and sort order. Exports stream page by page and continue with keyset cursors when available, so large keyed tables do not drift while writing the file.

Exports run in the background. Progress and failures appear as notifications when notifications are enabled.

### Database dumps

The explorer toolbar has a **Dump database** button for live PostgreSQL, MySQL, MariaDB, and SQLite connections.

- **PostgreSQL** runs `pg_dump` with the saved profile credentials. Plain SQL and custom archive formats are available.
- **MySQL and MariaDB** run `mysqldump` or `mariadb-dump`, preferring `mariadb-dump` for MariaDB.
- **SQLite** writes a SQL dump directly from the live connection, including schema and rows.

Choose **Full**, **Schema only**, or **Data only**, and optionally include DROP statements for plain SQL. Dumps write to a temporary file beside the destination and replace it only on success, so a failed dump never leaves a half-written file. Passwords are passed through `PGPASSWORD` or `MYSQL_PWD`, never as command-line arguments.

The dump tool must be on `PATH`. Override the executable with `KOYO_PG_DUMP` for PostgreSQL or `KOYO_MYSQLDUMP` for MySQL and MariaDB. SQL Server, Oracle, D1, ClickHouse, and CockroachDB connections do not support database dumps yet.

---

# Part IV — Navigation and Configuration

## Chapter 11. Query History

The sidebar records successful and failed statements.

- Search history by SQL text, profile, or status.
- Click an entry to load its SQL into the editor.
- Use the run action on an entry to execute it immediately.
- Collapse or expand the history panel.
- **Clear history** removes saved entries after confirmation.

History is capped by Settings → Data → Query history. Lowering the limit trims older entries immediately.

The **Saved queries** panel in the sidebar stores up to 100 reusable snippets, with the current SQL selection or editor contents saved by clicking **+**. Click a saved query to load it into the editor, or use its trash action to remove it.

---

## Chapter 12. Tabs, Panes, and Quick Open

- `Ctrl/Cmd + T` opens a new SQL tab.
- `Ctrl/Cmd + W` closes the active tab.
- `Ctrl + Tab` / `Ctrl + Shift + Tab` moves to the next or previous tab.
- `Ctrl/Cmd + Shift + PageUp/PageDown` moves the active tab left or right.
- The tab bar split button opens a menu to create a vertical or horizontal split, or close the split.
- Drag a tab onto the other pane to move it.
- Drag the pane divider to resize the split.
- Click the move-tab button to send the active tab to the other pane.

**Quick open** (`Ctrl/Cmd + P`) searches tables, views, functions, and triggers in the active connection's loaded catalog. Type to filter, use Up/Down to select, and press `Enter` to open the object.

---

## Chapter 13. Settings

Open Settings with the gear button in the title bar.

### Appearance

Choose the theme. The change applies immediately and is remembered on this device.

### Data

- **Table page size** — 50, 100, or 200 rows for newly opened table tabs.
- **Query timeout** — cancel after 1, 5, 10, or 30 minutes.
- **Query history** — keep 50, 100, 250, or 500 distinct statements.

### Shortcuts

Click **Change** beside a shortcut, then press the new keys. `Esc` cancels capture. **Reset** restores the default. Koyo prevents conflicts with its own shortcuts and reserved system shortcuts.

### Notifications

Control in-app notifications globally, then enable or disable connection changes, query completion, table edits, and CSV exports. Query completion notifications are off by default.

### Connections

Lists live connections without a visible tab. **Disconnect unused** closes them.

### Agent Bridge

Off by default. Turn the loopback MCP endpoint on or off, choose which tools are exposed, generate or regenerate the bearer token, and copy the endpoint and token. Read-only schema and connection-search tools (`list_tables`, `list_objects`, `list_columns`, `list_constraints`, `list_indexes`, `list_foreign_keys`, `search_connections`) are on by default. Dangerous tools (`get_table_data`, `run_query`, `execute_mutation`, `connect_connection`, `disconnect_connection`) are off by default and ask for confirmation before enabling. Tool and token changes apply immediately while the bridge is running.

### About

Shows the version, executable checksum, log path, and config path. **Check for updates** reads the latest GitHub release. On Windows, **Download and install** verifies the installer against the release `SHA256SUMS`, then closes Koyo and starts the installer after the process exits. Unsaved work still asks before closing. Other platforms open the release page.

---

## Chapter 14. AI Assistant

The AI panel is optional and needs a provider before it can answer. Koyo supports `openai`, `anthropic` (alias `claude`), `gemini`, `opencode`, `opencode-go`, and `ollama`.

1. Click the AI toggle or press `Ctrl/Cmd + Alt + B`.
2. Open the AI settings button.
3. Pick a provider from the list, add an API key, then choose a model from the fetched list or type a model id.
4. Save.

The settings form has these fields:

- **Provider**: the service that handles requests, shown with its provider icon.
- **API key**: stored encrypted in `state.enc`. `ollama` usually needs none.
- **Base URL**: shown for `ollama`, where it sets the local or custom endpoint. Cloud providers use their fixed endpoint; if an existing config already has a custom endpoint for one, the field is shown so it can be kept or cleared to the default.
- **Model**: use the searchable combobox to pick a fetched model, or open it, type a model id, and select **Use custom model: …** to enter one manually. **Fetch models** queries the provider for the list. Fetched models fill in known context and output-token limits when the provider reports them.
- **System prompt**: appended after Koyo's built-in policy; it cannot replace it.

- **Reasoning effort**: Default, Low, Medium, or High. Higher levels let reasoning-capable models think longer before replying; Default leaves the setting out of the request. For Anthropic this enables extended thinking, and Koyo raises the minimum output-token cap to leave room for it.

The output-token cap is not a user setting. Koyo derives it from the selected model's reported limit when available, or from its built-in model limits, and falls back to a safe default. For Anthropic reasoning, it ensures the cap leaves room for the thinking budget.

`base_url` must use HTTPS unless it points at localhost. Provider defaults:

| provider | default base_url |
| --- | --- |
| `openai` | `https://api.openai.com/v1` |
| `anthropic` | `https://api.anthropic.com/v1` |
| `gemini` | `https://generativelanguage.googleapis.com/v1beta` |
| `opencode` | `https://opencode.ai/inference/openai/v1` |
| `opencode-go` | `https://opencode.ai/inference/go/openai/v1` |
| `ollama` | `http://localhost:11434/v1` |

`openai`, `opencode`, `opencode-go`, and `ollama` use the OpenAI chat completions API and accept `headers` overrides. `opencode-go` uses the same API key as the Go, Go Plus, or Go Teams plan. `ollama` runs locally and usually needs no `api_key`. `anthropic` and `gemini` use their native APIs.

Provider names are case-insensitive. Cloud providers use their fixed endpoints by default; only `ollama` exposes a configurable `base_url` for new configurations.

Schema metadata is not attached by default. The assistant gets it on demand through read-only tools: `list_tables`, `list_objects`, `list_columns`, `list_constraints`, `list_indexes`, and `list_foreign_keys`, scoped to the active connection. Only the tool results requested for the current question are sent back to the provider. Rows, credentials, hosts, and file paths are not sent. The in-app assistant stays read-only: it cannot execute SQL or read row data. Generated SQL must still be run through the normal editor and confirmation flow.

### Agent Bridge (MCP)

Agent Bridge is a separate, off-by-default feature for editors and coding agents that speak the Model Context Protocol (MCP). Koyo runs an MCP Streamable HTTP server on loopback and exposes read-only schema tools for the active connection, saved-connection search, plus optional dangerous data, SQL, and connection tools that are off by default.

#### Set up the bridge

1. Open **Settings → Agent Bridge**.
2. Check **Enable Agent Bridge**.
3. Choose which tools are exposed. Read-only schema and connection-search tools (`list_tables`, `list_objects`, `list_columns`, `list_constraints`, `list_indexes`, `list_foreign_keys`, `search_connections`) are on by default. Dangerous tools (`get_table_data`, `run_query`, `execute_mutation`, `connect_connection`, `disconnect_connection`) are off by default; each asks for confirmation before it is enabled. Disabled tools are hidden from `tools/list` and rejected by `tools/call`. Changes apply to the running bridge immediately.
4. Click **Generate token** (or **Generate new token** to rotate it). Enabling the bridge with no token generates one automatically. Copy the endpoint and token.

The endpoint is usually `http://127.0.0.1:47810/mcp`. If port 47810 is busy, Koyo falls back to another loopback port and shows the real endpoint in Settings. The token is stored encrypted in `state.enc`; rotating it immediately invalidates clients using the old one.

#### Connect an MCP client

Point the client at the endpoint shown in Settings and send the bearer token with each request:

```
URL:    http://127.0.0.1:47810/mcp
Header: Authorization: Bearer <token>
```

Most MCP clients accept a JSON configuration similar to this. Field names and nesting vary by client, so adapt the keys to the client's format:

```json
{
  "mcpServers": {
    "koyo": {
      "url": "http://127.0.0.1:47810/mcp",
      "headers": {
        "Authorization": "Bearer <token>"
      }
    }
  }
}
```

Replace the port with the endpoint shown in Settings and `<token>` with the token from Settings. If a client requires an explicit transport type, use `http` (or Streamable HTTP). If a client only supports stdio MCP servers, put an HTTP-to-stdio MCP proxy in front of the endpoint.

For example, with Claude Code:

```sh
claude mcp add --transport http koyo http://127.0.0.1:47810/mcp --header "Authorization: Bearer <token>"
```

#### Check the endpoint

With Koyo running and Agent Bridge enabled:

```sh
curl -s http://127.0.0.1:47810/mcp \
  -H "Authorization: Bearer <token>" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

A successful response lists the enabled tools. `401` means the token is missing, wrong, or rotated. A connection failure means the bridge is off, Koyo is not running, or the port changed. An empty `tools` list means every tool switch is off.

#### How agents use it

- Schema tools are scoped to the active connection and read fresh for each request, so switching tabs changes what agents see. `tools/list` and `search_connections` work without a connection. `connect_connection` opens a saved profile by `profile_id` or unique `name` (using stored credentials), reuses a live or parked session when one exists, makes it the active connection, and waits for its schema catalog so the next schema call has data. Schema tool calls return a "No active database connection" error until a connection is active.
- `disconnect_connection` closes all tabs and idle sessions for a saved profile. It refuses while a query or export is running, edits are staged, or a transaction is open, because an MCP client cannot answer Koyo's confirmation prompt. `search_connections` returns profile ids, names, engines, databases, and connection status; hosts, credentials, usernames, and SQLite file paths are never returned.
- With only the default schema and connection-search tools enabled, rows, credentials, hosts, and file paths are never returned and SQL cannot be executed. If you enable dangerous tools, the agent can read rows (`get_table_data`), run screened read-only SQL (`run_query`), execute and commit mutations and DDL (`execute_mutation`), connect saved profiles (`connect_connection`), or disconnect idle saved profiles (`disconnect_connection`). Dangerous tools stay off and require confirmation each time you enable them. `execute_mutation` rejects unfiltered `UPDATE` and `DELETE` unless `allow_unfiltered` is set, and rejects transaction control statements.
- Requests with a browser `Origin` header or a non-loopback `Host` header are rejected. The listener binds only to `127.0.0.1` and stops immediately when the switch is turned off.
- The agent must be able to reach Koyo's loopback interface. For example, an agent running inside WSL may not reach Koyo running on Windows without extra forwarding, and non-loopback `Host` headers are rejected.

---

# Part V — Reference

## Chapter 15. Keyboard Shortcuts

`Ctrl/Cmd` means `Ctrl` on Windows and Linux, and `Cmd` on macOS.

| Action | Default |
| --- | --- |
| Quick open object | `Ctrl/Cmd + P` |
| New connection | `Ctrl/Cmd + N` |
| Open settings | `Ctrl/Cmd + ,` |
| New tab | `Ctrl/Cmd + T` |
| Close tab | `Ctrl/Cmd + W` |
| Next tab | `Ctrl + Tab` |
| Previous tab | `Ctrl + Shift + Tab` |
| Move tab left | `Ctrl/Cmd + Shift + PageUp` |
| Move tab right | `Ctrl/Cmd + Shift + PageDown` |
| Refresh table or diagram | `F5` |
| Apply staged table changes | `Ctrl/Cmd + S` |
| Previous table page | `Ctrl + Left` |
| Next table page | `Ctrl + Right` |
| Toggle sidebar | `Ctrl/Cmd + B` |
| Toggle AI panel | `Ctrl/Cmd + Alt + B` |
| Focus ERD search | `Ctrl/Cmd + F` |
| Zoom diagram in | `Ctrl/Cmd + =` |
| Zoom diagram out | `Ctrl/Cmd + -` |
| Fit diagram to view | `Ctrl/Cmd + 0` |
| Run query | `Ctrl/Cmd + Enter` |
| Format SQL | `Ctrl/Cmd + Shift + F` |
| Toggle SQL comment | `Ctrl/Cmd + /` |
| Move line up | `Alt + Up` |
| Move line down | `Alt + Down` |
| Duplicate line | `Shift + Alt + Down` |
| Delete line | `Ctrl/Cmd + Shift + K` |
| Complete table filter | `Tab` |

All bindings can be changed in Settings → Shortcuts.

---

## Chapter 16. Privacy and Security

- Passwords are stored in Windows Credential Manager, macOS Keychain, or Linux Secret Service.
- Profiles and workspace state are encrypted at rest with XChaCha20-Poly1305.
- TLS uses rustls with certificate verification.
- If the credential store is unavailable, Koyo disables persistence instead of writing plaintext.
- The AI provider receives only the schema metadata returned by tools called for the current question.
- The AI provider URL must use HTTPS except for loopback addresses.
- Agent Bridge is off by default, binds only to `127.0.0.1`, requires a bearer token you generate and store encrypted in `state.enc`, and exposes only the tools you enable. Dangerous tools that read rows, run SQL, or connect and disconnect saved profiles are off by default and require confirmation to enable. Enabling `connect_connection` lets a trusted MCP client open saved connections using stored credentials; enabling `disconnect_connection` lets it close idle connections.

---

## Chapter 17. Limits and Troubleshooting

### Common limits

- Query results are capped at 1,000 rows and a memory budget.
- Table pages load at most the configured page size.
- Offset paging can skip or repeat rows if data changes during the read.
- Keyless tables and views cannot be edited.
- Binary cell editing is not supported.
- Oracle support is beta. Oracle cannot cancel a running statement.
- SQL Server cancel closes the session; reconnect to continue.
- SQL file runs accept up to 200 files, 2 MB per file, 20 MB total, and 64 MB per `.zip` archive.
- SSH tunnels, client certificates, schema editing, filter groups, and multi-column sorting are not implemented.

### “Connect a database to run SQL”

The tab has no live connection. Reconnect from the tab or open a saved connection.

### Connection lost

Koyo marks the profile's tabs disconnected. Reconnect from any tab on that profile. Staged edits remain available for a same-target reconnect.

### Credential store unavailable

Koyo shows a warning and stops saving settings instead of writing secrets in plaintext. Fix or unlock the system credential store, then restart Koyo.

### TLS errors

Check the hostname, certificate, and server identity. **Disable TLS** only for trusted local connections; it turns off encryption and verification.

### Table is read-only

The relation has no primary key, is a view, the connection is disconnected or marked read-only, or the engine is D1, ClickHouse, or CockroachDB. Read-only tables can still be filtered, paged, and exported.

### Apply failed

The batch rolled back. Refresh the table and retry. A stale-row conflict means another session changed the row after it was loaded.

### Result is truncated

The query exceeded the row or memory cap. Add filters, aggregate in SQL, or page the data instead of selecting everything.

### Query timed out

Increase Settings → Data → Query timeout, or cancel and optimize the statement. Some engines cannot cancel in-flight work; see the engine limits above.

### Logs and configuration

Settings → About shows the exact log and config paths. Logs rotate at 5 MB. Copy the log path and attach the relevant section to a bug report.

---

## Colophon

Koyo is built in Rust with GPUI. This handbook describes Koyo 0.3 and was written for the first edition in December 2026.

For build and release instructions, see [README.md](README.md).
