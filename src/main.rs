#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;
use std::fs::File;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;

use clap::builder::TypedValueParser;
use clap::Parser;
use clap::Subcommand;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use sha1::{Digest, Sha1};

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
    HashObject {
        #[arg(short = 'w', value_parser = clap::builder::NonEmptyStringValueParser::new())]
        file_path: String,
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
        Commands::HashObject { file_path } => hash_file(&file_path)
            .with_context(|| format!("Called hash-file for this file: {}", &file_path))?,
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
    let file_reader = BufReader::new(std::fs::File::open(path).context("Opening file")?);
    let decoded = ZlibDecoder::new(file_reader)
        .bytes()
        .skip_while(|b| b.is_ok() && b.as_ref().unwrap() != &0)
        .skip(1)
        .collect::<Result<Vec<_>, _>>()
        .context("Decoding the contents")?;
    let mut out = std::io::stdout().lock();
    out.write_all(&decoded).context("Writing to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}

fn hash_file(file_path: &str) -> Result<()> {
    // Build hashable content
    let read_content = std::fs::read(file_path).context("Reading file")?;
    let mut content = format!("blob {}\x00", read_content.len()).into_bytes();
    content.extend(read_content);

    // Hash it
    let mut hasher = Sha1::new();
    hasher.update(&content);
    let digest = hex::encode(hasher.finalize());

    // Create object file
    let (dir_name, file_name) = digest.split_at(2);
    let dir_path = PathBuf::from(".git/objects").join(dir_name);
    std::fs::create_dir_all(&dir_path).context("Creating parent directory for the object")?;
    let path = dir_path.join(file_name);
    let file = File::create(path).context("Creating object file")?;

    // Write to object file
    let mut encoder = ZlibEncoder::new(file, Compression::default());
    encoder.write_all(&content).context("Writing object file")?;

    // Write hash to STDOUT
    let mut out = std::io::stdout().lock();
    out.write_all(digest.as_bytes())
        .context("Writing object hash to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}
