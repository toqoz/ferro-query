//! Keep incomplete builds out of IDE source sets.
use anyhow::{Context, Result, bail, ensure};
use camino::{Utf8Path, Utf8PathBuf};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{ErrorKind, Read},
};
use tempfile::TempDir;

const MARKER: &str = ".whit-output.json";

// Include directories, even empty ones. Only paths observed on disk are ever
// joined to the output directory, never paths read from the marker.
type Files = BTreeMap<String, Option<u64>>;

#[derive(serde::Serialize, serde::Deserialize)]
enum Manifest {
    #[serde(rename = "whit-build-v1")]
    V1(Files),
}

pub(crate) struct Output {
    destination: Utf8PathBuf,
    staging: Utf8PathBuf,
    scratch: TempDir,
    _lock: File,
}

impl Output {
    pub(crate) fn new(path: &Utf8Path) -> Result<Self> {
        let name = path
            .file_name()
            .context("expected a dedicated output directory")?;
        let parent = path.parent().unwrap();
        let parent = if parent.as_str().is_empty() {
            Utf8Path::new(".")
        } else {
            parent
        };
        fs::create_dir_all(parent)?;
        let destination = parent.join(name);
        let lock_path = parent.join(format!(".{name}.whit-lock"));
        // Keep the lock inode stable across successive writers and directory swaps.
        if let Ok(meta) = lock_path.symlink_metadata() {
            ensure!(
                meta.is_file(),
                "expected a regular lock file at {lock_path}"
            );
        }
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        lock.try_lock()
            .with_context(|| format!("cannot lock {destination} for generation"))?;
        existing(&destination, None)?;

        let scratch = TempDir::new_in(parent)?;
        let staging = Utf8Path::from_path(scratch.path())
            .context("non-UTF-8 temporary path")?
            .join("new");
        fs::create_dir(&staging)?;
        Ok(Self {
            destination,
            staging,
            scratch,
            _lock: lock,
        })
    }

    // Private siblings of "new" are discarded, never published. Keep them on
    // the same filesystem so packaging can move the immutable Cargo snapshots.
    pub(crate) fn workspace(&self) -> &Utf8Path {
        self.staging.parent().unwrap()
    }

    pub(crate) fn dir(&self) -> &Utf8Path {
        &self.staging
    }

    pub(crate) fn publish(self) -> Result<()> {
        let Self {
            destination,
            staging,
            scratch,
            _lock,
        } = self;
        let mut files = Files::new();
        scan(&staging, &staging, &mut files)?;
        ensure!(
            !files.contains_key(MARKER),
            "{MARKER} is reserved by Whit Build"
        );
        ensure!(
            files.values().any(Option::is_some),
            "build produced no files"
        );
        let manifest = Manifest::V1(files);
        let Manifest::V1(next) = &manifest;
        let previous = existing(&destination, Some(next))?;
        let mut changed = previous != *next;
        for (name, size) in next {
            if size.is_none() || previous.get(name) != Some(size) {
                continue;
            }
            let old = destination.join(name);
            let new = staging.join(name);
            if identical(&old, &new)? {
                // Preserve inode and timestamps when other files in this batch change.
                fs::remove_file(&new)?;
                fs::hard_link(old, new)?;
            } else {
                changed = true;
            }
        }
        if changed {
            fs::write(staging.join(MARKER), serde_json::to_vec(&manifest)?)?;
            install(scratch, &staging, &destination)?;
            println!("Generated {destination}");
        } else {
            println!("Unchanged {destination}");
        }
        report(&previous, next);
        Ok(())
    }
}

fn scan(root: &Utf8Path, dir: &Utf8Path, files: &mut Files) -> Result<()> {
    for entry in dir.read_dir_utf8()? {
        let entry = entry?;
        let path = entry.path();
        let name = path.strip_prefix(root)?.to_string();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files.insert(name, None);
            scan(root, path, files)?;
        } else {
            ensure!(kind.is_file(), "refusing symlink or special file at {path}");
            files.insert(name, Some(entry.metadata()?.len()));
        }
    }
    Ok(())
}

fn existing(dir: &Utf8Path, planned: Option<&Files>) -> Result<Files> {
    match dir.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Files::new()),
        result => ensure!(
            result?.is_dir(),
            "expected a non-symlink directory at {dir}"
        ),
    }
    let mut files = Files::new();
    let meta = dir.join(MARKER);
    scan(dir, dir, &mut files)?;
    if files.remove(MARKER).is_none() {
        // IDEs may create output folders before invoking the generator.
        for (name, size) in &files {
            ensure!(
                size.is_none() && planned.is_none_or(|p| p.get(name) == Some(&None)),
                "refusing to replace unmanaged path {dir}/{name}"
            );
        }
        return Ok(files);
    }
    let Manifest::V1(owned) = serde_json::from_slice(&fs::read(&meta)?)
        .with_context(|| format!("invalid Whit manifest {meta}"))?;
    for (name, size) in &files {
        ensure!(
            owned
                .get(name)
                .is_some_and(|old| old.is_some() == size.is_some()),
            "refusing to replace unmanaged path {dir}/{name}"
        );
    }
    Ok(files)
}

fn identical(a: &Utf8Path, b: &Utf8Path) -> Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut lhs, mut rhs) = ([0; 65536], [0; 65536]);
    loop {
        let n = a.read(&mut lhs)?;
        if n == 0 {
            return Ok(b.read(&mut rhs)? == 0);
        }
        b.read_exact(&mut rhs[..n])?;
        if lhs[..n] != rhs[..n] {
            return Ok(false);
        }
    }
}

