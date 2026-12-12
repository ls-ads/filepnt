# Changelog

## Unreleased

### Upgrading

- Run `filepnt index` once in each folder you already have before an MCP client uses it. This version adds tables to the inventory. `filepnt mcp` does not upgrade an inventory itself: until the person indexes, it starts and answers every call with "run `filepnt index` first".

### Changed

- The command line records `cli:terminal` only when stdin is a terminal. Anything else, including data piped on stdin, is `cli:script`, which is guarded like an agent. `annotation set` and `task submit` take `--file PATH` so the person can give their JSON without a pipe.
- `file summarize`, `file tag`, `file classify` and `file annotate` with a registered model take `--plan`, which lists the hand-written fields a run would replace and changes nothing. At a terminal such a run asks first, unless `--yes`. The replaced text is kept in the annotation's history.
- A hand-written tag shows only a label the person's own standardization run assigned. Every standardization result reports `hand_written_tags_kept`.
- Indexing looks for secrets in files the built-in readers handle (up to 4 MiB), so they are flagged before an agent sees them.
- Without `--allow-content`, an agent may not plan, apply or reverse a plan built from embedded tags, and sees no paths from one.
- `filepnt mcp` creates no database, data folder or private store, and migrates nothing.
- The viewer shows when an annotation is stale, and its history.
- `SECURITY.md` states the known limits.
