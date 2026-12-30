//! macOS: each font file is registered in place with CoreText for the login session. Nothing is
//! written to disk, and the registrations end at logout.

use std::path::Path;

use craft_font_os_macos_shim as shim;

use crate::backend::{Artifact, FileJob, OsError, OsFonts};

/// The backend that registers font files with CoreText for the user's login session. A
/// registered file must not be moved or renamed: unregister it first.
#[derive(Clone, Copy, Debug, Default)]
pub struct MacOs;

impl MacOs {
    /// The backend for the current user.
    pub fn new() -> Self {
        Self
    }
}

fn session_url(artifact: &Artifact) -> Option<&Path> {
    match artifact {
        Artifact::Session { url } => Some(url),
        _ => None,
    }
}

fn os_error(error: shim::Error, path: &Path) -> OsError {
    match error {
        shim::Error::Conflict => OsError::Conflict(None),
        shim::Error::Damaged(why) => OsError::Damaged(why),
        shim::Error::Failed(why) => OsError::Failed(format!("{}: {why}", path.display())),
    }
}

impl OsFonts for MacOs {
    fn artifact(&self, job: &FileJob) -> Result<Artifact, OsError> {
        Ok(Artifact::Session { url: job.path.clone() })
    }

    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>> {
        jobs.iter()
            .map(|j| {
                shim::register_session(&j.path).map_err(|e| os_error(e, &j.path))?;
                self.artifact(j)
            })
            .collect()
    }

    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>> {
        artifacts
            .iter()
            .map(|a| {
                let url = session_url(a).ok_or_else(|| OsError::Failed("not a session artifact".into()))?;
                shim::unregister_session(url).map_err(|e| os_error(e, url))
            })
            .collect()
    }

    fn is_registered(&self, artifact: &Artifact) -> bool {
        session_url(artifact).is_some_and(shim::session_registered)
    }

    // CoreText tells running apps itself.
    fn refresh(&self) {}

    fn check_supported(&self) -> Result<(), String> {
        shim::check_supported()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use epaint_default_fonts::HACK_REGULAR;

    use super::*;

    /// The session holds one font of a name at a time, so the tests that register Hack take turns.
    static HACK: Mutex<()> = Mutex::new(());

    // Registers a real font with the system, so it runs only on a Mac.
    #[test]
    fn registers_and_unregisters_a_copy_of_hack_for_the_session() {
        let _turn = HACK.lock().unwrap_or_else(PoisonError::into_inner);
        let dir = std::env::temp_dir().join(format!("craft-font-activation-macos-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Hack-Regular.ttf");
        std::fs::write(&path, HACK_REGULAR).unwrap();
        let job = FileJob { path: path.clone(), sha256: "0123456789abcdef0123".into(), full_names: vec!["Hack Regular".into()] };
        let b = MacOs::new();
        b.check_supported().unwrap();
        let a = b.artifact(&job).unwrap();
        assert!(!b.is_registered(&a));

        assert_eq!(b.register(std::slice::from_ref(&job)).remove(0), Ok(a.clone()));
        assert!(shim::session_registered(&path));
        assert_eq!(b.register(std::slice::from_ref(&job)).remove(0), Ok(a.clone()), "registering again is a no-op");

        assert_eq!(b.unregister(std::slice::from_ref(&a)), vec![Ok(())]);
        assert!(!shim::session_registered(&path));
        assert_eq!(b.unregister(std::slice::from_ref(&a)), vec![Ok(())], "unregistering again is a no-op");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Registers a real font with the system, so it runs only on a Mac.
    #[test]
    fn a_registered_file_is_found_when_its_folder_is_spelled_in_another_case() {
        let _turn = HACK.lock().unwrap_or_else(PoisonError::into_inner);
        let base = std::env::temp_dir().join(format!("craft-font-activation-macos-case-{}", std::process::id()));
        std::fs::create_dir_all(base.join("Fonts")).unwrap();
        std::fs::write(base.join("Fonts/Hack-Regular.ttf"), HACK_REGULAR).unwrap();
        let path = base.join("fonts/Hack-Regular.ttf");
        // On a case-sensitive volume the other spelling is no file.
        if path.exists() {
            let artifact = Artifact::Session { url: path.clone() };
            let job = FileJob { path, sha256: "0123456789abcdef0123".into(), full_names: vec!["Hack Regular".into()] };
            let b = MacOs::new();
            assert_eq!(b.register(std::slice::from_ref(&job)).remove(0), Ok(artifact.clone()));
            let found = b.is_registered(&artifact);
            assert_eq!(b.unregister(std::slice::from_ref(&artifact)), vec![Ok(())]);
            assert!(found, "registered, by the other spelling of its folder");
            assert!(!b.is_registered(&artifact));
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
