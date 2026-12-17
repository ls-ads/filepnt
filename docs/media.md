# Local media analysis

Index a fixture first and run the first analysis page from the CLI to
initialize the observation tables. Use a separate test folder while the
archive workflow is under development.

```powershell
filepnt index ./sample --recursive
filepnt --json file analyze ./sample --limit 20
```

Continue with `--cursor` and the returned `next_cursor`. The MCP operation
is `analyze_file`. It works on indexed stills and videos. Each page reports
file IDs and statuses. A private store that needs CLI initialization
returns `setup_required`. The operation does not move files.

## Live dashboard

Run `filepnt` from anywhere to see all indexed folders. Type `4gt` or start
with `filepnt --monitor` to see media queues, with running work first. Use
`[` and `]` to switch between queues. To stay on a single folder, open
`filepnt ./sample --monitor`. Opening the viewer starts no analysis. Use `j` and `k` to scroll, `Ctrl-l` to refresh,
`gt` to cycle views and `q` to leave the viewer. Quitting leaves the worker running.

The viewer checks for database changes once per idle second. Values advance
when a page commits. Average rate and ETA use cumulative page processing time.
The state is the last saved checkpoint. An interrupted worker may still show
RUNNING. GPU usage and cost are unavailable during local analysis.

**Saved estimates** open directly from the inventory SQLite database.
Filepnt saves aggregate counts and coverage separately from the queue after
each analysis page. Private fingerprints, device IDs and capture times stay
out of the checkpoint. `filepnt status ./sample` includes the same totals
under `media_queue.preview`. During catch-up, compare Observations with the
number processed above. A new scan, extractor change or queue rewind can
invalidate a checkpoint.

For a pass started with an older version, run
`filepnt file group ./sample --follow` in a separate terminal. This companion
builds the temporary matching index once from the root store and publishes
progress until the queue pauses, stops or finishes. The MCP equivalent is
`group_file` with `follow: true`. Both use the most recently saved grouping
timing or the defaults. Closing the viewer leaves the companion running.
Restarting the companion rebuilds its in-memory comparison index while the
previous totals remain visible. It never opens originals or saves memberships.

Before the first checkpoint, the viewer can show a temporary live preview.
Reads use batches of 16 with up to 128 entries per update. A busy store can
delay an update. The Monitor tab stays read-only.

In Index, `gg` and `G` jump to the first and last file. Type `:500` and press Enter, or use `500G`, to jump to row 500. Escape cancels the prompt. Scroll across the entire inventory with the mouse wheel, arrows or
`j` and `k`. Brackets and Page Up/Down move by 100 files. Press `/`, type
part of a filename or folder path and press Enter. Matching ignores case.
Use `kind:image`, `kind:video` or `id:42` for exact field matches. `n` and
`N` cycle forward and backward through matches. Submit an empty search to clear it.

Activity lists all retained file events in UTC, newest first. New media analysis events record
the individual file ID and outcome. A worker started on an older release
may only have checkpoint totals. Rows inferred from that queue's file order
share its checkpoint time and have unknown individual outcomes.

Nested private stores and missing observations are excluded. Counts can
change as new captures join earlier sessions. An edited or removed file
can leave stale evidence until reanalysis. The last saved grouping appears
when no preview is available. Run `file group` after analysis to revalidate
revisions across all stores and save memberships. Similarity is for review only.

## Queue and progress

```powershell
filepnt file analyze ./sample --queue step --workers 2 --limit 20
filepnt status ./sample
filepnt file analyze ./sample --queue run --workers 2 --limit 20
filepnt file group ./sample
```

Use one to four readers. SQLite commits follow file ID order. Each worker
can require hundreds of MB for a large photograph. The limit (1–500)
sets the page size. Step saves one page, while run continues in the
foreground. Request `--queue pause` or `--queue cancel` in another terminal.
An in-flight page can still write its cache. Run resumes from a pause.
Cancellation, a new scan or changed extractor settings start a new pass.
After an abrupt exit status may still say running. Repeat run to resume.
An OS lock prevents concurrent runners. Status includes counts, rate and
an estimated duration. Queue counts describe that pass even after a retry.

Use `filepnt file analyze ./sample --queue report` to count verification,
ExifTool and probe failures without starting or interrupting a pass.
Counts cover cached observations for the current extractor settings in
the root's own store. They exclude nested private stores and failures
before persistence. They can include stale revisions until refreshed.
A verification failure alone does not establish corruption.

### TIFF verification and selective retries

Local analysis decodes the first image in a supported `.tif` or `.tiff`
with the native decoder and applies orientation. Large TIFFs use a seekable
file handle. The decoded image is limited to 16,384 pixels per dimension
and a 192 MiB allocation budget per reader. Exact hashes and extracted
metadata remain available if verification fails.

Use the following commands when the analysis worker has exited or paused.

