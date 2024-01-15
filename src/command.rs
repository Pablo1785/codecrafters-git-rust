use std::{fs, io::Write, os::unix::fs::PermissionsExt, path::Path};

use crate::{
    object::{ObjectDataRaw, ObjectType},
    tree::{parse_all_tree_entries, Mode, TreeEntry},
};

use anyhow::{anyhow, Context, Result};

pub fn init() -> Result<()> {
    fs::create_dir(".git").context("Initializing .git directory")?;
    let maybe_objects = fs::create_dir(".git/objects");
    let maybe_refs = fs::create_dir(".git/refs");
    let maybe_head = fs::write(".git/HEAD", "ref: refs/heads/master\n");
    maybe_objects
        .and(maybe_refs)
        .and(maybe_head)
        .or_else(|err| {
            fs::remove_dir(".git")
                .expect("Cleaning up .git repository after 'init' error must succeed, because creating .git repository succeeded");
            Err(err)
        })?;
    Ok(())
}

pub fn cat_file(object_hash: &str) -> Result<()> {
    let ObjectDataRaw { content, .. } = ObjectDataRaw::try_read_from_local_repo(object_hash)?;
    let mut out = std::io::stdout().lock();
    out.write_all(&content).context("Writing to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}

pub fn hash_file(file_path: &str) -> Result<()> {
    // Build hashable content
    let read_content = std::fs::read(file_path).context("Reading file")?;
    let object = ObjectDataRaw::blob(&read_content);
    let digest = object.save_as_git_object_file()?;

    // Write hash to STDOUT
    let mut out = std::io::stdout().lock();
    out.write_all(digest.as_bytes())
        .context("Writing object hash to STDOUT")?;
    out.flush().context("Flushing STDOUT")
}

pub fn ls_tree(tree_hash: &str) -> Result<()> {
    let ObjectDataRaw { content, .. } = ObjectDataRaw::try_read_from_local_repo(tree_hash)?;
    let (tree_entries, _unparsed_input) = parse_all_tree_entries(&content)
        .context("Parsing decoded object file content as tree entries")?;
    for TreeEntry { name, .. } in tree_entries {
        println!("{name}");
    }
    Ok(())
}

pub fn write_tree() -> Result<()> {
    let (tree_hash, _) = write_subtree(".")?;
    println!("{tree_hash}");
    Ok(())
}

fn write_subtree(dir_path: impl AsRef<Path>) -> Result<(String, ObjectDataRaw)> {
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

            let object = ObjectDataRaw::blob(&content);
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
    let object = ObjectDataRaw {
        r#type: ObjectType::Tree,
        content,
    };
    let tree_hash = object
        .save_as_git_object_file()
        .context("Saving the main tree object failed")?;
    Ok((tree_hash, object))
}

pub fn commit_tree(tree_hash: String, parent_commit_hash: String, message: String) -> Result<()> {
    let timestamp = std::time::SystemTime::now()
        .elapsed()
        .context("Getting commit timestamp")?
        .as_millis();
    let content = format!(
        "tree {}\nparent {}\nauthor John Doe <john.doe@example.com> {} -0700\n\n{}\n",
        tree_hash, parent_commit_hash, timestamp, message
    )
    .into_bytes();
    let object = ObjectDataRaw::new(ObjectType::Commit, &content);
    let digest = object
        .save_as_git_object_file()
        .context("Saving commit object")?;
    println!("{digest}");
    Ok(())
}
