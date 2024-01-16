use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::{fs::File, io::BufReader, path::PathBuf};

use anyhow::Context;
use anyhow::Result;
use anyhow::{anyhow, bail};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use sha1::{Digest, Sha1};

use crate::tree::parse_all_tree_entries;
use crate::{ParseError, ParseResult};

#[derive(Debug, PartialEq, Eq)]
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

#[derive(Debug, PartialEq, Eq)]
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

pub fn commit_obj_from_tree(
    tree_hash: String,
    parent_commit_hash: Option<String>,
    message: String,
) -> Result<ObjectDataRaw> {
    let timestamp = std::time::SystemTime::now()
        .elapsed()
        .context("Getting commit timestamp")?
        .as_millis();
    let content = format!(
        "tree {}{}\nauthor John Doe <john.doe@example.com> {} -0700\n\n{}\n",
        tree_hash,
        parent_commit_hash.map_or(String::new(), |some_hash| format!("\nparent {}", some_hash)),
        timestamp,
        message
    )
    .into_bytes();
    Ok(ObjectDataRaw::new(ObjectType::Commit, &content))
}

// fn topological_sort_of_commits(
//     commits: Vec<(ObjectDataRaw, (Vec<String>, String))>,
// ) -> Vec<(ObjectDataRaw, (Vec<String>, String))> {
//     if commits.len() < 2 {
//         return commits;
//     }
//     let (first, rest) = commits
//         .split_first()
//         .expect("Must always be non-empty, checked in the same function");
//     if parents.len() == 0 {
//         return [vec![commits[0]], topological_sort_of_commits(commits[1..])].concat();
//     }
//     todo!()
// }

pub fn save_objects_as_files(
    objects: HashMap<String, ObjectDataRaw>,
    repo_root: impl AsRef<Path>,
) -> Result<()> {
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
    let commit_history = {
        let mut commit_history = commits
            .into_iter()
            .map(|(digest, commit)| {
                parse_commit(&commit.content)
                    .map(|hashes| {
                        println!("Tree hash: {}, Parents: {:#?}", hashes.1, hashes.0);
                        (commit, hashes)
                    })
                    .context(anyhow!("Parsing commit {} into history", digest))
            })
            .collect::<Result<Vec<(_, _)>, _>>()?;
        commit_history.sort_by_key(|(_obj, (parent_hashes, _tree_hash))| parent_hashes.len());
        commit_history
    };
    commit_history
        .iter()
        .map(|(_obj, (parent_hashes, tree_hash))| {
            let maybe_tree = trees.get(tree_hash);
            if maybe_tree.is_none() && parent_hashes.len() == 0 {
                // Skip initial commit
                Ok(Ok(()))
            } else {
                maybe_tree
                    .ok_or(anyhow!("Could not find tree with hash {}", tree_hash))
                    .map(|tree_obj| {
                        save_tree_object_as_files(tree_hash, tree_obj, &repo_root, &blobs, &trees)
                            .context(anyhow!(
                                "Saving commit with tree hash {} as files",
                                tree_hash
                            ))
                    })
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(())
}

pub fn parse_object_in_pack_file<'a>(mut input: &'a [u8]) -> ParseResult<'a, ObjectDataRaw> {
    let object_type_size_bytes_len =
        input.iter().take_while(|&&b| (0b10000000 & b) > 0).count() + 1; // Each type/size byte starts with a '1', last byte starts with a '0' so take one extra
    let object_type_size: Vec<_> = input
        .iter()
        .take(object_type_size_bytes_len)
        .map(|&b| b as u64)
        .collect();
    input = &input[object_type_size.len()..];
    let object_type = ObjectType::try_from(object_type_size[0])
        .context("Parsing object type in PACK response")?;
    let first_line: u64 = 0b1111 & object_type_size[0];
    let mut size: u64 = first_line; // TODO: Expand to arbitrary bit length
    let mut bit_shift = 4;
    for size_byte in object_type_size.iter().skip(1) {
        size = size | ((size_byte & 0b1111111) << bit_shift);
        bit_shift += 7;
    }
    if let ObjectType::RefDelta = object_type {
        input = &input[20..];
    }
    let mut content = vec![];
    let mut z = ZlibDecoder::new(input);
    z.read_to_end(&mut content)
        .context("Decoding object data from PACK file")?;

    let obj = ObjectDataRaw::new(object_type, &content);
    let unparsed_input = &input[z.total_in() as usize..];
    Ok((obj, unparsed_input))
}

pub fn parse_pack_file<'a>(mut input: &'a [u8]) -> ParseResult<'a, Vec<ObjectDataRaw>> {
    let pack = b"PACK";
    input = input.strip_prefix(pack).ok_or(anyhow!(
        "Invalid PACK header: there was no PACK string tag in the header"
    ))?;
    input = &input[4..]; // Version number
    let object_count = &input[..4];
    let object_count: u32 = u32::from_be_bytes(
        object_count
            .try_into()
            .map_err(|_| anyhow!("There must be 4b object count in the header"))?,
    );
    input = &input[4..];
    let mut objects = Vec::with_capacity(object_count as usize);
    let hash_bytes_len = 20; // SHA1 length in bytes
    for _ in 0..object_count {
        let (obj, unparsed_input) =
            parse_object_in_pack_file(input).context("Parsing object in PACK file")?;
        objects.push(obj);
        input = unparsed_input;
    }
    if input.len() != hash_bytes_len {
        return Err(ParseError::Actual(anyhow!(
            "PACK files must end with a {}-byte hash, got {} bytes instead",
            hash_bytes_len,
            input.len()
        )));
    }
    Ok((objects, &[]))
}

