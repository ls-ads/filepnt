# Review a folder before reorganizing it

Start with a scratch directory containing a few copies of files you recognize. Keep the originals elsewhere. The aim is to compare a proposed layout with the one you actually have.

## Inventory the sample

```sh
filepnt index ./sample --recursive
filepnt status ./sample
filepnt file list ./sample --fields path,kind,annotation_status,summary
```

Compare the list with the files you copied. If something is missing, review [ignore rules](ignore-and-sensitive.md) and [private folders](private-folders.md) before widening access. A missing summary does not mean the file is empty.

## Preview a change

For a sample with camera photos, ask for a plan.

```sh
filepnt organization plan ./sample --scheme photo-camera
filepnt plan show ./sample 1
```

Replace `1` with the plan ID printed by the first command. Check the source, destination and collisions for each move. Stop here if the grouping is wrong. Generating a plan leaves the original paths in place.

## Make the review repeatable

Record the plan ID and why you accepted or rejected the proposed layout. Read [organization](organize.md) before applying a move and [the ledger](ledger.md) before moving the inventory itself. For automated review, read the [MCP access rules](mcp.md).
