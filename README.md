# Filepnt

Follow filesystem cleanup from your terminal. Filepnt uses Rust and SQLite for inventory and can run its predefined document tasks against a model endpoint you register locally. OpenCode can also use Filepnt over MCP.

## Start with a directory

Build with stable Rust and a native C compiler for bundled SQLite.

```sh
cargo install --path . --locked
filepnt index ./sample
filepnt status ./sample
filepnt file list ./sample --fields path,kind,annotation_status,summary
filepnt view ./sample
```

Commands take the form `filepnt COMMAND DIRECTORY [ARGUMENTS]`, and each mirrors its MCP tool, noun first: `list_files` is `file list`, `show_plan` is `plan show`, `start_index` is `index start`. Earlier names such as `files` or `show-plan` are refused with the new name. Hidden commands are not part of the interface: the `internal-*` names carry the noun-verb commands and are refused when typed, `run-index` is the worker `start_index` launches, and `run-job` serves scheduled jobs installed before `job run`. `filepnt DIRECTORY` alone opens the viewer. Global options such as `--db` go before or after the command. Results name ids by what they identify: `file_id`, `plan_id`, `run_id`, `job_id` and `event_id`.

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

The viewer has Activity, Index and Plans views and follows changes other processes make to the inventory. It uses the datapnt family's keys: `j`/`k` or the arrows to move (a count first, like `5j`, moves that many), `gg`/`G` for the first or last row, `Ctrl-d`/`Ctrl-u` for half a page, `gt`/`gT` for the next or previous view (`2gt` opens view 2), `/` to find with `n`/`N` for the next match, `Tab`/`Shift-Tab` to move focus between the list and the detail pane (where `j`/`k` then scroll), `Ctrl-l` to redraw, `?` for help and `q` to quit. Colours come from `colors.ini` in the config folder, shared with the other datapnt tools; `NO_COLOR` and `TERM=dumb` turn them off. Add `--json` to any command for scripting.

## Organize and revert

```sh
filepnt scheme list
filepnt organization plan ./sample --scheme photo-camera
filepnt plan show ./sample 1
filepnt plan apply ./sample 1
filepnt plan revert ./sample 1
```

Every plan starts with a fresh scan. Inspect the returned plan ID and conflicts before applying it. `plan revert` only plans the reversal: it creates a new plan with its own ID, and nothing moves until you `plan apply` that plan. The move ledger records source and destination paths and reconciles interrupted moves against file identity, size and modification time, so planning never reads file contents. Moves require a same-volume, no-replace rename. Keep backups for recovering files deleted outside Filepnt.

`photo-camera` groups images by EXIF make/model, then year/month/day. `photo-date` changes that order. Use `--order year,month,day,make` to select and order the components. The document, audio, video, archive, and other presets have their own components. Missing fields use `_unknown`, with a filesystem modification date fallback when capture time is unavailable.

## Ignore rules and sensitive files

Scans honor nested `.gitignore` rules and inherit rules from an enclosing Git checkout. Defaults always skip tool directories such as `node_modules`, `.venv`, `__pycache__` and `.gradle`, and Python environments identified by `pyvenv.cfg`. Common build-output names (`target`, `dist`, `build`, `obj`, `vendor`, `pods`, `carthage`) are skipped only inside a Git checkout or beside a project file such as `Cargo.toml`, `package.json` or `*.csproj`; elsewhere, a folder named "Build" is an ordinary folder. Rescan when changing ignore rules. The ledger retains past observations until you prune it.

Known sensitive paths such as `.env` variants, private keys (`.pem`, `.key`, `.ppk`, `.p8`), keystores, VPN profiles, Terraform state, `.htpasswd`, cloud service-account JSON, and credential configs are flagged and kept out of content extraction and organization. Explicitly request only variable names, including for dotenv files ignored by Git:

```sh
filepnt env-names ./sample .env.local
```

