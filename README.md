# Filepnt

Follow an agent's filesystem cleanup from your terminal. Filepnt is the Rust and SQLite half of that workflow. OpenCode owns the model session.

The first build inventories regular files, records added, modified and missing paths between scans, and shows CLI and MCP scan activity in a live terminal view. A failed scan preserves the last completed inventory. The ledger stores filesystem metadata and paths. It reads neither file contents nor model credentials.

## Run locally

Build with stable Rust and a native C compiler for bundled SQLite.

```sh
cargo install --path . --locked
filepnt --db ./filepnt.sqlite3 --root ./sample index
filepnt --db ./filepnt.sqlite3 --root ./sample files
filepnt --db ./filepnt.sqlite3 --root ./sample history
filepnt --db ./filepnt.sqlite3 --root ./sample view
```

Use an existing directory for `--root` and an existing parent directory for `--db`. Put the database outside the scanned root. Run another scan from a second terminal and watch its events appear in the viewer. Press **q** to leave the viewer.

## Ignore rules and sensitive files

Scans honor nested `.gitignore` rules and inherit rules from an enclosing Git checkout. Defaults skip directories such as `node_modules`, `.venv`, `target`, `.gradle`, `vendor`, and Python environments identified by `pyvenv.cfg`. These directory defaults still apply when a Git rule explicitly includes a path. Run `index` again to refresh an existing ledger. A path excluded since its last scan leaves the current inventory, and its previous observation remains in history.

Inventory marks known sensitive paths such as `.env`, `.env.local`, SSH keys, and credential configs when they are in scope. Sensitivity is inferred from the path. The index does not inspect arbitrary file contents for secrets.

For a specific dotenv file, including one ignored by Git, request the variable names explicitly:

```sh
filepnt --db ./filepnt.sqlite3 --root ./sample env-names .env.local
```

Names-only inspection accepts a root-relative UTF-8 dotenv file, skips values including quoted multiline values, and keeps names and values out of SQLite. It rejects unsupported assignment syntax without echoing it.

## OpenCode

In OpenCode v2, add a local MCP server with a command like this in `opencode.jsonc`. Use absolute paths specific to your machine.

```jsonc
{
  "mcp": {
    "servers": {
      "filepnt": {
        "type": "local",
        "protocol": "legacy",
        "command": [
          "/absolute/path/to/filepnt",
          "--db", "/absolute/path/to/filepnt.sqlite3",
          "--root", "/absolute/path/to/sample",
          "mcp"
        ]
      }
    }
  }
}
```

Filepnt exposes `index`, `list_files` and `list_events`. OpenCode can use those tools with any configured model provider. [OpenCode MCP configuration](https://opencode.ai/docs/mcp-servers/)

Append `"--allow-env-names"` after `"mcp"` in the command array if you want the agent to receive names from the `env_names` tool. The tool takes a root-relative `path`.

Organization and undo, content conversion and annotations, and scheduled jobs are planned.
