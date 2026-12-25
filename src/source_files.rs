//! Reading a skill's files from the source repository's git objects, for
//! the digests `create` signs.
//!
//! The bytes come from the released commit's blobs, never from the working
//! tree: a dirty checkout, a line-ending conversion, or an LFS filter would
//! otherwise be signed in place of what a consumer fetches at that commit.

use std::path::Path;
use std::process::Command;

use crate::resource_files::{self, ResourceFile};

/// Why a skill directory's files could not be listed: no clone here holds
/// the commit, or the commit holds no such skill.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Error(String);

/// What [`skill_files`] read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SkillFiles {
    /// Every regular file under the directory, sorted by path.
    pub files: Vec<ResourceFile>,
    /// Paths of the symbolic links and submodules left out of `files`.
    pub skipped: Vec<String>,
}

/// The files of the skill directory `dir` at `commit`, read from the git
/// repository that `repository` is in. `commit` is a commit hash, which may
/// be abbreviated, so a clone that holds it holds the released content
/// whatever its remote is.
pub fn skill_files(repository: &Path, commit: &str, dir: &str) -> Result<SkillFiles, Error> {
    if commit.is_empty() || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error(format!("{commit:?} is not a commit hash")));
    }
    let found = git(
        repository,
        &["rev-parse", "--verify", &format!("{commit}^{{commit}}")],
    )
    .map_err(|why| {
        Error(format!(
            "{} is not in a git clone that holds commit {commit}: {why}",
            repository.display()
        ))
    })?;
    let found = String::from_utf8_lossy(&found).trim().to_string();
    // git takes a branch or tag of that name before an abbreviated hash.
    if !found.starts_with(&commit.to_ascii_lowercase()) {
        return Err(Error(format!(
            "{commit:?} names something other than a commit hash in {}",
            repository.display()
        )));
    }
    let commit = found;
    // `.` segments mean nothing to a path in a tree, and git would read a
    // leading one as relative to the working directory.
    let dir = dir
        .split('/')
        .filter(|segment| *segment != ".")
        .collect::<Vec<_>>()
        .join("/");
    let tree = format!("{commit}:{dir}");
    let kind = git(repository, &["cat-file", "-t", &tree]).ok();
    if kind.as_deref() != Some(b"tree\n") {
        return Err(Error(format!("commit {commit} has no directory {dir:?}")));
    }
    let listing = git(repository, &["ls-tree", "-r", "-z", "--full-tree", &tree]).map_err(Error)?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        // `MODE TYPE OBJECT\tPATH`
        let entry = std::str::from_utf8(entry).map_err(|_| {
            Error(format!(
                "{dir:?} holds a file whose name is not UTF-8: {}",
                String::from_utf8_lossy(entry)
            ))
        })?;
        let Some((meta, path)) = entry.split_once('\t') else {
            return Err(Error(format!("git ls-tree printed {entry:?}")));
        };
        let mut meta = meta.split(' ');
        let (Some(mode), Some(_), Some(object)) = (meta.next(), meta.next(), meta.next()) else {
            return Err(Error(format!("git ls-tree printed {entry:?}")));
        };
        if !mode.starts_with("100") {
            skipped.push(path.to_string());
            continue;
        }
        let content = git(repository, &["cat-file", "blob", object]).map_err(Error)?;
        files.push(ResourceFile::new(path, &content));
    }
    if !files.iter().any(|file| file.path == "SKILL.md") {
        return Err(Error(format!(
            "{dir:?} at commit {commit} holds no SKILL.md"
        )));
    }
    // Such as a name with a backslash, which not every OS can hold.
    resource_files::check("skill", true, &files)
        .map_err(|why| Error(format!("{dir:?} at commit {commit}: {why}")))?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(SkillFiles { files, skipped })
}

/// Run git in `repository` and return what it printed, or why it failed.
fn git(repository: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        // A replacement object would stand in for the committed one.
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        // A partial clone fetches a missing object, which must not wait for a
        // password.
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(match stderr.trim() {
        "" => format!("git {} failed", args[0]),
        why => why.to_string(),
    })
}