Names and values stay out of SQLite. When someone requests an ordinary file extract, Filepnt checks the entire available extract for common credential patterns before returning any page. A match flags the file and blocks the extract. This detection is heuristic.

## Read and annotate

Use an ID from `file list` to request a page:

```sh
filepnt file read ./sample 1 --limit 4000
```

`--limit` counts characters (1 to 12000). Start somewhere else with `--offset N`; when there is more, the result gives `next_cursor`, which you pass back with `--cursor` to continue. MCP `read_file` takes the same `offset`, `cursor` and `limit`.

Built-in readers handle UTF-8 text, ZIP listings, DOCX, ODT, XLSX, PPTX, and EPUB. PDF text uses `pdftotext` and image OCR uses `tesseract`. Filepnt reads each file once per request and caches the extracted text of recent revisions, so paging through a PDF runs the converter once. Private files are never cached. Audio tags and EXIF camera metadata are available in inventory. `file read --image` can include a reduced JPEG from a JPEG or PNG after OCR succeeds and the extracted text passes the secret check. Unsupported, oversized, and unreadable files return a status and metadata. Local conversion uses bounded reads, output and time. Model and OS process isolation depend on the host.

For additional formats, supply `--adapters adapters.json` before the subcommand. Each lowercase extension maps to a trusted local executable and fixed arguments, for example `{"wav":{"executable":"/absolute/path/to/transcribe","args":["--stdin"]}}`. An adapter receives only the selected file bytes on stdin and emits UTF-8 on stdout. Its output has the same size, time and sensitive-content checks as built-in extracts.

Send JSON to `annotation set DIRECTORY FILE_ID` on stdin with `revision` from `file read`, a `model` label, and any of `summary`, `tags`, `sexual_content` and `private_info` (booleans). Fields you leave out keep their value for the same revision. Filepnt checks the revision before saving and rejects text that looks like a credential. When a file changes it stops returning the previous annotation as current. Each annotation carries a `version` that counts its changes for that revision; pass `--expect-version N` (`expect_version` over MCP) to have the edit refused if someone changed it since you read it. Data piped on stdin counts as a script (`cli:script`), which, like an agent, cannot replace a field you wrote by hand; at a terminal, give the JSON with `--file PATH` instead. `task submit` takes `--file PATH` too.

Annotations belong to the file, not to the folder you indexed it from: Filepnt keys them by the file's identity on disk, so the same summary and tags appear in every inventory that contains the file, and follow it when it is renamed or moved within its volume.

## Schedule metadata snapshots

```sh
filepnt job add ./sample --minutes 60
filepnt job list ./sample
filepnt job remove ./sample JOB_ID
```

Use the installed executable at a stable path. Registration uses Windows Task Scheduler under the logged-in user, launchd in the current macOS GUI session, or a Linux systemd user timer. Each job compares metadata against its preceding successful job run, even when someone indexes the same root manually between runs. Scheduled jobs observe only; each run reports net additions, modifications, moves and removals since its previous run, worked out from the ledger. Metadata misses content rewritten in place at the same size and time; `--quick-hash` on `job add` or `index` (`quick_hash` over MCP) also compares a hash of each such file's first and last 64 KiB, and the first run with it records the baseline. Sensitive and private files are never hashed, and no answer shows the hash. [Windows Task Scheduler](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/register-scheduledtask) · [launchd jobs](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html) · [systemd timers](https://www.freedesktop.org/software/systemd/man/latest/systemd.timer.html)

## Model profiles

A model profile points Filepnt at an OpenAI-compatible chat completions endpoint on loopback, such as a local inference server or an SSH tunnel to a hosted one. Register one before the first model call:

```powershell
filepnt config set local --endpoint http://127.0.0.1:8000/v1 --model MODEL_ID --key-env MODEL_API_KEY
filepnt model list
```

