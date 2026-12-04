# Koyo user guide

Koyo is a native desktop client for PostgreSQL, SQLite, MySQL, MariaDB, SQL Server, and Oracle.

This guide covers the daily workflow: connecting, querying, browsing tables, editing rows, exporting data, and configuring Koyo.

- [Install and launch](#install-and-launch)
- [Connect to a database](#connect-to-a-database)
- [Workspace basics](#workspace-basics)
- [Run SQL](#run-sql)
- [Query parameters](#query-parameters)
- [Read results](#read-results)
- [Browse tables](#browse-tables)
- [Filter and sort](#filter-and-sort)
- [Edit table rows](#edit-table-rows)
- [Export data](#export-data)
- [Query history](#query-history)
- [Tabs, panes, and quick open](#tabs-panes-and-quick-open)
- [Settings](#settings)
- [AI assistant](#ai-assistant)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Privacy and security](#privacy-and-security)
- [Limits and troubleshooting](#limits-and-troubleshooting)
- [Glossary](#glossary)

## Install and launch

Download the latest build from [Releases](https://github.com/Daffadon/koyo/releases).

- **Windows**: run `koyo-windows-x64-setup.exe`, or unzip the portable build.
- **macOS (Apple Silicon)**: open the `.dmg` and drag Koyo to Applications.
- **Linux x64**: extract `koyo-linux-x64.tar.gz`, then run `./install.sh`. It installs under `~/.local`.

Builds are unsigned. Windows SmartScreen and macOS Gatekeeper will warn. Verify downloads against `SHA256SUMS`.

To build from source, see [README.md](README.md#build-from-source).

## Connect to a database

1. Click **Connect** in the sidebar, or the plus button in the tab bar.
2. Choose an engine: PostgreSQL, SQLite, MySQL, MariaDB, SQL Server, or Oracle.
3. Enter a **Connection name**. This is the label used in the sidebar and tab titles.
4. Fill in the connection fields.

For server databases:

| Field | Meaning |
| --- | --- |
| Host | Server hostname or IP address. |
| Port | Server port. |
| Database | Database name. Oracle calls this **Service name**. |
| Username | Login name. |
| Password | Login password. It is stored in the operating system credential store, not in the profile file. |
| Disable TLS | Only for trusted local connections. Traffic will not be encrypted. |

For SQLite, choose a database file with **Browse**, or type its path.

Click **Save and connect**. The connection appears in the sidebar and a SQL tab opens.

### Saved connections

The connection dialog lists saved profiles for the selected engine.

- **Connect** opens a saved profile.
- The settings icon edits the profile.
- The trash icon removes the profile.
- Search filters profiles by name, host, database, username, or SQLite path.

A profile can stay connected without a visible tab. Settings → Connections shows these live connections and provides **Disconnect unused**.

### Transactions

Run `BEGIN` to start a transaction. The SQL editor header shows **Transaction open** until you run `COMMIT` or `ROLLBACK`.

While a transaction is open:

- Statements in tabs on the same connection share the transaction.
- Commit or roll back before applying staged table edits.
- Connection loss discards the open transaction.

## Workspace basics

The window has four working areas:

- **Sidebar** — live connections, schema explorer, query history, and status.
- **Tab bar** — SQL tabs and table tabs.
- **Workspace** — the active SQL editor or table view.
- **Status bar** — connection, engine, database, row count, and encoding information.

An empty workspace offers **New SQL tab**. You can also use **New tab** or the `Ctrl/Cmd + T` shortcut.

Tabs are independent views, but tabs connected to the same profile share that live database connection and its transaction.

## Run SQL

Open or create a SQL tab, write a statement, and click **Run query** or press `Ctrl/Cmd + Enter`.

- With text selected, only the selection runs.
- With no selection, the whole editor runs.
- **Format** formats the selection or the whole editor.
- **Cancel** stops a running query where the engine supports it.
- `Ctrl/Cmd + /` toggles a line comment.
- `Alt + Up/Down` moves the current line.
- `Shift + Alt + Down` duplicates the current line.
- `Ctrl/Cmd + Shift + K` deletes the current line.

Completion suggests schemas, tables, columns, and aliases. Press `Tab` to complete a filter suggestion when the table filter is focused.

SQLite accepts one statement per run. Other engines may accept multi-statement scripts according to their normal rules.

Plain `DELETE` or `UPDATE` without a `WHERE` clause, and destructive DDL such as `TRUNCATE` or `DROP`, asks for confirmation first.

## Query parameters

Koyo prompts for values before running a statement containing placeholders.

Supported placeholder styles:

| Syntax | Example | Notes |
| --- | --- | --- |
| Named braces | `{{is_deleted}}` | One field per distinct name. |
| Named brackets | `[[sort_column]]` | Same as braces; useful visually for fragments. |
| Positional | `$1`, `$2` | One field per position. |

Example:

```sql
SELECT *
FROM maintenance.maintenances
WHERE is_deleted = {{is_deleted}}
  AND name = {{name}}
ORDER BY [[sort_column]] DESC
LIMIT [[limit]];
```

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
- Repeated names share one field.
- Only the selected SQL is scanned.
- Values are substituted before execution; `$1` is not sent as a native driver bind parameter.
- Parameter values are not saved to disk.

## Read results

Query results open below the editor.

- **Table** shows rows in a grid.
- **JSON** shows the active result as JSON. **Prettify** switches between compact one-row-per-item output and indented output.
- Click **CSV** to download the active result as CSV.
- The copy button copies the active result as CSV.
- The options menu offers **Copy as CSV**, **Copy as JSON**, **Download as CSV...**, and **Expand/Collapse results**.

Results are capped at 1,000 rows and a memory budget. A **Truncated** badge means the server returned more data than Koyo kept; copy includes the rows that were returned.

Multiple result sets appear as result tabs above the grid.

## Browse tables

Open a table from the sidebar schema tree. Table tabs are titled with the connection and relation name.

The table view has two modes:

- **Data** — the paged row grid.
- **Diagram** — relationships, indexes and constraints, and a **Create table** DDL panel. Copy the generated DDL with the copy icon.

The table toolbar provides:

- **Refresh** — reload the current page (`F5`).
- **CSV** — export the table.
- **Add row** — stage a new row.
- **Apply changes**, **Discard**, and **Cancel** for staged edits.
- **Select all**, **Delete selected**, and **Clear** when rows are selected.
- Previous and next page controls.

The filter bar shows the active condition count. Staged edits lock filtering until you apply or discard them.

## Filter and sort

The filter syntax is compact and server-side. Separate conditions with `AND`.

Examples:

```text
name contains 'Ada'
age >= 30 AND active = true
note is null
deleted_at is not null
email = 'person@example.com'
```

Supported forms:

- `column contains value`
- `column = value`, `!=`, `<>`, `>`, `>=`, `<`, `<=`
- `column is null`, `is not null`
- Boolean columns use `= true` / `= false`, or `is true` / `is false`

Quote values containing spaces or `AND`:

```text
name contains 'A AND B' AND age >= 30
```

Press `Enter` in the filter field or click **Apply**. **Clear** resets the filter.

Click a sortable column header to sort ascending or descending. Only one sort column is active at a time. Primary-key columns break ties. Columns without a safe ordering operator stay unsortable.

## Edit table rows

Table editing is available only when the relation has a primary key and the connection is live. Views, materialized views, and keyless tables are read-only.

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

## Export data

### Query results

Use the result toolbar to copy or download the active result as CSV. The options menu also copies JSON.

### Table data

Click **CSV** in a table toolbar to open the export dialog. Choose:

- **Current page**
- **Page** — one specific page number
- **Range** — start and end page
- **All pages**

Choose the destination path and export. The file has one header row and respects the current filter and sort order.

Exports run in the background. Progress and failures appear as notifications when notifications are enabled.

## Query history

The sidebar records successful and failed statements.

- Search history by SQL text, profile, or status.
- Click an entry to load its SQL into the editor.
- Use the run action on an entry to execute it immediately.
- Collapse or expand the history panel.
- **Clear history** removes saved entries after confirmation.

History is capped by Settings → Data → Query history. Lowering the limit trims older entries immediately.

## Tabs, panes, and quick open

- `Ctrl/Cmd + T` opens a new SQL tab.
- `Ctrl/Cmd + W` closes the active tab.
- `Ctrl + Tab` / `Ctrl + Shift + Tab` moves to the next or previous tab.
- `Ctrl/Cmd + Shift + PageUp/PageDown` moves the active tab left or right.
- The tab bar split buttons create a vertical or horizontal split.
- Drag a tab onto the other pane to move it.
- Drag the pane divider to resize the split.
- Click the move-tab button to send the active tab to the other pane.

**Quick open** (`Ctrl/Cmd + P`) searches tables in the active connection's loaded catalog. Type to filter, use Up/Down to select, and press `Enter` to open the table.

## Settings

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

### About

Shows the version, executable checksum, log path, and config path.

## AI assistant

The AI panel is optional and needs an OpenAI-compatible provider before it can answer.

1. Click the AI toggle or press `Ctrl/Cmd + Alt + B`.
2. Open the AI settings button.
3. Enter an OpenAI-compatible provider configuration and save.

Minimal configuration:

```json
{
  "base_url": "https://api.openai.com/v1",
  "api_key": "your-key",
  "model": "gpt-4o-mini"
}
```

`base_url` must use HTTPS unless it points at localhost. The model name is passed through to the provider.

Each request carries schema context only: engine, database, tables, columns, and keys. Rows, credentials, hosts, and file paths are not sent. The assistant cannot execute SQL or read data. Generated SQL must still be run through the normal editor and confirmation flow.

## Keyboard shortcuts

`Ctrl/Cmd` means `Ctrl` on Windows and Linux, and `Cmd` on macOS.

| Action | Default |
| --- | --- |
| Quick open table | `Ctrl/Cmd + P` |
| New tab | `Ctrl/Cmd + T` |
| Close tab | `Ctrl/Cmd + W` |
| Next tab | `Ctrl + Tab` |
| Previous tab | `Ctrl + Shift + Tab` |
| Move tab left | `Ctrl/Cmd + Shift + PageUp` |
| Move tab right | `Ctrl/Cmd + Shift + PageDown` |
| Refresh table | `F5` |
| Toggle sidebar | `Ctrl/Cmd + B` |
| Toggle AI panel | `Ctrl/Cmd + Alt + B` |
| Run query | `Ctrl/Cmd + Enter` |
| Format SQL | `Ctrl/Cmd + Shift + F` |
| Toggle SQL comment | `Ctrl/Cmd + /` |
| Move line up | `Alt + Up` |
| Move line down | `Alt + Down` |
| Duplicate line | `Shift + Alt + Down` |
| Delete line | `Ctrl/Cmd + Shift + K` |
| Complete table filter | `Tab` |

All bindings can be changed in Settings → Shortcuts.

## Privacy and security

- Passwords are stored in Windows Credential Manager, macOS Keychain, or Linux Secret Service.
- Profiles and workspace state are encrypted at rest with XChaCha20-Poly1305.
- TLS uses rustls with certificate verification.
- If the credential store is unavailable, Koyo disables persistence instead of writing plaintext.
- The AI provider receives schema metadata only.
- The AI provider URL must use HTTPS except for loopback addresses.

## Limits and troubleshooting

### Common limits

- Query results are capped at 1,000 rows and a memory budget.
- Table pages load at most the configured page size.
- Offset paging can skip or repeat rows if data changes during the read.
- Keyless tables and views cannot be edited.
- Binary cell editing is not supported.
- Oracle support is beta. Oracle cannot cancel a running statement.
- SQL Server cancel closes the session; reconnect to continue.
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

The relation has no primary key, is a view, or the connection is disconnected. Read-only tables can still be filtered, paged, and exported.

### Apply failed

The batch rolled back. Refresh the table and retry. A stale-row conflict means another session changed the row after it was loaded.

### Result is truncated

The query exceeded the row or memory cap. Add filters, aggregate in SQL, or page the data instead of selecting everything.

### Query timed out

Increase Settings → Data → Query timeout, or cancel and optimize the statement. Some engines cannot cancel in-flight work; see the engine limits above.

### Logs and configuration

Settings → About shows the exact log and config paths. Logs rotate at 5 MB. Copy the log path and attach the relevant section to a bug report.

## Glossary

See [docs/glossary.md](docs/glossary.md) for connection, staged-change, session, filter, and workspace terms.