```powershell
filepnt file analyze ./sample --retry tiff --limit 40 --workers 2 --json
filepnt file analyze ./sample --retry failed --limit 40 --workers 2 --json
```

Choose `tiff` for failed TIFFs or `failed` for all failed media types.
Each call processes one page. Pass the returned `next_cursor` to
`--cursor` with the same selection until it is null. Continue even if a
page still has failures and the CLI returns exit code 1. The MCP call
`analyze_file` accepts the same `retry`, `cursor`, `workers` and `limit`
arguments. A retry never starts the queue or advances its cursor.
The media worker lock excludes concurrent retries. A saved failure or a
per-file failure event is required. Aggregate-only events cannot identify
a file. Items marked unavailable or skipped are outside this selection.

Activity and page results show a reason code for new failures. Search
Activity with `/tiff_` to find TIFF-specific errors. The report counts
verification failures by reason under `failure_reasons`. Older observations
without a cause appear as `unknown`. Converter output stays private.

| Code | Meaning |
| --- | --- |
| `tiff_limits` | The decoder reached a size or resource limit. |
| `tiff_unsupported` | The decoder does not support this TIFF variant. |
| `tiff_read`, `tiff_decode` | Reading or decoding the first TIFF image failed. |
| `image_decode`, `video_sample` | Image decoding or video frame sampling failed. |
| `prepare`, `file_io`, `revision_changed`, `storage`, `extraction` | A processing stage failed before Filepnt could save a usable observation. |

Use `--queue report` to check remaining cached failures. Successful retries
invalidate the saved preview because visual links may have changed. Run
`filepnt file group ./sample --follow` to refresh estimates or
`filepnt file group ./sample` to recompute groups after the last page.

Use `file list ./sample --fields kind,media` for normalized public
properties. Over MCP these require content access. Private properties
are visible only in the person's terminal viewer. ExifTool supplies
camera tags and previews. FFprobe supplies stream metadata.

Run `file group` (MCP `group_file`) after analysis to count duplicate
candidates, hard links and relationships separately per privacy boundary.
Refresh after changes. Inferred bursts require a known device, fractional
timestamps, a maximum two-second gap and a maximum thirty-second span.
Explicit bursts take precedence. Sessions use a thirty-minute gap from
the latest interval end, including recording durations. Floating timestamps
stay local to a known device. Known offsets compare in UTC.
Adjust timing with `--burst-gap-ms 2000 --burst-span-ms 30000 --session-gap-s 1800`.
The MCP fields are `burst_gap_ms`, `burst_span_ms` and `session_gap_s`.
Each rebuild uses defaults for omitted values and logs the effective timing.

Visual matches are review candidates. The index compares photographs with
photographs and videos with videos. Video overlap needs at least three
matching samples. Low-information frames, missing durations and limits on
large candidate buckets can leave matches undetected. Check
`similarity_index_capped` in the group result.

The cache uses file identity, size, modification time and extractor
configuration. It records a full BLAKE3 hash on a cache miss. An unchanged
stamp does not prove identical bytes. Revalidate content before any cleanup.
Matching sample fingerprints alone cannot establish duplicate content.

Optional registered converters are `ffprobe`, `ffmpeg` and `exiftool`.
Register only trusted converters with `filepnt config set NAME --path PATH`
in a terminal. They receive media on standard input. Some formats require
seeking and may fail. Video samples include at most twelve frames about
ten seconds apart starting at the first frame.
Sampling cannot verify the integrity of a whole recording.

## Still-image inference

```powershell
filepnt config set photos-private --endpoint http://127.0.0.1:8004/v1 --model qwen4-35b-a3b --modelpnt-key --private
filepnt file annotate ./sample --recursive --photos --model photos-private --pending --limit 5
```

Use a registered vision-capable profile. Private media requires a private
profile. The optional Modelpnt key source reads only its endpoint token
from the OS credential store. It requires typed private enrollment. Revoking
the private grant clears this key source.

JPEG, PNG and supported TIFF images use the native decoder. Registered
converters can handle selected RAW previews, HEIF, AVIF and WebP.
Filepnt applies orientation and encodes a new JPEG bounded to 1280 pixels
on the long side. Other encodings can return `unavailable`. Videos are
excluded. The remote GPU host receives the prepared pixels through the tunnel.
Pending runs distinguish image tasks from text tasks and can reuse validated
responses for byte-identical copies in one private store. Keys include the
original and prepared image digests, requested model, profile, endpoint
and prompt. Run without `--pending` to refresh after changing a checkpoint
behind the same model ID.

Use `--concurrency 1` for a baseline. With a small fixed sample, compare
2, 4 and 8 concurrent requests before increasing to the limit of 16.
Set the MCP field `concurrency` for the same behavior. Token budgets require
serial execution. Measure completed unique images per second and failures
at the same resolution and prompt. Include startup and storage costs in
the price per thousand successful images. Avoid timing cached responses.
