use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::{fs::File, io::BufReader, path::PathBuf};

use anyhow::Context;
use anyhow::Result;
use anyhow::{anyhow, bail};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use sha1::{Digest, Sha1};

use crate::ParseResult;

#[derive(Debug)]
pub enum ObjectType {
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

impl TryFrom<Vec<u8>> for ObjectType {
    type Error = anyhow::Error;

    fn try_from(value: Vec<u8>) -> std::prelude::v1::Result<Self, Self::Error> {
        let t = if b"tree".as_slice() == value {
            ObjectType::Tree
        } else if b"commit".as_slice() == value {
            ObjectType::Commit
        } else if b"blob".as_slice() == value {
            ObjectType::Blob
        } else {
            bail!("Could not parse bytes as ObjectType")
        };
        Ok(t)
    }
}

pub struct ObjectDataRaw {
    pub(crate) r#type: ObjectType,
    pub(crate) content: Vec<u8>,
}

impl ObjectDataRaw {
    pub fn new(object_type: ObjectType, content: &[u8]) -> Self {
        Self {
            r#type: object_type,
            content: content.to_vec(),
        }
    }
    pub fn blob(content: &[u8]) -> Self {
        Self::new(ObjectType::Blob, content)
    }

    fn build_file_content(&self) -> Vec<u8> {
        let mut content = self.format_header().into_bytes();
        content.extend(&self.content);
        content
    }

    pub(crate) fn hash_bytes(&self) -> Vec<u8> {
        let content = self.build_file_content();

        // Hash it
        let mut hasher = <Sha1 as Digest>::new();
        hasher.update(&content);
        hasher.finalize().to_vec()
    }

    fn hash_hex(&self) -> String {
        hex::encode(self.hash_bytes())
    }

    /// Save file into the local git repository. Return its hex digest
    pub fn save_as_git_object_file(&self) -> Result<String> {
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

    pub(crate) fn try_read_from_local_repo(object_hash: &str) -> Result<Self> {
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
        let object_type = ObjectType::try_from(object_type).unwrap_or(ObjectType::Blob);

        let content = bytes
            .iter()
            .skip_while(|b| b != &&b'\0')
            .skip(1)
            .cloned()
            .collect::<Vec<_>>();
        Ok(Self::new(object_type, &content))
    }
}

pub fn save_objects_as_files(objects: HashMap<String, ObjectDataRaw>) -> Result<()> {
    let (commits, trees, blobs) = {
        let (mut commits, mut trees, mut blobs) = (HashMap::new(), HashMap::new(), HashMap::new());
        for (digest, object) in objects.into_iter() {
            match object.r#type {
                ObjectType::Tree => trees.insert(digest, object),
                ObjectType::Blob => blobs.insert(digest, object),
                ObjectType::Commit => commits.insert(digest, object),
                _unsupported_type => continue,
            };
        }
        (commits, trees, blobs)
    };
    let mut commit_history: Vec<ObjectDataRaw> = Vec::with_capacity(commits.len());
    commits
        .iter()
        .map(|(_, commit)| parse_commit(&commit.content).map(|(parent_hashes, tree_hashes)| {}));
    todo!()
}

/// Attempts to parse raw byte content of a commit object. Returns this commit's tree hash and a list of this commit's parent hashes
fn parse_commit<'a>(input: &'a [u8]) -> ParseResult<'a, (Vec<Vec<u8>>, Vec<u8>)> {
    todo!()
}
