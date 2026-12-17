//! The operation table (convention 1): each operation's MCP tool name and
//! the CLI command that does the same thing. The MCP schemas live in
//! `mcp::tools`; a test keeps the two faces and `--help` in step.
#![cfg_attr(not(test), allow(dead_code))]

/// MCP tool name and the CLI command for the same operation.
pub(crate) const OPERATIONS: &[(&str, &str)] = &[
    ("status", "status"),
    ("check", "check"),
    ("index", "index"),
    ("start_index", "index start"),
    ("show_run", "run show"),
    ("group_file", "file group"),
    ("analyze_file", "file analyze"),
    ("list_files", "file list"),
    ("search", "search"),
    ("list_events", "event list"),
    ("prune", "prune"),
    ("read_file", "file read"),
    ("set_annotation", "annotation set"),
    ("summarize_file", "file summarize"),
    ("tag_file", "file tag"),
    ("classify_file", "file classify"),
    ("annotate_files", "file annotate"),
    ("submit_task", "task submit"),
    ("standardize_tags", "tag standardize"),
    ("list_tasks", "task list"),
    ("show_task", "task show"),
    ("list_models", "model list"),
    ("env_names", "env-names"),
    ("list_schemes", "scheme list"),
    ("list_plans", "plan list"),
    ("plan_organization", "organization plan"),
    ("show_plan", "plan show"),
    ("revert_plan", "plan revert"),
    ("apply_plan", "plan apply"),
    ("list_jobs", "job list"),
    ("add_job", "job add"),
    ("remove_job", "job remove"),
];

/// CLI commands with no MCP tool, and why (convention 9).
pub(crate) const PERSON_ONLY: &[(&str, &str)] = &[
    ("config path", "machine setup is withheld from MCP"),
    ("config list", "machine setup is withheld from MCP"),
    ("config show", "machine setup is withheld from MCP"),
    ("config set", "machine setup is withheld from MCP"),
    ("config remove", "machine setup is withheld from MCP"),
    ("config check", "machine setup is withheld from MCP"),
    ("config edit", "machine setup is withheld from MCP"),
    (
        "annotation settle",
        "which file a waiting record of the person's fields belongs to is the person's to say, at a terminal",
    ),
    ("folder private", "privacy markers are set by the person"),
    (
        "folder public",
        "unmarking needs the folder's name typed on a terminal",
    ),
    (
        "install",
        "prints launch flags that grant powers; granting is withheld from MCP",
    ),
    (
        "job run",
        "invoked by the operating system's scheduler; index does the same for agents",
    ),
    ("mcp", "starts the MCP server itself"),
    ("tools", "the same list as MCP tools/list"),
    (
        "run-index",
        "internal: the background worker start_index launches",
    ),
    (
        "run-job",
        "internal: jobs installed before `job run` call it",
    ),
];

/// The CLI command for an MCP tool.
pub(crate) fn cli_command(tool: &str) -> Option<&'static str> {
    OPERATIONS
        .iter()
        .find(|(name, _)| *name == tool)
        .map(|(_, command)| *command)
}