`--endpoint` must be plain HTTP on `127.0.0.1` or `[::1]` with an explicit port, so document excerpts never leave the machine through Filepnt directly. Filepnt checks that the endpoint lists the `--model` ID under `/models`. `--key-env` names the variable that holds the key, if the endpoint needs one. Add `--env-file PATH` to read that variable from a local dotenv file instead of the environment. Keys are never stored in the configuration.

Profiles are stored in the per-user `config.ini`, outside any repository. `config set NAME` creates the profile when the name is new (`--endpoint` and `--model` are then required; on a terminal with no flags it asks for them) and otherwise changes only the options you pass, for example `filepnt config set local --model OTHER_MODEL`. `config list`, `config show NAME`, `config remove NAME` and `config check` read, drop and check profiles, and `config edit` opens the file in `$VISUAL` or `$EDITOR`, validating it before it is saved. The file says where a key is read from, never the key: a value that looks like a key or carries credentials is refused. The older `config --model NAME` form is refused with the new one. Add `--private` to let a profile process documents in private folders; Filepnt then asks you to type the profile name in your terminal, so an agent without a terminal cannot grant itself that access. Changing the endpoint, model ID or key source of a private profile asks again. `filepnt config set local --public` revokes private access. Predefined tasks and tag standardization require an explicit `--model NAME`, and Filepnt sends a model only those predefined prompts. It has no command that forwards an arbitrary prompt.

### Predefined document tasks

Use `file summarize FILE`, `file tag FILE`, or `file classify FILE` for one file, or `file annotate` to run them over a folder:

```powershell
filepnt file summarize "./sample/report.txt" --model caller
filepnt file tag "./sample/report.txt" --model local
filepnt file annotate ./sample --model local --pending
filepnt file annotate ./sample --model local --tasks summarize,tag --recursive --limit 100
```

A run with a registered model over a field you wrote by hand keeps your text as history; at a terminal it lists those fields and asks first, unless you pass `--yes`, and `--plan` lists them without running. A single-file task uses the file's parent directory as the inventory root; you can also give the task a directory and a file ID, as in `filepnt file summarize ./sample 1 --model local`. Each task has a fixed prompt, a bounded text excerpt, and a JSON output schema.

`file annotate` refreshes the index once, connects to the model once, and asks for all selected tasks (by default `summarize,tag,classify`) in a single request per file. `--pending` skips files whose annotation is current and already has every selected field. It processes up to `--limit` files (default 20, at most 500) and returns `next_after`; pass that as `--cursor` to continue (MCP calls it `next_cursor`). Add `--budget-tokens N` to stop before the next file once the model has used N tokens, as the endpoint reports them; the result gives `tokens_used` and `budget_reached`, and the cursor continues where it stopped. Filepnt cannot price a private endpoint, so the token budget and `--limit` are its bounds; spending on the endpoint itself is governed where it runs. `tag standardize` takes the same flag between batches. Each result reports its own status, so one unreadable file does not stop the batch. Private files are processed only by a private profile; otherwise they report `requires_private_model`.

Tasks refresh the index for the selected folder first. The refresh scans the top level by default and preserves previously indexed subfolder entries. Add `--recursive` to include subfolders, or `--skip-indexing` to use the existing index.

For unmarked folders, `--model caller` prepares the prompt, context, schema, and revision for the calling harness. `file annotate --model caller` returns the shared task name, prompt and schema once, with one excerpt per file. Pass a result to `task submit FILE --task TASK` as JSON on stdin, where `TASK` is the task, or the comma-separated tasks prepared together, using the same file path or the same directory and file ID. For example, a summary submission takes the form `{"revision":"<revision from the prepared task>","model":"<calling model>","result":{"summary":"The summary."}}`. Tags use `{"tags":["topic"]}`. Classification uses two booleans, for example `{"sexual_content":false,"private_info":true}`; a combined result has all of those fields. The private-information flag covers sensitive personal information such as medical or financial records, Social Security numbers, and card numbers. Both flags describe evidence in the excerpt. A false flag on a partial excerpt says nothing about the remainder of the file. These flags are inventory metadata. Mark a folder private to control which models receive excerpts. Filepnt validates the output and merges the task's fields into the annotation for that exact file revision.

