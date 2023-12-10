#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use anyhow::anyhow;
use anyhow::Context;
use anyhow::Result;

use clap::builder::TypedValueParser;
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
        #[arg(short = 'p', value_parser = clap::builder::NonEmptyStringValueParser::new().try_map(verify_sha1_length))]
        object_hash: String,
    },
}

fn verify_sha1_length(value: String) -> Result<String, String> {
    if value.len() != 40 {
        Err(format!(
            "SHA1 strings must be exactly 40 characters long, actual length: {}",
            value.len()
        ))
    } else {
        Ok(value)
    }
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
    let (dir_name, file_name) = object_hash.split_at(2);
    let path = PathBuf::from(".git/objects").join(dir_name).join(file_name);
    let mut decoder = ZlibDecoder::new(std::fs::File::open(path).context("Opening file")?);
    let mut out = std::io::stdout().lock();
    std::io::copy(&mut decoder, &mut out).context("Writing to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}
