# Read and annotate

Use an ID from `file list` to request a page:

```sh
filepnt file read ./sample 1 --limit 4000
```

`--limit` counts characters (1 to 12000). Start somewhere else with `--offset N`; when there is more, the result gives `next_cursor`, which you pass back with `--cursor` to continue. MCP `read_file` takes the same `offset`, `cursor` and `limit`.

Built-in readers handle UTF-8 text, ZIP listings, DOCX, ODT, XLSX, PPTX, and EPUB. PDF text uses `pdftotext` and image OCR uses `tesseract`. Filepnt reads each file once per request and caches the extracted text of recent revisions, so paging through a PDF runs the converter once. Private files are never cached. Audio tags and EXIF camera metadata are available in inventory. `file read --image` can include a reduced JPEG from a JPEG or PNG after OCR succeeds and the extracted text passes the secret check. Unsupported, oversized, and unreadable files return a status and metadata. Local conversion uses bounded reads, output and time. Model and OS process isolation depend on the host.

For additional formats, supply `--adapters adapters.json` before the subcommand. Each lowercase extension maps to a trusted local executable and fixed arguments, for example `{"wav":{"executable":"/absolute/path/to/transcribe","args":["--stdin"]}}`. An adapter receives only the selected file bytes on stdin and emits UTF-8 on stdout. Its output has the same size, time and sensitive-content checks as built-in extracts.

Send JSON to `annotation set DIRECTORY FILE_ID` on stdin with `revision` from `file read`, a `model` label, and any of `summary`, `tags`, `sexual_content` and `private_info` (booleans). Fields you leave out keep their value for the same revision. Filepnt checks the revision before saving and rejects text that looks like a credential. When a file changes it stops returning the previous annotation as current. Each annotation carries a `version` that counts its changes for that revision; pass `--expect-version N` (`expect_version` over MCP) to have the edit refused if someone changed it since you read it. Data piped on stdin counts as a script (`cli:script`), which, like an agent, cannot replace a field you wrote by hand; at a terminal, give the JSON with `--file PATH` instead. `task submit` takes `--file PATH` too.

Annotations belong to the file, not to the folder you indexed it from: Filepnt keys them by the file's identity on disk, so the same summary and tags appear in every inventory that contains the file, and follow it when it is renamed or moved within its volume.