fn install(scratch: TempDir, stage: &Utf8Path, dir: &Utf8Path) -> Result<()> {
    let backup = scratch.path().join("previous");
    let replace = dir.try_exists()?;
    if replace {
        fs::rename(dir, &backup)?;
    }
    if let Err(error) = fs::rename(stage, dir) {
        if replace && let Err(rollback) = fs::rename(&backup, dir) {
            let _ = scratch.keep();
            bail!(
                "could not publish {dir} ({error}) or restore it ({rollback}). Previous build retained at {}",
                backup.display()
            );
        }
        return Err(error).with_context(|| format!("could not publish {dir}"));
    }
    Ok(())
}

fn report(old: &Files, new: &Files) {
    let mut total = 0;
    let mut delta = 0;
    let mut found = false;
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        if matches!(
            Utf8Path::new(name).extension(),
            Some("a" | "so" | "dylib" | "dll")
        ) {
            let bytes = new.get(name).copied().flatten().unwrap_or(0);
            let before = old.get(name).copied().flatten().unwrap_or(0);
            let diff = i128::from(bytes) - i128::from(before);
            println!("  {name}  {bytes} bytes ({diff:+})");
            found = true;
            total += bytes;
            delta += diff;
        }
    }
    if found {
        println!("  Native libraries  {total} bytes ({delta:+})");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn setup() -> (TempDir, Utf8PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = Utf8Path::from_path(root.path())
            .unwrap()
            .join("build/generated");
        (root, dir)
    }

    fn stage(dir: &Utf8Path, text: &str) -> Result<Output> {
        let output = Output::new(dir)?;
        fs::create_dir(output.dir().join("swift"))?;
        fs::write(output.dir().join("swift/A.swift"), text)?;
        Ok(output)
    }

    #[test]
    fn preserve_unchanged_sources_and_remove_stale_outputs() -> Result<()> {
        let (_root, dir) = setup();
        let output = stage(&dir, "v1")?;
        fs::write(output.dir().join("stale.a"), "archive")?;
        output.publish()?;
        let source = dir.join("swift/A.swift");
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(60);
        File::options()
            .write(true)
            .open(&source)?
            .set_modified(stamp)?;
        let output = stage(&dir, "v1")?;
        fs::write(output.dir().join("new.so"), "binary")?;
        output.publish()?;
        assert_eq!(source.metadata()?.modified()?, stamp);
        assert!(!dir.join("stale.a").exists());
        let output = stage(&dir, "v2")?;
        fs::write(output.dir().join("new.so"), "binary")?;
        output.publish()?;
        assert_eq!(fs::read_to_string(&source)?, "v2");
        let marker = dir.join(MARKER);
        File::options()
            .write(true)
            .open(&marker)?
            .set_modified(stamp)?;
        let output = stage(&dir, "v2")?;
        fs::write(output.dir().join("new.so"), "binary")?;
        output.publish()?;
        assert_eq!(marker.metadata()?.modified()?, stamp);
        Ok(())
    }

    #[test]
    fn accept_only_the_empty_subdirectories_that_the_ide_requested() -> Result<()> {
        let (_root, dir) = setup();
        fs::create_dir_all(dir.join("swift"))?;
        fs::create_dir(dir.join("other"))?;
        assert!(stage(&dir, "new")?.publish().is_err());
        assert!(dir.join("other").is_dir());
        fs::remove_dir(dir.join("other"))?;
        stage(&dir, "new")?.publish()?;
        assert_eq!(fs::read_to_string(dir.join("swift/A.swift"))?, "new");
        Ok(())
    }

    #[test]
    fn never_replaces_a_foreign_directory_or_new_file() -> Result<()> {
        let (_root, dir) = setup();
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("user"), "private")?;
        assert!(Output::new(&dir).is_err());
        fs::remove_file(dir.join("user"))?;
        stage(&dir, "old")?.publish()?;
        let build = stage(&dir, "new")?;
        fs::write(dir.join("swift/user"), "private")?;
        assert!(build.publish().is_err());
        assert_eq!(fs::read_to_string(dir.join("swift/user"))?, "private");
        assert_eq!(fs::read_to_string(dir.join("swift/A.swift"))?, "old");
        assert!(Output::new(&dir).is_err());
        fs::write(dir.join(MARKER), "{}")?;
        assert!(Output::new(&dir).is_err());
        Ok(())
    }

    #[test]
    fn one_writer_per_directory_and_failure_leaves_previous_build() -> Result<()> {
        let (_root, dir) = setup();
        stage(&dir, "old")?.publish()?;
        let output = stage(&dir, "new")?;
        assert!(Output::new(&dir).is_err());
        drop(output);
        assert!(Output::new(&dir)?.publish().is_err());
        let output = stage(&dir, "new")?;
        fs::write(output.dir().join(MARKER), "")?;
        assert!(output.publish().is_err());
        let scratch = TempDir::new_in(dir.parent().unwrap())?;
        assert!(install(scratch, &dir.join("missing"), &dir).is_err());
        assert_eq!(fs::read_to_string(dir.join("swift/A.swift"))?, "old");
        stage(&dir, "new")?.publish()
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_in_both_trees_and_at_destination() -> Result<()> {
        use std::os::unix::fs::symlink;
        let (_root, dir) = setup();
        stage(&dir, "old")?.publish()?;
        let alias = dir.with_file_name("alias");
        symlink(&dir, &alias)?;
        assert!(Output::new(&alias).is_err());
        let output = stage(&dir, "new")?;
        symlink(&dir, output.dir().join("shortcut"))?;
        assert!(output.publish().is_err());
        fs::remove_file(dir.join("swift/A.swift"))?;
        symlink(&alias, dir.join("swift/A.swift"))?;
        assert!(Output::new(&dir).is_err());
        Ok(())
    }
}
