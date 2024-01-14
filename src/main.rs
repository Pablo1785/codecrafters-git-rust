use std::borrow::Borrow;
#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;
use std::fs::File;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;

use anyhow::Context;
use anyhow::Result;

use anyhow::anyhow;
use anyhow::bail;
use bytes::Buf;
use clap::builder::TypedValueParser;
use clap::Parser;
use clap::Subcommand;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use reqwest::header::CONTENT_TYPE;
use reqwest::StatusCode;
use sha1::{Digest, Sha1};
use thiserror::Error;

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

#[tokio::main]
async fn main() -> Result<()> {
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

fn init() -> Result<()> {
    fs::create_dir(".git")?;
    fs::create_dir(".git/objects")?;
    fs::create_dir(".git/refs")?;
    fs::write(".git/HEAD", "ref: refs/heads/master\n")?;
    Ok(())
}

#[derive(Debug)]
enum ObjectType {
    Tree,
    Blob,
    Commit,
    Tag,
    OfsDelta,
    RefDelta,
}

impl ToString for ObjectType {
    fn to_string(&self) -> String {
        match self {
            ObjectType::Tree => "tree",
            ObjectType::Blob => "blob",
            ObjectType::Commit => "commit",
            ObjectType::Tag => "tag",
            ObjectType::OfsDelta => "ofs-delta",
            ObjectType::RefDelta => "ref-delta",
        }
        .to_string()
    }
}

impl TryFrom<u64> for ObjectType {
    type Error = anyhow::Error;

    fn try_from(value: u64) -> std::prelude::v1::Result<Self, Self::Error> {
        let b = (value & 0b01110000) >> 4;
        let obj_type = match b {
            0b001 => ObjectType::Commit,
            0b010 => ObjectType::Tree,
            0b011 => ObjectType::Blob,
            0b100 => ObjectType::Tag,
            0b110 => ObjectType::OfsDelta,
            0b111 => ObjectType::RefDelta,
            _other => bail!("Unrecognized object type bit string: {:0>8b}", b),
        };
        Ok(obj_type)
    }
}

struct ObjectData {
    r#type: ObjectType,
    content: Vec<u8>,
}

impl ObjectData {
    fn new(object_type: ObjectType, content: &[u8]) -> Self {
        Self {
            r#type: object_type,
            content: content.to_vec(),
        }
    }
    fn blob(content: &[u8]) -> Self {
        Self::new(ObjectType::Blob, content)
    }

    fn build_file_content(&self) -> Vec<u8> {
        let mut content = self.format_header().into_bytes();
        content.extend(&self.content);
        content
    }

    fn hash_bytes(&self) -> Vec<u8> {
        let content = self.build_file_content();

        // Hash it
        let mut hasher = <Sha1 as Digest>::new();
        hasher.update(&content);
        hasher.finalize().to_vec()
    }

    fn hash_hex(&self) -> String {
        hex::encode(self.hash_bytes())
    }

    fn hash_file(&self) -> Result<String> {
        let digest = self.hash_hex();

        // Create object file
        let (dir_name, file_name) = digest.split_at(2);
        let dir_path = PathBuf::from(".git/objects").join(dir_name);
        std::fs::create_dir_all(&dir_path).context("Creating parent directory for the object")?;
        let path = dir_path.join(file_name);
        let file = File::create(path).context("Creating object file...")?;

        // Write to object file
        let mut encoder = ZlibEncoder::new(file, Compression::default());
        encoder
            .write_all(&self.build_file_content())
            .context("Writing object file")?;
        Ok(digest)
    }

    fn format_header(&self) -> String {
        format!("{} {}\x00", self.r#type.to_string(), self.content.len())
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
    } else if b"commit".as_slice() == object_type {
        ObjectType::Commit
    } else {
        ObjectType::Blob
    };

    let content = bytes
        .iter()
        .skip_while(|b| b != &&b'\0')
        .skip(1)
        .cloned()
        .collect::<Vec<_>>();
    Ok(ObjectData::new(object_type, &content))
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
    let (tree_object_names, _unparsed_input) = parse_all_tree_entries(&content)
        .context("Parsing decoded object file content as tree entries")?;
    for name in tree_object_names {
        println!("{name}");
    }
    Ok(())
}

fn parse_all_tree_entries<'a>(input: &'a [u8]) -> ParseResult<'a, Vec<String>> {
    let mut unparsed_input = input;
    let mut output = vec![];
    loop {
        match parse_tree_entry(unparsed_input) {
            Ok((parsed_entry, i)) => {
                unparsed_input = i;
                output.push(parsed_entry);
            }
            Err(ParseError::NoContent { unparsed_input: i }) => {
                let maybe_start_idx = unparsed_input
                    .len()
                    .checked_sub(1)
                    .and_then(|v| v.checked_sub(i.len()));
                unparsed_input = if let Some(start_idx) = maybe_start_idx {
                    &unparsed_input[start_idx..]
                } else {
                    unparsed_input
                };
                break;
            }
            Err(ParseError::Actual(err)) => {
                return Err(err.context("Parsing all tree entries").into())
            }
        }
    }
    Ok((output, unparsed_input))
}

