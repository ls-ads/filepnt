mod content;
mod fs_scope;
mod inventory;
mod jobs;
mod mcp;
mod organize;
mod policy;
mod viewer;

use std::{
    io::{IsTerminal, Read},
    path::PathBuf,
};

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "Inventory files and follow their history")]
struct Args {
    /// SQLite database path, outside the directory being inventoried.
    #[arg(long)]
    db: PathBuf,
    /// Directory this process is scoped to.
    #[arg(long)]
    root: PathBuf,
    /// Local JSON configuration for optional converters.
    #[arg(long)]
    adapters: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record a metadata snapshot and its changes.
    Index,
    #[command(hide = true)]
    RunIndex { id: i64 },
    /// Show the status of an inventory run.
    RunStatus { id: i64 },
    /// List the latest successful inventory as JSON.
    Files {
        #[arg(long, default_value_t = 0)]
        after: i64,
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Read recent events as JSON.
    History {
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Inspect variable names in an explicitly selected root-relative .env file.
    EnvNames { path: PathBuf },
    /// List organization presets and their components.
    Schemes,
    /// List recent organization and undo plans.
    Plans,
    /// Index the root and preview organization.
    Plan {
        #[arg(long)]
        scheme: String,
        #[arg(long)]
        order: Option<String>,
    },
    /// Inspect a saved plan.
    ShowPlan {
        id: i64,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Apply the ready items of a reviewed plan.
    Apply { id: i64 },
    /// Index the root and preview reversing a plan's completed moves.
    Undo { id: i64 },
    /// Read a bounded text page from an indexed file.
    Read {
        file_id: i64,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 4000)]
        limit: usize,
        /// Include a reduced JPEG after local OCR and secret checks.
        #[arg(long)]
        image: bool,
    },
    /// Save a revision-bound annotation supplied as JSON on stdin.
    Annotate { file_id: i64 },
    /// Schedule metadata-only scans at a fixed minute interval.
    Install {
        #[arg(long)]
        minutes: u32,
    },
    /// List scheduled scans and their most recent run.
    Jobs,
    /// Remove a scheduled scan.
    Uninstall { id: String },
    /// Execute an installed job.
    RunJob { id: String },
    /// Follow events in an interactive terminal.
    View,
    /// Serve inventory tools over local MCP stdio.
    Mcp {
        /// Enable the tool that returns dotenv variable names.
        #[arg(long)]
        allow_env_names: bool,
        /// Expose model-readable file extracts and annotation writes.
        #[arg(long)]
        allow_content: bool,
        /// Allow explicit JPEG samples in MCP content results.
        #[arg(long, requires = "allow_content")]
        allow_vision: bool,
        /// Let the MCP process apply reviewed move plans.
        #[arg(long)]
        allow_apply: bool,
        /// Let the MCP process install or remove scheduled jobs.
        #[arg(long)]
        allow_schedule: bool,
    },
}

fn main() -> Result<()> {
    let args = Args::parse();
    if matches!(args.command, Command::View)
        && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
    {
        bail!("view requires an interactive terminal");
    }
    let mut inventory = inventory::Inventory::open(&args.db, &args.root)?;
    if let Some(path) = &args.adapters {
        inventory.adapters = content::load_adapters(path)?;
    }
    let result = match args.command {
        Command::Index => inventory.scan("cli")?,
        Command::RunIndex { id } => inventory.run_index(id)?,
        Command::RunStatus { id } => inventory.run_status(id)?,
        Command::Files { after, limit } => inventory.files(after, limit)?,
        Command::History { limit } => inventory.history(limit)?,
        Command::EnvNames { path } => policy::env_names(inventory.root(), &path)?,
        Command::Schemes => organize::schemes(),
        Command::Plans => inventory.plans(50)?,
        Command::Plan { scheme, order } => inventory.plan(&scheme, order.as_deref(), "cli")?,
        Command::ShowPlan { id, after } => inventory.show_plan(id, after)?,
        Command::Apply { id } => inventory.apply(id, "cli")?,
        Command::Undo { id } => inventory.undo(id, "cli")?,
        Command::Read {
            file_id,
            offset,
            limit,
            image,
        } => inventory.read_file(file_id, offset, limit, image)?,
        Command::Annotate { file_id } => {
            let mut input = Vec::new();
            std::io::stdin()
                .take(64 * 1024 + 1)
                .read_to_end(&mut input)?;
            if input.len() > 64 * 1024 {
                bail!("annotation JSON exceeds size limit");
            }
            inventory.annotate_file(file_id, serde_json::from_slice(&input)?, "cli")?
        }
        Command::Install { minutes } => inventory.install(minutes, "cli")?,
        Command::Jobs => inventory.jobs()?,
        Command::Uninstall { id } => inventory.uninstall(&id, "cli")?,
        Command::RunJob { id } => inventory.run_job(&id)?,
        Command::View => return viewer::run(&inventory),
        Command::Mcp {
            allow_env_names,
            allow_content,
            allow_vision,
            allow_apply,
            allow_schedule,
        } => {
            return mcp::serve(
                &mut inventory,
                mcp::Permissions {
                    env_names: allow_env_names,
                    content: allow_content,
                    vision: allow_vision,
                    apply: allow_apply,
                    schedule: allow_schedule,
                },
            );
        }
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
