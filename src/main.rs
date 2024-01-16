use std::collections::HashMap;
#[allow(unused_imports)]
use std::env;
#[allow(unused_imports)]
use std::fs;

use std::io::Read;

use std::path::PathBuf;

use anyhow::Context;
use anyhow::Result;

use anyhow::anyhow;

use anyhow::bail;
use bytes::Buf;
use clap::Parser;
use cli::run_command;
use cli::Cli;

use flate2::read::ZlibDecoder;

use object::parse_object_in_pack_file;
use object::parse_pack_file;
use object::save_objects_as_files;
use reqwest::header::CONTENT_TYPE;
use thiserror::Error;

use crate::command::init;
use crate::object::ObjectDataRaw;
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
    let mut head_iter = lines[1].split('\0');
    let head_ref = head_iter
        .next()
        .ok_or(anyhow!("Second line must contain a null byte"))?;
    let _cap_list = head_iter.next().ok_or(anyhow!(
        "Second line must contain a list of capabilities that follow a null byte"
    ))?;
    let head_ref_id = head_ref
        .split(' ')
        .next()
        .ok_or(anyhow!("Head ref must contain a space"))?;
    // let want_cap_list = format!("want {}\n", cap_list);
    // let want_cap_list_len: u32 = want_cap_list
    //     .len()
    //     .try_into()
    //     .context("Converting cap list len to u32")?;
    // let want_cap_list_len = want_cap_list_len + 4; // Include the initial 4 bytes in the total length
    // let want_cap_list_len = hex::encode(want_cap_list_len.to_be_bytes())
    //     .chars()
    //     .skip(4)
    //     .collect::<String>();
    // let want_cap_list = format!("{}{}", want_cap_list_len, want_cap_list);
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
    let want_list = format!("{}", want_head_ref);
    let undocumented_null_byte = "0000";
    let have_list = "";
    let compute_request = format!(
        "{}{}{}0009done\n",
        want_list, undocumented_null_byte, have_list
    );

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
    if res_bytes.len() == 0 {
        bail!("Received an empty negotiation response.")
    }
    let nak = b"0008NAK\n";
    let res_bytes = res_bytes.strip_prefix(nak).ok_or(anyhow!(
        "Negotiation response must start with header: {:#?}",
        nak
    ))?; // Skip "NAK" pkt line
    let (objects, _unparsed_input) =
        parse_pack_file(&res_bytes).context("Parsing PACK file response")?;

    let original_dir = std::env::current_dir().context("Saving initial directory path")?;
    std::fs::create_dir_all(&target_dir_path).context("Creating clone target directory")?;
    let maybe_cd = std::env::set_current_dir(&target_dir_path)
        .context("Changing current directory to the clone target directory");
    let maybe_curr_dir =
        std::env::current_dir().context("Getting current dir in the clone target directory");
    let maybe_init = init().context("Initializing new repository to clone into");
    let maybe_objects = maybe_curr_dir.and_then(|curr_dir| {
        objects
            .into_iter()
            .enumerate()
            .map(|(idx, object)| {
                object
                    .save_as_git_object_file()
                    .context(anyhow!("Hashing {}th object", idx))
                    .map(|digest| {
                        println!("Object type: {} {}", object.r#type.to_string(), digest);
                        (digest, object)
                    })
            })
            .collect::<Result<HashMap<_, _>, _>>()
            .and_then(|object_map| {
                save_objects_as_files(object_map, &curr_dir).context("Saving git objects as files")
            })
    });
    maybe_cd.and(maybe_init).and(maybe_objects).or_else(|err| {
        std::env::set_current_dir(original_dir).expect("Changing back to pre-clone directory must succeed, because changing initial directory succeeded");
        std::fs::remove_dir_all(target_dir_path).expect("Deleting clone target directory must succeed, because creating it succeeded");
        Err(err)
    })?;
    Ok(())
}

#[derive(Debug, Error)]
pub enum ParseError<I> {
    #[error(transparent)]
    Actual(#[from] anyhow::Error),
    #[error("No more content to parse")]
    NoContent { unparsed_input: I },
}

pub type ParseResult<'a, T> = core::result::Result<(T, &'a [u8]), ParseError<Vec<u8>>>;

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
