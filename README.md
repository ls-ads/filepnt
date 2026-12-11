# Filepnt

Follow an agent's filesystem cleanup from your terminal. Filepnt is the Rust and SQLite half of the workflow. OpenCode owns the model session.

## Start with a directory

Build with stable Rust and a native C compiler for bundled SQLite.

```sh
cargo install --path . --locked
filepnt --db ./filepnt.sqlite3 --root ./sample index
filepnt --db ./filepnt.sqlite3 --root ./sample files
filepnt --db ./filepnt.sqlite3 --root ./sample view
```

Choose an existing root and put the database outside it. The viewer has Activity, Index and Plans views. Press **1**, **2** or **3** to switch views, use the arrow keys to inspect rows, and press **q** to exit. The CLI emits JSON for scripting.

## Organize and undo

```sh
filepnt --db ./filepnt.sqlite3 --root ./sample schemes
filepnt --db ./filepnt.sqlite3 --root ./sample plan --scheme photo-camera
filepnt --db ./filepnt.sqlite3 --root ./sample show-plan 1
filepnt --db ./filepnt.sqlite3 --root ./sample apply 1
filepnt --db ./filepnt.sqlite3 --root ./sample undo 1
```

Every plan starts with a fresh scan. Inspect the returned plan ID and conflicts before applying it. Undo creates its own preview and ID. The move ledger records source and destination paths and reconciles interrupted moves against file identity and a content digest. Moves require a same-volume, no-replace rename. Keep backups for recovering files deleted outside Filepnt.

`photo-camera` groups images by EXIF make/model, then year/month/day. `photo-date` changes that order. Use `--order year,month,day,make` to select and order the components. The document, audio, video, archive, and other presets have their own components. Missing fields use `_unknown`, with a filesystem modification date fallback when capture time is unavailable.

## Ignore rules and sensitive files

Scans honor nested `.gitignore` rules and inherit rules from an enclosing Git checkout. Defaults skip directories such as `node_modules`, `.venv`, `target`, `.gradle`, `vendor`, and Python environments identified by `pyvenv.cfg`. Rescan when changing ignore rules. The ledger retains past observations.

Known sensitive paths such as `.env` variants, private keys, and credential configs are flagged and kept out of content extraction and organization. Explicitly request only variable names, including for dotenv files ignored by Git:

```sh
filepnt --db ./filepnt.sqlite3 --root ./sample env-names .env.local
```

Names and values stay out of SQLite. When someone requests an ordinary file extract, Filepnt checks the entire available extract for common credential patterns before returning any page. A match flags the file and blocks the extract. This detection is heuristic.

## Read and annotate

Use an ID from `files` to request a page:

```sh
filepnt --db ./filepnt.sqlite3 --root ./sample read 1 --limit 4000
```

Built-in readers handle UTF-8 text, ZIP listings, DOCX, ODT, XLSX, PPTX, and EPUB. PDF text uses `pdftotext` when installed. Image OCR uses `tesseract` when installed. Audio tags and EXIF camera metadata are available in inventory. `read --image` can include a reduced JPEG from a JPEG or PNG after OCR succeeds and the extracted text passes the secret check. Unsupported, oversized, and unreadable files return a status and metadata. Local conversion uses bounded reads, output and time. Model and OS process isolation depend on the host.

For additional formats, supply `--adapters adapters.json` before the subcommand. Each lowercase extension maps to a trusted local executable and fixed arguments, for example `{"wav":{"executable":"/absolute/path/to/transcribe","args":["--stdin"]}}`. An adapter receives only the selected file bytes on stdin and emits UTF-8 on stdout. Its output has the same size, time and sensitive-content checks as built-in extracts.

Send JSON to `annotate FILE_ID` on stdin with `revision` from `read`, a `summary`, a `tags` array, `sexual_content` set to `unknown`, `present`, or `absent`, and a `model` label. Filepnt checks the revision before saving. When a file changes it stops returning the previous annotation as current.

## Schedule metadata snapshots

```sh
filepnt --db ./filepnt.sqlite3 --root ./sample install --minutes 60
filepnt --db ./filepnt.sqlite3 --root ./sample jobs
filepnt --db ./filepnt.sqlite3 --root ./sample uninstall JOB_ID
```

Use the installed executable at a stable path. Registration uses Windows Task Scheduler under the logged-in user, launchd in the current macOS GUI session, or a Linux systemd user timer. Each job compares metadata against its preceding successful job run, even when someone indexes the same root manually between runs. Scheduled jobs observe only. [Windows Task Scheduler](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/register-scheduledtask) · [launchd jobs](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html) · [systemd timers](https://www.freedesktop.org/software/systemd/man/latest/systemd.timer.html)

## OpenCode

Add a local MCP server in OpenCode v2. Use machine-specific absolute paths.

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

By default the agent can index, follow events, inspect files and jobs, and create organization and undo previews. Use `start_index` and `run_status` for longer scans. Add `--allow-content` after `mcp` for file extraction and annotation. With a vision-capable model, add `--allow-vision` for explicit image samples. OpenCode can forward extracts and attachments to the configured model provider. `--allow-apply`, `--allow-schedule`, and `--allow-env-names` separately enable those tools. [OpenCode MCP configuration](https://opencode.ai/docs/mcp-servers/)
