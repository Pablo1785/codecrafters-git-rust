#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;

use std::io::Read;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;

use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;

use anyhow::anyhow;

use bytes::Buf;
use clap::Parser;
use cli::run_command;
use cli::Cli;

use flate2::read::ZlibDecoder;

use reqwest::header::CONTENT_TYPE;
use sha1::Digest;
use thiserror::Error;

use crate::command::init;
use crate::object::ObjectData;
use crate::object::ObjectType;

mod cli;
mod command;
mod object;
mod tree;

#[tokio::main]
async fn main() -> Result<()> {
    let cmd = Cli::parse();
    run_command(cmd.command).await?;
    Ok(())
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
    let (objects, _unparsed_input) =
        parse_pack_file(&res_bytes).context("Parsing PACK file response")?;

    println!("Parsed PACK file response successfully.");
    let curr_dir = std::env::current_dir().context("Saving initial directory path")?;
    std::env::set_current_dir(target_dir_path)
        .context("Changing current directory to the clone target directory")?;
    let maybe_init = init().context("Initializing new repository to clone into");
    let maybe_objects = objects
        .into_iter()
        .enumerate()
        .map(|(idx, object)| {
            object
                .hash_file()
                .context(anyhow!("Hashing {}th object", idx))
        })
        .collect::<Result<Vec<_>, _>>();
    maybe_init.and(maybe_objects).or_else(|err| {
        std::env::set_current_dir(curr_dir).expect("Changing back to pre-clone directory must succeed, because changing initial directory succeeded");
        Err(err)
    })?;
    Ok(())
}

#[derive(Debug, Error)]
pub(crate) enum ParseError<I> {
    #[error(transparent)]
    Actual(#[from] anyhow::Error),
    #[error("No more content to parse")]
    NoContent { unparsed_input: I },
}

pub(crate) type ParseResult<'a, T> = core::result::Result<(T, &'a [u8]), ParseError<Vec<u8>>>;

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

fn parse_pack_file<'a>(input: &'a [u8]) -> ParseResult<'a, Vec<ObjectData>> {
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
    let mut objects = Vec::with_capacity(object_count as usize);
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
        let mut content = vec![];
        let mut z = ZlibDecoder::new(if total_skip < input.len() {
            &input[total_skip..]
        } else {
            &input[0..0]
        });
        z.read_to_end(&mut content)
            .context("Decoding object data from PACK file")?;

        let obj = ObjectData::new(object_type, &content);
        objects.push(obj);
        total_skip += z.total_in() as usize;
    }
    let unparsed_input = if total_skip < input.len() {
        let (_, i) = input.split_at(total_skip);
        i
    } else {
        &input[0..0]
    };
    if unparsed_input.len() != 20 {
        return Err(ParseError::Actual(anyhow!(
            "PACK files must end with a 20-byte hash, got {} bytes instead",
            unparsed_input.len()
        )));
    }
    Ok((objects, unparsed_input))
}
