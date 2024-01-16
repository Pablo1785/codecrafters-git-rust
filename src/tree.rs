use anyhow::{anyhow, bail, Context};

use crate::{ParseError, ParseResult};

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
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

impl TryFrom<Vec<u8>> for Mode {
    type Error = anyhow::Error;

    fn try_from(value: Vec<u8>) -> Result<Self, Self::Error> {
        let mode = match value.as_slice() {
            b"100644" => Mode::NormalFile,
            b"100755" => Mode::Executable,
            b"120000" => Mode::SymbolicLink,
            b"40000" => Mode::Tree,
            b"160000" => Mode::Submodule,
            unrecognized => bail!("Unregonized mode byte string: {:#?}", unrecognized),
        };
        Ok(mode)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: Mode,
    pub name: String,
    pub hash: Vec<u8>,
}

impl TreeEntry {
    pub fn format_bytes(&self) -> Vec<u8> {
        let mode_name = format!("{} {}\x00", self.mode.to_string(), self.name);
        mode_name
            .into_bytes()
            .into_iter()
            .chain(self.hash.clone().into_iter())
            .collect()
    }
}

pub fn parse_all_tree_entries<'a>(input: &'a [u8]) -> ParseResult<'a, Vec<TreeEntry>> {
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

fn parse_tree_entry<'a>(input: &'a [u8]) -> ParseResult<'a, TreeEntry> {
    let mode_bytes = input
        .iter()
        .take_while(|b| b != &&b' ')
        .cloned()
        .collect::<Vec<_>>();
    if mode_bytes.len() == 0 {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    }
    let mode = Mode::try_from(mode_bytes).context("Parsing tree entry mode")?;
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
    let hash_bytes_len = 40;
    let hash = input
        .iter()
        .skip_while(|b| b != &&b'\0')
        .skip(1)
        .take(hash_bytes_len)
        .cloned()
        .collect::<Vec<_>>();
    let to_skip = input.iter().take_while(|&&b| b != b'\0').count();
    let to_skip = to_skip + hash_bytes_len + 1;

    let unparsed_input = if input.len() == 0 {
        return Err(ParseError::NoContent {
            unparsed_input: input.to_vec(),
        });
    } else if input.len() <= to_skip {
        &input[0..0]
    } else {
        &input[to_skip..]
    };
    let name =
        String::from_utf8(name_bytes).context(anyhow!("Decoding tree object name as utf8"))?;
    Ok((TreeEntry { mode, name, hash }, unparsed_input))
}

#[cfg(test)]
mod tests {
    use crate::tree::{parse_all_tree_entries, Mode, TreeEntry};

    use super::parse_tree_entry;

    #[test]
    fn parse_normal_file_entry() {
        assert_eq!(
            TreeEntry {
                name: "myfile.txt".to_string(),
                mode: Mode::NormalFile,
                hash: b"a84943494657751ce187be401d6bf59ef7a2583c".to_vec(),
            },
            parse_tree_entry(b"100644 myfile.txt\0a84943494657751ce187be401d6bf59ef7a2583c")
                .unwrap()
                .0
        );
    }

    #[test]
    fn parse_subtree_entry() {
        assert_eq!(
            TreeEntry {
                name: "mydir".to_string(),
                mode: Mode::Tree,
                hash: b"14f589a30cf4bd0ce2d7103aa7186abe0167427f".to_vec(),
            },
            parse_tree_entry(b"40000 mydir\014f589a30cf4bd0ce2d7103aa7186abe0167427f")
                .unwrap()
                .0
        );
    }

    #[test]
    fn parse_multiple_entries() {
        let entry1 = TreeEntry {
            name: "myfile.txt".to_string(),
            mode: Mode::NormalFile,
            hash: b"a84943494657751ce187be401d6bf59ef7a2583c".to_vec(),
        };
        let entry2 = TreeEntry {
            name: "mydir".to_string(),
            mode: Mode::Tree,
            hash: b"14f589a30cf4bd0ce2d7103aa7186abe0167427f".to_vec(),
        };
        assert_eq!(
            vec![entry1, entry2],
            parse_all_tree_entries(b"100644 myfile.txt\0a84943494657751ce187be401d6bf59ef7a2583c40000 mydir\014f589a30cf4bd0ce2d7103aa7186abe0167427f")
                .unwrap()
                .0
        );
    }
}
