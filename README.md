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

Organization and undo, content conversion and annotations, and scheduled jobs are planned.
