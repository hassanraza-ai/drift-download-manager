use drift_store::{QueueState, QueueStore, read_json, write_json};
use std::{
    io,
    path::{Path, PathBuf},
};

pub(crate) fn relocate(
    directory: &Path,
    store: &mut QueueStore,
    state: &mut QueueState,
) -> io::Result<()> {
    let root = directory.canonicalize()?;
    let marker = directory.join("portable-root.json");
    match read_json::<PathBuf>(&marker) {
        Ok(previous) if previous == root => return Ok(()),
        Ok(previous) if previous.is_absolute() => {
            replace_tree(state, &previous, &root);
            store.save(state)?;
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid portable storage path.",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    write_json(&marker, &root)
}

fn replace_tree(state: &mut QueueState, old: &Path, new: &Path) {
    let move_path = |path: &mut PathBuf| {
        if let Ok(relative) = path.strip_prefix(old) {
            *path = new.join(relative);
        }
    };
    move_path(&mut state.settings.folder);
    for folder in state
        .queues
        .iter_mut()
        .filter_map(|queue| queue.folder.as_mut())
    {
        move_path(folder);
    }
    for folder in state
        .settings
        .categories
        .iter_mut()
        .filter_map(|category| category.folder.as_mut())
    {
        move_path(folder);
    }
    for job in &mut state.jobs {
        move_path(&mut job.folder);
        if let Ok(relative) = Path::new(&job.path).strip_prefix(old) {
            job.path = new.join(relative).to_string_lossy().into_owned();
        }
    }
}
