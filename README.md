# <img src="docs/icon.svg" width="36" height="36" alt=""> filepnt

A file adapter for people and MCP agents. Search folders, track changes and plan reversible moves together.

**Built for humans and agents.** Watch the file ledger update as an agent works. Mark private folders off limits and review planned moves. The goal is any agent working with any file type.

**Open by default.** Datapnt lets agents act while you monitor the work. Restrict permissions, private content and spending as needed. Paid operations can be enabled by default on tools that support them. Check permissions and set a budget before starting. Content protections and required confirmations still apply.

**One Rust stack.** We aim to reach every operating system and architecture, including the web through WebAssembly. See the [release assets](https://github.com/ls-ads/filepnt/releases) for current builds.

Status: alpha.

Part of [datapnt](https://datapnt.com/tools/), with [gridpnt](https://github.com/ls-ads/gridpnt), [specpnt](https://github.com/ls-ads/specpnt), [webpnt](https://github.com/ls-ads/webpnt), [storypnt](https://github.com/ls-ads/storypnt), [modelpnt](https://github.com/ls-ads/modelpnt).

![filepnt's viewer: the Index view of a small folder, listing each file's path, kind, annotation status and size, with the selected invoice's summary and tags in the detail pane below](docs/images/filepnt.svg)

## What it does

- Indexes a folder's metadata into a ledger of scans and changes. Scans honour `.gitignore`, and scheduled jobs repeat them.
- Lists, searches and pages through files, and reads text from documents, archives, PDFs and images.
- Annotates files with summaries, tags and content flags, written by hand or by predefined tasks on a model you run, and maps tags onto a shared vocabulary.
- Plans moves into a folder scheme, applies them, and plans their reversal.
- Keeps known secret files and private folders out of reach, and records every change you or an agent makes, shown live in the viewer.

## Install

Download the archive for your system from the [v0.1.0-alpha release](https://github.com/ls-ads/filepnt/releases/tag/v0.1.0-alpha), check it against `SHA256SUMS.txt`, and put `filepnt` on your PATH. It is an alpha, rebuilt on every passing change, so expect breaking changes.

Or build it with stable Rust and a native C compiler for bundled SQLite:

```sh
cargo install --git https://github.com/ls-ads/filepnt --locked
```

See [Install](docs/install.md) for the targets and checking a download.

## Quick start

```sh
filepnt index ./sample --recursive
filepnt status ./sample
filepnt file list ./sample --fields path,kind,annotation_status,summary
filepnt search ./sample --text budget
filepnt file read ./sample 1 --limit 4000
filepnt organization plan ./sample --scheme photo-camera
filepnt plan show ./sample 1
filepnt view ./sample
```

Commands take the form `filepnt COMMAND DIRECTORY [ARGUMENTS]`; add `--json` for scripting. [Using filepnt](docs/usage.md) covers output, search, the database location and the viewer's keys.

## Private model endpoint

Summaries, tags and content flags come from fixed tasks run on an OpenAI-compatible endpoint you register on loopback, such as a local inference server or an SSH tunnel to one you host. Document excerpts never leave the machine through filepnt itself, and it sends only its predefined prompts.

```sh
filepnt config set local --endpoint http://127.0.0.1:8000/v1 --model MODEL_ID --key-env MODEL_API_KEY
filepnt file annotate ./sample --model local --pending --budget-tokens 50000
filepnt tag standardize ./sample --model local
```

Keys are read from the environment or a dotenv file, never stored. A folder marked with `filepnt folder private` is read only by a profile you mark private, and keeps its annotations inside. See [Model profiles](docs/model-profiles.md) and [Private folders](docs/private-folders.md).

## Supervise model work

In the terminal viewer press uppercase P to pause MCP tasks that use registered models across all folders in the same Filepnt data profile. The pause survives closing the viewer. Requests already dispatched can finish and incur charges. Annotation batches stop before another eligible file and report an interrupted result. Tag standardization checks between batches. Press uppercase U to allow new requests, then review progress and retry unfinished work. Old runs stay interrupted even after a quick resume.

This control leaves local CLI work, caller-provided model tasks, scans and file moves alone. It does not change the agent's grants. A caller with unrestricted shell access can bypass MCP controls.

## For agents

```sh
filepnt install mcp-claude-code   # once per machine
filepnt install mcp-claude-code --allow-content   # with file content
```

It runs `claude mcp add --scope user` and nothing else; `--print` shows the line and changes nothing. Each session works on the indexed folder it was started in; `install mcp-opencode` does the same for OpenCode. From the start an agent can organize files, prune the ledger, schedule scans, write its own annotations and run your registered models. A model run may cost money, so each takes `confirm: true`; `filepnt config set ./sample --budget-tokens 50000` caps a folder, and with no budget there is no ceiling. `--deny-spend`, `--deny-apply`, `--deny-prune` or `--deny-schedule` at launch, or `config set ./sample --deny spend`, turns a power off.

File text, summaries and tags need `--allow-content` at launch and, for each folder, `filepnt config set ./sample --allow content`, the line install prints. `--allow-vision` and `--allow-env-names` work the same way.

The command line and the MCP server offer the same operations: `filepnt tools` lists them as `tools/list` does. See [MCP clients](docs/mcp.md).

## Security and privacy

filepnt keeps credential files out of extraction and refuses any extract that looks like it holds a secret. Private folders stay closed to every agent. An agent has every power but content from the start, including model runs, which take `confirm: true` and stop at a folder's budget; with no budget set there is no ceiling. It cannot overwrite a field you wrote by hand. The MCP server is the boundary: an agent with a shell running as you can read your files directly, whatever filepnt does. See [SECURITY.md](SECURITY.md).

## Documentation

- [Install](docs/install.md): the alpha release and building from source
- [Using filepnt](docs/usage.md): commands, output, search, the database and the viewer
- [Organize and revert](docs/organize.md)
- [Ignore rules and sensitive files](docs/ignore-and-sensitive.md)
- [Read and annotate](docs/read-and-annotate.md)
- [Schedule metadata snapshots](docs/snapshots.md)
- [Model profiles](docs/model-profiles.md): profiles, document tasks and tag standardizing
- [Private folders](docs/private-folders.md): protect documents from a managing harness
- [Keep the ledger small](docs/ledger.md)
- [MCP clients](docs/mcp.md)
- [CHANGELOG.md](CHANGELOG.md)

## Licence

GPL-3.0-only. See [LICENSE](LICENSE).
