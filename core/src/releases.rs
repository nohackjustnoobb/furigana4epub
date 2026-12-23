use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use tempfile::NamedTempFile;
use zip::ZipArchive;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

pub fn latest_version(repository: &str) -> Result<String> {
    let mut response = agent(Duration::from_secs(15))
        .get(format!(
            "https://api.github.com/repos/{repository}/releases/latest"
        ))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "furigana4epub")
        .call()
        .with_context(|| format!("checking the latest GitHub release for {repository}"))?;
    let release: Release = serde_json::from_str(&response.body_mut().read_to_string()?)
        .with_context(|| format!("reading the GitHub release for {repository}"))?;
    version_number(&release.tag_name)?;
    Ok(release.tag_name)
}

pub fn version_number(tag: &str) -> Result<&str> {
    let version = tag
        .strip_prefix('v')
        .context("expected a GitHub release tag starting with v")?;
    ensure!(
        version
            .split('.')
            .all(|part| { !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()) }),
        "invalid GitHub release version {tag:?}"
    );
    Ok(version)
}

pub fn download_archive(
    url: &str,
    directory: &Path,
    timeout: Duration,
) -> Result<ZipArchive<File>> {
    let mut file = tempfile::tempfile_in(directory)
        .with_context(|| format!("creating a temporary download in {}", directory.display()))?;
    let mut response = agent(timeout)
        .get(url)
        .call()
        .with_context(|| format!("requesting {url}"))?;
    io::copy(&mut response.body_mut().as_reader(), &mut file)
        .with_context(|| format!("downloading {url}"))?;
    ZipArchive::new(file).with_context(|| format!("opening the ZIP from {url}"))
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_global(Some(timeout))
        .build()
        .into()
}

pub fn read_version(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(version) => {
            Ok(Some(version.trim().to_owned()).filter(|tag| version_number(tag).is_ok()))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

pub fn write_version(path: &Path, version: &str) -> Result<()> {
    let directory = path
        .parent()
        .context("finding the version file directory")?;
    let mut file = NamedTempFile::new_in(directory).with_context(|| {
        format!(
            "creating a temporary version file in {}",
            directory.display()
        )
    })?;
    writeln!(file, "{version}")
        .and_then(|()| file.as_file().sync_all())
        .with_context(|| format!("saving {}", path.display()))?;
    file.persist(path)
        .map_err(|error| error.error)
        .with_context(|| format!("installing {}", path.display()))?;
    Ok(())
}

pub fn remove_file(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("removing {}", path.display())),
    }
}

pub fn lock_file(path: &Path) -> Result<File> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.lock()
        .with_context(|| format!("locking {}", path.display()))?;
    Ok(file)
}
