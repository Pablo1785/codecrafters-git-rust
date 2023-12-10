#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::anyhow;
use anyhow::Context;
use anyhow::Result;

use clap::Parser;
use clap::Subcommand;
use flate2::read::ZlibDecoder;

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
    CatFile {
        #[arg(short = 'p')]
        object_hash: String,
    },
}

fn main() -> Result<()> {
    let cmd = Cli::parse();
    match cmd.command {
        Commands::Init => {
            init()?;
            println!("Initialized git directory");
        }
        Commands::CatFile { object_hash } => {
            cat_file(&object_hash).with_context(|| {
                format!("Called cat-file for this object hash: {}", &object_hash)
            })?;
        }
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

fn cat_file(object_hash: &str) -> Result<()> {
    let path = PathBuf::from(".git/objects").join(&object_hash);
    let mut decoder = ZlibDecoder::new(std::fs::File::open(path).context("Opening file")?);
    let mut out = std::io::stdout().lock();
    std::io::copy(&mut decoder, &mut out).context("Writing to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}
