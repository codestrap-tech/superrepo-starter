# Mallard desktop

A desktop SQL client for the Mallard lake, Palantir Foundry and local DuckDB files, built with Rust and [GPUI Kit](https://github.com/longbridge/gpui-kit). Lake queries run on the Mallard server's `POST /sql` over the tailnet; DuckDB files open read-only on this machine. Results come back as Arrow and load into a DuckDB inside the app, so sorting doesn't go back to the source.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/explore-dark.png">
  <img src="docs/screenshots/explore-light.png" alt="The query workbench: a catalog on the left, a SQL editor, and a results grid.">
</picture>

## Install

On macOS (Apple Silicon) or Linux (x86_64 or aarch64):

```sh
curl -fsSL https://raw.githubusercontent.com/codestrap-tech/superrepo-starter/main/rust/mallard/install.sh | sh
```

Run it again to update. Add `-s -- --version 0.2.14` after `sh` to install one version, or `--prefix DIR` to install somewhere else.

The script downloads the package for your machine from this repo's releases and checks it against the checksum GitHub recorded. On macOS it puts `Mallard.app` in /Applications, or ~/Applications if /Applications isn't writable. On Linux it installs `~/.local/bin/mallard-desktop` with a launcher entry and icons.

The Mac app isn't notarized by Apple. Installed by the script, it opens normally; a package downloaded through a browser won't open until you click Open Anyway under System Settings → Privacy & Security. The Linux binary needs glibc 2.36 or newer; with an older glibc, build from source.

### Build from source

From anywhere in a checkout of this repo, on macOS or Linux:

```sh
rust/mallard/desktop/install.sh
```

It needs Rust 1.100 or newer (install it with [rustup](https://rustup.rs)); on macOS, the Command Line Tools are enough. On Linux it first checks for the X11, Wayland and Vulkan libraries GPUI needs and prints the apt, dnf or pacman command for any that are missing. The first build compiles DuckDB from source and takes several minutes. Run the script again to update.

- On macOS, `Mallard.app` goes in /Applications, or ~/Applications if /Applications isn't writable. Finder and the Dock use the bundle’s `AppIcon.icns`. An unbundled `cargo run` sets the same Dock icon through AppKit.
- On Linux, the script installs `~/.local/bin/mallard-desktop`, `~/.local/share/applications/mallard-desktop.desktop` and the Mallard artwork in the hicolor icon theme. Run `rust/mallard/desktop/install.sh` once for Wayland launchers and taskbars to match the window’s `mallard-desktop` app ID to that entry, including when running from Cargo. On X11, Mallard also sets the window icon directly for window managers and taskbars.

`install.sh --uninstall` removes them. `--prefix DIR` installs somewhere else, and `--bundle-only` (what `pnpm nx run mallard:bundle-macos` runs) only assembles `rust/mallard/target/release/Mallard.app`. Windows isn't tested.

## Sources

A source is a Mallard lake server, a Palantir Foundry stack or a local DuckDB file. Each query tab reads from its own source; a new tab starts on the active tab's source. The status line starts with the active tab's source, and the window title names it too; hover it for the full URL or path. Click it (Cmd+, or Ctrl+,) to switch the active tab to another saved source, remove one, add a server, open a DuckDB file or connect Foundry. Mallard saves a server address only once its `/healthz` answers, and a file only once it opens. With two saved sources, click the arrow beside the source name or press Ctrl+Alt+S to switch directly. Removing a source moves the tabs that used it to the active tab's source.

Switching changes only the active tab: its query stays, other tabs keep their sources and results, and the sidebar shows the catalog of the active tab's source. Mallard loads each source's catalog once and reloads it on **Reload catalog**. Load freshness, **Show table changes** and snapshot replay exist only for lake servers. A lake server records the tailnet user who ran each query.

**Connect Foundry…** uses the Foundry stack URL and token Bill (Foundry) uses, from the keychain, and asks for them when there are none; Mallard saves the token only once Foundry accepts it. **Preview** opens a new tab and runs a read with `LIMIT 100` on any source. Queries you run yourself still have a 100,000-row cap.

- **Datasets** follows Compass through spaces, projects and folders. Expand a dataset or virtual table to see its columns. Double-click to insert its backquoted path, as in ``SELECT * FROM `/Space/Project/orders` LIMIT 100``. Search matches names and paths in loaded folders. Paste a full Compass path to look up a table directly.
- **Ontology** lists ontologies, object types and their properties. Double-click an object type to insert its backquoted resource ID. Mallard sends queries with those IDs to [Ontology SQL](https://www.palantir.com/docs/foundry/api/sql-queries-v2-resources/sql-queries/execute-ontology-sql-query). Keep object types and datasets in separate queries. Ontology SQL returns at most 10,000 objects for one query, and Mallard marks a result that reaches that count as cut.

Both engines use Spark SQL. Foundry tabs support read-only queries without parameters. Local SQL checks, completion, **Summarize** and **Filter by value** are off.

A DuckDB file (`.duckdb`, `.db`) opens read-only, with access to other files turned off, and runs under the same single-SELECT policy as the lake. Another program writing to the file can keep it from opening; close that program or open a copy.

Mallard opens on `MALLARD_URL` when set, otherwise on the last source you used. With neither, it checks `MALLARD_DEFAULT_URL` from the build or, if unset, `http://127.0.0.1:8480`. It adds that server only if it answers. Saved state from earlier versions lists `servers`; Mallard reads them as lake sources and saves them as `sources`.

## Home

Mallard opens on Home. If you have no saved sources and the default server doesn’t answer, choose **Connect Palantir Foundry**, **Open a DuckDB file** or **Add a Mallard server**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/first-launch-dark.png">
  <img src="docs/screenshots/first-launch-light.png" alt="Home on first launch, asking where your data is: Connect Palantir Foundry, Open a DuckDB file, or Add a Mallard server.">
</picture>

Once connected, Explore lists your sources and Bill counts today’s questions. With a lake server, Transforms names a failing transform or says when the next run is due. Click the Mallard mark to return to Home.

With a lake server, Health and Integrations appear at the right of the title bar and at the foot of Home. Their dots turn green once it answers. Health says whether it's up and for how long, its queries a second and p95 time over the last hour, and a chart of queries a minute. Integrations lists who called it in the last day, most calls first; click a caller for their calls per hour, labels and recent reads. Only tailnet logins can see them.

## Explore

Open the command palette with **Cmd+K** on macOS or **Ctrl+K** elsewhere, or click that shortcut beside Run. Type to filter, use ↑ and ↓ to choose, then press Enter. Escape returns to the control you were using. The palette shows shortcuts and includes individual tabs, history entries, saved queries, saved sources, query parameters and result columns.

### Queries and results

- Shortcuts below use Cmd on macOS where they say Ctrl, except that tab cycling uses Control on both platforms. Ctrl+Enter runs the selection, or the whole editor when nothing is selected. Ctrl+Alt+Enter reruns the latest history entry with its saved parameters.
- Results stop at the service's limits, 100,000 rows or 64 MB; the status line says when a result was cut.
- Ctrl+Shift+Enter cancels a running query and stops waiting. The service still finishes the query, within its 30 s limit.
- Click a cell to see its whole value in the inspector, with JSON laid out, and copy it. Ctrl+I inspects the selected cell or the first result. Arrow keys move between cells and Ctrl+Shift+C copies the whole value.
- Summary shows each column's type, range, distinct count, quartiles and share of NULLs, computed in the app.
- Export CSV or Export Parquet saves the rows in the order shown to Downloads or the folder last chosen in that tab. Each export gets a fresh filename. Use the adjacent menu or the palette to choose a name and folder.

### Catalog

- Double-click a table or column in the catalog to insert its name. Search catalog (Ctrl+Shift+F) filters table and column names as you type. Press ↓ to enter the matches, or Escape to clear the search and return to your previous control. From the palette, Show catalog focuses the tree. Use ↑ and ↓ to select, ← and → to collapse or expand, and Enter to insert the selected name. Select a table or one of its columns to use Preview, Summarize and Changes directly under the search field. Hover a table and click the eye to preview it in one click. On a column, the filter button opens a query with its value field focused. Alt+Enter performs the same action on the catalog selection. Summarize runs on the service. Changes shows the rows changed per lake snapshot over the last day. Freshness stays at the foot of the catalog.
- Right-click a catalog table or column, result cell, column header, history entry or saved query for its actions. The Menu key or Shift+F10 opens the same menu on the keyboard selection. Escape returns focus. In History and Saved queries, use ↑ and ↓ to select an entry and Enter to open it. Run again reuses the parameter values recorded with the history entry. Older entries with parameters open in a new tab and ask for the missing values.

### Tabs and files

- Each tab has its own query and result. Ctrl+T opens a tab, Ctrl+W closes one and Ctrl+Shift+T reopens the last tab you closed, with its SQL, title and file. Control+Tab and Control+Shift+Tab cycle through tabs. Ctrl+1 through Ctrl+9 select a tab by position. When the tabs overflow, the arrow beside the new-tab button lists every open query.
- Ctrl+O opens one or more `.sql` files. Ctrl+S saves the active query and Ctrl+Shift+S saves it under another name. A dot beside a filename means the editor has changes to save to that file. Mallard restores file paths and editor text when you reopen the app.
- Press F2 or double-click a tab title to rename it. Enter confirms and Escape cancels. Renaming a file-backed tab also renames its file. Right-click a tab to see its commands. Ctrl+Shift+D duplicates its SQL in a new tab. Ctrl+Alt+W closes the other tabs.

### History and saved queries

- The clock beside Run (Ctrl+Shift+H) opens History: every run, newest first, with its status, row count, duration and time. Click one to open it in a new tab. Open tabs with their sources, history, sources and the light or dark choice are kept in `state.json` under `~/.local/share/mallard` on Linux and `~/Library/Application Support/mallard` on macOS, and saved when the window closes or the app quits (Ctrl+Q). On the first launch after upgrading, Mallard moves the existing state file here.
- Saved queries are ready-made queries from `saved-queries/`, built into the app. Add one by dropping a `.sql` file there whose first line is `-- Title` and listing it in `src/workbench/saved_queries.rs`.

### Appearance

Light or dark follows the system until you pick one with the sun or moon at the right of the title bar, or Switch between light and dark appearance in the palette. Mallard keeps the choice between launches; Follow system appearance in the palette clears it.

### Shortcuts

| Keys | What they do |
| --- | --- |
| Ctrl+K | Open the command palette |
| Ctrl+Enter | Run the selection, or the whole editor when nothing is selected |
| Ctrl+Alt+Enter | Rerun the latest history entry with its saved parameters |
| Ctrl+Shift+Enter | Cancel the running query |
| Ctrl+, | Open the source menu |
| Ctrl+Alt+S | Switch between two saved sources |
| Ctrl+Shift+F | Search the catalog |
| Alt+Enter | Open a query that filters by the selected catalog column |
| Ctrl+I | Inspect the selected cell |
| Ctrl+Shift+C | Copy the whole cell value |
| Ctrl+T, Ctrl+W, Ctrl+Shift+T | Open a tab, close it, reopen the last one closed |
| Control+Tab, Control+Shift+Tab | Next tab, previous tab |
| Ctrl+1 to Ctrl+9 | Select a tab by position |
| F2 | Rename the tab |
| Ctrl+Shift+D | Duplicate the tab's SQL in a new tab |
| Ctrl+Alt+W | Close the other tabs |
| Ctrl+O, Ctrl+S, Ctrl+Shift+S | Open `.sql` files, save, save under another name |
| Ctrl+Shift+H | Open History |
| Ctrl+L | Open Ask Bill |
| Menu key or Shift+F10 | Open the context menu for the keyboard selection |
| Ctrl+Q | Quit |

## Transforms

Each box in the middle of the graph is one transform. It shows the output table or the number of tables that share a run and schedule. Arrows trace inputs and external copies. Hover over a source to see all its prefixes.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/transforms-dark.png">
  <img src="docs/screenshots/transforms-light.png" alt="A Cloudflare R2 source feeds transforms that write DuckLake tables and copy selected outputs to Cloudflare R2 Data Catalog and AWS Glue.">
</picture>

The graph fits the window when it opens; drag or scroll to pan, and use the zoom buttons, Ctrl-scroll, a pinch or + − 0 to zoom. Far out, names give way to shapes and show on hover.

Select a transform to preview up to 100 rows. If it writes several tables, pick one from **Outputs** first. Filter by name and use the arrow keys and Enter to select a match. Escape returns to the filtered list.

**Overview** shows the DuckLake destination, external copies, source and schedule. Selecting a table highlights the paths that use it and shows its exact copy destinations. **Open in Explore** opens the table in a query tab.

If a run fails, Overview shows the cause and which transforms or copies are waiting. If Mallard couldn’t list source files, the next successful scan clears that error even when it finds no new files. A failed load or check still needs a successful load. **Runs** keeps the history and individual steps.

**Checks** shows each result separately from its severity. A check passes when its query returns zero rows. **Error** rolls back the failing batch. **Warn** lets the batch continue. **View SQL** formats the query for reading.

Use **SQL → Edit SQL** to save a new version. If someone saved first, **Reload** brings in their version while keeping your edit.

## Ask Bill

Open **Ask Bill** in the status line or choose **Ask Bill** in the palette. It opens on the right, beside the editor, so the catalog and your query stay in view; drag its edge to resize it. **Cmd+L** on macOS and **Ctrl+L** elsewhere open it and focus the question field. Enter sends, Shift+Enter adds a line and Escape cancels the current turn. Close the panel with its × or Ctrl+W while it has the keyboard. Rest the pointer on Bill, the duck beside Ask Bill, and he chatters once; he keeps still when the system asks for reduced motion.

Choose an agent from the picker; it shows each agent's maker and which agents still need installing. Mallard remembers the choice.

**Bill (Anthropic API)** is Mallard's own agent. He runs inside Mallard, calling the Anthropic Messages API with your API key and Mallard's tools directly, so there is nothing to install and no permission to grant: the tools only read. Choose his model beside the picker: Opus 5.5 (the default), Sonnet 5.5 or Haiku 5.5. The first time you ask him a question, the panel asks for an API key from the [Anthropic Console](https://console.anthropic.com/settings/keys). Mallard keeps the key in the macOS keychain, or on Linux in your keyring through Secret Service (`secret-tool`, from libsecret-tools), under the service `mallard`, and never in its own files; it keeps no copy if the keychain is locked or missing. To update the key, open the model menu and choose **Replace Anthropic API key…**. To remove it, choose **Remove Anthropic API key** in the command palette. Usage is billed to the key's Anthropic account.

**Bill (Foundry)** is the same agent with the same tools, calling Claude through your Palantir Foundry stack's LLM proxy. The first time you ask him a question, the panel asks for your stack's URL and a Foundry personal access token; the URL can be any page on the stack. Mallard keeps the token in the keychain like the API key and the URL in its state file. His model menu lists the Claude models Foundry offers as generally available, with the newest Opus as the default. Each Bill session is a separate Foundry session. To update the token, open the model menu and choose **Replace Foundry token…**. To remove it, choose **Remove Foundry token** in the command palette. Usage is billed through Foundry.

Claude Code needs no setup beyond signing in to Claude Code. The first time you ask a question with it, Mallard downloads Claude Code's ACP adapter from the [ACP registry](https://agentclientprotocol.com/registry), checks its SHA-256 and keeps it in Mallard's data folder, beside the saved session. Later sessions install a newer version when the registry lists one, keeping the previous version for sessions still starting it and removing older ones. When the registry can't be reached or lists an older version, the newest installed version starts.

Codex and Antigravity run from your PATH: sign in through their CLIs and install their adapters as below. On macOS, Mallard reads your login shell's PATH at startup, so they are found when Mallard is opened from Finder or the Dock too. If an agent still isn't found, choose **Custom command** and enter an absolute executable path and arguments.

| Agent | Command | Install |
| --- | --- | --- |
| Claude Code | Installed from the ACP registry | Sign in to [Claude Code](https://claude.com/claude-code) |
| Codex | `codex-acp` | `npm install -g @agentclientprotocol/codex-acp` |
| Antigravity | `agy acp` | `brew install --cask antigravity-cli`, or `curl -fsSL https://antigravity.google/cli/install.sh \| bash` |
| Custom command | Any ACP v1 stdio agent | Use the agent’s installation instructions. Quote arguments containing spaces. |
| Bill (Anthropic API) | Runs inside Mallard | An Anthropic API key |
| Bill (Foundry) | Runs inside Mallard | A Foundry stack URL and personal access token |

Each message starts its own journey on the active tab's source, titled with that message. Bill reads any source: on a Foundry or DuckDB file tab his journeys and steps are kept in `journal.json` beside `state.json`, never sent to a lake server, and the Notebook marks them Local. The other agents read only lake servers and ask you to switch to Bill on other sources. **Reply** continues the same agent session, Bill's included, so the agent still remembers the conversation. Choose an option whenever the agent requests permission. The question's journey opens under **Notebook** in the same panel, with its steps as they run. Click a query in the conversation to read its SQL, laid out, with its row count and time; its step number opens that step in the Notebook. Mallard lays out SQL only for reading: the SQL that ran and that Mallard keeps is unchanged. Closing the panel, cancelling or switching to another lake server stops the agent and its MCP process; for Bill, it stops the reply being streamed and any reads.

Desktop packages include the `mallard mcp` executable. For an unbundled development build, install the [Mallard client](../client/README.md) on your PATH.

## Bill's page

Bill in the title bar, or the expand button in the Ask Bill panel, opens Bill's page: past questions on the left, the conversation in the middle and the selected question's query graph on the right. The graph runs from the tables a question read, through its steps, to the answer, and names the columns two tables were joined on. Click a step to see its SQL and first rows, and **Open in Explore** to open it as a query tab. It is the same Bill and the same journeys as the panel.

## Notebook

Switch the Ask Bill panel to **Notebook**, or choose **Show Notebook** in the command palette. The lake server supplies the list, newest first. Open a question to follow its steps as they finish, see their first rows, and read the answer, formatted as in Ask Bill; the arrow or Escape returns to the list and keeps the journey updating. The desktop subscribes to live events and reloads the list and open detail after a reconnect.

Above the steps, **Tables** shows the tables the answer read and how they join: each table with its row count when the catalog knows it, and under it the tables joined to it, labelled with the columns compared. Mallard reads them from the SQL of the steps the answer cites, or of every step that succeeded when it cites none; CTEs are not tables. Hover a step to light up the tables it read, or a table to light up the steps that read it.

Click a step or one of the answer’s numbered citations to run its original SQL and parameters in a new query tab. For reads of lake tables, Mallard requests the recorded DuckLake version. Views, table functions and unavailable versions use the latest snapshot. Explicit SQL time travel is preserved. The result’s status line identifies the replay mode. Right-click a step to copy its SQL, or a journey to copy its answer. Your own runs, on any source, go to History rather than the Notebook.

## Developing

### Release

Raise `version` in `rust/mallard/desktop/Cargo.toml`, update `rust/mallard/Cargo.lock`, match `CFBundleShortVersionString` to the version and increment `CFBundleVersion` in `rust/mallard/desktop/macos/Info.plist`. Merge, then on a Mac, from a clean checkout of the release commit on main, name one Docker host per Linux architecture:

```sh
rust/mallard/desktop/release.sh <x86_64 host> <aarch64 host>
```

The Mac builds its own package while each host builds one for its architecture, from the same commit, in the Debian 12 (bookworm) container in `release-linux/`. A host is anything `ssh` accepts and needs Docker. The script sends the source over `ssh`, copies the tarball back and deletes the build directory; the Cargo registry and target directory stay in Docker volumes, so the next build compiles only what changed. If any build fails, nothing is published.

The first run creates the release `mallard-desktop-v<version>` at that commit, with install instructions as its notes, and attaches the packages; a later run on the same commit replaces them. Add what changed with `gh release edit mallard-desktop-v<version> --notes-file <file>`. The script refuses uncommitted changes, a commit not on main, and a release made from another commit. `--dry-run` only builds the packages, into `rust/mallard/target/dist`. Set `MALLARD_DEFAULT_URL=https://<your server>` to build releases that open on your server, and `MALLARD_LINUX_CPUS` to limit each container (8 by default).

### Check

```sh
pnpm nx run mallard:check
```

The tests drive the window headless against a stand-in for the service (`tests/support`). The snapshot replay test uses the DuckLake extension and a temporary local lake. `cargo run --release --example shots -- <dir>` saves offscreen screenshots of the same flows; it needs a GPU or Mesa's lavapipe. Run `cargo run --release --example shots -- --layouts <dir>` to generate light and dark contact sheets and the full-size windows linked from each cell. It renders six logical window sizes at native 1× and 2×, combining both sidebar widths with both editor heights. The sheet builder needs Python 3 and Pillow 10.1 or newer. Run `cargo run --release --example shots -- --catalog-bench` to measure typing to paint with 2,000 tables of 50 columns each.

`cargo run --release --example shots -- --readme <dir>` redraws the Explore and Transforms pictures in `docs/screenshots/`, and `--first-run <dir>` the first-launch one, all from the synthetic stand-in. Shrink them with `pngquant --quality 80-98 --strip` before committing.

`cargo run --release --example grid_bench` opens the same window with a 100,000-row, 12-column synthetic result. It times the first result frame from the start of the HTTP response and reports the first offscreen pixel readback separately. Each scroll measurement covers 300 steps to the far edge and 300 back, from changing the table's scroll position through CPU layout and paint. Sort and summary times include painting the finished result. RSS is measured in the app process, with the stand-in running in a child. Run it in three fresh processes on the same machine when comparing changes.

### Icon

Bottoms up: a cream duck dabbling tail-up in a teal lagoon of data. Its colours and paths are at the top of `icon/build.py`. `icon/build.sh` draws `icon/icon.svg` and the `icon/small/` versions used at 16, 32 and 64 px, where the tile fills more of the canvas, then renders `icon/icon-512.png` for Linux launchers and, on macOS, `macos/AppIcon.icns`. It also draws the two waddle frames the empty result area swaps in while the pointer is over the duck. It needs resvg (`nix shell nixpkgs#resvg -c icon/build.sh`).

`icon/ducks/build.py` draws the Home ducks and Bill's head, and `icon/dabble/build.py` the paddling duck shown while a query or Bill is working. The agent and model pickers show their makers' logos from `icon/labs/`; see `icon/labs/README.md` for their sources and licences.
