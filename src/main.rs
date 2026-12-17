// The test seam lets an environment variable confer trust; a release build
// must never carry it (CORE-003).
#[cfg(all(feature = "test-trust", not(debug_assertions)))]
compile_error!("test-trust is a test seam and cannot be built in release; build without it");

mod annotations;
mod capture;
mod config;
mod content;
mod folders;
mod fs_scope;
mod groups;
mod inventory;
mod jobs;
mod limits;
mod mcp;
mod media;
mod media_queue;
mod model_client;
mod models;
mod operations;
mod organize;
mod paging;
mod policy;
mod progress;
mod properties;
mod similarity;
mod standardize;
mod supervision;
mod tasks;
mod text;
mod tui;

use std::{
    env, fs,
    io::{IsTerminal, Read},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, error::ErrorKind};

/// `filepnt --version`: the version, the commit and its date.
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("FILEPNT_COMMIT"),
    " ",
    env!("FILEPNT_COMMIT_DATE"),
    ")"
);

#[derive(Parser)]
#[command(
    about = "Inventory files and follow their history",
    version = VERSION,
    override_usage = "filepnt [OPTIONS] [DIRECTORY]\n       filepnt [OPTIONS] COMMAND [ARGS]",
    after_help = "Run `filepnt` for all indexed folders or `filepnt DIRECTORY` for one. Add --monitor for live job progress."
)]
struct Args {
    /// Override the per-user SQLite database with a path outside the inventory root.
    #[arg(long, global = true)]
    db: Option<PathBuf>,
    /// Directory this process is scoped to, for scripts and installed jobs.
    #[arg(long, global = true, hide = true)]
    root: Option<PathBuf>,
    /// Local JSON configuration for optional converters.
    #[arg(long, global = true)]
    adapters: Option<PathBuf>,
    /// Print the result as JSON, in the schema the MCP tool returns.
    #[arg(long, global = true)]
    json: bool,
    /// Why: recorded with every event a writing command records.
    #[arg(long, global = true, value_name = "TEXT")]
    message: Option<String>,
    /// Folder for the interactive viewer (defaults to all indexed folders).
    #[arg(value_name = "DIRECTORY")]
    directory: Option<PathBuf>,
    /// Open Monitor to watch running jobs in the interactive viewer.
    #[arg(long, alias = "media")]
    monitor: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

/// The folder a command works on.
#[derive(clap::Args, Clone)]
struct Target {
    /// Folder to work on.
    #[arg(value_name = "DIRECTORY")]
    directory: Option<PathBuf>,
}

/// Powers an MCP server is started with (convention 8).
#[derive(clap::Args, Clone, Copy)]
struct Powers {
    /// Enable the tool that returns dotenv variable names.
    #[arg(long)]
    allow_env_names: bool,
    /// Let the agent receive and submit file content: extracts, caller-mode tasks, and summaries, tags and flags.
    #[arg(long)]
    allow_content: bool,
    /// On by default: a registered model annotates files and standardizes tags. Accepted, changes nothing.
    #[arg(long, hide = true)]
    allow_annotate: bool,
    /// On by default: deleting old ledger history. Accepted, changes nothing.
    #[arg(long, hide = true)]
    allow_prune: bool,
    /// Allow explicit JPEG samples in MCP content results.
    #[arg(long, requires = "allow_content")]
    allow_vision: bool,
    /// On by default: applying reviewed move plans. Accepted, changes nothing.
    #[arg(long, hide = true)]
    allow_apply: bool,
    /// On by default: adding and removing scheduled jobs. Accepted, changes nothing.
    #[arg(long, hide = true)]
    allow_schedule: bool,
    /// Turn off model runs, which may cost money (on by default; each run still takes confirm: true).
    #[arg(long, alias = "deny-annotate")]
    deny_spend: bool,
    /// Turn off applying move plans (on by default).
    #[arg(long, conflicts_with = "allow_apply")]
    deny_apply: bool,
    /// Turn off pruning ledger history (on by default; each call still takes confirm: true).
    #[arg(long, conflicts_with = "allow_prune")]
    deny_prune: bool,
    /// Turn off adding and removing scheduled jobs (on by default).
    #[arg(long, conflicts_with = "allow_schedule")]
    deny_schedule: bool,
}

impl Powers {
    fn flags(&self) -> Vec<&'static str> {
        [
            (self.allow_env_names, "--allow-env-names"),
            (self.allow_content, "--allow-content"),
            (self.allow_annotate, "--allow-annotate"),
            (self.allow_prune, "--allow-prune"),
            (self.allow_vision, "--allow-vision"),
            (self.allow_apply, "--allow-apply"),
            (self.allow_schedule, "--allow-schedule"),
            (self.deny_spend, "--deny-spend"),
            (self.deny_apply, "--deny-apply"),
            (self.deny_prune, "--deny-prune"),
            (self.deny_schedule, "--deny-schedule"),
        ]
        .into_iter()
        .filter_map(|(granted, flag)| granted.then_some(flag))
        .collect()
    }

    /// The powers given that need the person's allowance for a folder:
    /// the rest are on by default (A20).
    fn granted(&self) -> Vec<&'static str> {
        self.flags()
            .into_iter()
            .filter_map(|flag| flag.strip_prefix("--allow-"))
            .filter(|power| ["content", "env-names", "vision"].contains(power))
            .collect()
    }
}

