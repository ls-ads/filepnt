# Security model and known limits

Filepnt keeps a local inventory of a folder and serves it to agents over MCP. The person runs the command line. An agent has the default powers (organizing, pruning, scheduling, its own annotations and model runs) unless the person denies them at `filepnt mcp` start or in the folder's entry in the per-user config. File content, image samples and dotenv variable names need both the launch flag and the folder's allowance. A model run may cost money: each takes `confirm: true`, and the folder's `budget_tokens` is a ceiling no agent can raise; with none set there is no ceiling.

## Who counts as the person

The command line records its actor as `cli:terminal` when standard input is a terminal, the same rule as the other datapnt tools. Otherwise it records `cli:script`. A script is guarded like an agent:

- It cannot replace an annotation field the person wrote by hand.
- What it writes is not the person's.
- It does not label the person's hand-written tags.

Data piped on stdin therefore counts as a script. Every command that reads JSON on stdin also takes it with `--file PATH`, so the person at a terminal can give it without a pipe. A pseudo-terminal passes for a terminal: anything that runs filepnt inside one counts as the person.

These protections hold against an agent confined to MCP and against accidents. They do not hold against an agent with a shell, which can run filepnt in a terminal of its own as the person would.

When the person runs a model over a field they wrote by hand, their text is kept as history. At a terminal the run lists those fields and asks first, unless `--yes`; `--plan` lists them and changes nothing. A run the person confirmed replaces only the fields they were shown. The fields the person wrote carry forward to a file's next revision as theirs, so no agent or script replaces them there either.

## Annotating without content

An agent's or a script's run decides what it may not replace before it sends anything: a file whose fields for the task the person wrote is not sent to the model. Without `--allow-content`, an agent cannot tell which fields are the person's: such a file answers `processed` as a saved one does. It is charged its estimated tokens against `--budget-tokens`, counts as done for `pending`, and shows `current` in `list_files` and `search`. Annotation events name no actor, and annotations show no history or version. A run that took up fewer than ten files gives no event or token totals; private, unreadable and skipped files do not count toward the ten.

Known limit: a file kept this way is never sent, so its answer comes back sooner than a sent one, and it succeeds when the model's endpoint is down where a sent file fails. An agent that times its calls or watches the endpoint can tell the two apart.

An agent without `--allow-content` can have file text sent to the person's own registered model on a loopback endpoint, and gets back only statuses and counts, never the text or what the model said.

An annotation field with no recorded author was written before authors were kept. It counts as the person's until the person replaces it.

## Sensitive files

A file is sensitive when one of these applies:

- its name or path is marked, for example `.env` or `credentials.json`;
- a scan finds a secret in it;
- it is read and found to hold a secret.

A scan reads each file that a built-in reader handles and that is at most 4 MiB, so the flag exists before an agent sees the file. A file that changed since the scan and is found sensitive while read is flagged at once, for everyone. The agent gets the same answer as for a marked file.

Without `--allow-content`, an agent never sees why a file is sensitive.

Known limit: an agent that lists a file before and after it changes can see it become flagged. From that, it can infer that the new contents hold something secret-looking. The reason is still never shown.

A scan reads a file again only when its size, modification time or creation time has changed. An edit that keeps all three, which is rare, is not checked until the file is read.

Files larger than 4 MiB are not read by the scan. Neither are files that only an external converter can read (PDF, images). They are checked when read.

## Paths built from embedded tags

Organizing photos or music can build folder names from tags inside the files: camera make and model, capture date, artist and album. Without `--allow-content`, an agent may not build such a plan, apply it or reverse it. Answers about the plan give counts only, and its events carry no paths. If filepnt cannot tell whether a plan was built from tags, the agent's apply or reverse is refused.

Known limit: once a plan like this is applied, the tags are in the file names, by the choice of whoever applied it (the person, or an agent granted content). From then on any listing shows those names, and an agent without content sees them as it sees any path.

## What starting the MCP server writes

`filepnt mcp` changes nothing of the person's:

- it creates no inventory;
- it does not upgrade one made by an earlier filepnt;
- it does not move an old model registry into `config.ini`;
- it creates no annotation store inside a private folder.

The server still starts in such a folder, so the person's client can show why: it lists its tools, and every call answers with the command the person should run, such as "run `filepnt index` first". The server writes only its own bookkeeping and the results of the write tools it was granted.

## The test seam

The Cargo feature `test-trust` lets an environment variable stand in for the operating system's config folder, so the integration tests can grant allowances. It also lets environment variables stand in for a terminal, for the person typing a confirmation, and for the operating system's scheduler. The seam exists only in debug builds with the feature, and a release build with the feature does not compile. A build without it ignores the variables, which `tests/seam_free.rs` checks.

Known limit: `cargo install --debug --features test-trust` still produces a binary that carries the seam. In that binary, an environment variable can grant folder allowances and make a script count as the person. Never install filepnt that way.
