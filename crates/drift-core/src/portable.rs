//! A movable profile is selected once, before opening a queue or dispatching CLI commands.
use crate::State;
use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

pub fn root() -> Option<&'static Path> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        if env::args_os().nth(1).is_some_and(|s| s == "--portable") {
            return Some(
                env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join("data"),
            );
        }
        let exe = env::current_exe().ok()?;
        exe.with_file_name("drift.portable")
            .is_file()
            .then(|| exe.with_file_name("data"))
    })
    .as_deref()
}
fn outside() -> io::Error {
    io::Error::other(
        "Portable mode stores files inside the data directory. Choose a folder there without symlinks.",
    )
}

/// Check even non-existent descendants before recursively creating a directory.
pub fn check(path: &Path) -> io::Result<()> {
    let Some(base) = root() else { return Ok(()) };
    let absolute = std::path::absolute(path)?;
    let suffix = match absolute.strip_prefix(base) {
        Ok(s) => s,
        Err(_) => absolute
            .strip_prefix(base.canonicalize().map_err(|_| outside())?)
            .map_err(|_| outside())?,
    };
    let mut parent = base.to_owned();
    for component in std::iter::once(Component::CurDir).chain(suffix.components()) {
        match component {
            Component::Normal(part) => parent.push(part),
            Component::CurDir => (),
            _ => return Err(outside()),
        }
        match fs::symlink_metadata(&parent) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(outside()),
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn routes(config: &crate::automation::Automation) -> io::Result<()> {
    for path in config
        .queues
        .values()
        .filter_map(|q| q.folder.as_deref())
        .chain(config.categories.iter().filter_map(|c| c.folder.as_deref()))
    {
        check(path)?;
    }
    Ok(())
}

/// Rebase only paths owned by this portable profile, before any recovery or cleanup.
pub fn relocate(state: &mut State) -> io::Result<bool> {
    let Some(base) = root() else { return Ok(false) };
    let current = base.canonicalize()?;
    let settings = &mut state.settings;
    let previous = settings.portable_root.as_deref().unwrap_or(base);
    let moved = settings.portable_root.as_ref() != Some(&current);
    let rebase = |path: &mut PathBuf| -> io::Result<()> {
        if let Ok(relative) = path.strip_prefix(previous) {
            *path = current.join(relative);
        }
        check(path)
    };
    rebase(&mut settings.folder)?;
    let rules = &mut settings.automation;
    for folder in rules
        .queues
        .values_mut()
        .filter_map(|q| q.folder.as_mut())
        .chain(
            rules
                .categories
                .iter_mut()
                .filter_map(|c| c.folder.as_mut()),
        )
    {
        rebase(folder)?;
    }
    for job in &mut state.jobs {
        rebase(&mut job.folder)?;
        check(&job.stage())?;
        if !job.path.is_empty() {
            let mut path = PathBuf::from(&job.path);
            rebase(&mut path)?;
            job.path = path.to_string_lossy().into_owned();
        }
    }
    settings.portable_root = Some(current);
    Ok(moved)
}
