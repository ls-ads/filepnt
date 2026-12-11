mod inventory;
mod mcp;
mod policy;
mod viewer;

use std::{io::IsTerminal, path::PathBuf};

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
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record a metadata snapshot and its changes.
    Index,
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
    /// Follow events in an interactive terminal.
    View,
    /// Serve inventory tools over local MCP stdio.
    Mcp {
        /// Enable the tool that returns dotenv variable names.
        #[arg(long)]
        allow_env_names: bool,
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
    let result = match args.command {
        Command::Index => inventory.scan("cli")?,
        Command::Files { after, limit } => inventory.files(after, limit)?,
        Command::History { limit } => inventory.history(limit)?,
        Command::EnvNames { path } => policy::env_names(inventory.root(), &path)?,
        Command::View => return viewer::run(&inventory),
        Command::Mcp { allow_env_names } => return mcp::serve(&mut inventory, allow_env_names),
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
