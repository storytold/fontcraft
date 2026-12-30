//! Windows: each font file is registered in place as a per-user font (a value under the user's
//! font registry key, also loaded into the session). Nothing is written to disk.

use std::io::Read;
use std::path::Path;
use std::thread;

use crate::backend::{Artifact, FileJob, OsError, OsFonts};

/// The backend that registers font files with Windows for the current user.
#[derive(Clone, Copy, Debug, Default)]
pub struct Windows;

impl Windows {
    /// The backend for the current user.
    pub fn new() -> Self {
        Self
    }
}

/// The most files unloaded at the same moment.
const MOST_AT_ONCE: usize = 256;
/// The stack of a thread that unloads one file: it makes a few system calls.
const UNLOAD_STACK: usize = 256 * 1024;

/// Whether a file starting with `magic` has CFF outlines (an OpenType font with an `OTTO` tag).
fn is_cff(magic: &[u8]) -> bool {
    magic.starts_with(b"OTTO")
}

/// The registry value name of a font file: its faces' full names joined by `" & "` (the file
/// stem when it has none), then `(OpenType)` for CFF outlines or `(TrueType)` otherwise.
fn value_name(full_names: &[String], file_stem: &str, cff: bool) -> String {
    let mut names: Vec<&str> = full_names.iter().map(String::as_str).filter(|n| !n.is_empty()).collect();
    names.dedup();
    let name = if names.is_empty() { file_stem.to_owned() } else { names.join(" & ") };
    format!("{name} ({})", if cff { "OpenType" } else { "TrueType" })
}

/// A path as Windows compares it: no `\\?\` or `\\?\UNC\` prefix, `\` as the only separator and
/// no trailing separator.
fn normalize(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").map_or(text.clone(), str::to_owned),
    };
    text.trim_end_matches('\\').to_owned()
}

/// Whether two Windows paths name the same file. Case is folded for ASCII letters only, so text
/// outside ASCII has to match exactly and a foreign value never matches through Unicode case mapping.
fn same_path(a: &Path, b: &Path) -> bool {
    normalize(a).eq_ignore_ascii_case(&normalize(b))
}

/// Whether `path` lies inside `dir` (compared like `same_path`).
fn is_inside(path: &Path, dir: &Path) -> bool {
    let (path, dir) = (normalize(path), normalize(dir));
    !dir.is_empty()
        && path.len() > dir.len()
        && path.is_char_boundary(dir.len())
        && path[..dir.len()].eq_ignore_ascii_case(&dir)
        && path[dir.len()..].starts_with('\\')
}

/// Whether `path` is in the system font folder (`windir\Fonts`) or the user's own
/// (`local_app_data\Microsoft\Windows\Fonts`). This app never registers files there, so a
/// ledger entry that points there is not ours to remove.
fn in_system_font_folder(path: &Path, windir: Option<&Path>, local_app_data: Option<&Path>) -> bool {
    windir.is_some_and(|w| is_inside(path, &w.join("Fonts")))
        || local_app_data.is_some_and(|l| is_inside(path, &l.join("Microsoft").join("Windows").join("Fonts")))
}

/// The path of another font that holds a value `ours` wants, if there is one.
fn conflict<'a>(held: Option<&'a Path>, ours: &Path) -> Option<&'a Path> {
    held.filter(|h| !same_path(h, ours))
}

fn registry_parts(artifact: &Artifact) -> Option<(&str, &Path)> {
    match artifact {
        Artifact::Registry { value, path } => Some((value, path)),
        _ => None,
    }
}

impl Windows {
    fn register_one(&self, job: &FileJob) -> Result<Artifact, OsError> {
        let artifact = self.artifact(job)?;
        let Some((value, path)) = registry_parts(&artifact) else { return Err(OsError::Failed("not a registry artifact".into())) };
        let held = craft::font_os_windows::registered(value);
        if let Some(other) = conflict(held.as_deref(), path) {
            return Err(OsError::Conflict(Some(other.to_path_buf())));
        }
        if held.is_none() {
            craft::font_os_windows::register(value, path)
                .map_err(|e| OsError::Failed(format!("registering {} with Windows: {e}", path.display())))?;
        }
        Ok(artifact)
    }
}

fn unregister_one(artifact: &Artifact) -> Result<(), OsError> {
    let (value, path) = registry_parts(artifact).ok_or_else(|| OsError::Failed("not a registry artifact".into()))?;
    let env = |name| std::env::var_os(name).map(std::path::PathBuf::from);
    if in_system_font_folder(path, env("WINDIR").as_deref(), env("LOCALAPPDATA").as_deref()) {
        log::warn!("not unregistering {value}: {} is in a system font folder", path.display());
        return Ok(());
    }
    craft::font_os_windows::unregister(value, path).map_err(|e| OsError::Failed(format!("unregistering {} from Windows: {e}", path.display())))
}

/// `call` on each of `items`, each on a thread of its own, at most [`MOST_AT_ONCE`] at a time; the
/// answers in the order of `items`. One that gets no thread is done here.
fn at_once<T: Sync, R: Send>(items: &[T], call: impl Fn(&T) -> Result<R, OsError> + Sync) -> Vec<Result<R, OsError>> {
    if let [only] = items {
        return vec![call(only)];
    }
    let call = &call;

    let wave = |wave: &[T]| -> Vec<Result<R, OsError>> {
        thread::scope(|scope| {
            let start = |item| thread::Builder::new().stack_size(UNLOAD_STACK).spawn_scoped(scope, move || call(item)).ok();
            let threads: Vec<_> = wave.iter().map(start).collect();
            let failed = |_| Err(OsError::Failed("the call into Windows failed".into()));
            wave.iter().zip(threads).map(|(item, thread)| thread.map_or_else(|| call(item), |thread| thread.join().unwrap_or_else(failed))).collect()
        })
    };
    items.chunks(MOST_AT_ONCE).flat_map(wave).collect()
}

