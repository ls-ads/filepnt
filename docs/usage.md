# Start with a directory

Build with stable Rust and a native C compiler for bundled SQLite.

```sh
cargo install --path . --locked
filepnt index ./sample
filepnt status ./sample
filepnt file list ./sample --fields path,kind,annotation_status,summary
filepnt ./sample
```

Commands take the form `filepnt COMMAND DIRECTORY [ARGUMENTS]`, and each mirrors its MCP tool, noun first: `list_files` is `file list`, `show_plan` is `plan show`, `start_index` is `index start`. Earlier names such as `files` or `show-plan` are refused with the new name. Hidden commands are not part of the interface: the `internal-*` names carry the noun-verb commands and are refused when typed, `run-index` is the worker `start_index` launches, and `run-job` serves scheduled jobs installed before `job run`. `filepnt` opens all indexed folders in the selected database from any working directory. Activity and Index show full paths. Search includes the folder name. Plans identify their source folder. `filepnt DIRECTORY` selects one folder. Add `--monitor` to open Monitor. Use `[` and `]` to switch the detailed media queue. Global options such as `--db` go before or after the command. Results name ids by what they identify: `file_id`, `plan_id`, `run_id`, `job_id` and `event_id`.

Output is text for people, with times in UTC as `YYYY-MM-DD HH:MM:SS`. Add `--json` for the result as JSON: for every command that has an MCP tool it is the same object the tool returns, with times in RFC 3339 (`2026-12-11T21:16:32Z`). Errors are one line on stderr, `filepnt: message`; the exit code is 0 on success, 1 on failure, when `check` finds problems or when any item of a batch such as `file annotate` failed (every result is still printed), and 2 for a usage mistake. Lists take `--limit` and `--cursor` on both faces: `file list`, `search`, `event list`, `plan list` and `plan show` accept 1 to 100 and refuse other values, and a result with more gives `next_cursor` to pass back.

A command that records events (`index`, the model tasks, `annotation set`, `task submit`, `tag standardize`, `organization plan`, `plan revert`, `plan apply`, `job add`, `job remove`) takes an optional `--message TEXT` saying why, or `message` over MCP. It is kept with every event that call records and shown by `event list` (to an agent only with `--allow-content`, since it is free text), and the result's `changed` gives the number of events written and the first and last `event_id`.

`index` snapshots the directory's top level and keeps previously indexed subfolder entries. Add `--recursive` to include subfolders. The MCP `index` and `start_index` tools take the same optional `recursive` boolean. Scheduled jobs and organization plans scan recursively.

`status` is the first thing to check: file count, annotation status counts (current, stale, missing, private, sensitive), the last scan, scheduled jobs, and registered model profiles. `file list` pages through the inventory; `--fields` returns compact rows with only the fields you name.

`search` finds files without paging through everything:

```sh
filepnt search ./sample --tag invoice
filepnt search ./sample --label billing --modified-after 2026-01-01
filepnt search ./sample --text budget --kind document
filepnt search ./sample --status missing
```

Search matches freeform tags and standardized labels exactly (ignoring case), text anywhere in the path, summary, tags or labels, and returns `id`, `path`, `kind`, `modified_date`, `status`, and the summary and tags when the annotation is current. Private and sensitive files appear only by path.

Filepnt shares one default database across roots for each user. Pass `--db PATH` to use a different database, outside the inventory root.

| OS | Configuration (`config.ini`) | Default database (`inventory.sqlite3`) |
| --- | --- | --- |
| Windows | `%APPDATA%\filepnt` | `%LOCALAPPDATA%\filepnt` |
| macOS | `~/Library/Application Support/filepnt` | `~/Library/Application Support/filepnt` |
| Linux | `$XDG_CONFIG_HOME/filepnt`, else `~/.config/filepnt` | `$XDG_DATA_HOME/filepnt`, else `~/.local/share/filepnt` |

`FILEPNT_HOME` puts both in one folder instead. `filepnt config path` shows which are in use. Earlier versions used a folder named `Filepnt` and a `models.sqlite3` registry; filepnt renames the folder and moves the registry into `config.ini` the first time it runs.

Monitor shows running jobs across folders. Use `filepnt DIRECTORY --monitor` for one folder. The older `--media` flag remains an alias. Monitor follows manual and scheduled indexing, annotation, organization plans and moves, history pruning, grouping, analysis and retries. It shows counts and elapsed time and displays percentages when a job knows its total. An annotation batch limit is a cap, so it does not supply a total. The selected media pass keeps its detailed statistics even when paused or finished.

Workers publish temporary aggregate counters beside the inventory database so scans are visible while their database transaction is still open. The viewer checks once per idle second. Short jobs may finish between checks. A worker that exits releases its lock, so abandoned counter files are ignored. These counters contain no file paths, annotations or model output. The persisted media queue remains available to older workers.

Activity and Index scroll continuously through all retained file events and indexed files. Use the mouse wheel or press `[` and `]` to jump 100 rows. In Activity, `gg` follows the newest event and `G` goes to the oldest. Scrolling away from the top keeps the selected event in place as new events arrive. Search with `/` and Enter across paths, actors, UTC timestamps, event kinds and media outcomes. Matches wrap in both directions. An empty search clears the match counter.

The viewer has Activity, Index, Plans and Monitor views and follows changes other processes make to the inventory. It uses the datapnt family's keys: `j`/`k` or the arrows to move (a count first, like `5j`, moves that many), `gg`/`G` for the first or last row, `:500` followed by Enter or `500G` for row 500, `Ctrl-d`/`Ctrl-u` for half a page, `gt`/`gT` for the next or previous view (`2gt` opens Index, `4gt` opens Monitor), `/` to find with `n`/`N` for the next match, `Tab`/`Shift-Tab` to move focus between the list and the detail pane (where `j`/`k` then scroll), `Ctrl-l` to redraw, `?` for help and `q` to quit. Colours come from `colors.ini` in the config folder, shared with the other datapnt tools; `NO_COLOR` and `TERM=dumb` turn them off. Add `--json` to any command for scripting.