/// Attempts to parse raw byte content of a commit object. Returns this commit's tree hash and a list of this commit's parent hashes
fn parse_commit(input: &[u8]) -> Result<(Vec<String>, String)> {
    let skip_tree_header = input.iter().take_while(|b| b != &&b' ').count() + 1;
    let hash_bytes_len = 40;
    let tree_hash = input
        .iter()
        .skip(skip_tree_header)
        .take(hash_bytes_len)
        .cloned()
        .collect::<Vec<_>>();
    let tree_hash = String::from_utf8(tree_hash).context("Parsing tree hash as utf8")?;
    let split_idx = skip_tree_header + hash_bytes_len;
    let mut input = if split_idx < input.len() {
        input.split_at(split_idx).1
    } else {
        &input[0..0]
    };
    let parent_prefix = b"\nparent ";
    let mut parent_hashes = vec![];
    while input.starts_with(parent_prefix) {
        let (start_idx, end_idx) = (parent_prefix.len(), parent_prefix.len() + hash_bytes_len);
        parent_hashes.push(
            String::from_utf8(input[start_idx..end_idx].to_vec())
                .context("Parsing parent commit hash as utf8")?,
        );
        input = &input[end_idx..];
    }
    Ok((parent_hashes, tree_hash))
}

fn save_tree_object_as_files(
    tree_hash: &String,
    tree_obj: &ObjectDataRaw,
    root_path: impl AsRef<Path>,
    blobs: &HashMap<String, ObjectDataRaw>,
    trees: &HashMap<String, ObjectDataRaw>,
) -> Result<()> {
    std::fs::create_dir_all(&root_path).context(anyhow!(
        "Creating directory path {:?} for tree {}",
        root_path.as_ref(),
        tree_hash
    ))?;
    parse_all_tree_entries(&tree_obj.content).map(|(tree_entries, _unparsed_input)| {
        tree_entries
            .iter()
            .map(|tree_entry| {
                let curr_path = root_path.as_ref().join(&tree_entry.name);
                let curr_digest = hex::encode(&tree_entry.hash);
                println!("Saving object: {}", curr_digest);
                match tree_entry.mode {
                    crate::tree::Mode::NormalFile => {
                        let maybe_obj = blobs
                            .get(&curr_digest)
                            .ok_or(anyhow!("Could not find blob with hash {}", curr_digest));
                        maybe_obj.and_then(|normal_file_obj| {
                            std::fs::write(curr_path, &normal_file_obj.content).context(anyhow!(
                                "Saving blob file {} belonging to tree {}",
                                curr_digest,
                                tree_hash
                            ))
                        })
                    }
                    crate::tree::Mode::Tree => {
                        let maybe_tree_obj = trees
                            .get(&curr_digest)
                            .ok_or(anyhow!("Could not find tree with hash {}", curr_digest));
                        maybe_tree_obj.and_then(|tree_obj| {
                            save_tree_object_as_files(
                                &curr_digest,
                                tree_obj,
                                curr_path,
                                blobs,
                                trees,
                            )
                        })
                    }
                    crate::tree::Mode::Submodule
                    | crate::tree::Mode::Executable
                    | crate::tree::Mode::SymbolicLink => todo!(),
                }
            })
            .collect::<Result<Vec<()>>>()
    })??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, fs::DirEntry, io::Write, path::Path};

    use flate2::{write::ZlibEncoder, Compression};

    use crate::object::{parse_commit, parse_object_in_pack_file, parse_pack_file, ObjectDataRaw};

    use super::{commit_obj_from_tree, save_objects_as_files, save_tree_object_as_files};

    #[test]
    fn parse_commit_with_one_parent() {
        assert_eq!(
            (
                vec!["e2416c930e81a8407210259948c69716c6145f8e".to_string()],
                "26a17e2e3163d5165c7825d037c2fc0bb6a6fc34".to_string()
            ),
            parse_commit(
                b"tree 26a17e2e3163d5165c7825d037c2fc0bb6a6fc34\nparent e2416c930e81a8407210259948c69716c6145f8e\nauthor Pablo1785 <pablo1785@wp.pl> 1705324649 +0100\ncommitter Pablo1785 <pablo1785@wp.pl> 1705324649 +0100\n\nprint object types\n"
            )
            .unwrap()
        )
    }

    #[test]
    fn parse_tree_object_from_pack_file() {
        let uncompressed_content = b"Hi, mom!";
        let compressed_content = vec![];
        let mut z = ZlibEncoder::new(compressed_content, Compression::default());
        z.write_all(uncompressed_content)
            .expect("Must encode correctly");
        z.flush().expect("Encoder must flush correctly");
        let compressed_content = z.finish().expect("Must finish encoding correctly");
        assert_eq!(
            ObjectDataRaw {
                r#type: crate::object::ObjectType::Tree,
                content: uncompressed_content.to_vec(),
            },
            parse_object_in_pack_file(&[vec![0b10100000, 0b01], compressed_content].concat())
                .unwrap()
                .0
        );
    }

    #[test]
    fn parse_pack_file_with_one_tree_object() {
        let uncompressed_content = b"Hi, mom!";
        let compressed_content = vec![];
        let mut z = ZlibEncoder::new(compressed_content, Compression::default());
        z.write_all(uncompressed_content)
            .expect("Must encode correctly");
        z.flush().expect("Encoder must flush correctly");
        let compressed_content = z.finish().expect("Must finish encoding correctly");
        assert_eq!(
            vec![ObjectDataRaw {
                r#type: crate::object::ObjectType::Tree,
                content: uncompressed_content.to_vec(),
            }],
            parse_pack_file(
                &[
                    b"PACK".to_vec(),
                    vec![0, 0, 0, 0], // Version bytes
                    vec![0, 0, 0, 1], // Object count bytes
                    vec![0b10100000, 0b01],
                    compressed_content,
                    vec![0; 20], // TODO: (not needed for challenge) SHA1 checksum
                ]
                .concat()
            )
            .unwrap()
            .0
        );
    }

    #[test]
    fn save_one_tree_object_as_files() {
        let clone_path = "./tmp";

        let file_obj = ObjectDataRaw {
            r#type: super::ObjectType::Blob,
            content: b"Hi, mom!".to_vec(),
        };
        let dir_obj = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![],
        };
        let file_digest = file_obj.hash_hex();
        let dir_digest = dir_obj.hash_hex();

        let tree_obj = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![
                b"100644 myfile.txt\0".to_vec(),
                file_obj.hash_bytes(),
                b"40000 mydir\0".to_vec(),
                dir_obj.hash_bytes(),
            ]
            .concat(),
        };
        let tree_hash = tree_obj.hash_hex();

        let blobs: HashMap<_, _> = vec![(file_digest, file_obj)].into_iter().collect();
        let trees: HashMap<_, _> = vec![(dir_digest, dir_obj)].into_iter().collect();

        let maybe_saved =
            save_tree_object_as_files(&tree_hash, &tree_obj, clone_path, &blobs, &trees);
        std::fs::remove_dir_all(clone_path)
            .expect("Must delete dir if it was created successfully");
        maybe_saved.expect("Should save tree object correctly");
    }
    #[test]
    fn save_multiple_objects_as_files() {
        let clone_path = "./tmp1";

        let file_obj = ObjectDataRaw {
            r#type: super::ObjectType::Blob,
            content: b"Hi, mom!".to_vec(),
        };
        let dir_obj = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![],
        };
        let file_digest = file_obj.hash_hex();
        let dir_digest = dir_obj.hash_hex();

        let tree_obj = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![
                b"100644 myfile.txt\0".to_vec(),
                file_obj.hash_bytes(),
                b"40000 mydir\0".to_vec(),
                dir_obj.hash_bytes(),
            ]
            .concat(),
        };
        let tree_digest = tree_obj.hash_hex();

        let commit_obj =
            commit_obj_from_tree(tree_digest.clone(), None, "Initial commit".to_string())
                .expect("Must correctly build commit");

        let object_map: HashMap<_, _> = vec![
            (commit_obj.hash_hex(), commit_obj),
            (tree_digest, tree_obj),
            (file_digest, file_obj),
            (dir_digest, dir_obj),
        ]
        .into_iter()
        .collect();

        std::fs::create_dir_all(clone_path).expect("Must create repo root successfully");
        let maybe_saved = save_objects_as_files(object_map, clone_path);
        let required_names = ["myfile.txt", "mydir"];
        let are_all_top_level_entries_present = std::fs::read_dir(clone_path)
            .expect("Must read created dir")
            .into_iter()
            .map(|e| e.expect("Must read dir entry").file_name())
            .all(|name| required_names.contains(&name.to_str().expect("Must be valid string")));
        std::fs::remove_dir_all(clone_path)
            .expect("Must delete dir if it was created successfully");
        maybe_saved.expect("Should save tree object correctly");
        assert!(are_all_top_level_entries_present);
    }

    #[test]
    fn save_multiple_objects_as_files_deeply_nested_trees() {
        let clone_path = "./tmp2";

        let file_obj = ObjectDataRaw {
            r#type: super::ObjectType::Blob,
            content: b"Hi, mom!".to_vec(),
        };
        let file_digest = file_obj.hash_hex();

        let tree_obj3 = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![b"100644 myfile.txt\0".to_vec(), file_obj.hash_bytes()].concat(),
        };
        let tree_digest3 = tree_obj3.hash_hex();

        let tree_obj2 = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![b"40000 mydir2\0".to_vec(), tree_obj3.hash_bytes()].concat(),
        };
        let tree_digest2 = tree_obj2.hash_hex();

        let tree_obj1 = ObjectDataRaw {
            r#type: super::ObjectType::Tree,
            content: vec![b"40000 mydir1\0".to_vec(), tree_obj2.hash_bytes()].concat(),
        };
        let tree_digest1 = tree_obj1.hash_hex();

        let commit_obj =
            commit_obj_from_tree(tree_digest1.clone(), None, "Initial commit".to_string())
                .expect("Must correctly build commit");

        let object_map: HashMap<_, _> = [
            (commit_obj.hash_hex(), commit_obj),
            (tree_digest1, tree_obj1),
            (tree_digest2, tree_obj2),
            (tree_digest3, tree_obj3),
            (file_digest, file_obj),
        ]
        .into_iter()
        .collect();

        std::fs::create_dir_all(clone_path).expect("Must create repo root successfully");
        let maybe_saved = save_objects_as_files(object_map, clone_path);
        let paths = get_paths(clone_path);
        std::fs::remove_dir_all(clone_path)
            .expect("Must delete dir if it was created successfully");
        maybe_saved.expect("Should save tree object correctly");
        assert_eq!(vec!["./tmp2/mydir1/mydir2/myfile.txt".to_string()], paths);
    }

    fn get_paths(root: impl AsRef<Path>) -> Vec<String> {
        let (dirs, files): (Vec<_>, Vec<_>) = std::fs::read_dir(root)
            .expect("Root dir must exist")
            .map(|e| e.expect("Entry must exist or smth"))
            .partition(|e| e.path().is_dir());
        vec![
            files
                .into_iter()
                .map(|f| {
                    f.path()
                        .to_str()
                        .expect("File path must be valid string")
                        .to_string()
                })
                .collect::<Vec<_>>(),
            dirs.into_iter()
                .map(|d| get_paths(d.path()))
                .flatten()
                .collect::<Vec<_>>(),
        ]
        .concat()
    }
}
