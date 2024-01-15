use anyhow::{anyhow, Context};

use crate::{ParseError, ParseResult};

pub fn parse_all_tree_entries<'a>(input: &'a [u8]) -> ParseResult<'a, Vec<String>> {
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
