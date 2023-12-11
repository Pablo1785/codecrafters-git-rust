#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;
use std::fs::File;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;

use anyhow::anyhow;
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
        Commands::LsTree { tree_hash } => ls_tree(&tree_hash)
            .with_context(|| format!("Called ls-tree for this object hash: {}", &tree_hash))?,
        Commands::WriteTree => write_tree().context("Called write-tree")?,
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

enum ObjectType {
    Tree,
    Blob,
}

impl ToString for ObjectType {
    fn to_string(&self) -> String {
        match self {
            ObjectType::Tree => "tree",
            ObjectType::Blob => "blob",
        }
        .to_string()
    }
}

struct ObjectData {
    r#type: ObjectType,
    size: usize,
    content: Vec<u8>,
}

impl ObjectData {
    fn new(object_type: ObjectType, content: &[u8]) -> Self {
        Self {
            r#type: object_type,
            size: content.len(),
            content: content.to_vec(),
        }
    }
    fn tree(content: &[u8]) -> Self {
        Self::new(ObjectType::Tree, content)
    }
    fn blob(content: &[u8]) -> Self {
        Self::new(ObjectType::Blob, content)
    }

    fn build_file_content(&self) -> Vec<u8> {
        let mut content =
            format!("{} {}\x00", self.r#type.to_string(), self.content.len()).into_bytes();
        content.extend(&self.content);
        content
    }

    fn hash(&self) -> String {
        let content = self.build_file_content();

        // Hash it
        let mut hasher = Sha1::new();
        hasher.update(&content);
        hex::encode(hasher.finalize())
    }

    fn hash_file(&self) -> Result<String> {
        let digest = self.hash();

        // Create object file
        let (dir_name, file_name) = digest.split_at(2);
        let dir_path = PathBuf::from(".git/objects").join(dir_name);
        std::fs::create_dir_all(&dir_path).context("Creating parent directory for the object")?;
        let path = dir_path.join(file_name);
        let file = File::create(path).context("Creating object file")?;

        // Write to object file
        let mut encoder = ZlibEncoder::new(file, Compression::default());
        encoder
            .write_all(&self.build_file_content())
            .context("Writing object file")?;
        Ok(digest)
    }
}

fn get_decoded_object_file_content(object_hash: &str) -> Result<ObjectData> {
    let (dir_name, file_name) = object_hash.split_at(2);
    let path = PathBuf::from(".git/objects").join(dir_name).join(file_name);
    let file_reader = BufReader::new(std::fs::File::open(path).context("Opening file")?);
    let bytes = ZlibDecoder::new(file_reader)
        .bytes()
        .collect::<Result<Vec<_>, _>>()
        .context("Decoding the contents")?;

    let object_type = bytes
        .iter()
        .take_while(|b| b != &&b' ')
        .cloned()
        .collect::<Vec<_>>();
    let object_type = if b"tree".as_slice() == object_type {
        ObjectType::Tree
    } else {
        ObjectType::Blob
    };

    let object_size = bytes
        .iter()
        .skip_while(|b| b != &&b' ')
        .skip(1)
        .take_while(|b| b != &&b'\0')
        .cloned()
        .collect::<Vec<_>>();
    let object_size =
        String::from_utf8(object_size).context("Converting object size bytes to UTF-8 string")?;
    let object_size = usize::from_str_radix(&object_size, 10)
        .context("Parsing object size number string to decimal")?;

    let content = bytes
        .iter()
        .skip_while(|b| b != &&b' ')
        .skip(1)
        .skip_while(|b| b != &&b'\0')
        .skip(1)
        .cloned()
        .collect::<Vec<_>>();
    Ok(ObjectData {
        r#type: object_type,
        content,
        size: object_size,
    })
}

fn cat_file(object_hash: &str) -> Result<()> {
    let ObjectData { content, .. } = get_decoded_object_file_content(object_hash)?;
    let mut out = std::io::stdout().lock();
    out.write_all(&content).context("Writing to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}

fn hash_file(file_path: &str) -> Result<()> {
    // Build hashable content
    let read_content = std::fs::read(file_path).context("Reading file")?;
    let object = ObjectData::blob(&read_content);
    let digest = object.hash_file()?;

    // Write hash to STDOUT
    let mut out = std::io::stdout().lock();
    out.write_all(digest.as_bytes())
        .context("Writing object hash to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}

fn ls_tree(tree_hash: &str) -> Result<()> {
    let ObjectData { content, .. } = get_decoded_object_file_content(tree_hash)?;
    let (_, tree_object_names) = parse_all_tree_entries(&content)?;

    for name in tree_object_names {
        println!("{name}");
    }
    Ok(())
}

fn parse_all_tree_entries(input: &[u8]) -> Result<(&[u8], Vec<String>)> {
    let mut unparsed_input = input;
    let mut output = vec![];
    while let Ok((i, o)) = parse_tree_entry(unparsed_input) {
        unparsed_input = i;
        output.push(o);
    }
    Ok((unparsed_input, output))
}

fn parse_tree_entry(input: &[u8]) -> Result<(&[u8], String)> {
    let mut total_skip_counter = 0;
    let mut output = vec![];
    let mut skip_sha_counter = 41;
    let mut iter = input.into_iter();
    while let Some(b) = iter.next() {
        total_skip_counter += 1;
        if b == &b' ' {
            break;
        }
        if skip_sha_counter > 0 {
            skip_sha_counter -= 1;
        }
    }
    while let Some(b) = iter.next() {
        total_skip_counter += 1;
        if b == &b'\0' {
            break;
        }
        output.push(*b);
    }
    if output.len() == 0 {
        return Err(anyhow!("No tree object name to parse"));
    }
    let unparsed_input = &input[total_skip_counter..];
    let tree_object_name = String::from_utf8(output)?;
    Ok((unparsed_input, tree_object_name))
}

enum Mode {
    NormalFile,
    Executable,
    SymbolicLink,
    Tree,
    Submodule,
}

struct TreeEntry {
    mode: Mode,
    name: String,
    hash: [u8; 40],
}

fn write_tree() -> Result<()> {
    let entries = std::fs::read_dir(".")?;
    let mut tree_entries = vec![];
    for entry in entries {
        let entry = entry.context("Coult not read one of the entries")?;
        let meta = entry
            .metadata()
            .context("Could not access entry metadata")?;
        let mode = if meta.is_dir() {
            Mode::Tree
        } else if meta.is_symlink() {
            Mode::SymbolicLink
        } else if 0o111 == meta.permissions().mode() {
            Mode::Executable
        } else {
            Mode::NormalFile
        };
        let name = entry
            .file_name()
            .to_str()
            .ok_or_else(|| anyhow!("Invalid unicode filename: {:#?}", entry.file_name()))?
            .to_string();
        tree_entries.push(TreeEntry {
            mode,
            name,
            hash: todo!(),
        });
    }
    let object = ObjectData {
        r#type: ObjectType::Tree,
        size: todo!(),
        content: todo!(),
    };
    todo!()
}
