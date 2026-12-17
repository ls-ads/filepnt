# filepnt

A file adapter for people and MCP agents. Search folders, track changes and plan reversible moves together.

**Built for humans and agents.** Watch the file ledger update as an agent works. Mark private folders off limits and review planned moves. The goal is any agent working with any file type.

**Open by default.** Agents can run registered models with confirmation. Use `--deny-spend` to refuse those calls. In the terminal viewer, press **P** to pause new MCP model requests across this data profile and **U** to permit new runs. In-flight calls can finish. Set an optional daily token budget across profiles to limit new requests.

**One Rust stack.** We aim to reach every operating system and architecture, including the web through WebAssembly. See the [release assets](https://github.com/ls-ads/filepnt/releases) for current builds.

**First run** · [Review a folder before reorganizing it](first-run.md)

[Installation](install.md) · [Releases](https://github.com/ls-ads/filepnt/releases) · [Changes](../CHANGELOG.md)

## Daily MCP token budget

Create `daily-budget.json` containing `{"tokens":50000}` in the operating system’s Filepnt configuration folder. Use `~/.config/filepnt` on Linux, `~/Library/Application Support/filepnt` on macOS or the `filepnt` folder in Windows Roaming AppData. Set the value to zero to block model completions. Remove the file to disable the daily check. Changing `FILEPNT_HOME` leaves this setting and the shared counter in place.

Registered MCP annotations and tag standardization share the allowance across processes and folders for one OS user on this machine. Before a request, Filepnt reserves one token per serialized request byte plus the requested output limit. If the reservation cannot fit, the model receives no completion request. A positive `usage.total_tokens` replaces the reservation. Uncertain calls, including missing usage or interrupted requests, keep the reservation. The ledger in the OS data folder (`daily-usage.sqlite3`) stores only UTC dates and totals. A new UTC day starts a fresh allowance.

This guards admission. Provider tokenization, hidden tokens and prices vary, and a dispatched call can exceed the estimate. Use a provider limit to control actual charges. CLI runs and work performed by the calling agent are outside this allowance. Folder `--budget-tokens` remains a separate per-run threshold checked between requests.

## Browser terminal

[Open the Filepnt terminal](https://datapnt.com/playground/filepnt/) to inspect an imported file list. The Rust WebAssembly viewer shows the Index, Activity and Plans from a snapshot. It flags names such as `.env` using Filepnt’s path rules. A name check cannot detect secrets in a file or infer a private folder marker.

Choose a small folder with a few documents and images. The picker supplies the selected file list to the viewer. Try a folder with a file named cover.png for the search example.

Use `2gt` for Index, `j` and `k` to move, or type `:2` and press Enter to jump to the second row. Search with `/cover` and Enter. Press Tab to focus details, `gt` to change views or `?` for help. When activity is absent, the viewer labels the imported rows as browser imports. Ctrl-L redraws the snapshot.

The browser viewer cannot scan arbitrary paths, move files, dispatch models or supervise desktop jobs. Use the installed viewer for the live Monitor and the P and U model controls.

## Guides

- [Local media analysis](media.md)

- [ignore and sensitive](ignore-and-sensitive.md)
- [install](install.md)
- [ledger](ledger.md)
- [mcp](mcp.md)
- [model profiles](model-profiles.md)
- [organize](organize.md)
- [private folders](private-folders.md)
- [read and annotate](read-and-annotate.md)
- [snapshots](snapshots.md)
- [usage](usage.md)
