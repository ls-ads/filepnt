# Changelog

## Unreleased

### Releases

- filepnt is released as the single pre-release `v0.1.0-alpha`, rebuilt and overwritten from `main` each time CI passes there, for Linux, macOS and Windows on x86_64 and arm64, with `SHA256SUMS.txt`. `filepnt --version` prints `filepnt 0.1.0-alpha (SHORTSHA YYYY-MM-DD)`.

### Upgrading

- Run `filepnt index` once in each folder you already have before an MCP client uses it. This version adds tables to the inventory. `filepnt mcp` does not upgrade an inventory itself: until the person indexes, it starts and answers every call with "filepnt cannot serve this folder yet; run `filepnt index` first". The upgrade records, for each set of fields kept for a file, the path of the file still on disk with that identity and that content, all in one step per store. A store whose upgrade did not finish stays refused to agents, and the next command at a terminal finishes it. Fields whose file the upgrade cannot find stay. They attach again only to a file the person's index can tell is theirs.

### Changed

- Powers are on by default, except where privacy is the point. With no flag and no allowance an agent can plan, apply and revert moves, prune the ledger, schedule scans, write its own annotations with `set_annotation`, and run registered models. A model run may cost money, so each takes `confirm: true`, and `filepnt config set FOLDER --budget-tokens N` sets a ceiling the agent cannot raise; with none set there is no ceiling. `--deny-spend`, `--deny-apply`, `--deny-prune` and `--deny-schedule` at launch, or `config set FOLDER --deny ...`, turn one off; `--allow-annotate`, `--allow-apply`, `--allow-prune` and `--allow-schedule` are accepted and change nothing. File content, image samples and dotenv variable names still need the launch flag and the folder's allowance. A power a folder withholds no longer stops the server: its instructions say which powers are on, granted or withheld and why, and a refused call names the line to run.
- filepnt is added as an MCP server once, for every session: `filepnt install mcp-claude-code` without a folder registers `claude mcp add --scope user filepnt -- filepnt mcp`, and `install mcp-opencode` writes OpenCode's own configuration. `filepnt mcp` without a folder serves the indexed folder that holds the folder its process was started in, with the launch flags as a ceiling and that folder's allowance deciding. A folder you have not allowed gets the no-power answers instead of a refusal to start. Outside every indexed folder each call names `filepnt index`. A call may name another indexed folder you allow with `folder`. Registrations that name a folder keep working and stay pinned; `install --scope project` makes a pinned one for the current folder.
- The person's fields stay with the file through a rename, a folder rename, a case-only rename and an edit. `filepnt index` at a terminal moves each record to its file. It does so when exactly one file can be it: by identity and creation time, by path, or by content (64 bytes or more, within the same folder). An organize move takes the record with it. When more than one file could hold your fields, every one of them is guarded and `status` shows `annotations_waiting`. Say which is yours with `filepnt annotation settle FILE_ID`, or `--release` for a file that is not. An agent's or script's write never deletes, moves or re-attaches a record holding your fields.
- Over MCP, a folder never indexed, an inventory an earlier filepnt made, and per-user folders with an earlier name all answer one sentence: "filepnt cannot serve this folder yet; run `filepnt index` first".
- The viewer's Activity view shows the longest actor (`mcp:` and a 64-character client name) whole.
- A model run replaces only the person's fields it found before it sent anything: one the person writes while the model works is kept, and the run says so.
- An agent's or a script's model run no longer sends the model a file whose fields for the task the person wrote; the refusal is decided first and recorded as an `annotated` event.
- Without `--allow-content`, a saved result and one kept from the person's fields both answer `status: processed`; annotation events carry no actor, before or after; annotations carry no `history` or `version`; `annotate_files` over fewer than ten files gives no `tokens_used` or `changed`; `standardize_tags` gives no `hand_written_tags_kept`.
- The person's annotation fields follow the file when it gets a new identity: an editor's save that writes a new file and renames it over the old one, a delete and re-create at the same path, and a move a rename cannot make (matched by content). A record under a file's identity counts only when its path or content agrees, so a reused identity brings no other file's fields. Annotation stores gain a `path` column, added by the upgrade above.
- On Windows, `install mcp-claude-code --run` also finds Claude Code installed by npm as `claude.cmd`. It looks for the host only in PATH folders given as absolute paths, never in the current folder, filepnt's own folder or a relative PATH entry.
- Fields the person wrote carry forward to a file's next revision as theirs: no agent or model run replaces them until the person changes or clears them, and `--plan` lists them as it does for one revision.
- A batch the person confirmed at a terminal replaces only the hand-written fields they were shown, whatever files a skipped one lets it reach; others are left and counted in `kept_unconfirmed`.
- Over MCP, a folder that has never been indexed answers every call with the same sentence, even when the shared database holds other folders.
- Without `--allow-content`, a result refused because the person wrote a field is answered with one fixed sentence that names no field.
- Every time an answer carries is RFC 3339 in UTC: a file's `modified_ns` and `created_ns` (nanoseconds since 1970) are now `modified` and `created`, in file metadata, event `before` and `after`, and annotation history. The inventory still stores nanoseconds.
- The command line records `cli:terminal` only when stdin is a terminal. Anything else, including data piped on stdin, is `cli:script`, which is guarded like an agent. `annotation set` and `task submit` take `--file PATH` so the person can give their JSON without a pipe.
- `file summarize`, `file tag`, `file classify` and `file annotate` with a registered model take `--plan`, which lists the hand-written fields a run would replace and changes nothing. At a terminal such a run asks first, unless `--yes`. The replaced text is kept in the annotation's history.
- `file annotate --plan` lists every file the run would process, honouring `--pending`, `--limit` and `--cursor`. At a terminal `file annotate` asks before it indexes. If indexing then puts more hand-written fields in its way, it stops and replaces nothing.
- A hand-written tag shows only a label the person's own standardization run assigned. Every standardization result reports `hand_written_tags_kept`.
- Indexing looks for secrets in files the built-in readers handle (up to 4 MiB), so they are flagged before an agent sees them.
- Without `--allow-content`, an agent may not plan, apply or reverse a plan built from embedded tags, and sees no paths from one.
- If filepnt cannot tell whether a plan was built from embedded tags, an agent's apply or reverse is refused.
- Without `--allow-content`, events on annotations name the actor only as `mcp` when an agent wrote them, and otherwise not at all.
- `filepnt mcp` creates no database, data folder or private store, and migrates nothing.
- A config or data folder an earlier version named `Filepnt` is renamed only when the person runs a command that changes something at a terminal. Reads and scripts use it where it is. While the config folder keeps the old name, `filepnt mcp` answers calls that need it with one sentence saying how to rename it.
- Without `--allow-content`, a write that touches a file in a private folder answers with the file's id and status only, with no `changed` report.
- An annotation from a registered model records the model the endpoint reported, not the configured name.
- The viewer's actor column fits the longest actor shown.
- `index` and `job add` take `--quick-hash` (`quick_hash` over MCP): where a file's size and times are unchanged, a scan compares a hash of its first and last 64 KiB, so content rewritten in place shows as modified. Off by default.
- The viewer shows when an annotation is stale, and its history.
- `SECURITY.md` states the known limits.