#[derive(Subcommand)]
enum Command {
    /// List registered model profiles.
    #[command(name = "internal-models")]
    Models,
    /// Per-user setup: model profiles, converters, and the folders agents' powers may act on.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Mark a folder private or public.
    Folder {
        #[command(subcommand)]
        action: FolderAction,
    },
    /// Summarize this inventory: files, annotation status, last scan, jobs and models.
    Status {
        #[command(flatten)]
        target: Target,
    },
    /// Find files by tag, label, kind, status, date or text.
    Search {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        filters: inventory::SearchFilters,
    },
    /// Delete ledger events older than a number of days (needs --yes: it cannot be undone).
    Prune {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        keep_days: u32,
        /// Reclaim disk space afterwards.
        #[arg(long)]
        vacuum: bool,
        /// Confirm deleting history, which cannot be undone.
        #[arg(long)]
        yes: bool,
    },
    /// Report problems: database integrity, moves needing reconciliation, and model setup. Exits 1 on findings.
    Check {
        #[command(flatten)]
        target: Target,
    },
    /// List every operation as MCP tools/list does, and the model tasks.
    Tools,
    /// Start a background scan and return its run ID for `run show`.
    #[command(name = "internal-start-index")]
    StartIndex {
        #[command(flatten)]
        target: Target,
        /// Include subfolders in the snapshot.
        #[arg(long)]
        recursive: bool,
    },
    /// Run predefined tasks over many files with one index refresh and model connection.
    #[command(name = "internal-annotate")]
    Annotate {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        batch: tasks::BatchOptions,
        #[command(flatten)]
        ask: tasks::Ask,
    },
    /// Record a metadata snapshot of the directory's top level and its changes.
    Index {
        #[command(flatten)]
        target: Target,
        /// Include subfolders in the snapshot.
        #[arg(long)]
        recursive: bool,
        /// Where a file's size and times are unchanged, compare a quick hash
        /// of its start and end to see content changed in place.
        #[arg(long)]
        quick_hash: bool,
    },
    #[command(hide = true)]
    RunIndex {
        #[command(flatten)]
        target: Target,
        run_id: i64,
    },
    /// Show the status of an inventory run.
    #[command(name = "internal-run-status")]
    RunStatus {
        #[command(flatten)]
        target: Target,
        run_id: i64,
    },
    /// Rebuild capture sessions and bursts and count duplicate candidates.
    #[command(name = "internal-group")]
    Group {
        /// Publish preliminary counts for the active pass until it stops. No memberships are changed.
        #[arg(long, conflicts_with_all=["burst_gap_ms","burst_span_ms","session_gap_s"])]
        follow: bool,
        #[command(flatten)]
        timing: groups::Timing,
        #[command(flatten)]
        target: Target,
    },
    /// Hash indexed photographs and videos and cache local media observations.
    #[command(name = "internal-analyze")]
    Analyze {
        /// Parallel media readers (1 to 4). Database writes remain serial.
        #[arg(long, default_value_t = 1)]
        workers: u32,
        /// Retry only failed items (all formats or TIFF only) while the media worker is idle.
        #[arg(long,value_parser=["failed","tiff"],conflicts_with="queue")]
        retry: Option<String>,
        /// Run, step, pause, cancel or report cached verification counts.
        #[arg(long,value_parser=["step","run","pause","cancel","report"],conflicts_with="cursor")]
        queue: Option<String>,
        #[command(flatten)]
        target: Target,
        #[arg(long = "cursor", id = "cursor", default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// List the latest successful inventory.
    #[command(name = "internal-files")]
    Files {
        #[command(flatten)]
        target: Target,
        /// Continue from a previous next_cursor.
        #[arg(long = "cursor", id = "cursor", default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = 50)]
        limit: u32,
        /// Comma-separated fields to return besides file_id, e.g. path,kind,summary,tags.
        #[arg(long, value_delimiter = ',')]
        fields: Option<Vec<String>>,
    },
    /// Read recent events.
    #[command(name = "internal-history")]
    History {
        #[command(flatten)]
        target: Target,
        /// Continue from a previous next_cursor.
        #[arg(long = "cursor", id = "cursor", default_value_t = 0)]
        after: i64,
        /// Number of events to list (1 to 100).
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Inspect variable names in an explicitly selected root-relative .env file.
    EnvNames {
        #[command(flatten)]
        target: Target,
        /// Root-relative path of the .env file.
        path: PathBuf,
    },
    /// List organization presets and their components.
    #[command(name = "internal-schemes")]
    Schemes,
    /// List recent organization and revert plans.
    #[command(name = "internal-plans")]
    Plans {
        #[command(flatten)]
        target: Target,
        /// Continue from a previous next_cursor.
        #[arg(long = "cursor", id = "cursor", default_value_t = 0)]
        after: i64,
        /// Number of plans to list (1 to 100).
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Index the root and preview organization.
    #[command(name = "internal-plan")]
    Plan {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        scheme: String,
        #[arg(long)]
        order: Option<String>,
    },
    /// Inspect a saved plan.
    #[command(name = "internal-show-plan")]
    ShowPlan {
        #[command(flatten)]
        target: Target,
        plan_id: i64,
        /// Continue from a previous next_cursor.
        #[arg(long = "cursor", id = "cursor", default_value_t = 0)]
        after: i64,
        /// Number of moves to show (1 to 100).
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Apply the ready items of a reviewed plan.
    #[command(name = "internal-apply")]
    Apply {
        #[command(flatten)]
        target: Target,
        plan_id: i64,
    },
    /// Plan the reversal of an applied plan as a new plan. Nothing moves until `plan apply`.
    #[command(name = "internal-undo")]
    Undo {
        #[command(flatten)]
        target: Target,
        plan_id: i64,
    },
    /// Read a bounded text page from an indexed file.
    #[command(name = "internal-read")]
    Read {
        #[command(flatten)]
        target: Target,
        file_id: i64,
        /// Start at this character.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Continue from a previous next_cursor.
        #[arg(long = "cursor", id = "cursor", conflicts_with = "offset")]
        after: Option<usize>,
        /// Characters to return (1 to 12000).
        #[arg(long, default_value_t = 4000)]
        limit: usize,
        /// Include a reduced JPEG after local OCR and secret checks.
        #[arg(long)]
        image: bool,
    },
    /// Save annotations by hand.
    Annotation {
        #[command(subcommand)]
        action: AnnotationAction,
    },
    /// Prepare a document summary task or run it with a configured model. `file summarize FILE` works without a directory.
    #[command(name = "internal-summarize")]
    Summarize {
        #[command(flatten)]
        file: FileArgs,
        #[command(flatten)]
        options: tasks::Options,
        #[command(flatten)]
        ask: tasks::Ask,
    },
    /// Prepare a document tagging task or run it with a configured model. `file tag FILE` works without a directory.
    #[command(name = "internal-tag")]
    Tag {
        #[command(flatten)]
        file: FileArgs,
        #[command(flatten)]
        options: tasks::Options,
        #[command(flatten)]
        ask: tasks::Ask,
    },
    /// Prepare a document content classification or run it with a configured model. `file classify FILE` works without a directory.
    #[command(name = "internal-classify")]
    Classify {
        #[command(flatten)]
        file: FileArgs,
        #[command(flatten)]
        options: tasks::Options,
        #[command(flatten)]
        ask: tasks::Ask,
    },
    /// Save a prepared task's result supplied as JSON on stdin.
    #[command(name = "internal-save-task")]
    SaveTask {
        #[command(flatten)]
        file: FileArgs,
        /// The prepared task: summarize, tag or classify, the comma-separated
        /// combination prepared together, or standardize_tags (then give
        /// only the folder).
        #[arg(long)]
        task: String,
        /// Read the JSON from this file instead of stdin. Data piped on stdin
        /// counts as a script, so the person at a terminal uses this.
        #[arg(long = "file", value_name = "PATH")]
        input: Option<PathBuf>,
    },
    /// List the model tasks filepnt can run or prepare.
    #[command(name = "internal-task-list")]
    TaskList,
    /// Show a task's prompt and output schema.
    #[command(name = "internal-task-show")]
    TaskShow {
        /// A task from `filepnt task list`, or file tasks joined by commas.
        task: String,
    },
    /// Group existing freeform tags and apply standardized labels within the inventory.
    #[command(name = "internal-standardize-tags")]
    StandardizeTags {
        #[command(flatten)]
        target: Target,
        /// Registered model, or caller to prepare the mapping task.
        #[arg(long)]
        model: String,
        /// Stop between batches once a registered model has used this many tokens.
        #[arg(long)]
        budget_tokens: Option<u64>,
    },
    /// Manage scheduled metadata-only scans.
    Job {
        #[command(subcommand)]
        action: JobAction,
    },
    /// Register filepnt's MCP server with a client, once per machine; --print shows the line instead.
    #[command(
        after_help = "It runs the `claude mcp add` line and nothing else: it sets no allowance and asks for\nnothing. With --allow-content, --allow-vision or --allow-env-names it also prints the\nallowance line you run at a terminal for each folder. --print shows both lines and\nchanges nothing.\n\nExamples:\n  filepnt install mcp-claude-code   # once per machine\n  filepnt install mcp-claude-code --allow-content\n  filepnt install mcp-claude-code --print"
    )]
    Install {
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(INSTALL_TARGETS))]
        client: String,
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        powers: Powers,
        /// Show the registration and the allowance line; change nothing.
        #[arg(long)]
        print: bool,
        /// Replace a different filepnt registration at that scope.
        #[arg(long)]
        replace: bool,
        /// `user` (default without a folder): every session, on the indexed folder it is in. `project` (default with a folder): this folder's sessions, pinned.
        #[arg(long, value_parser = ["user", "project"])]
        scope: Option<String>,
    },
    /// Execute an installed job (kept for jobs installed before `job run`).
    #[command(hide = true)]
    RunJob { job_id: String },
    /// Serve inventory tools over local MCP stdio.
    Mcp {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        powers: Powers,
    },
}

const INSTALL_TARGETS: &[&str] = &["mcp-claude-code", "mcp-opencode"];

/// A file given by path alone, or by ID within a directory.
#[derive(clap::Args)]
struct FileArgs {
    /// Folder holding the file; omit it to give a file path instead.
    #[arg(value_name = "DIRECTORY")]
    directory: Option<PathBuf>,
    /// File ID within the directory, or a file path when no directory is given.
    #[arg(value_name = "FILE_ID")]
    file_id: Option<PathBuf>,
}

// Parsed once per run, so the size of its largest variant costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum ConfigAction {
    /// Show where the configuration and data live, and whether the configuration is trusted.
    Path,
    /// List model profiles, converters and folder allowances.
    List,
    /// Show one model profile, converter or folder allowance.
    Show { name: String },
    /// Create or change a model profile, converter or folder allowance; grants ask you to type its name.
    #[command(
        after_help = "Examples:\n  filepnt config set local --endpoint http://127.0.0.1:8000/v1 --model MODEL_ID --key-env MODEL_API_KEY\n  filepnt config set pdftotext --path /usr/bin/pdftotext\n  filepnt config set ~/Documents --allow content\n  filepnt config set ~/Documents --deny apply --budget-tokens 50000"
    )]
    Set {
        /// Profile name, converter name (pdftotext, tesseract, ffmpeg, ffprobe or exiftool), or folder.
        name: String,
        /// Base URL of the chat completions API, e.g. http://127.0.0.1:8000/v1.
        #[arg(long, conflicts_with_all = ["path", "allow"])]
        endpoint: Option<String>,
        /// Model ID the endpoint lists under /models.
        #[arg(long, conflicts_with_all = ["path", "allow"])]
        model: Option<String>,
        /// Name of the variable that holds the endpoint's API key, if it needs one.
        #[arg(long, conflicts_with_all = ["path", "allow"])]
        key_env: Option<String>,
        /// Use Modelpnt's endpoint token in the OS credential store (private profiles only).
        #[arg(long,conflicts_with_all=["key_env","env_file","public","allow","deny","budget_tokens","path"])]
        modelpnt_key: bool,
        /// Read the API key variable from this local dotenv file instead of the environment.
        #[arg(long, conflicts_with_all = ["path", "allow"])]
        env_file: Option<PathBuf>,
        /// Allow this model to process private documents.
        #[arg(long, conflicts_with_all = ["public", "path", "allow"])]
        private: bool,
        /// Stop this model from processing private documents.
        #[arg(long, conflicts_with_all = ["path", "allow"])]
        public: bool,
        /// Absolute path to the converter executable.
        #[arg(long, conflicts_with = "allow")]
        path: Option<PathBuf>,
        /// Powers agents may use on this folder when granted them at launch: content, env-names, vision, or none.
        #[arg(long, value_delimiter = ',')]
        allow: Option<Vec<String>>,
        /// Powers on by default to turn off for agents on this folder: spend, apply, prune, schedule, or none.
        #[arg(long, value_delimiter = ',', conflicts_with_all = ["endpoint", "model", "key_env", "env_file", "private", "public", "path"])]
        deny: Option<Vec<String>>,
        /// The most tokens one agent's model run may use on this folder, a ceiling no agent can raise; none removes it.
        #[arg(long, conflicts_with_all = ["endpoint", "model", "key_env", "env_file", "private", "public", "path"])]
        budget_tokens: Option<String>,
    },
    /// Remove a model profile, converter or folder allowance.
    Remove {
        name: String,
        /// Remove without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Report configuration problems; exits 1 on findings.
    Check { name: Option<String> },
    /// Edit the configuration file in $VISUAL or $EDITOR.
    Edit,
}

