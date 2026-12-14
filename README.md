# filepnt

filepnt keeps an inventory of your folders and follows their history: what is there, what changed, what each file holds. Use it from your terminal, or through your agent. Built with Rust and SQLite.

Status: early, no release yet.

Part of datapnt, with [modelpnt](https://github.com/ls-ads/modelpnt), [specpnt](https://github.com/ls-ads/specpnt), [gridpnt](https://github.com/ls-ads/gridpnt) and [storypnt](https://github.com/ls-ads/storypnt).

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

Keys are read from the environment or a dotenv file, never stored. A folder marked with `filepnt folder private` is read only by a profile you mark private at a terminal. Its annotations stay inside that folder. See [Model profiles](docs/model-profiles.md) and [Private folders](docs/private-folders.md).

## For agents

Add filepnt once, for every session:

```sh
filepnt install mcp-claude-code --allow-content --run
```

Each session then gets the indexed folder it is in. `install mcp-opencode` does the same for OpenCode. Without a power, an agent sees paths, kinds, statuses and counts. Each power needs its launch flag and an allowance you type for that folder, such as `filepnt config set ./sample --allow content`:

- `--allow-content`: read extracts, see summaries and tags, search by them, and save annotations.
- `--allow-annotate`: have your registered model annotate files and standardize tags.
- `--allow-vision`: include image samples for a vision-capable model.
- `--allow-apply`: apply and revert organization plans.
- `--allow-schedule`: add and remove scheduled jobs.
- `--allow-prune`: prune the ledger.
- `--allow-env-names`: list variable names in a chosen `.env` file.

The command line and the MCP server offer the same operations: `filepnt tools` lists them as `tools/list` does. See [MCP clients](docs/mcp.md).

## Security and privacy

filepnt keeps credential files out of extraction and refuses any extract that looks like it holds a secret. Private folders keep their annotations in their own store, which only a private profile reads. An agent gets only what its powers allow, and cannot overwrite a field you wrote by hand. The MCP server is the boundary: an agent with a shell running as you can read your files directly, whatever filepnt does. See [SECURITY.md](SECURITY.md).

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
