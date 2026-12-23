use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tempfile::NamedTempFile;
use zip::ZipArchive;

use crate::Furigana;
use crate::jlpt::remove_jlpt_wordlists;
use crate::releases;

const DICTIONARY_NAME: &str = "system_full.dic";
const REPOSITORY: &str = "WorksApplications/SudachiDict";

fn dictionary_directory() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("finding the user data directory")?
        .join("furigana4epub"))
}

/// Return the path to the shared dictionary in the local user data directory.
pub fn default_dictionary_path() -> Result<PathBuf> {
    Ok(dictionary_directory()?.join(DICTIONARY_NAME))
}

/// Return the recorded GitHub release tag for a local Sudachi dictionary.
pub fn dictionary_version(path: &Path) -> Result<Option<String>> {
    if !path
        .try_exists()
        .with_context(|| format!("checking {}", path.display()))?
    {
        return Ok(None);
    }
    releases::read_version(&path.with_added_extension("version"))
}

/// Fetch the latest SudachiDict GitHub release tag without downloading the dictionary.
pub fn latest_dictionary_version() -> Result<String> {
    releases::latest_version(REPOSITORY)
}

/// The result of removing the default dictionary and its JLPT wordlists.
pub struct DictionaryRemoval {
    pub dictionary_path: PathBuf,
    pub dictionary_removed: bool,
    pub wordlists_removed: bool,
}

/// Remove the default dictionary and the installed JLPT wordlists.
///
/// Missing files are treated as already removed.
pub fn remove_dictionary() -> Result<DictionaryRemoval> {
    remove_dictionary_at(default_dictionary_path()?)
}

fn remove_dictionary_at(path: PathBuf) -> Result<DictionaryRemoval> {
    let directory = path.parent().context("finding the dictionary directory")?;
    let dictionary_removed = if directory.try_exists()? {
        let _lock = releases::lock_file(&directory.join(".dictionary.lock"))?;
        releases::remove_file(&path.with_added_extension("version"))?;
        releases::remove_file(&path)?
    } else {
        false
    };
    let wordlists_removed = remove_jlpt_wordlists(&path).with_context(|| {
        let status = if dictionary_removed {
            "Removed dictionary at"
        } else {
            "No dictionary installed at"
        };
        format!(
            "{status} {}. Could not remove the JLPT wordlists",
            path.display()
        )
    })?;
    Ok(DictionaryRemoval {
        dictionary_path: path,
        dictionary_removed,
        wordlists_removed,
    })
}

/// Download and install a Sudachi Full V1 release in the user data directory.
///
/// Returns the installed path, or `None` if this release is installed already.
pub fn download_dictionary(version: &str) -> Result<Option<PathBuf>> {
    let number = releases::version_number(version)?;
    let directory = dictionary_directory()?;
    let path = directory.join(DICTIONARY_NAME);
    fs::create_dir_all(&directory).with_context(|| format!("creating {}", directory.display()))?;
    let _lock = releases::lock_file(&directory.join(".dictionary.lock"))?;
    if dictionary_version(&path)?.as_deref() == Some(version) {
        return Ok(None);
    }

    let url = format!(
        "https://github.com/{REPOSITORY}/releases/download/{version}/sudachi-dictionary-{number}-full.zip"
    );
    let archive = releases::download_archive(&url, &directory, Duration::from_secs(1800))
        .context("downloading the Sudachi Full V1 dictionary")?;
    install_dictionary(archive, &path, version)?;
    Ok(Some(path))
}

fn install_dictionary(mut archive: ZipArchive<File>, path: &Path, version: &str) -> Result<()> {
    let entry_index = archive
        .file_names_raw()
        .position(|name| {
            name.rsplit(|byte| *byte == b'/').next() == Some(DICTIONARY_NAME.as_bytes())
        })
        .context("system_full.dic is missing from the downloaded ZIP")?;
    let mut entry = archive
        .by_index(entry_index)
        .context("opening system_full.dic in the downloaded ZIP")?;

    let directory = path.parent().context("finding the dictionary directory")?;
    let mut dictionary = NamedTempFile::new_in(directory)
        .with_context(|| format!("creating a temporary dictionary in {}", directory.display()))?;
    io::copy(&mut entry, &mut dictionary).context("extracting system_full.dic")?;
    Furigana::new(dictionary.path()).context("validating the downloaded dictionary")?;
    dictionary
        .as_file()
        .sync_all()
        .context("saving system_full.dic")?;
    let version_path = path.with_added_extension("version");
    releases::remove_file(&version_path)?;
    dictionary
        .persist(path)
        .map_err(|error| error.error)
        .with_context(|| format!("installing the dictionary at {}", path.display()))?;
    releases::write_version(&version_path, version)
}
