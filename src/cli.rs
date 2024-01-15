use std::{path::PathBuf, str::FromStr};

use clap::{builder::TypedValueParser, command, Parser, Subcommand};

use crate::{
    clone,
    command::{cat_file, commit_tree, hash_file, init, ls_tree, write_tree},
};
use anyhow::{Context, Result};

/// Simple program to greet a person
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
#[command(propagate_version = true)]
pub struct Cli {
    /// Name of the command
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Adds files to myapp
    Init,
    CatFile {
        #[arg(short = 'p', value_parser = sha1_value_parser())]
        object_hash: String,
    },
    HashObject {
        #[arg(short = 'w', value_parser = clap::builder::NonEmptyStringValueParser::new())]
        file_path: String,
    },
    LsTree {
        #[arg(long = "name-only", value_parser = sha1_value_parser())]
        tree_hash: String,
    },
    WriteTree,
    CommitTree {
        #[arg(required = true)]
        tree_hash: String,
        #[arg(short = 'p', value_parser = sha1_value_parser())]
        parent_commit_hash: String,
        #[arg(short = 'm', value_parser = one_line_value_parser())]
        message: String,
    },
    Clone {
        #[arg(required = true, value_parser = url_parser())]
        url: reqwest::Url,
        #[arg(required = true, value_parser = path_parser())]
        target_dir: PathBuf,
    },
}

fn path_parser() -> impl TypedValueParser {
    clap::builder::NonEmptyStringValueParser::new().try_map(verify_path)
}

fn verify_path(value: String) -> Result<PathBuf, String> {
    PathBuf::from_str(&value).map_err(|e| e.to_string())
}

fn url_parser() -> impl TypedValueParser {
    clap::builder::NonEmptyStringValueParser::new().try_map(verify_url)
}

fn verify_url(value: String) -> Result<reqwest::Url, String> {
    let value = if value.ends_with("/") {
        value
    } else {
        value + "/"
    };
    reqwest::Url::from_str(&value).map_err(|e| e.to_string())
}

fn one_line_value_parser() -> impl TypedValueParser {
    clap::builder::NonEmptyStringValueParser::new().try_map(verify_single_line)
}

fn verify_single_line(value: String) -> Result<String, String> {
    let line_count = value.lines().count();
    if line_count > 1 {
        Err(format!(
            "commit messages must be single-line, yours contained {} lines. Your message: {}",
            line_count, value
        ))
    } else {
        Ok(value)
    }
}

fn sha1_value_parser() -> impl TypedValueParser {
    clap::builder::NonEmptyStringValueParser::new().try_map(verify_sha1_length)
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

pub async fn run_command(command: Commands) -> Result<()> {
    match command {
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
        Commands::LsTree { tree_hash } => ls_tree(&tree_hash)
            .with_context(|| format!("Called ls-tree for this object hash: {}", &tree_hash))?,
        Commands::WriteTree => {
            write_tree().context("Called write-tree")?;
            ()
        }
        Commands::CommitTree {
            tree_hash,
            parent_commit_hash,
            message,
        } => commit_tree(tree_hash, parent_commit_hash, message).context("Called commit-tree")?,
        Commands::Clone { url, target_dir } => {
            clone(url, target_dir).await.context("Called clone")?
        }
    }
    Ok(())
}