Over MCP, task tools with a registered model need `--allow-annotate`, and caller mode (`model: "caller"` and `submit_task`) needs `--allow-content`, because it hands the agent file excerpts. A task tool requires a `model` name, and accepts optional `recursive` and `skip_indexing` booleans. `submit_task` takes `task` (one task, the comma-separated tasks prepared together, or `standardize_tags`), a `file_id` for file tasks, and `revision`, `model` and `result` as the CLI reads them from stdin.

The tasks are fixed: `summarize`, `tag`, `classify` and `standardize_tags`. `filepnt task list` (`list_tasks`) names them, and `filepnt task show NAME` (`show_task`) prints a task's prompt and output schema; file tasks may be combined with commas, as Filepnt sends them in one prompt. Each annotation and each tag mapping records the model the endpoint or caller reported, the profile that ran it (or `caller`), and the actor.

Selecting a registered profile runs the task against its endpoint and stores the result directly. For a file in a private folder, Filepnt returns only status and file ID.

### Standardize tags across an inventory

`file tag` generates freeform labels for each file, so new documents can introduce new labels. After tagging, run `tag standardize` for the inventory root to map them onto a shared vocabulary:

```powershell
filepnt tag standardize ./sample --model local
```

The vocabulary maps each freeform tag to a standardized label. Each run sends only tags that have no label yet, in batches, together with the labels already in use so the model can reuse them. Annotations keep their original `tags`; listings and search add `standardized_tags` from the vocabulary. A new tag shows no label until the next run.

For `--model caller`, Filepnt prepares one batch: `context.tags` to label and `context.labels` already in use. Submit `{"revision":"<prepared revision>","model":"<calling model>","result":{"mapping":{"invoice":"billing","invoices":"billing"}}}` to `filepnt task submit ./sample --task standardize_tags`, with a label for every tag in the batch, and repeat while `remaining` is above zero. MCP exposes the same workflow through `standardize_tags` and `submit_task` with `task: "standardize_tags"` and no `file_id`.

Tags of files in private folders are labeled only by a private profile. Their labels live in the private folder's own vocabulary and never appear in output. The caller workflow skips them and reports `private_tags_skipped`.

### Protect documents from a managing harness

Run `filepnt folder private DIRECTORY` on the folder you want to protect. It creates a `.filepnt-private` directory without opening a database. The marker applies to that folder and its descendants, including when an inventory is opened from a parent folder.

```powershell
filepnt folder private ./sample
filepnt index ./sample
filepnt file annotate ./sample --model local
filepnt folder public ./sample
```

Direct CLI and MCP reads are blocked for protected documents, and `--model caller` returns only `{"status":"private"}` for them. Annotations of private files are stored in `.filepnt-private/annotations.sqlite3` inside the protected folder, not in the shared inventory database, so permissions on that folder also cover what a model derived from it. `filepnt folder public DIRECTORY` removes the marker after you type the folder's name in a terminal, moving those annotations into the shared database.

PDFs and images in private folders are converted only by executables you register, never by whatever `pdftotext` or `tesseract` is first on `PATH`:

```powershell
filepnt config set pdftotext --path "C:\Program Files\poppler\bin\pdftotext.exe"
```

Private profiles, converters and folder allowances are honored only from the `config.ini` in the folder the operating system reports for the user. A process started with `FILEPNT_HOME`, `APPDATA`, `HOME` or `XDG_CONFIG_HOME` pointing elsewhere can use public profiles but cannot read private documents. `filepnt mcp` reads folder allowances from the operating system's file whatever those variables say, and when it refuses a power it names that file. `filepnt model list` reports `trusted_registry`.

