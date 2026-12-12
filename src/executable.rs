use std::{env, io, path::PathBuf};

pub(crate) fn installed_path() -> io::Result<PathBuf> {
    let executable = env::current_exe()?;
    #[cfg(target_os = "linux")]
    if let (Some(appdir), Some(appimage)) = (env::var_os("APPDIR"), env::var_os("APPIMAGE")) {
        let appdir = PathBuf::from(appdir);
        let appimage = PathBuf::from(appimage);
        if appdir.is_absolute()
            && appimage.is_absolute()
            && appdir.join("usr/bin/drift").canonicalize().ok().as_ref() == Some(&executable)
            && appimage.is_file()
        {
            return appimage.canonicalize();
        }
    }
    Ok(executable)
}