fn parse_tree_entry<'a>(input: &'a [u8]) -> ParseResult<'a, String> {
    let name_bytes: Vec<_> = input
        .iter()
        .skip_while(|b| b != &&b' ')
        .skip(1)
        .take_while(|b| b != &&b'\0')
        .cloned()
        .collect();
    if name_bytes.len() == 0 {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    }
    let to_skip = input.iter().take_while(|&&b| b != b'\0').count();
    let to_skip = to_skip + 20 + 1;
    // while let Some(b) = iter.next() {
    //     total_skip_counter += 1;
    //     if b == &b' ' {
    //         break;
    //     }
    //     if skip_sha_counter > 0 {
    //         skip_sha_counter -= 1;
    //     }
    // }
    // while let Some(b) = iter.next() {
    //     total_skip_counter += 1;
    //     if b == &b'\0' {
    //         break;
    //     }
    //     output.push(*b);
    // }
    // if output.len() == 0 {
    //     return Err(ParseError::NoContent);
    // }
    let unparsed_input = if input.len() == 0 {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    } else if input.len() <= to_skip {
        &input[0..0]
    } else {
        &input[to_skip..]
    };
    let tree_object_name =
        String::from_utf8(name_bytes).context(anyhow!("Decoding tree object name as utf8"))?;
    Ok((tree_object_name, unparsed_input))
}

enum Mode {
    NormalFile,
    Executable,
    SymbolicLink,
    Tree,
    Submodule,
}

impl ToString for Mode {
    fn to_string(&self) -> String {
        match self {
            Mode::NormalFile => "100644",
            Mode::Executable => "100755",
            Mode::SymbolicLink => "120000",
            Mode::Tree => "40000",
            Mode::Submodule => "160000",
        }
        .to_string()
    }
}

struct TreeEntry {
    mode: Mode,
    name: String,
    hash: Vec<u8>,
}

impl TreeEntry {
    fn format_bytes(&self) -> Vec<u8> {
        let mode_name = format!("{} {}\x00", self.mode.to_string(), self.name);
        mode_name
            .into_bytes()
            .into_iter()
            .chain(self.hash.clone().into_iter())
            .collect()
    }
}
fn write_tree() -> Result<()> {
    let (tree_hash, _) = write_subtree(".")?;
    println!("{tree_hash}");
    Ok(())
}

