# Keep the ledger small

```powershell
filepnt prune ./sample --keep-days 90 --vacuum --yes
```

`prune` deletes events older than the given number of days for this inventory, keeping any event a newer scan, an unapplied plan or a scheduled job still refers to. The latest completed scan and everything after it are always kept, however old: nothing expires on its own, and the current snapshot is never removed. `--vacuum` returns the freed space to the operating system. Pruning cannot be undone, so it needs `--yes`; over MCP it needs `--allow-prune` and `confirm: true`.

`filepnt check ./sample` reports problems a person should look at: a failed database integrity check, moves left needing reconciliation, private profiles the registry location makes ineffective, and env files or converters that no longer exist. It exits 1 when it finds any. `filepnt tools` prints the same operation list as MCP `tools/list`; each MCP tool has a CLI command, and `index start` starts a background scan from the CLI.
