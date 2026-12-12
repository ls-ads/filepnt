# Security model and known limits

Filepnt keeps a local inventory of a folder and serves it to agents over MCP. The person runs the command line. An agent gets only what the powers granted at `filepnt mcp` start allow, and only where the folder's entry in the per-user config allows the same power.

## Who counts as the person

The command line records its actor as `cli:terminal` when standard input or standard error is a terminal. Otherwise it records `cli:script`. A script is guarded like an agent:

- It cannot replace an annotation field the person wrote by hand.
- What it writes is not the person's.
- It does not label the person's hand-written tags.

A pseudo-terminal passes for a terminal. Anything that runs filepnt inside one counts as the person.

An annotation field with no recorded author was written before authors were kept. It counts as the person's until the person replaces it.

## Sensitive files

A file is sensitive when one of these applies:

- its name or path is marked, for example `.env` or `credentials.json`;
- a scan finds a secret in it;
- it is read and found to hold a secret.

A scan reads each file that a built-in reader handles and that is at most 4 MiB, so the flag exists before an agent sees the file. A file that changed since the scan and is found sensitive while read is flagged at once, for everyone. The agent gets the same answer as for a marked file.

Without `--allow-content`, an agent never sees why a file is sensitive.

Known limit: an agent that lists a file before and after it changes can see it become flagged. From that, it can infer that the new contents hold something secret-looking. The reason is still never shown.

Files larger than 4 MiB are not read by the scan. Neither are files that only an external converter can read (PDF, images). They are checked when read.

## What starting the MCP server writes

`filepnt mcp` changes nothing of the person's:

- it creates no inventory;
- it does not upgrade one made by an earlier filepnt;
- it does not move an old model registry into `config.ini`;
- it creates no annotation store inside a private folder.

Each of these is refused with the command the person should run. The server writes only its own bookkeeping and the results of the write tools it was granted.

## The test seam

The Cargo feature `test-trust` lets an environment variable stand in for the operating system's config folder, so the integration tests can grant allowances. It also lets an environment variable stand in for a terminal. The seam exists only in debug builds, and a release build with the feature does not compile.

Known limit: `cargo install --debug --features test-trust` still produces a binary that carries the seam. In that binary, an environment variable can grant folder allowances and make a script count as the person. Never install filepnt that way.