fn write_subtree(dir_path: impl AsRef<Path>) -> Result<(String, ObjectData)> {
    let entries = std::fs::read_dir(dir_path)?
        .collect::<Result<Vec<_>, _>>()
        .context("Could not access one of the entries")?;
    let mut tree_entries = vec![];
    let metadatas = entries
        .iter()
        .map(|e| e.metadata())
        .collect::<Result<Vec<_>, _>>()
        .context("Coult not access one of the entries' metadata")?;
    let mut data = entries
        .into_iter()
        .zip(metadatas.into_iter())
        .collect::<Vec<_>>();
    data.sort_by(|(e1, _), (e2, _)| e1.file_name().cmp(&e2.file_name()));
    for (entry, meta) in data {
        // Ignore .git directory
        if meta.is_dir() && entry.path().ends_with(".git") {
            continue;
        }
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
        let object = if meta.is_dir() {
            let (_, subtree) = write_subtree(entry.path())
                .with_context(|| format!("Could not hash subdirectory: {:#?}", entry.path()))?;
            let ObjectType::Tree = subtree.r#type else {
                panic!("Directories must be saved as 'tree' objects, but this one was not. Path {:#?}; Object type: {}", entry.path(), subtree.r#type.to_string());
            };
            subtree
        } else {
            let content =
                std::fs::read(entry.path()).context("Reading dir entry content to be hashed")?;

            let object = ObjectData::blob(&content);
            object
        };
        tree_entries.push(TreeEntry {
            mode,
            name,
            hash: object.hash_bytes(),
        });
    }
    tree_entries.dedup_by(|obj1, obj2| obj1.name == obj2.name); //  TODO: Figure out why duplicates could happen here
    let content = tree_entries
        .into_iter()
        .map(|e| e.format_bytes())
        .flatten()
        .collect::<Vec<_>>();
    let object = ObjectData {
        r#type: ObjectType::Tree,
        content,
    };
    let tree_hash = object
        .hash_file()
        .context("Saving the main tree object failed")?;
    Ok((tree_hash, object))
}

fn commit_tree(tree_hash: String, parent_commit_hash: String, message: String) -> Result<()> {
    let timestamp = std::time::SystemTime::now()
        .elapsed()
        .context("Getting commit timestamp")?
        .as_millis();
    let content = format!(
        "tree {}\nparent {}\nauthor John Doe <john.doe@example.com> {} -0700\n\n{}\n",
        tree_hash, parent_commit_hash, timestamp, message
    )
    .into_bytes();
    let object = ObjectData::new(ObjectType::Commit, &content);
    let digest = object.hash_file().context("Saving commit object")?;
    println!("{digest}");
    Ok(())
}