#[derive(Subcommand)]
enum FolderAction {
    /// Mark a folder and its descendants private.
    Private {
        #[command(flatten)]
        target: Target,
    },
    /// Remove a folder's private marker; you type the folder's name to confirm.
    Public {
        #[command(flatten)]
        target: Target,
    },
}

#[derive(Subcommand)]
enum AnnotationAction {
    /// Save a revision-bound annotation supplied as JSON on stdin.
    Set {
        #[command(flatten)]
        target: Target,
        file_id: i64,
        /// Refuse unless the annotation is still at this version.
        #[arg(long)]
        expect_version: Option<u64>,
        /// Read the JSON from this file instead of stdin. Data piped on stdin
        /// counts as a script, so the person at a terminal uses this.
        #[arg(long = "file", value_name = "PATH")]
        input: Option<PathBuf>,
    },
    /// At a terminal, say which file a record of your fields that is waiting belongs to.
    Settle {
        #[command(flatten)]
        target: Target,
        file_id: i64,
        /// This file is not the one: it stops being guarded by waiting records.
        #[arg(long)]
        release: bool,
    },
}

#[derive(Subcommand)]
enum JobAction {
    /// Schedule metadata-only scans at a fixed minute interval.
    Add {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        minutes: u32,
        /// Each run compares a quick hash where size and times are unchanged.
        #[arg(long)]
        quick_hash: bool,
    },
    /// List scheduled scans and their most recent run.
    List {
        #[command(flatten)]
        target: Target,
    },
    /// Remove a scheduled scan.
    Remove {
        #[command(flatten)]
        target: Target,
        job_id: String,
    },
    /// Execute a scheduled scan now; the operating system's scheduler calls this.
    Run {
        #[command(flatten)]
        target: Target,
        job_id: String,
        /// Compare a quick hash where size and times are unchanged.
        #[arg(long)]
        quick_hash: bool,
    },
}

impl Command {
    /// The folder named on the command line, if the command takes one.
    fn target(&self) -> Option<&Target> {
        match self {
            Command::Status { target }
            | Command::Search { target, .. }
            | Command::Prune { target, .. }
            | Command::Check { target }
            | Command::StartIndex { target, .. }
            | Command::Annotate { target, .. }
            | Command::Index { target, .. }
            | Command::RunIndex { target, .. }
            | Command::RunStatus { target, .. }
            | Command::Group { target, .. }
            | Command::Analyze { target, .. }
            | Command::Files { target, .. }
            | Command::History { target, .. }
            | Command::EnvNames { target, .. }
            | Command::Plans { target, .. }
            | Command::Plan { target, .. }
            | Command::ShowPlan { target, .. }
            | Command::Apply { target, .. }
            | Command::Undo { target, .. }
            | Command::Read { target, .. }
            | Command::StandardizeTags { target, .. }
            | Command::Install { target, .. }
            | Command::Mcp { target, .. }
            | Command::Folder {
                action: FolderAction::Private { target } | FolderAction::Public { target },
            }
            | Command::Annotation {
                action:
                    AnnotationAction::Set { target, .. } | AnnotationAction::Settle { target, .. },
            }
            | Command::Job {
                action:
                    JobAction::Add { target, .. }
                    | JobAction::List { target }
                    | JobAction::Remove { target, .. }
                    | JobAction::Run { target, .. },
            } => Some(target),
            _ => None,
        }
    }
}

/// The command line, where a command's folder may be left out before its
/// other positionals (with `--root`, or for `summarize FILE`).
/// Commands as a person types them, `noun verb` mirroring the MCP tool
/// `verb_noun` (convention A8): the internal command each one runs, its
/// group and verb, and the name earlier versions used.
const RENAMED: &[(&str, &str, &str, &str)] = &[
    ("internal-start-index", "index", "start", "start-index"),
    ("internal-run-status", "run", "show", "run-status"),
    ("internal-group", "file", "group", ""),
    ("internal-analyze", "file", "analyze", ""),
    ("internal-files", "file", "list", "files"),
    ("internal-read", "file", "read", "read"),
    ("internal-summarize", "file", "summarize", "summarize"),
    ("internal-tag", "file", "tag", "tag"),
    ("internal-classify", "file", "classify", "classify"),
    ("internal-annotate", "file", "annotate", "annotate"),
    ("internal-history", "event", "list", "history"),
    ("internal-save-task", "task", "submit", "save-task"),
    ("internal-task-list", "task", "list", ""),
    ("internal-task-show", "task", "show", ""),
    (
        "internal-standardize-tags",
        "tag",
        "standardize",
        "standardize-tags",
    ),
    ("internal-models", "model", "list", "models"),
    ("internal-schemes", "scheme", "list", "schemes"),
    ("internal-plans", "plan", "list", "plans"),
    ("internal-show-plan", "plan", "show", "show-plan"),
    ("internal-apply", "plan", "apply", "apply"),
    ("internal-plan", "organization", "plan", "plan"),
    ("internal-undo", "plan", "revert", "undo"),
];

fn group_about(group: &str) -> &'static str {
    match group {
        "index" => "Index the folder now, or start a background scan",
        "run" => "Follow an inventory run",
        "file" => "List, read and annotate indexed files",
        "event" => "Read the ledger of scan and change events",
        "task" => "List and show model tasks, and return a caller's result",
        "tag" => "Standardize freeform tags",
        "model" => "List model profiles",
        "scheme" => "List organization schemes",
        "plan" => "List, inspect, apply and revert organization plans",
        "organization" => "Plan an organization of the folder",
        _ => "",
    }
}

/// The command tree as derived, with every command under its internal name.
fn flat_cli() -> clap::Command {
    fn relax(command: clap::Command) -> clap::Command {
        // `install CLIENT` names the client first and its folder only when
        // pinned (A19): a lone word is the client, never the folder.
        let missing = command.get_name() != "install";
        command
            .allow_missing_positional(missing)
            .mut_subcommands(relax)
    }
    Args::command().mut_subcommands(relax)
}

/// The command tree a person sees: internal commands hidden, each shown in
/// its `noun verb` group.
fn cli() -> clap::Command {
    let mut root = flat_cli();
    for (internal, group, verb, _) in RENAMED {
        let Some(command) = root.find_subcommand(internal).cloned() else {
            continue;
        };
        let command = command.name(*verb).hide(false);
        root = root.mut_subcommand(internal, |command| command.hide(true));
        root = if root.find_subcommand(group).is_some() {
            // `index` is a command and also holds `index start`.
            root.mut_subcommand(group, |existing| {
                existing
                    .args_conflicts_with_subcommands(true)
                    .subcommand(command)
            })
        } else {
            root.subcommand(
                clap::Command::new(*group)
                    .about(group_about(group))
                    .subcommand_required(true)
                    .subcommand(command),
            )
        };
    }
    root
}

/// Rewrite `noun verb` as the internal command the derive parses.
fn internal_words(words: &[std::ffi::OsString], path: &str) -> Option<Vec<std::ffi::OsString>> {
    let (internal, group, verb, _) = RENAMED
        .iter()
        .find(|(_, group, verb, _)| path == format!("{group} {verb}"))?;
    let positions: Vec<usize> = {
        let mut positions = Vec::new();
        let mut index = 1;
        while index < words.len() && positions.len() < 2 {
            let text = words[index].to_string_lossy();
            if ["--db", "--root", "--adapters"].contains(&text.as_ref()) {
                index += 2;
                continue;
            }
            if !text.starts_with('-') {
                positions.push(index);
            }
            index += 1;
        }
        positions
    };
    let [first, second] = positions[..] else {
        return None;
    };
    if words[first] != **group || words[second] != **verb {
        return None;
    }
    let mut words = words.to_vec();
    words.remove(second);
    words[first] = (*internal).into();
    Some(words)
}

/// Every subcommand name, so the old `filepnt DIR COMMAND` order can be recognised.
fn is_command(word: &std::ffi::OsStr) -> bool {
    word == "help" || cli().get_subcommands().any(|c| c.get_name() == word)
}

