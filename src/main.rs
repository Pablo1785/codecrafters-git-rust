#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;

use anyhow::anyhow;
use anyhow::Result;

use clap::Parser;
use clap::Subcommand;

/// Simple program to greet a person
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
#[command(propagate_version = true)]
struct Cli {
    /// Name of the command
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Adds files to myapp
    Init,
}

fn main() -> Result<()> {
    let cmd = Cli::parse();
    if let Commands::Init = cmd.command {
        init()?;
        println!("Initialized git directory");
    } else {
        println!("unsupported command: {:#?}", cmd.command);
    }
    Ok(())
}

fn init() -> Result<()> {
    fs::create_dir(".git")?;
    fs::create_dir(".git/objects")?;
    fs::create_dir(".git/refs")?;
    fs::write(".git/HEAD", "ref: refs/heads/master\n")?;
    Ok(())
}
