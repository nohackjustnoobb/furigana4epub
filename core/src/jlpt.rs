use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tempfile::NamedTempFile;

use crate::releases;
use crate::{default_dictionary_path, is_kanji};

const LEVELS: [usize; 5] = [1, 2, 3, 4, 5];
const REPOSITORY: &str = "jamsinclair/open-anki-jlpt-decks";
const VERSION_FILE: &str = ".version";

fn wordlists_directory(dictionary_path: &Path) -> PathBuf {
    dictionary_path.with_file_name("wordlists")
}

/// Return the path to the shared wordlists in the local user data directory.
pub fn default_wordlists_directory() -> Result<PathBuf> {
    Ok(wordlists_directory(&default_dictionary_path()?))
}

/// Return the recorded GitHub release tag for the JLPT lists under the given wordlist root.
pub fn jlpt_wordlists_version(root: &Path) -> Result<Option<String>> {
    let directory = root.join("jlpt");
    let version = releases::read_version(&directory.join(VERSION_FILE))?;
    if version.is_some() {
        for level in LEVELS {
            let path = directory.join(format!("N{level}.txt"));
            if !path
                .try_exists()
                .with_context(|| format!("checking {}", path.display()))?
            {
                return Ok(None);
            }
        }
    }
    Ok(version)
}

/// Fetch the latest Open Anki JLPT Decks release tag without downloading the wordlists.
pub fn latest_jlpt_version() -> Result<String> {
    releases::latest_version(REPOSITORY)
}

/// Download the JLPT vocabulary from a tagged GitHub release.
///
/// Writes N1.txt through N5.txt in the wordlists/jlpt subdirectory alongside
/// the default dictionary. Each file lists kanji-containing spellings, one per line.
/// Each spelling appears at the easiest level assigned by its tags.
/// Returns the installed directory, or `None` if this release is installed already.
pub fn download_jlpt_wordlists(version: &str) -> Result<Option<PathBuf>> {
    releases::version_number(version)?;
    let root = default_wordlists_directory()?;
    let directory = root.join("jlpt");
    fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    let _lock = releases::lock_file(&root.join(".jlpt.lock"))?;
    if jlpt_wordlists_version(&root)?.as_deref() == Some(version) {
        return Ok(None);
    }

    let url = format!("https://github.com/{REPOSITORY}/archive/refs/tags/{version}.zip");
    let mut archive = releases::download_archive(&url, &root, Duration::from_secs(120))
        .context("downloading the JLPT wordlists")?;
    let mut words = BTreeMap::new();
    for level in LEVELS {
        let csv_path = format!("src/n{level}.csv");
        let index = archive
            .file_names_raw()
            .position(|name| {
                name.splitn(2, |byte| *byte == b'/')
                    .nth(1)
                    .is_some_and(|path| path == csv_path.as_bytes())
            })
            .with_context(|| format!("{csv_path} is missing from the JLPT release ZIP"))?;
        read_words(archive.by_index(index)?, &mut words)
            .with_context(|| format!("reading the JLPT N{level} CSV"))?;
    }

    install_wordlists(words, &directory, version)?;
    Ok(Some(directory))
}

/// Remove the JLPT wordlists from the wordlists/jlpt subdirectory.
///
/// Returns whether any wordlist files were removed.
pub fn remove_jlpt_wordlists(dictionary_path: &Path) -> Result<bool> {
    let directory = wordlists_directory(dictionary_path).join("jlpt");
    if !directory
        .try_exists()
        .with_context(|| format!("checking {}", directory.display()))?
    {
        return Ok(false);
    }
    let _lock = releases::lock_file(&directory.with_file_name(".jlpt.lock"))?;
    releases::remove_file(&directory.join(VERSION_FILE))?;
    let mut removed = false;
    for level in LEVELS {
        removed |= releases::remove_file(&directory.join(format!("N{level}.txt")))?;
    }
    match fs::remove_dir(&directory) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::NotFound | ErrorKind::DirectoryNotEmpty
            ) => {}
        Err(error) => {
            return Err(error).with_context(|| format!("removing {}", directory.display()));
        }
    }
    Ok(removed)
}

fn read_words(source: impl Read, words: &mut BTreeMap<String, usize>) -> Result<()> {
    let mut csv = csv::Reader::from_reader(source);
    let headers = csv.headers()?;
    let expression = headers
        .iter()
        .position(|header| header == "expression")
        .context("missing expression column")?;
    let tags = headers
        .iter()
        .position(|header| header == "tags")
        .context("missing tags column")?;

    for row in csv.records() {
        let row = row?;
        let Some(level) = easiest_level(&row[tags]) else {
            continue;
        };
        let expression = strip_annotations(&row[expression]);
        for word in expression
            .split([';', '；', ',', '、', '\n', '\r'])
            .map(str::trim)
        {
            if word.chars().any(is_kanji) {
                words
                    .entry(word.to_owned())
                    .and_modify(|previous| *previous = (*previous).max(level))
                    .or_insert(level);
            }
        }
    }
    Ok(())
}

fn easiest_level(tags: &str) -> Option<usize> {
    tags.split_whitespace()
        .filter_map(|tag| {
            let level = tag.strip_prefix("JLPT_")?;
            match level.strip_prefix('N').unwrap_or(level).as_bytes() {
                [digit @ b'1'..=b'5'] => Some(usize::from(*digit - b'0')),
                _ => None,
            }
        })
        .max()
}

fn strip_annotations(expression: &str) -> String {
    let mut depth = 0usize;
    expression
        .chars()
        .filter(|ch| match ch {
            '(' | '（' => {
                depth += 1;
                false
            }
            ')' | '）' => {
                depth = depth.saturating_sub(1);
                false
            }
            '～' | '〜' => false,
            _ => depth == 0,
        })
        .collect()
}

fn install_wordlists(
    words: BTreeMap<String, usize>,
    directory: &Path,
    version: &str,
) -> Result<()> {
    let mut lists: [String; LEVELS.len()] = Default::default();
    for (word, level) in words {
        lists[level - 1].push_str(&word);
        lists[level - 1].push('\n');
    }

    fs::create_dir_all(directory).with_context(|| format!("creating {}", directory.display()))?;
    let mut files = Vec::new();
    for (level, list) in LEVELS.into_iter().zip(lists) {
        let path = directory.join(format!("N{level}.txt"));
        let mut file = NamedTempFile::new_in(directory)
            .with_context(|| format!("creating a temporary wordlist for {}", path.display()))?;
        file.write_all(list.as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .with_context(|| format!("saving the JLPT N{level} wordlist"))?;
        files.push((path, file));
    }

    let version_path = directory.join(VERSION_FILE);
    releases::remove_file(&version_path)?;
    for (path, file) in files {
        file.persist(&path)
            .map_err(|error| error.error)
            .with_context(|| format!("installing the JLPT wordlist at {}", path.display()))?;
    }
    releases::write_version(&version_path, version)
}