/// Accept `filepnt DIR` as the viewer (convention 3.2) and explain the old
/// `filepnt DIR COMMAND` order instead of misreading it.
fn normalized_arguments() -> Vec<std::ffi::OsString> {
    let arguments: Vec<std::ffi::OsString> = env::args_os().collect();
    let mut index = 1;
    while let Some(word) = arguments.get(index) {
        let text = word.to_string_lossy();
        if ["--db", "--root", "--adapters"].contains(&text.as_ref()) {
            index += 2;
        } else if text.starts_with('-') {
            index += 1;
        } else {
            break;
        }
    }
    let Some(first) = arguments.get(index).cloned() else {
        return arguments;
    };
    if let Some((_, group, verb, old)) = RENAMED
        .iter()
        .find(|(_, _, _, old)| first == *old && !is_command(&first))
    {
        cli()
            .error(
                ErrorKind::InvalidSubcommand,
                format!("`filepnt {old}` is now `filepnt {group} {verb}`"),
            )
            .exit()
    }
    // The internal names are how `noun verb` is parsed, not commands of
    // their own: typed directly they are refused (A8).
    if first.to_string_lossy().starts_with("internal-") {
        cli()
            .error(
                ErrorKind::InvalidSubcommand,
                format!(
                    "there is no command `{}`; run filepnt --help",
                    first.to_string_lossy()
                ),
            )
            .exit()
    }
    if first == "save-standardized-tags" {
        cli()
            .error(
                ErrorKind::InvalidSubcommand,
                "`filepnt save-standardized-tags` is now `filepnt task submit DIRECTORY --task standardize_tags`",
            )
            .exit()
    }
    if first == "config"
        && arguments
            .get(index + 1)
            .is_some_and(|word| word.to_string_lossy().starts_with("--model"))
    {
        cli()
            .error(
                ErrorKind::InvalidSubcommand,
                "`filepnt config --model NAME` is now `filepnt config set NAME --endpoint URL --model ID --key-env VAR`",
            )
            .exit()
    }
    if is_command(&first) {
        return arguments;
    }
    let rest: Vec<String> = arguments[index + 1..]
        .iter()
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    let directory = first.to_string_lossy();
    let hint = if let Some(command) = rest.first().filter(|word| is_command(word.as_ref())) {
        format!("put the command first: filepnt {command} {directory} ...")
    } else if rest
        .iter()
        .any(|word| word == "--private" || word == "--public")
    {
        let action = if rest.iter().any(|word| word == "--public") {
            "public"
        } else {
            "private"
        };
        format!("use: filepnt folder {action} {directory}")
    } else if Path::new(&first).is_dir() {
        return arguments;
    } else {
        format!("unrecognized command {directory}; run filepnt --help")
    };
    cli().error(ErrorKind::InvalidSubcommand, hint).exit()
}

/// Root and optional file target for a command.
fn command_scope(
    root: Option<PathBuf>,
    command: &Command,
) -> Result<(PathBuf, Option<tasks::FileTarget>)> {
    let file = match command {
        // A tag mapping belongs to the folder, not to one file.
        Command::SaveTask { file, task, .. } if task == "standardize_tags" => {
            ensure!(
                file.file_id.is_none(),
                "standardize_tags is for the whole folder; give the folder only"
            );
            let directory = file
                .directory
                .clone()
                .or(root)
                .context("name the folder to work on")?;
            return Ok((directory, None));
        }
        Command::Summarize { file, .. }
        | Command::Tag { file, .. }
        | Command::Classify { file, .. }
        | Command::SaveTask { file, .. } => file,
        _ => {
            let directory = command
                .target()
                .and_then(|target| target.directory.clone())
                .or(root)
                .context("name the folder to work on, e.g. filepnt status DIRECTORY")?;
            return Ok((directory, None));
        }
    };
    let (directory, path) = match (&file.directory, &file.file_id, root) {
        (Some(directory), Some(id), _) => (Some(directory.clone()), id.clone()),
        (Some(path), None, root) => (root, path.clone()),
        (None, Some(id), root) => (root, id.clone()),
        (None, None, _) => bail!("name a file path, or a directory and a file ID"),
    };
    if let Some(directory) = directory {
        let id = path
            .to_str()
            .and_then(|id| id.parse::<i64>().ok())
            .filter(|id| *id > 0)
            .context("use a file ID with a directory, or pass a file path directly to the task")?;
        return Ok((directory, Some(tasks::FileTarget::Id(id))));
    }
    let metadata = fs::symlink_metadata(&path).context("inspect task file")?;
    if !metadata.is_file() || policy::linked(&metadata) {
        bail!("select a regular file");
    }
    let absolute = path.canonicalize().context("resolve task file")?;
    let directory = absolute.parent().context("expected a file directory")?;
    let filename = absolute.file_name().context("expected a file name")?;
    Ok((
        directory.to_owned(),
        Some(tasks::FileTarget::Path(Path::new(filename).to_owned())),
    ))
}

/// Client setup for `filepnt install` (convention 4); `install_run` performs it.
/// OpenCode's own configuration file for the person, where a server
/// registered once for every project goes.
fn opencode_global() -> Result<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let config = absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .or_else(|| absolute("USERPROFILE").map(|home| home.join(".config")))
        .context("set HOME to find OpenCode's configuration")?;
    Ok(config.join("opencode").join("opencode.json"))
}

/// The first file named `name` in a PATH folder given as an absolute path
/// on this machine. On Windows `name.exe` and then `name.cmd`, the form npm
/// installs, in that fixed order whatever PATHEXT says (IFACE-033).
fn host_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let names = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_owned()]
    };
    std::env::split_paths(&path)
        .filter(|folder| searched(folder))
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)))
        .find(|candidate| is_program(candidate))
}

