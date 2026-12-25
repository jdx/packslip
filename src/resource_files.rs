//! The files that a repository skill's `resources` entry lists, with their
//! digests.
//!
//! A `repo` source is pinned by `source.commit`, which only a git fetch can
//! check. `files` signs the digest of each file of the skill directory, so a
//! consumer can check a copy from anywhere.
//!
//! [`ResourceFiles`] is read from the statement's bytes and stands beside
//! [`Statement`] rather than inside [`Resource`]: a new field on that struct
//! would break code that builds one, and so need a major version of this
//! crate.

use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::de::{Deserializer, Error as _};
use serde::{Deserialize, Serialize};

use crate::model::{Digest, Resource, Statement, check_digest, object};
#[cfg(feature = "create")]
use crate::model::{Predicate, Subject};

/// One file of a skill directory in the source repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[non_exhaustive]
pub struct ResourceFile {
    /// The file's path inside the skill directory, with `/` separators.
    pub path: String,
    /// The digest of the file's bytes as the commit stores them.
    #[serde(deserialize_with = "object::one")]
    pub digest: Digest,
}

impl ResourceFile {
    /// The file at `path` with this content.
    pub fn new(path: impl Into<String>, content: &[u8]) -> ResourceFile {
        use sha2::Digest as _;
        ResourceFile {
            path: path.into(),
            digest: Digest {
                sha256: hex::encode(sha2::Sha256::digest(content)),
                sha512: None,
            },
        }
    }
}

/// The `files` of a release statement's resources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceFiles(BTreeMap<usize, Vec<ResourceFile>>);

impl ResourceFiles {
    /// Read and check the `files` of every resource in a release statement:
    /// the payload that a bundle signs, after it has been verified.
    /// [`verify`](crate::verify::verify) runs these checks too.
    pub fn read(statement: &[u8]) -> Result<ResourceFiles, serde_json::Error> {
        #[derive(Deserialize)]
        struct Document {
            predicate: Listed,
        }
        #[derive(Deserialize)]
        struct Listed {
            #[serde(default)]
            resources: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            kind: String,
            name: Option<String>,
            repo: Option<String>,
            #[serde(default, deserialize_with = "present")]
            files: Option<Vec<ResourceFile>>,
        }
        let document: Document = serde_json::from_slice(statement)?;
        let mut read = ResourceFiles::default();
        for (index, entry) in document.predicate.resources.into_iter().enumerate() {
            let Some(files) = entry.files else { continue };
            let label = match &entry.name {
                Some(name) => format!("{}/{name}", entry.kind),
                None => entry.kind.clone(),
            };
            check(&entry.kind, entry.repo.is_some(), &files).map_err(|why| {
                serde_json::Error::custom(format!("resource {label:?} lists files, but {why}"))
            })?;
            read.0.insert(index, files);
        }
        Ok(read)
    }

    /// The files of the resource at `index` in `predicate.resources`, or
    /// `None` when its entry does not list any. The list is complete.
    pub fn get(&self, index: usize) -> Option<&[ResourceFile]> {
        self.0.get(&index).map(Vec::as_slice)
    }

    /// The files of `resource`, an entry of `statement` itself, such as one
    /// [`select_resources`](crate::select_resources) returned.
    pub fn of(&self, statement: &Statement, resource: &Resource) -> Option<&[ResourceFile]> {
        let resources = &statement.predicate.resources;
        self.get(resources.iter().position(|r| std::ptr::eq(r, resource))?)
    }

    /// List `files` for the resource at `index` in `predicate.resources`.
    pub fn insert(&mut self, index: usize, files: Vec<ResourceFile>) {
        self.0.insert(index, files);
    }

    /// Whether no resource lists its files.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The payload to sign: `statement` with these files in its resources.
    #[cfg(feature = "create")]
    pub(crate) fn write(&self, statement: &Statement) -> Vec<u8> {
        #[derive(Serialize)]
        struct Document<'a> {
            #[serde(rename = "_type")]
            kind: &'a str,
            subject: &'a [Subject],
            #[serde(rename = "predicateType")]
            predicate_type: &'a str,
            predicate: WithFiles,
        }
        #[derive(Serialize)]
        struct WithFiles {
            // Without its resources, which are then left out.
            #[serde(flatten)]
            predicate: Predicate,
            resources: Vec<ListedResource>,
        }
        if self.is_empty() {
            return statement.canonical_bytes();
        }
        let mut predicate = statement.predicate.clone();
        let resources = std::mem::take(&mut predicate.resources)
            .into_iter()
            .enumerate()
            .map(|(index, resource)| ListedResource {
                resource,
                files: self.0.get(&index).cloned(),
            })
            .collect();
        serde_json::to_vec(&Document {
            kind: &statement.kind,
            subject: &statement.subject,
            predicate_type: &statement.predicate_type,
            predicate: WithFiles {
                predicate,
                resources,
            },
        })
        .expect("a statement serialises")
    }
}