Treat the MCP server as the security boundary. Start it from your MCP host's configuration and give the harness no shell access to the same user account: a program that can run arbitrary commands as you can read the files directly, whatever Filepnt does. Use operating-system permissions to restrict direct access to private folders and to any env file a model profile reads. Filepnt still exposes inventory metadata such as filenames and timestamps.

## Keep the ledger small

```powershell
filepnt prune ./sample --keep-days 90 --vacuum --yes
```

`prune` deletes events older than the given number of days for this inventory, keeping any event a newer scan, an unapplied plan or a scheduled job still refers to. The latest completed scan and everything after it are always kept, however old: nothing expires on its own, and the current snapshot is never removed. `--vacuum` returns the freed space to the operating system. Pruning cannot be undone, so it needs `--yes`; over MCP it needs `--allow-prune` and `confirm: true`.

`filepnt check ./sample` reports problems a person should look at: a failed database integrity check, moves left needing reconciliation, private profiles the registry location makes ineffective, and env files or converters that no longer exist. It exits 1 when it finds any. `filepnt tools` prints the same operation list as MCP `tools/list`; each MCP tool has a CLI command, and `index start` starts a background scan from the CLI.

## MCP clients

`filepnt install mcp-opencode DIRECTORY` and `filepnt install mcp-claude-code DIRECTORY` print the setup that serves that folder to OpenCode or Claude Code. Add the `--allow-*` flags you want to grant, for example `filepnt install mcp-opencode ./sample --allow-content`; the printed launch command carries them. Nothing is changed until you run or merge what it prints, or add `--run`: filepnt then says what it will change, sets the folder's allowance (asking you to type the folder's name for any power), and adds the server with `claude mcp add` or into `opencode.json` in the current folder, keeping the rest of that file. It looks for `claude` only in PATH folders given as absolute local paths, never in the current folder, a relative folder or a network share; on Windows it takes `claude.exe` and then `claude.cmd`, in that order, whatever PATHEXT lists. An `opencode.json` with comments is left for you to merge by hand. The server itself starts with `filepnt mcp DIRECTORY [--allow-* ...]`.

Every power needs two halves: the `--allow-*` flag at launch, and an allowance for that folder in your per-user configuration, for example `filepnt config set ./sample --allow content,annotate`, which asks you to type the folder's name. Without both the server refuses to start and says which half is missing; `filepnt install` prints the allowance command next to the launch flags. `config set DIR --allow none` withdraws every allowance without asking. Give an agent the MCP server rather than a shell: from a shell it could run the CLI, which acts as you.

The server speaks MCP 2024-11-05, 2025-03-26, 2025-06-18 and 2025-11-25 through `initialize`, and stateless 2026-07-28 through `server/discover`. Its instructions name the first call (`status`) and which powers were granted. Arguments are checked against each tool's schema: unknown, mistyped or out-of-range values are refused, never clamped. Results are compact JSON objects; paged tools take `limit` and an opaque `cursor` and return `next_cursor`, which is null on the last page. Every tool is always listed. Without any `--allow-` flag the harness can check `status`, index, list files by path, kind and annotation status, follow events, inspect jobs, and create organization and revert previews; summaries, tags, labels and content flags are left out of every answer, and a call that needs a power is refused with the flag it needs. Use `start_index` and `show_run` for longer scans. `--allow-content` lets the agent read extracts, receive summaries and tags, search by tag, label or text, use caller mode, and save annotations. `--allow-annotate` lets it have a registered model annotate files and standardize tags; the agent then sees only statuses and counts unless content is also granted. So such an agent can have file text sent to the person's own model on its loopback endpoint and gets nothing of it back. A private root refuses to start with `--allow-content` or `--allow-env-names`. `list_models` and `status` show profile names and model IDs, never endpoints, key variables or paths. With a vision-capable model, add `--allow-vision` for explicit image samples. OpenCode can forward extracts and attachments to the configured model provider. `--allow-apply`, `--allow-schedule`, and `--allow-env-names` separately enable those tools. [OpenCode MCP configuration](https://opencode.ai/docs/mcp-servers/)