async fn clone(url: reqwest::Url, target_dir_path: PathBuf) -> Result<()> {
    let refs_url = {
        let mut refs_url = url
            .join("info/refs")
            .context("Joining base URL with refs path")?;
        refs_url.set_query(Some("service=git-upload-pack"));
        refs_url
    };
    let res = reqwest::get(refs_url.clone())
        .await?
        .error_for_status()
        .context("Fetching refs MUST return 200, but didn't")?;
    let smart_reply_bytes = res.bytes().await.context("Reading 'info/refs' response")?;
    let smart_reply_input = smart_reply_bytes.chunk();
    // Parse initial line
    let (mut lines, smart_reply_input) = match parse_pkt_line(smart_reply_input) {
        Ok((content, rest)) => (vec![content], rest),
        Err(ParseError::NoContent { unparsed_input }) => {
            return Err(anyhow!(
                "Git clone parsing first line of smart reply. Unparsed input len: {}",
                unparsed_input.len()
            ))
        }
        Err(ParseError::Actual(_err)) => {
            return Err(anyhow!("Git clone parsing initial smart reply")); // TODO: Use the actual err to maintain context info
        }
    };
    let (_, mut smart_reply_input) = parse_bytes(&smart_reply_input, b"0000")
        .context("Parsing null byte between header and content in ref discovery response")?;
    loop {
        match parse_pkt_line(smart_reply_input) {
            Ok((content, rest)) => {
                lines.push(content);
                smart_reply_input = rest;
            }
            Err(ParseError::NoContent { .. }) => break,
            Err(ParseError::Actual(_err)) => {
                return Err(anyhow!("Git clone parsing initial smart reply")); // TODO: Use err value to maintain context
            }
        }
    }
    println!("Parsed lines: {:#?}", lines);
    let mut head_iter = lines[1].split('\0');
    let head_ref = head_iter
        .next()
        .ok_or(anyhow!("Second line must contain a null byte"))?;
    let cap_list = head_iter.next().ok_or(anyhow!(
        "Second line must contain a list of capabilities that follow a null byte"
    ))?;
    let head_ref_id = head_ref
        .split(' ')
        .next()
        .ok_or(anyhow!("Head ref must contain a space"))?;
    let want_cap_list = format!("want {}\n", cap_list);
    let want_cap_list_len: u32 = want_cap_list
        .len()
        .try_into()
        .context("Converting cap list len to u32")?;
    let want_cap_list_len = want_cap_list_len + 4; // Include the initial 4 bytes in the total length
    let want_cap_list_len = hex::encode(want_cap_list_len.to_be_bytes())
        .chars()
        .skip(4)
        .collect::<String>();
    let want_cap_list = format!("{}{}", want_cap_list_len, want_cap_list);
    println!("Want cap list: {}", want_cap_list);
    let want_head_ref = format!("want {}\n", head_ref_id);
    let want_head_ref_len: u32 = want_head_ref
        .len()
        .try_into()
        .context("Converting head ref len to u32")?;
    let want_head_ref_len = want_head_ref_len + 4; // Include the initial 4 bytes in the total length
    let want_head_ref_len = hex::encode(want_head_ref_len.to_be_bytes())
        .chars()
        .skip(4)
        .collect::<String>();
    let want_head_ref = format!("{}{}", want_head_ref_len, want_head_ref);
    println!("Want head ref: {}", want_head_ref);
    let want_list = format!("{}", want_head_ref);
    let undocumented_null_byte = "0000";
    let have_list = "";
    let compute_request = format!(
        "{}{}{}0009done\n",
        want_list, undocumented_null_byte, have_list
    );
    println!("Compute request:\n{}", compute_request);

    let git_upload_pack_url = url
        .join("git-upload-pack")
        .context("Joining base url with git upload pack service name in clone")?;
    let res = reqwest::Client::new()
        .post(git_upload_pack_url)
        .body(compute_request)
        .header(CONTENT_TYPE, "application/x-git-upload-pack-request")
        .send()
        .await
        .context("First negotiation request")?;
    let res = res
        .error_for_status()
        .expect("Should receive 200 negotiation response");
    let res_bytes = res
        .bytes()
        .await
        .context("Getting negotiation response bytes")?;
    assert!(res_bytes.len() > 0);
    let nak = b"0008NAK\n";
    println!("Len before NAK skip: {}", res_bytes.len());
    let res_bytes: Vec<_> = res_bytes
        .into_iter()
        .zip(nak.into_iter().chain(b"\0".into_iter().cycle()))
        .skip_while(|(b, nak_b)| &b == nak_b)
        .map(|(b, _)| b)
        .collect(); // Skip "NAK" pkt line
    println!("Len after NAK skip: {}", res_bytes.len());
    let bitstring: String = res_bytes
        .iter()
        .skip(12)
        .map(|b| format!("{:0>8b};", b))
        .collect();
    println!(
        "Raw bitstring: {}",
        bitstring.chars().take(200).collect::<String>()
    );
    let (parsed_pack_file, _unparsed_input) =
        parse_pack_file(&res_bytes).context("Parsing PACK file response")?;
    println!("Parsed PACK file response: {}", parsed_pack_file);
    todo!()
}

#[derive(Debug, Error)]
enum ParseError<I> {
    #[error(transparent)]
    Actual(#[from] anyhow::Error),
    #[error("No more content to parse")]
    NoContent { unparsed_input: I },
}

type ParseResult<'a, T> = core::result::Result<(T, &'a [u8]), ParseError<Vec<u8>>>;