impl OsFonts for Windows {
    fn artifact(&self, job: &FileJob) -> Result<Artifact, OsError> {
        let mut magic = [0u8; 4];
        let read = std::fs::File::open(&job.path).and_then(|mut f| f.read_exact(&mut magic));
        read.map_err(|e| OsError::Failed(format!("reading {}: {e}", job.path.display())))?;
        let stem = job.path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        Ok(Artifact::Registry { value: value_name(&job.full_names, &stem, is_cff(&magic)), path: job.path.clone() })
    }

    fn register(&self, jobs: &[FileJob]) -> Vec<Result<Artifact, OsError>> {
        jobs.iter().map(|j| self.register_one(j)).collect()
    }

    /// Windows takes up to about half a second to let go of a font, and answers all the calls that
    /// wait for it together, so the files go at the same moment instead of one after the other.
    fn unregister(&self, artifacts: &[Artifact]) -> Vec<Result<(), OsError>> {
        at_once(artifacts, unregister_one)
    }

    fn is_registered(&self, artifact: &Artifact) -> bool {
        registry_parts(artifact).is_some_and(|(value, path)| craft::font_os_windows::registered(value).is_some_and(|held| same_path(&held, path)))
    }

    fn refresh(&self) {
        craft::font_os_windows::broadcast_font_change();
    }

    fn check_supported(&self) -> Result<(), String> {
        craft::font_os_windows::check_supported()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows answers the calls that wait for it together, so every file has to be asked for
    /// before the first answer comes.
    #[test]
    fn files_are_asked_for_at_the_same_moment_and_answered_in_order() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        let in_use = || OsError::Failed("in use".into());
        let items: Vec<usize> = (0..40).collect();
        let (asked, deadline) = (AtomicUsize::new(0), Instant::now() + Duration::from_secs(20));
        let answers = at_once(&items, |&item| {
            asked.fetch_add(1, Ordering::SeqCst);
            while asked.load(Ordering::SeqCst) < items.len() {
                if Instant::now() > deadline {
                    return Err(OsError::Failed("asked for alone".into()));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            if item == 7 { Err(in_use()) } else { Ok(item) }
        });
        let expected: Vec<Result<usize, OsError>> = items.iter().map(|&item| if item == 7 { Err(in_use()) } else { Ok(item) }).collect();
        assert_eq!(answers, expected);
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn collection_joins_names_and_skips_repeats() {
        assert_eq!(value_name(&names(&["Foo Regular", "Foo Regular", "Foo Bold"]), "foo", false), "Foo Regular & Foo Bold (TrueType)");
    }

    #[test]
    fn cff_is_open_type_and_missing_names_use_the_stem() {
        assert_eq!(value_name(&[], "Plain", true), "Plain (OpenType)");
    }

    #[test]
    fn paths_compare_after_normalising() {
        let p = |s: &str| std::path::PathBuf::from(s);
        assert!(same_path(&p(r"\\?\C:\Fonts\A.ttf"), &p(r"c:\fonts\a.TTF")));
        assert!(same_path(&p("C:/Fonts/A.ttf"), &p(r"C:\Fonts\A.ttf")));
        assert!(same_path(&p(r"C:\Fonts\"), &p(r"C:\Fonts")));
        assert!(same_path(&p(r"\\?\UNC\srv\share\A.ttf"), &p(r"\\SRV\share\a.ttf")));
        assert!(!same_path(&p(r"C:\Fonts\A.ttf"), &p(r"C:\Fonts\B.ttf")));
        // Unicode case mapping does not make paths equal.
        assert!(!same_path(&p(r"C:\Fonts\\u{c9}.ttf"), &p(r"C:\Fonts\\u{e9}.ttf")));
        assert!(!same_path(&p(r"C:\Fonts\\u{212a}.ttf"), &p(r"C:\Fonts\k.ttf")));
        assert!(same_path(&p(r"C:\Fonts\\u{e9}.ttf"), &p(r"c:\fonts\\u{e9}.TTF")));
    }

    #[test]
    fn system_font_folders_are_protected() {
        let windir = Path::new(r"C:\Windows");
        let local = Path::new(r"C:\Users\a\AppData\Local");
        let inside = |s: &str| in_system_font_folder(Path::new(s), Some(windir), Some(local));
        assert!(inside(r"c:\windows\fonts\arial.ttf"));
        assert!(inside(r"\\?\C:\Windows\Fonts\sub\arial.ttf"));
        assert!(inside(r"C:\Users\a\AppData\Local\Microsoft\Windows\Fonts\x.ttf"));
        assert!(!inside(r"C:\Windows\FontsExtra\x.ttf"));
        assert!(!inside(r"C:\Windows\Fonts"));
        assert!(!inside(r"D:\Mine\x.ttf"));
        assert!(!in_system_font_folder(Path::new(r"C:\Windows\Fonts\a.ttf"), None, None));
    }
}
