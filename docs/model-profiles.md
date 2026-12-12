# Model profiles

A model profile points Filepnt at an OpenAI-compatible chat completions endpoint on loopback, such as a local inference server or an SSH tunnel to a hosted one. Register one before the first model call:

```powershell
filepnt config set local --endpoint http://127.0.0.1:8000/v1 --model MODEL_ID --key-env MODEL_API_KEY
filepnt model list
```

`--endpoint` must be plain HTTP on `127.0.0.1` or `[::1]` with an explicit port, so document excerpts never leave the machine through Filepnt directly. Filepnt checks that the endpoint lists the `--model` ID under `/models`. `--key-env` names the variable that holds the key, if the endpoint needs one. Add `--env-file PATH` to read that variable from a local dotenv file instead of the environment. Keys are never stored in the configuration.

Profiles are stored in the per-user `config.ini`, outside any repository. `config set NAME` creates the profile when the name is new (`--endpoint` and `--model` are then required; on a terminal with no flags it asks for them) and otherwise changes only the options you pass, for example `filepnt config set local --model OTHER_MODEL`. `config list`, `config show NAME`, `config remove NAME` and `config check` read, drop and check profiles, and `config edit` opens the file in `$VISUAL` or `$EDITOR`, validating it before it is saved. The file says where a key is read from, never the key: a value that looks like a key or carries credentials is refused. The older `config --model NAME` form is refused with the new one. Add `--private` to let a profile process documents in private folders; Filepnt then asks you to type the profile name in your terminal, so an agent without a terminal cannot grant itself that access. Changing the endpoint, model ID or key source of a private profile asks again. `filepnt config set local --public` revokes private access. Predefined tasks and tag standardization require an explicit `--model NAME`, and Filepnt sends a model only those predefined prompts. It has no command that forwards an arbitrary prompt.

## Predefined document tasks

Use `file summarize FILE`, `file tag FILE`, or `file classify FILE` for one file, or `file annotate` to run them over a folder:

```powershell
filepnt file summarize "./sample/report.txt" --model caller
filepnt file tag "./sample/report.txt" --model local
filepnt file annotate ./sample --model local --pending
filepnt file annotate ./sample --model local --tasks summarize,tag --recursive --limit 100
```

A run with a registered model over a field you wrote by hand keeps your text as history; at a terminal it lists those fields and asks first, unless you pass `--yes`, and `--plan` lists them without running. A single-file task uses the file's parent directory as the inventory root; you can also give the task a directory and a file ID, as in `filepnt file summarize ./sample 1 --model local`. Each task has a fixed prompt, a bounded text excerpt, and a JSON output schema.

`file annotate` refreshes the index once, connects to the model once, and asks for all selected tasks (by default `summarize,tag,classify`) in a single request per file. `--pending` skips files whose annotation is current and already has every selected field. It processes up to `--limit` files (default 20, at most 500) and returns `next_after`; pass that as `--cursor` to continue (MCP calls it `next_cursor`). Add `--budget-tokens N` to stop before the next file once the model has used N tokens, as the endpoint reports them; the result gives `tokens_used` and `budget_reached`, and the cursor continues where it stopped. Filepnt cannot price a private endpoint, so the token budget and `--limit` are its bounds; spending on the endpoint itself is governed where it runs. `tag standardize` takes the same flag between batches. Each result reports its own status, so one unreadable file does not stop the batch. Private files are processed only by a private profile; otherwise they report `requires_private_model`.

Tasks refresh the index for the selected folder first. The refresh scans the top level by default and preserves previously indexed subfolder entries. Add `--recursive` to include subfolders, or `--skip-indexing` to use the existing index.

For unmarked folders, `--model caller` prepares the prompt, context, schema, and revision for the calling harness. `file annotate --model caller` returns the shared task name, prompt and schema once, with one excerpt per file. Pass a result to `task submit FILE --task TASK` as JSON on stdin, where `TASK` is the task, or the comma-separated tasks prepared together, using the same file path or the same directory and file ID. For example, a summary submission takes the form `{"revision":"<revision from the prepared task>","model":"<calling model>","result":{"summary":"The summary."}}`. Tags use `{"tags":["topic"]}`. Classification uses two booleans, for example `{"sexual_content":false,"private_info":true}`; a combined result has all of those fields. The private-information flag covers sensitive personal information such as medical or financial records, Social Security numbers, and card numbers. Both flags describe evidence in the excerpt. A false flag on a partial excerpt says nothing about the remainder of the file. These flags are inventory metadata. Mark a folder private to control which models receive excerpts. Filepnt validates the output and merges the task's fields into the annotation for that exact file revision.

Over MCP, task tools with a registered model need `--allow-annotate`, and caller mode (`model: "caller"` and `submit_task`) needs `--allow-content`, because it hands the agent file excerpts. A task tool requires a `model` name, and accepts optional `recursive` and `skip_indexing` booleans. `submit_task` takes `task` (one task, the comma-separated tasks prepared together, or `standardize_tags`), a `file_id` for file tasks, and `revision`, `model` and `result` as the CLI reads them from stdin.

The tasks are fixed: `summarize`, `tag`, `classify` and `standardize_tags`. `filepnt task list` (`list_tasks`) names them, and `filepnt task show NAME` (`show_task`) prints a task's prompt and output schema; file tasks may be combined with commas, as Filepnt sends them in one prompt. Each annotation and each tag mapping records the model the endpoint or caller reported, the profile that ran it (or `caller`), and the actor.

Selecting a registered profile runs the task against its endpoint and stores the result directly. For a file in a private folder, Filepnt returns only status and file ID.

## Standardize tags across an inventory

`file tag` generates freeform labels for each file, so new documents can introduce new labels. After tagging, run `tag standardize` for the inventory root to map them onto a shared vocabulary:

```powershell
filepnt tag standardize ./sample --model local
```

The vocabulary maps each freeform tag to a standardized label. Each run sends only tags that have no label yet, in batches, together with the labels already in use so the model can reuse them. Annotations keep their original `tags`; listings and search add `standardized_tags` from the vocabulary. A new tag shows no label until the next run.

For `--model caller`, Filepnt prepares one batch: `context.tags` to label and `context.labels` already in use. Submit `{"revision":"<prepared revision>","model":"<calling model>","result":{"mapping":{"invoice":"billing","invoices":"billing"}}}` to `filepnt task submit ./sample --task standardize_tags`, with a label for every tag in the batch, and repeat while `remaining` is above zero. MCP exposes the same workflow through `standardize_tags` and `submit_task` with `task: "standardize_tags"` and no `file_id`.

Tags of files in private folders are labeled only by a private profile. Their labels live in the private folder's own vocabulary and never appear in output. The caller workflow skips them and reports `private_tags_skipped`.