/// Parse one pkt line
fn parse_pkt_line<'a>(input: &'a [u8]) -> ParseResult<'a, String> {
    let content_len_header_size = std::mem::size_of::<u32>();
    if input.len() < content_len_header_size {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    }
    let (content_len_bytes, input) = input.split_at(content_len_header_size);

    let content_len_bytes = hex::decode(content_len_bytes).context("Decoding pkt-line length")?;
    let content_len_bytes = if content_len_bytes.len() < 4 {
        let pad_len = 4 - content_len_bytes.len();
        let mut padded_bytes = vec![0u8; 4];
        for (idx, b) in content_len_bytes.into_iter().enumerate() {
            padded_bytes[pad_len + idx] = b;
        }
        padded_bytes
    } else {
        content_len_bytes
    };
    let content_len: usize = u32::from_ne_bytes(
        content_len_bytes
            .try_into()
            .expect("Content len must be checked to be exactly 4 bytes at this point"),
    )
    .try_into()
    .context("Converting u64 to usize for pkt-line content length")?;
    if content_len == 0 {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    }

    let actual_pkt_line_len = input
        .iter()
        .cloned()
        .enumerate()
        .take_while(|(idx, curr_byte)| idx < &content_len && curr_byte != &b'\n')
        .count();
    let (content, input) = input.split_at(actual_pkt_line_len);
    let content = String::from_utf8(content.to_vec()).context("Content was not valid UTF-8.")?;
    let split_idx = if input.len() > 0 && input[0] == b'\n' {
        1
    } else {
        0
    };
    let (_line_feed, input) = input.split_at(split_idx);

    Ok((content, input))
}

fn parse_bytes<'a, 'b>(input: &'a [u8], value: &'b [u8]) -> ParseResult<'a, String> {
    if value.len() > input.len() {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    }
    let parsed_len = input
        .iter()
        .zip(value.iter())
        .take_while(|(i, b)| i == b)
        .count();
    let (parsed_bytes, input) = input.split_at(parsed_len);
    let parsed_value =
        String::from_utf8(parsed_bytes.to_vec()).context(anyhow!("Parsing bytes: {:#?}", value))?;
    Ok((parsed_value, input))
}

fn parse_pack_file<'a>(input: &'a [u8]) -> ParseResult<'a, String> {
    let pack = b"PACK";
    let mut iter = input.iter().enumerate();
    let mut object_count = Vec::with_capacity(4);
    while let Some((idx, b)) = iter.next() {
        if idx < pack.len() {
            // PACK string tag
            if &pack[idx] == b {
                continue;
            } else {
                return Err(anyhow!(
                    "Invalid PACK header: there was no PACK string tag in the header"
                )
                .into());
            }
        } else if idx < 8 {
            // Version number
            continue;
        } else if idx < 12 {
            object_count.push(*b);
        } else {
            // Finished
            break;
        }
    }
    drop(iter); // iter is not needed anymore
    let object_count = object_count; // Ignore "PACK" and version number, 4 bytes each
    let object_count: u32 = u32::from_be_bytes(
        object_count
            .try_into()
            .map_err(|_| anyhow!("There must be 4b object count in the header"))?,
    );
    println!("Object count: {}", object_count);
    let mut total_skip = 12; // Ignore header
    for i in 0..object_count {
        let object_type_size_len = input
            .iter()
            .skip(total_skip)
            .take_while(|&&b| (0b10000000 & b) > 0)
            .count()
            + 1; // Each type/size byte starts with a '1', last byte starts with a '0' so take one extra
        let object_type_size: Vec<_> = input
            .iter()
            .skip(total_skip)
            .take(object_type_size_len)
            .map(|&b| b as u64)
            .collect();
        total_skip += object_type_size.len();
        let object_type = ObjectType::try_from(object_type_size[0])
            .context("Parsing object type in PACK response")?;
        println!("Detected {}th object type: {:#?}", i, object_type);
        println!(
            "Bytes len of the object type/size header: {}",
            object_type_size.len()
        );
        let first_line: u64 = 0b1111 & object_type_size[0];
        let mut size: u64 = first_line; // TODO: Expand to arbitrary bit length
        let mut bit_shift = 4;
        for size_byte in object_type_size.iter().skip(1) {
            size = size | ((size_byte & 0b1111111) << bit_shift);
            bit_shift += 7;
        }
        println!("Size of expanded {}th object: {}", i, size);
        if let ObjectType::RefDelta = object_type {
            total_skip += 20;
        }
        let mut buf = vec![];
        let mut z = ZlibDecoder::new(if total_skip < input.len() {
            &input[total_skip..]
        } else {
            &input[0..0]
        });
        z.read_to_end(&mut buf)
            .context("Decoding object data from PACK file")?;

        total_skip += z.total_in() as usize;
    }
    todo!()
}