// A resource entry as the document holds it. Its schema is the release
// schema's `Resource`, so it takes that struct's description, not this one.
#[cfg(any(feature = "create", feature = "schema"))]
#[derive(Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema), schemars(rename = "Resource"))]
pub(crate) struct ListedResource {
    #[serde(flatten)]
    resource: Resource,
    /// For a `skill` with a `repo` source: every file of the skill
    /// directory at `source.commit`, with its digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schemars(with = "Vec<ResourceFile>"))]
    files: Option<Vec<ResourceFile>>,
}

/// A list that is there: `null` is not one.
fn present<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<ResourceFile>>, D::Error> {
    object::list(deserializer).map(Some)
}

pub(crate) fn check(kind: &str, repo: bool, files: &[ResourceFile]) -> Result<(), String> {
    if kind != "skill" || !repo {
        return Err("only a skill with a repo source may".into());
    }
    let mut paths = BTreeSet::new();
    for file in files {
        if !valid_file_path(&file.path) {
            return Err(format!(
                "{:?} is not a relative path of plain names separated by /",
                file.path
            ));
        }
        if !paths.insert(file.path.as_str()) {
            return Err(format!("{:?} is there twice", file.path));
        }
        check_digest(&file.path, &file.digest).map_err(|err| err.to_string())?;
    }
    if !paths.contains("SKILL.md") {
        return Err("SKILL.md is not one of them".into());
    }
    Ok(())
}

/// Relative, with no empty, `.`, or `..` segment, and no backslash, which
/// Windows would take for a separator.
fn valid_file_path(path: &str) -> bool {
    !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statement(resource: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "predicate": { "resources": [
            { "kind": "man", "repo": "man/tool.1" },
            resource,
        ] } }))
        .unwrap()
    }

    fn skill(files: serde_json::Value) -> Vec<u8> {
        statement(serde_json::json!({
            "kind": "skill", "name": "tool", "repo": "skills/tool", "files": files,
        }))
    }

    #[test]
    fn files_are_read_by_the_entry_that_lists_them() {
        let files = vec![
            ResourceFile::new("SKILL.md", b"hi\n"),
            ResourceFile::new("references/a.md", b""),
        ];
        assert_eq!(
            files[0].digest.sha256,
            "98ea6e4f216f2fb4b69fff9b3a44842c38686ca685f3f55dc48c5d3fb1107be4"
        );
        let read = ResourceFiles::read(&skill(serde_json::json!(files))).unwrap();
        assert_eq!(read.get(0), None);
        assert_eq!(read.get(1), Some(files.as_slice()));
        assert!(!read.is_empty());
        // A packslip from before the field has none.
        let old = statement(serde_json::json!({
            "kind": "skill", "name": "tool", "repo": "skills/tool",
        }));
        assert!(ResourceFiles::read(&old).unwrap().is_empty());
    }

    #[test]
    fn malformed_lists_are_refused() {
        let file = |path: &str| serde_json::json!(ResourceFile::new(path, b""));
        let refused = |statement: &[u8]| ResourceFiles::read(statement).unwrap_err().to_string();
        let err = refused(&skill(serde_json::json!([])));
        assert!(err.contains("SKILL.md is not one of them"), "{err}");
        refused(&skill(serde_json::Value::Null));
        for path in ["", "/a", "a//b", "a/", "./a", "a/../b", "a\\b", ".."] {
            let err = refused(&skill(serde_json::json!([file("SKILL.md"), file(path)])));
            assert!(err.contains("not a relative path"), "{path}: {err}");
        }
        let err = refused(&skill(serde_json::json!([
            file("SKILL.md"),
            file("SKILL.md")
        ])));
        assert!(err.contains("there twice"), "{err}");
        let err = refused(&skill(serde_json::json!([
            { "path": "SKILL.md", "digest": { "sha256": "abc" } }
        ])));
        assert!(err.contains("SKILL.md"), "{err}");
        for resource in [
            serde_json::json!({ "kind": "man", "repo": "man/tool.1", "files": [file("SKILL.md")] }),
            serde_json::json!({
                "kind": "skill", "name": "tool", "archive": "skill", "files": [file("SKILL.md")],
            }),
        ] {
            let err = refused(&statement(resource));
            assert!(err.contains("only a skill with a repo source"), "{err}");
        }
    }
}
