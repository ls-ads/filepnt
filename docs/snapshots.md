# Schedule metadata snapshots

```sh
filepnt job add ./sample --minutes 60
filepnt job list ./sample
filepnt job remove ./sample JOB_ID
```

Use the installed executable at a stable path. Registration uses Windows Task Scheduler under the logged-in user, launchd in the current macOS GUI session, or a Linux systemd user timer. Each job compares metadata against its preceding successful job run, even when someone indexes the same root manually between runs. Scheduled jobs observe only; each run reports net additions, modifications, moves and removals since its previous run, worked out from the ledger. Metadata misses content rewritten in place at the same size and time; `--quick-hash` on `job add` or `index` (`quick_hash` over MCP) also compares a hash of each such file's first and last 64 KiB, and the first run with it records the baseline. Sensitive and private files are never hashed, and no answer shows the hash. [Windows Task Scheduler](https://learn.microsoft.com/en-us/powershell/module/scheduledtasks/register-scheduledtask) · [launchd jobs](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html) · [systemd timers](https://www.freedesktop.org/software/systemd/man/latest/systemd.timer.html)