/// Whether `install` looks in a PATH folder: an absolute path on this
/// machine, never relative and never a network share (UNC), where anyone
/// with the share could put a host program (IFACE-033).
fn searched(folder: &Path) -> bool {
    use std::path::{Component, Prefix};
    folder.is_absolute()
        && !matches!(
            folder.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
        )
        && !folder.to_string_lossy().starts_with("//")
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

/// A command line as a person would type it: words with spaces or quotes
/// are quoted.
fn shell_line(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            if word.is_empty() || word.contains([' ', '"', '\'', '\t']) {
                format!("\"{}\"", word.replace('"', "\\\""))
            } else {
                word.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The JSON file at `path`, or None when there is none or it is not JSON:
/// filepnt only reads it, to see what is registered.
fn read_registered(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// Claude Code's own per-user file, where it keeps user-scope servers and
/// each folder's local ones.
fn claude_json() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from)
        && dir.is_absolute()
    {
        return Some(dir.join(".claude.json"));
    }
    let names: &[&str] = if cfg!(windows) {
        &["USERPROFILE", "HOME"]
    } else {
        &["HOME"]
    };
    names
        .iter()
        .filter_map(|name| std::env::var_os(name).map(PathBuf::from))
        .find(|home| home.is_absolute())
        .map(|home| home.join(".claude.json"))
}

/// A folder as Claude Code keys it: forward slashes, and on Windows any case.
fn claude_key(folder: &Path) -> String {
    let key = folder.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        key.to_lowercase()
    } else {
        key
    }
}

/// The launch line of a registered entry, `command args...`.
fn entry_line(entry: &serde_json::Value) -> Option<Vec<String>> {
    let mut words = vec![entry["command"].as_str()?.to_owned()];
    for arg in entry["args"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        words.push(arg.as_str()?.to_owned());
    }
    Some(words)
}

/// `filepnt install CLIENT` (convention A21): the registration line and
/// nothing else; with `print`, that line and the allowance line, changing
/// nothing. Returns the family's JSON object and the plain lines: the lines
/// to paste stand alone, every other line starts with `#`.
fn install(
    client: &str,
    pinned: Option<&Path>,
    powers: Powers,
    scope: &str,
    print: bool,
    replace: bool,
) -> Result<(serde_json::Value, Vec<String>)> {
    let mut launch = vec!["filepnt".to_owned(), "mcp".to_owned()];
    let pinned = match pinned {
        Some(folder) => {
            let folder = folder
                .canonicalize()
                .context("resolve the folder to serve")?;
            let text = folder
                .to_str()
                .context("the folder path must be UTF-8")?
                .to_owned();
            // A canonical Windows path carries a prefix no client needs.
            let text = text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned();
            launch.push(text.clone());
            Some((folder, text))
        }
        None => None,
    };
    launch.extend(powers.flags().into_iter().map(str::to_owned));
    // Content stays two steps (A20): the launch flag here, and the
    // person's own line at a terminal for each folder, never run by install.
    let granted = powers.granted();
    let allowance = (!granted.is_empty()).then(|| {
        let folder = match &pinned {
            Some((folder, _)) => config::folder_key(folder),
            None => "FOLDER".to_owned(),
        };
        format!("filepnt config set {folder} --allow {}", granted.join(","))
    });
    let allowance_note = match &pinned {
        Some(_) => "# Then, at a terminal, allow it for that folder:",
        None => "# Then, at a terminal, allow it for each folder an agent may use:",
    };
    let powers_note = if granted.is_empty() {
        "organizing, pruning, scheduling and model runs (which may cost money) are on; file content is not: add --allow-content to grant it, or --deny-* to turn a power off".to_owned()
    } else {
        format!(
            "offers {} at most; each folder needs your allowance line",
            granted
                .iter()
                .map(|power| format!("--allow-{power}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let reach = match (&pinned, scope) {
        (None, _) => "every session serves the indexed folder it is in".to_owned(),
        (Some((_, folder)), "user") => format!("every session will serve {folder}"),
        (Some((_, folder)), _) => format!("sessions in this folder serve {folder}"),
    };
    let mut notes: Vec<String> = Vec::new();
    if let (Some((_, folder)), "user") = (&pinned, scope) {
        notes.push(format!(
            "# With --scope user every session will serve {folder}, wherever it starts."
        ));
    }
    let here = std::env::current_dir().context("find the current folder")?;
    let harness = if client == "mcp-opencode" {
        "OpenCode"
    } else {
        "Claude Code"
    };

    // The registration, what is there already (read from the harness's own
    // files, never by starting anything), and how a person pastes it.
    let (command, line, existing, file) = match client {
        "mcp-opencode" => {
            let file = match scope {
                "project" => here.join("opencode.json"),
                _ => opencode_global()?,
            };
            let entry = serde_json::json!({"type": "local", "command": launch, "enabled": true});
            let line = serde_json::json!({"mcp": {"filepnt": entry}}).to_string();
            let existing = read_registered(&file)
                .map(|document| document["mcp"]["filepnt"]["command"].clone())
                .filter(|command| !command.is_null());
            (
                launch.clone(),
                line,
                existing.map(|command| {
                    match serde_json::from_value::<Vec<String>>(command.clone()) {
                        Ok(words) => (Some(words), shell_line_of(&command)),
                        Err(_) => (None, command.to_string()),
                    }
                }),
                Some(file),
            )
        }
        _ => {
            let mut command: Vec<String> =
                ["claude", "mcp", "add", "--scope", scope, "filepnt", "--"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
            command.extend(launch.iter().cloned());
            let line = shell_line(&command);
            let claude_file = claude_json();
            let claude = claude_file.as_deref().and_then(read_registered);
            let user = claude
                .as_ref()
                .map(|claude| claude["mcpServers"]["filepnt"].clone())
                .filter(|entry| !entry.is_null());
            let local = claude.as_ref().and_then(|claude| {
                let key = claude_key(&here);
                claude["projects"].as_object().and_then(|projects| {
                    projects
                        .iter()
                        .find(|(folder, _)| claude_key(Path::new(folder.as_str())) == key)
                        .map(|(_, project)| project["mcpServers"]["filepnt"].clone())
                        .filter(|entry| !entry.is_null())
                })
            });
            let mcp_json = here.join(".mcp.json");
            let shared = read_registered(&mcp_json)
                .map(|document| document["mcpServers"]["filepnt"].clone())
                .filter(|entry| !entry.is_null());
            if scope == "user" {
                if shared.is_some() {
                    notes.push(format!(
                        "# A filepnt server in {} takes precedence over the user-scope one in this folder; it is left alone.",
                        mcp_json.display()
                    ));
                } else if local.is_some() {
                    notes.push(format!(
                        "# This folder's own filepnt server in {} takes precedence over the user-scope one here; it is left alone.",
                        claude_file
                            .as_deref()
                            .map(|file| file.display().to_string())
                            .unwrap_or_default()
                    ));
                }
            }
            let existing = match scope {
                "project" => shared,
                _ => user,
            };
            let existing = existing.map(|entry| match entry_line(&entry) {
                Some(words) => {
                    let text = shell_line(&words);
                    (Some(words), text)
                }
                None => (None, entry.to_string()),
            });
            (command, line, existing, None)
        }
    };
    let different = existing
        .as_ref()
        .filter(|(words, _)| words.as_deref() != Some(launch.as_slice()))
        .map(|(_, text)| text.clone());
    let paste_note = match &file {
        Some(file) => format!("# Add this under `mcp` in {}:", file.display()),
        None => format!("# Register filepnt with {harness} at {scope} scope ({reach}):"),
    };

    let mut lines = notes;
    let mut said: Option<String> = None;
    let status = if print {
        lines.push(paste_note);
        lines.push(line.clone());
        if let Some(text) = &different {
            lines.push(format!(
                "# A different filepnt server is registered at {scope} scope: {text}; installing refuses unless --replace."
            ));
        }
        "printed"
    } else if existing.is_some() && different.is_none() {
        let sentence = format!(
            "filepnt is already registered with {harness} at {scope} scope, exactly so; nothing changed."
        );
        lines.push(format!("# {sentence}"));
        said = Some(sentence);
        "unchanged"
    } else if let (Some(text), false) = (&different, replace) {
        let sentence = format!(
            "A different filepnt server is registered with {harness} at {scope} scope ({text}); run again with --replace to replace it with the line below."
        );
        lines.push(format!("# {sentence}"));
        lines.push(line.clone());
        said = Some(sentence);
        "refused"
    } else {
        let replacing = different.is_some();
        let done = match &file {
            Some(file) => {
                write_opencode(file, &launch)?;
                true
            }
            None => match host_on_path("claude") {
                // Only PATH folders given as absolute paths: never the
                // current folder or a relative entry, where a planted
                // `claude` could wait.
                Some(program) => {
                    let claude = |args: &[String]| -> Result<()> {
                        let status = std::process::Command::new(&program)
                            .args(args)
                            .stdout(std::process::Stdio::null())
                            .status()
                            .with_context(|| format!("run claude {}", args.join(" ")))?;
                        ensure!(
                            status.success(),
                            "`claude {}` failed ({status})",
                            args.join(" ")
                        );
                        Ok(())
                    };
                    if replacing {
                        claude(&["mcp", "remove", "filepnt", "--scope", scope].map(str::to_owned))?;
                    }
                    claude(&command[1..])?;
                    true
                }
                None => false,
            },
        };
        if done {
            let verb = if replacing { "Replaced" } else { "Registered" };
            let sentence = format!("{verb} filepnt with {harness} at {scope} scope: {reach}.");
            lines.push(format!("# {sentence}"));
            lines.push(line.clone());
            said = Some(sentence);
            if replacing { "replaced" } else { "registered" }
        } else {
            let sentence = "`claude` was not found on PATH; run this line yourself:".to_owned();
            lines.push(format!("# {sentence}"));
            lines.push(line.clone());
            said = Some(sentence);
            "refused"
        }
    };
    if let Some(allowance) = &allowance
        && status != "refused"
    {
        lines.push(allowance_note.to_owned());
        lines.push(allowance.clone());
    }
    let mut result = serde_json::json!({
        "target": client,
        "scope": scope,
        "line": line,
        "command": command,
        "allowance": allowance,
        "status": status,
        "existing": different,
        "said": said,
        "powers": powers_note,
    });
    if let Some(file) = file {
        result["file"] = serde_json::json!(file);
    }
    Ok((result, lines))
}

/// An OpenCode command array as one line.
fn shell_line_of(command: &serde_json::Value) -> String {
    command
        .as_array()
        .map(|words| {
            words
                .iter()
                .map(|word| {
                    word.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| word.to_string())
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_else(|| command.to_string())
}

/// Put filepnt's entry into an OpenCode configuration file, keeping
/// everything else in it.
fn write_opencode(file: &Path, launch: &[String]) -> Result<()> {
    let entry = serde_json::json!({"type": "local", "command": launch, "enabled": true});
    let mut document: serde_json::Value = match fs::read_to_string(file) {
        Ok(text) => serde_json::from_str(&text).with_context(|| {
            format!(
                "{} is not plain JSON; merge this by hand: {}",
                file.display(),
                serde_json::json!({"mcp": {"filepnt": entry}})
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            serde_json::json!({"$schema": "https://opencode.ai/config.json"})
        }
        Err(error) => return Err(error).with_context(|| format!("read {}", file.display())),
    };
    let object = document
        .as_object_mut()
        .with_context(|| format!("{} is not a JSON object", file.display()))?;
    let servers = object
        .entry("mcp")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .with_context(|| format!("`mcp` in {} is not an object", file.display()))?;
    servers.insert("filepnt".to_owned(), entry);
    let text = serde_json::to_string_pretty(&document)? + "\n";
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let temporary = file.with_extension("json.filepnt-tmp");
    fs::write(&temporary, text).with_context(|| format!("write {}", temporary.display()))?;
    fs::rename(&temporary, file).with_context(|| format!("replace {}", file.display()))?;
    Ok(())
}

fn mcp_launch(powers: Powers) -> mcp::Launch {
    mcp::Launch {
        content: powers.allow_content,
        env_names: powers.allow_env_names,
        vision: powers.allow_vision,
        deny_spend: powers.deny_spend,
        deny_apply: powers.deny_apply,
        deny_prune: powers.deny_prune,
        deny_schedule: powers.deny_schedule,
    }
}

/// `filepnt mcp` with no folder: serve the indexed folder that holds the
/// folder the operating system reports for this process, never one named in
/// the environment or by a call, with the powers that folder's allowance
/// gives under the launch flags. Outside every indexed folder the server
/// still starts, and every call names `filepnt index` (A19).
fn serve_unpinned(db: Option<PathBuf>, adapters: Option<PathBuf>, powers: Powers) -> Result<()> {
    let database = match db {
        Some(path) => path,
        None => folders::data_dir()?.join("inventory.sqlite3"),
    };
    let launch = mcp_launch(powers);
    if let Some(path) = &adapters {
        policy::check_config_path(path)?;
    }
    mcp::set_reach(mcp::Reach {
        database: database.clone(),
        launch,
        adapters: adapters.clone(),
    });
    let here =
        std::env::current_dir().context("ask the operating system for the current folder")?;
    let (mut inventory, permissions) = match inventory::containing(&database, &here)? {
        Some(root) => {
            let mut inventory = inventory::Inventory::open_for_agent(&database, &root)?;
            if let Some(path) = &adapters {
                inventory.adapters = content::load_adapters(path)?;
            }
            let permissions = launch.powers(&root)?;
            (inventory, permissions)
        }
        None => (
            inventory::Inventory::unserved(&database)?,
            mcp::Permissions::none(),
        ),
    };
    mcp::serve(&mut inventory, permissions)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("filepnt: {}", error_line(&error));
            std::process::ExitCode::FAILURE
        }
    }
}

/// One lower-case line from an error and its causes (convention §6.3).
pub(crate) fn error_line(error: &anyhow::Error) -> String {
    let line = error
        .chain()
        .map(|cause| cause.to_string().replace(['\n', '\r'], " "))
        .collect::<Vec<_>>()
        .join(": ");
    let mut chars = line.chars();
    match chars.next() {
        // Keep acronyms and identifiers ("MCP", "IDX-004") as written.
        Some(first) if !chars.clone().next().is_some_and(char::is_uppercase) => {
            first.to_lowercase().chain(chars).collect()
        }
        _ => line,
    }
}

/// The MCP tool a command path renders, if any.
fn tool_for(path: &str) -> Option<&'static str> {
    operations::OPERATIONS
        .iter()
        .find(|(_, command)| *command == path)
        .map(|(tool, _)| *tool)
}

/// The arguments a person typed for the leaf command, named as MCP names
/// them, for binding cursors to their query (A11).
fn cli_query(matches: &clap::ArgMatches) -> std::collections::BTreeMap<String, String> {
    let mut leaf = matches;
    while let Some((_, sub)) = leaf.subcommand() {
        leaf = sub;
    }
    let mut typed = serde_json::Map::new();
    for id in leaf.ids() {
        if leaf.value_source(id.as_str()) != Some(clap::parser::ValueSource::CommandLine) {
            continue;
        }
        let Ok(Some(raw)) = leaf.try_get_raw(id.as_str()) else {
            continue;
        };
        let values: Vec<String> = raw
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        typed.insert(
            id.as_str().to_owned(),
            serde_json::Value::String(values.join(",")),
        );
    }
    paging::query(&serde_json::Value::Object(typed))
}

/// Parse the command line as a person wrote it, then as the derive reads it.
/// An opaque `--cursor` is decoded against the command it is given to; the
/// rest of the program sees a position.
fn parse() -> Result<(clap::ArgMatches, clap::ArgMatches, bool)> {
    let mut words = normalized_arguments();
    let found = words.iter().enumerate().find_map(|(index, word)| {
        let word = word.to_string_lossy();
        if word == "--cursor" {
            Some((index + 1, None))
        } else {
            word.strip_prefix("--cursor=")
                .map(|value| (index, Some(value.to_owned())))
        }
    });
    let mut had_cursor = false;
    if let Some((index, inline)) = found
        && let Some(cursor) = inline.or_else(|| {
            words
                .get(index)
                .map(|word| word.to_string_lossy().into_owned())
        })
    {
        let set = |words: &mut Vec<std::ffi::OsString>, value: String| {
            words[index] = if words[index].to_string_lossy().starts_with("--cursor=") {
                format!("--cursor={value}").into()
            } else {
                value.into()
            };
        };
        set(&mut words, "0".into());
        let first = cli().get_matches_from(words.clone());
        let tool = tool_for(&command_path(&first)).context("this command takes no --cursor")?;
        let after = paging::decode(tool, &cli_query(&first), &cursor)?;
        set(&mut words, after.to_string());
        had_cursor = true;
    }
    let shown = cli().get_matches_from(words.clone());
    let internal = internal_words(&words, &command_path(&shown)).unwrap_or(words);
    let derived = flat_cli().get_matches_from(internal);
    Ok((shown, derived, had_cursor))
}

fn run() -> Result<()> {
    let (matches, derived, had_cursor) = parse()?;
    let args = Args::from_arg_matches(&derived).unwrap_or_else(|error| error.exit());
    // The server changes nothing of the person's when it starts.
    if matches!(args.command, Some(Command::Mcp { .. })) {
        folders::read_only();
    }
    let path = command_path(&matches);
    let output = Output {
        tool: tool_for(&path),
        json: args.json,
        query: cli_query(&matches),
    };
    let write = output.tool.is_some_and(|tool| mcp::WRITES.contains(&tool));
    // Only the person's command that changes something renames a folder an
    // earlier version named `Filepnt`; a read or a script does not (A17).
    if (write
        || [
            "config set",
            "config remove",
            "config edit",
            "install",
            "job run",
        ]
        .contains(&path.as_str()))
        && command_line_actor() == "cli:terminal"
        && !matches!(args.command, Some(Command::Mcp { .. }))
    {
        folders::allow_migration();
    }
    if args.message.is_some() && !write {
        bail!(
            "--message goes with a command that records events: {}",
            operations::OPERATIONS
                .iter()
                .filter(|(tool, _)| mcp::WRITES.contains(tool))
                .map(|(_, command)| *command)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let message = args.message;
    let Some(command) = args.command else {
        if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
            if args.directory.is_none() && args.root.is_none() {
                cli()
                    .error(
                        ErrorKind::MissingSubcommand,
                        "the TUI requires an interactive terminal",
                    )
                    .exit();
            }
            bail!("the TUI requires an interactive terminal");
        }
        let db = match args.db {
            Some(path) => path,
            None => folders::data_dir()?.join("inventory.sqlite3"),
        };
        let mut inv = match args.directory.or(args.root) {
            Some(path) => inventory::Inventory::open(&db, &path)?,
            None => inventory::Inventory::viewer_all(&db)?,
        };
        if let Some(path) = args.adapters {
            policy::check_config_path(&path)?;
            inv.adapters = content::load_adapters(&path)?;
        }
        return tui::run(&inv, args.monitor);
    };
    if args.directory.is_some() || args.monitor {
        cli()
            .error(
                ErrorKind::ArgumentConflict,
                "viewer arguments cannot be combined with a command",
            )
            .exit();
    }
    // One install command, the same in every datapnt tool (A21).
    if let Command::Install {
        client,
        target,
        powers,
        print,
        replace,
        scope,
    } = &command
    {
        // A folder without --scope registers for this folder (A21).
        let named = target.directory.clone().or(args.root.clone());
        let scope = scope
            .as_deref()
            .unwrap_or(if named.is_some() { "project" } else { "user" });
        let pinned = match (scope, named) {
            ("project", None) => {
                Some(std::env::current_dir().context("find the current folder to pin")?)
            }
            (_, named) => named,
        };
        let (result, lines) = install(client, pinned.as_deref(), *powers, scope, *print, *replace)?;
        if output.json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            for line in lines {
                println!("{line}");
            }
        }
        if result["status"] == "refused" {
            std::process::exit(1);
        }
        return Ok(());
    }
    let registry_result = match &command {
        Command::Models => Some(models::list()?),
        Command::Tools => {
            // The tasks are part of the interface too (convention 13.1).
            let mut listing = mcp::tools();
            listing["tasks"] = tasks::list()["items"].clone();
            Some(listing)
        }
        Command::Schemes => Some(organize::schemes()),
        Command::TaskList => Some(tasks::list()),
        Command::TaskShow { task } => Some(tasks::show(task)?),
        Command::Folder {
            action: FolderAction::Private { target },
        } => Some(policy::mark_private(
            &target
                .directory
                .clone()
                .or(args.root.clone())
                .context("name the folder to mark private")?,
        )?),
        Command::Config {
            action: ConfigAction::Check { name },
            ..
        } => {
            let findings = config::findings(name.as_deref())?;
            let found = !findings.is_empty();
            output.emit(serde_json::json!({ "findings": findings }))?;
            if found {
                std::process::exit(1);
            }
            return Ok(());
        }
        Command::Config { action } => Some(match action {
            ConfigAction::Path => config::show_path()?,
            ConfigAction::List => config::list()?,
            ConfigAction::Show { name } => config::show(name)?,
            ConfigAction::Remove { name, yes } => config::remove(name, *yes)?,
            ConfigAction::Edit => config::edit()?,
            ConfigAction::Check { .. } => unreachable!("handled above"),
            ConfigAction::Set {
                name,
                endpoint,
                model,
                key_env,
                modelpnt_key,
                env_file,
                private,
                public,
                path,
                allow,
                deny,
                budget_tokens,
            } => {
                if allow.is_some() || deny.is_some() || budget_tokens.is_some() {
                    config::set_folder(
                        Path::new(name),
                        allow.as_deref(),
                        deny.as_deref(),
                        budget_tokens.as_deref(),
                    )?
                } else if let Some(path) = path {
                    config::set_converter(name, path)?
                } else {
                    config::set_model(
                        name,
                        config::ModelSettings {
                            endpoint: endpoint.as_deref(),
                            model_id: model.as_deref(),
                            key_env: key_env.as_deref(),
                            modelpnt_key: *modelpnt_key,
                            env_file: env_file.as_deref(),
                            private: (*private || *public).then_some(*private),
                        },
                    )?
                }
            }
        }),
        _ => None,
    };
    if let Some(result) = registry_result {
        return output.emit(result);
    }
    // Added once for the person, the server serves the indexed folder the
    // session is in (A19).
    if let Command::Mcp { target, powers } = &command
        && target.directory.is_none()
        && args.root.is_none()
    {
        return serve_unpinned(args.db, args.adapters, *powers);
    }
    let (root, file_target) = command_scope(args.root, &command)?;
    let db = match args.db {
        Some(path) => path,
        None => folders::data_dir()?.join("inventory.sqlite3"),
    };
    let mut inventory = if matches!(command, Command::Mcp { .. }) {
        inventory::Inventory::open_for_agent(&db, &root)?
    } else {
        inventory::Inventory::open(&db, &root)?
    };
    let actor = command_line_actor();
    if let Some(path) = &args.adapters {
        policy::check_config_path(path)?;
        inventory.adapters = content::load_adapters(path)?;
    }
    if write {
        inventory.begin_write(message.as_deref())?;
    }
    let mut result = match command {
        Command::Models
        | Command::Tools
        | Command::Schemes
        | Command::TaskList
        | Command::TaskShow { .. }
        | Command::Install { .. }
        | Command::Folder {
            action: FolderAction::Private { .. },
        }
        | Command::Config { .. } => {
            unreachable!("registry commands run without an inventory")
        }
        Command::Folder {
            action: FolderAction::Public { .. },
        } => annotations::make_public(&inventory)?,
        Command::Index {
            recursive,
            quick_hash,
            ..
        } => {
            inventory.quick_hash = quick_hash;
            inventory.scan_with_scope(&actor, recursive)?
        }
        Command::RunIndex { run_id, .. } => inventory.run_index(run_id)?,
        Command::RunStatus { run_id, .. } => inventory.run_status(run_id)?,
        Command::Files {
            after,
            limit,
            fields,
            ..
        } => inventory.files(after, limit, fields.as_deref())?,
        Command::Group { follow: true, .. } => groups::checkpoint::follow(&inventory)?,
        Command::Group { timing, .. } => groups::group(&inventory, &actor, timing)?,
        Command::Analyze {
            after,
            limit,
            workers,
            queue,
            retry,
            ..
        } => media::analyze(
            &inventory,
            after,
            limit,
            workers,
            queue.as_deref(),
            retry.as_deref(),
            &actor,
        )?,
        Command::Status { .. } => inventory.status_for(actor == "cli:terminal")?,
        Command::Search { filters, .. } => inventory.search(&filters)?,
        Command::Prune {
            keep_days,
            vacuum,
            yes,
            ..
        } => {
            if !yes {
                bail!("prune deletes history and cannot be undone; add --yes to confirm");
            }
            inventory.prune(keep_days, vacuum)?
        }
        Command::Check { .. } => {
            let report = inventory.check()?;
            let found = report["findings"]
                .as_array()
                .is_some_and(|findings| !findings.is_empty());
            output.emit(report)?;
            if found {
                std::process::exit(1);
            }
            return Ok(());
        }
        Command::StartIndex { recursive, .. } => inventory.start_index(&actor, recursive)?,
        Command::Annotate { batch, ask, .. } => {
            tasks::run_batch_asking(&mut inventory, batch, ask, &actor)?
        }
        Command::History { after, limit, .. } => inventory.history(after, limit)?,
        Command::EnvNames { path, .. } => policy::env_names(inventory.root(), &path)?,
        Command::Plans { after, limit, .. } => inventory.plans(after, limit)?,
        Command::Plan { scheme, order, .. } => inventory.plan(&scheme, order.as_deref(), &actor)?,
        Command::ShowPlan {
            plan_id,
            after,
            limit,
            ..
        } => inventory.show_plan_page(plan_id, after, limit)?,
        Command::Apply { plan_id, .. } => inventory.apply(plan_id, &actor)?,
        Command::Undo { plan_id, .. } => inventory.undo(plan_id, &actor)?,
        Command::Read {
            file_id,
            offset,
            after,
            limit,
            image,
            ..
        } => inventory.read_file(file_id, after.unwrap_or(offset), limit, image)?,
        Command::Annotation {
            action:
                AnnotationAction::Set {
                    file_id,
                    expect_version,
                    input,
                    ..
                },
        } => inventory.annotate_file(
            file_id,
            read_json(input.as_deref())?,
            &actor,
            expect_version,
        )?,
        Command::Annotation {
            action: AnnotationAction::Settle {
                file_id, release, ..
            },
        } => inventory.settle(file_id, release, &actor)?,
        Command::Summarize { options, ask, .. } => tasks::run_asking(
            &mut inventory,
            file_target.context("select a task file")?,
            tasks::Tasks::one(tasks::Task::Summarize),
            options,
            ask,
            &actor,
        )?,
        Command::Tag { options, ask, .. } => tasks::run_asking(
            &mut inventory,
            file_target.context("select a task file")?,
            tasks::Tasks::one(tasks::Task::Tag),
            options,
            ask,
            &actor,
        )?,
        Command::Classify { options, ask, .. } => tasks::run_asking(
            &mut inventory,
            file_target.context("select a task file")?,
            tasks::Tasks::one(tasks::Task::Classify),
            options,
            ask,
            &actor,
        )?,
        Command::SaveTask { task, input, .. } if task == "standardize_tags" => {
            standardize::submit(&inventory, read_json(input.as_deref())?, &actor)?
        }
        Command::SaveTask { task, input, .. } => {
            let id = file_target
                .context("select a task file")?
                .resolve(&inventory)?;
            tasks::submit(
                &inventory,
                id,
                task.parse()?,
                read_json(input.as_deref())?,
                &actor,
            )?
        }
        Command::StandardizeTags {
            model,
            budget_tokens,
            ..
        } => standardize::run(&inventory, &model, budget_tokens, &actor)?,
        Command::Job { action } => match action {
            JobAction::Add {
                minutes,
                quick_hash,
                ..
            } => {
                inventory.quick_hash = quick_hash;
                inventory.install(minutes, &actor)?
            }
            JobAction::List { .. } => inventory.jobs()?,
            JobAction::Remove { job_id, .. } => inventory.uninstall(&job_id, &actor)?,
            JobAction::Run {
                job_id, quick_hash, ..
            } => {
                inventory.quick_hash = quick_hash;
                inventory.run_job(&job_id)?
            }
        },
        Command::RunJob { job_id } => inventory.run_job(&job_id)?,
        Command::Mcp { powers, .. } => {
            // A power this folder withholds never stops the server: it is
            // withheld, and the instructions and every refused call say why
            // (A19, A20).
            let launch = mcp_launch(powers);
            let permissions = launch.powers(inventory.root())?;
            mcp::set_reach(mcp::Reach {
                database: db.clone(),
                launch,
                adapters: args.adapters.clone(),
            });
            return mcp::serve(&mut inventory, permissions);
        }
    };
    // Work that failed for some items failed (convention 6.4); the rest is
    // still printed so it can be resumed.
    if let Some(tool) = output.tool {
        paging::check_page(tool, had_cursor, &result)?;
    }
    // A private item stays id and status only (convention 13.11).
    if write
        && result["status"] != "private"
        && let Some(object) = result.as_object_mut()
    {
        object.insert("changed".into(), inventory.changed()?);
    }
    let failed = result["items"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["status"] == "failed"));
    output.emit(result)?;
    if failed {
        eprintln!("filepnt: some items failed; their errors are in the results");
        std::process::exit(1);
    }
    Ok(())
}

/// The words naming the command, such as `job add`.
fn command_path(matches: &clap::ArgMatches) -> String {
    let mut words = Vec::new();
    let mut current = matches;
    while let Some((name, inner)) = current.subcommand() {
        words.push(name.to_owned());
        current = inner;
    }
    words.join(" ")
}

/// How a result reaches stdout (convention 6.1).
struct Output {
    /// The MCP tool this command renders, if any.
    tool: Option<&'static str>,
    json: bool,
    /// The arguments that pick the rows, which the next cursor is bound to.
    query: std::collections::BTreeMap<String, String>,
}

impl Output {
    fn emit(&self, result: serde_json::Value) -> Result<()> {
        // The person holds every power; only agent-only redactions are skipped.
        let result = match self.tool {
            Some(tool) => mcp::shape(tool, result, true, false, &self.query),
            None => result,
        };
        if self.json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else {
            print!("{}", text::render(&result));
        }
        Ok(())
    }
}

/// Who runs a command from the command line, as the family records it: the
/// person at a terminal (`cli:terminal`, stdin is a terminal) or a script
/// (`cli:script`), which is guarded like an agent. Data piped on stdin makes
/// a call a script; the person gives it with `--file PATH` instead.
fn command_line_actor() -> String {
    use std::io::IsTerminal;
    #[cfg(all(feature = "test-trust", debug_assertions))]
    if std::env::var_os("FILEPNT_TEST_TERMINAL").is_some() {
        return "cli:terminal".into();
    }
    if std::io::stdin().is_terminal() {
        "cli:terminal".into()
    } else {
        "cli:script".into()
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: Option<&Path>) -> Result<T> {
    const MAX_INPUT: u64 = 64 * 1024;
    let mut input = Vec::new();
    match path {
        Some(path) => fs::File::open(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .take(MAX_INPUT + 1)
            .read_to_end(&mut input)?,
        None => std::io::stdin()
            .take(MAX_INPUT + 1)
            .read_to_end(&mut input)?,
    };
    if input.len() as u64 > MAX_INPUT {
        bail!("JSON input exceeds size limit");
    }
    Ok(serde_json::from_slice(&input)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Parameter names that still differ between the CLI and MCP; this list must only shrink.
    const KNOWN_DIFFERENCES: &[&str] = &[];

    /// Pairs the convention defines: `--yes` is `confirm: true` (8.7), and a
    /// CLI command reads an MCP object argument as JSON on stdin.
    const FACE_PAIRS: &[&str] = &[
        "prune: mcp confirm",
        "prune: cli yes",
        "submit_task: mcp model",
        "submit_task: mcp result",
        "submit_task: mcp revision",
        "set_annotation: mcp annotation",
        // `--file PATH` is the person's way to give that JSON without a pipe,
        // since piped data counts as a script.
        "set_annotation: cli input",
        "submit_task: cli input",
        // An agent never replaces the person's hand-written fields, so only
        // the person plans or confirms replacing them.
        "summarize_file: cli plan",
        "summarize_file: cli yes",
        "tag_file: cli plan",
        "tag_file: cli yes",
        "classify_file: cli plan",
        "classify_file: cli yes",
        "annotate_files: cli plan",
        "annotate_files: cli yes",
        // An agent's model run may cost money, so it says so each time; the
        // person at a terminal is not asked (A20).
        "summarize_file: mcp confirm",
        "tag_file: mcp confirm",
        "classify_file: mcp confirm",
        "annotate_files: mcp confirm",
        "standardize_tags: mcp confirm",
    ];

    fn cli_arguments(command: &clap::Command) -> BTreeSet<String> {
        command
            .get_arguments()
            .filter(|arg| !arg.is_global_set())
            .map(|arg| arg.get_id().to_string())
            // The folder is the CLI's DIRECTORY; on MCP it is the session's,
            // or the `folder` any call may give, named in the instructions (A19).
            .filter(|id| !["help", "version", "directory"].contains(&id.as_str()))
            .collect()
    }

    /// Every command path a person can type, from the root down.
    fn command_paths(command: &clap::Command, path: Vec<String>, paths: &mut Vec<Vec<String>>) {
        for sub in command.get_subcommands().filter(|sub| !sub.is_hide_set()) {
            let mut inner = path.clone();
            inner.push(sub.get_name().to_owned());
            paths.push(inner.clone());
            command_paths(sub, inner, paths);
        }
    }

    #[test]
    fn version_flags_print_the_version() {
        for flag in ["-V", "--version"] {
            let error = cli()
                .try_get_matches_from(["filepnt", flag])
                .err()
                .unwrap_or_else(|| panic!("{flag} parsed as a command"));
            assert_eq!(error.kind(), ErrorKind::DisplayVersion, "{flag}");
            assert_eq!(error.to_string(), format!("filepnt {VERSION}\n"), "{flag}");
        }
    }

    #[test]
    fn every_command_has_help_listing_its_flags_and_allowed_values() {
        let root = cli();
        let mut paths = vec![Vec::new()];
        command_paths(&root, Vec::new(), &mut paths);
        // Person-only commands are walked too, not just the operation table.
        for person_only in ["config edit", "folder public", "install", "mcp"] {
            assert!(
                paths.iter().any(|path| path.join(" ") == person_only),
                "{person_only} not walked"
            );
        }
        for path in &paths {
            let command = path
                .iter()
                .try_fold(&root, |parent, word| parent.find_subcommand(word))
                .unwrap();
            for flag in ["-h", "--help"] {
                let words = std::iter::once("filepnt")
                    .chain(path.iter().map(String::as_str))
                    .chain(std::iter::once(flag));
                let error = cli()
                    .try_get_matches_from(words)
                    .err()
                    .unwrap_or_else(|| panic!("{path:?} {flag} ran the command"));
                assert_eq!(error.kind(), ErrorKind::DisplayHelp, "{path:?} {flag}");
                let help = error.to_string();
                for argument in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
                    if let Some(long) = argument.get_long() {
                        assert!(
                            help.contains(&format!("--{long}")),
                            "{path:?} {flag} does not list --{long}:\n{help}"
                        );
                    }
                    if argument.get_action().takes_values() {
                        for value in argument
                            .get_possible_values()
                            .iter()
                            .filter(|value| !value.is_hide_set())
                        {
                            assert!(
                                help.contains(value.get_name()),
                                "{path:?} {flag} does not list the value {}:\n{help}",
                                value.get_name()
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn every_cli_noun_verb_mirrors_its_mcp_verb_noun() {
        // The standard single-word commands are the documented exceptions:
        // the tool has the command's own name.
        const SINGLE_WORD: &[&str] = &["status", "check", "index", "search", "prune", "env-names"];
        let mut single = Vec::new();
        for (tool, command) in operations::OPERATIONS {
            match command.split(' ').collect::<Vec<_>>()[..] {
                [noun, verb] => assert!(
                    *tool == format!("{verb}_{noun}") || *tool == format!("{verb}_{noun}s"),
                    "`{command}` does not mirror the tool {tool}"
                ),
                [word] => {
                    assert_eq!(*tool, word.replace('-', "_"), "`{command}`");
                    single.push(word);
                }
                _ => panic!("`{command}` is neither one word nor `noun verb`"),
            }
        }
        assert_eq!(single, SINGLE_WORD, "undocumented single-word commands");
    }

    /// `install` looks only in absolute local PATH folders: never a
    /// relative one or a network share (IFACE-033).
    #[test]
    fn install_run_searches_no_relative_folder_or_network_share() {
        assert!(!searched(Path::new(".")));
        assert!(!searched(Path::new("tools")));
        assert!(!searched(Path::new("//server/share/bin")));
        if cfg!(windows) {
            assert!(searched(Path::new(r"C:\Tools")));
            assert!(!searched(Path::new(r"\\server\share\bin")));
            assert!(!searched(Path::new(r"\\?\UNC\server\share\bin")));
        } else {
            assert!(searched(Path::new("/usr/local/bin")));
        }
    }

    #[test]
    fn cli_and_mcp_render_one_operation_table() {
        let manifest = mcp::tools();
        let tools: BTreeSet<&str> = manifest["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        let table: BTreeSet<&str> = operations::OPERATIONS
            .iter()
            .map(|(tool, _)| *tool)
            .collect();
        assert_eq!(tools, table, "MCP tools and the operation table differ");

        let cli = cli();
        let mut commands = BTreeSet::new();
        // Internal names are hidden; a command that also holds verbs, like
        // `index` and `index start`, is a command too when it takes a folder.
        for command in cli
            .get_subcommands()
            .filter(|command| !command.get_name().starts_with("internal-"))
        {
            let mut nested = command.get_subcommands().peekable();
            if nested.peek().is_none()
                || command
                    .get_arguments()
                    .any(|argument| argument.get_id() == "directory")
            {
                commands.insert(command.get_name().to_owned());
            }
            for leaf in nested {
                commands.insert(format!("{} {}", command.get_name(), leaf.get_name()));
            }
        }
        let covered: BTreeSet<String> = operations::OPERATIONS
            .iter()
            .map(|(_, command)| *command)
            .chain(operations::PERSON_ONLY.iter().map(|(command, _)| *command))
            .map(str::to_owned)
            .collect();
        assert_eq!(
            commands, covered,
            "CLI commands and the operation table differ"
        );

        let mut differences = Vec::new();
        for tool in manifest["tools"].as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let command = operations::cli_command(name)
                .unwrap()
                .split(' ')
                .try_fold(&cli, |parent, word| parent.find_subcommand(word))
                .unwrap();
            assert!(command.get_about().is_some(), "{name} has no --help text");
            let mut cli_args = cli_arguments(command);
            // `--message` is global on the CLI and taken by every write (7.10).
            if mcp::WRITES.contains(&name) {
                cli_args.insert("message".to_owned());
            }
            let mcp_args: BTreeSet<String> = tool["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            for missing in mcp_args.difference(&cli_args) {
                differences.push(format!("{name}: mcp {missing}"));
            }
            for missing in cli_args.difference(&mcp_args) {
                differences.push(format!("{name}: cli {missing}"));
            }
        }
        let unexpected: Vec<&String> = differences
            .iter()
            .filter(|difference| {
                !KNOWN_DIFFERENCES.contains(&difference.as_str())
                    && !FACE_PAIRS.contains(&difference.as_str())
            })
            .collect();
        assert!(
            unexpected.is_empty(),
            "new CLI/MCP differences: {unexpected:#?}"
        );
        let stale: Vec<&&str> = KNOWN_DIFFERENCES
            .iter()
            .filter(|known| !differences.iter().any(|difference| difference == *known))
            .collect();
        assert!(
            stale.is_empty(),
            "fixed differences to remove from the list: {stale:?}"
        );
    }
}
