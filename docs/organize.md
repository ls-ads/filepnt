# Organize and revert

```sh
filepnt scheme list
filepnt organization plan ./sample --scheme photo-camera
filepnt plan show ./sample 1
filepnt plan apply ./sample 1
filepnt plan revert ./sample 1
```

Every plan starts with a fresh scan. Inspect the returned plan ID and conflicts before applying it. `plan revert` only plans the reversal: it creates a new plan with its own ID, and nothing moves until you `plan apply` that plan. The move ledger records source and destination paths and reconciles interrupted moves against file identity, size and modification time, so planning never reads file contents. Moves require a same-volume, no-replace rename. Keep backups for recovering files deleted outside Filepnt.

`photo-camera` groups images by EXIF make/model, then year/month/day. `photo-date` changes that order. Use `--order year,month,day,make` to select and order the components. The document, audio, video, archive, and other presets have their own components. Missing fields use `_unknown`, with a filesystem modification date fallback when capture time is unavailable.
