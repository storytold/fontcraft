//! The other collections of the font index that offer a family's fonts: each face's PostScript
//! name looked up in every source the index loaded (the sources' indexes don't refer to each
//! other), and whether the file a collection offers is the very file in use. Worked out off the
//! UI thread, once per family and snapshot.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use craft::font_manager::index::Index;
use craft_font_activation::journal::sha256_file;
use craft_font_library::{Family, FamilyKey, Snapshot};

/// A collection that offers fonts with the PostScript names of a family's faces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlsoIn {
    /// The collection's display name ("Craft Fonts").
    pub name: String,
    /// Whether each file it offers is byte for byte the one in use; `None` when a file in use
    /// couldn't be read.
    pub same: Option<bool>,
}

/// A face of the family: its PostScript name and the file in use.
#[derive(Clone, Debug)]
struct Face {
    postscript: String,
    path: PathBuf,
    len: u64,
}

/// A file a collection offers under the name of one of the faces.
#[derive(Debug, PartialEq)]
struct Offer<'a> {
    /// Position of the face in the faces looked up.
    face: usize,
    size: u64,
    sha256: &'a str,
}

/// How the lookups stand, by family, for one snapshot.
#[derive(Default)]
struct State {
    snapshot: Option<Arc<Snapshot>>,
    /// `None` while the lookup runs.
    families: HashMap<FamilyKey, Option<Arc<[AlsoIn]>>>,
}

/// The lookups so far. The first ask for a family starts its lookup on a background thread,
/// which wakes the window when it lands.
pub struct AlsoInCache {
    index: Option<Arc<Index>>,
    state: Arc<Mutex<State>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl AlsoInCache {
    /// No index to look in until [`AlsoInCache::set_index`]; `wake` runs when a lookup lands.
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        AlsoInCache { index: None, state: Arc::default(), wake }
    }

    /// The index of every source loaded.
    pub fn set_index(&mut self, index: Option<Arc<Index>>) {
        let same = match (&self.index, &index) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.index = index;
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = State::default();
    }

    /// The index it looks in.
    pub fn index(&self) -> Option<&Arc<Index>> {
        self.index.as_ref()
    }

    /// The other collections that offer `family`'s fonts, in the index's order, leaving out
    /// `own`, the ID of the collection it was downloaded from. `None` while the lookup runs.
    pub fn get(&self, snapshot: &Arc<Snapshot>, family: &Family, own: Option<&str>) -> Option<Arc<[AlsoIn]>> {
        let index = self.index.as_ref()?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.snapshot.as_ref().is_some_and(|s| Arc::ptr_eq(s, snapshot)) {
            *state = State { snapshot: Some(Arc::clone(snapshot)), families: HashMap::new() };
        }
        if let Some(found) = state.families.get(&family.key) {
            return found.clone();
        }
        let faces: Vec<Face> = snapshot
            .faces_of(family)
            .iter()
            .filter_map(|face| {
                let (file, scanned) = snapshot.preferred(face)?;
                let postscript = scanned.postscript_name.clone().filter(|name| !name.is_empty())?;
                Some(Face { postscript, path: file.key.path.clone(), len: file.key.stamp.len })
            })
            .collect();
        if faces.is_empty() {
            let none: Arc<[AlsoIn]> = Arc::from(Vec::new());
            state.families.insert(family.key.clone(), Some(Arc::clone(&none)));
            return Some(none);
        }
        state.families.insert(family.key.clone(), None);
        let (key, own, snapshot) = (family.key.clone(), own.map(str::to_owned), Arc::clone(snapshot));
        let (index, shared, wake) = (Arc::clone(index), Arc::clone(&self.state), Arc::clone(&self.wake));
        let job = move || {
            let found: Arc<[AlsoIn]> = Arc::from(look_up(&index, own.as_deref(), &faces, sha256_file));
            let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
            // A lookup for a snapshot that has since been replaced is dropped.
            if state.snapshot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &snapshot)) {
                state.families.insert(key, Some(found));
            }
            drop(state);
            wake();
        };
        if std::thread::Builder::new().name("also-in".to_owned()).spawn(job).is_err() {
            // The job was dropped: forget the entry so a later ask tries again.
            state.families.remove(&family.key);
        }
        None
    }
}

/// The collections of `index` other than `own` that offer files with the PostScript names of
/// `faces`, in the index's order; `hash` reads a file's sha256, needed only when a file
/// offered has the size of the one in use.
fn look_up(index: &Index, own: Option<&str>, faces: &[Face], mut hash: impl FnMut(&Path) -> Option<String>) -> Vec<AlsoIn> {
    let mut offers: HashMap<&str, Vec<Offer<'_>>> = HashMap::new();
    for family in index.families().iter().filter(|f| Some(f.source.as_str()) != own) {
        for file in &family.files {
            for (at, face) in faces.iter().enumerate() {
                if file.postscript.iter().any(|name| name.eq_ignore_ascii_case(&face.postscript)) {
                    offers.entry(family.source.as_str()).or_default().push(Offer { face: at, size: file.size, sha256: &file.sha256 });
                }
            }
        }
    }
    let mut hashes: HashMap<&Path, Option<String>> = HashMap::new();
    index
        .sources()
        .iter()
        .filter_map(|source| {
            let offered = offers.get(source.id.as_str())?;
            // A face is the same build when any file offered under its name is its file: a
            // collection can offer a name in a static file and in a variable font's instances.
            let mut same = Some(true);
            for (at, face) in faces.iter().enumerate() {
                if same == Some(false) {
                    break;
                }
                let mine: Vec<&Offer<'_>> = offered.iter().filter(|offer| offer.face == at).collect();
                if mine.is_empty() {
                    continue;
                }
                let face_same = if mine.iter().all(|offer| offer.size != face.len) {
                    Some(false)
                } else {
                    hashes
                        .entry(face.path.as_path())
                        .or_insert_with(|| hash(&face.path))
                        .as_deref()
                        .map(|sha256| mine.iter().any(|offer| offer.size == face.len && sha256.eq_ignore_ascii_case(offer.sha256)))
                };
                same = match (same, face_same) {
                    (Some(false), _) | (_, Some(false)) => Some(false),
                    (None, _) | (_, None) => None,
                    _ => Some(true),
                };
            }
            Some(AlsoIn { name: source.name.clone(), same })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An index of two sources, each with an "Inter" whose static file is named `Inter-Regular`;
    /// Craft Fonts also offers the name as an instance of a variable font.
    fn index() -> Index {
        let part = |source: &str, name: &str, size: u64, sha: &str, more: &str| {
            let json = format!(
                r#"{{"schema":1,"version":"1.3","source":"{source}","source_info":{{"id":"{source}","name":"{name}","file_urls":["https://fonts.example.org/{{path}}"]}},"commit":"{commit}",
                "languages":[],"scripts":[],
                "families":[{{"family":"Inter","source":"{source}","designer":"","categories":["SANS_SERIF"],"languages":[],"scripts":[],"license":"OFL","files":[
                  {{"path":"ofl/inter/Inter.ttf","size":{size},"sha256":"{sha}","style":"normal","weight":400,"axes":[],"postscript":["Inter-Regular"]}}{more}]}}]}}"#,
                commit = "0".repeat(40)
            );
            Index::from_json(json.as_bytes()).unwrap()
        };
        let variable = format!(
            r#",{{"path":"ofl/inter/Inter[wght].ttf","size":300,"sha256":"{}","style":"normal","weight":400,"axes":[],"postscript":["Inter-Regular","Inter-Bold"]}}"#,
            "cc".repeat(32)
        );
        Index::merge([
            part("google/fonts", "Google Fonts", 100, &"aa".repeat(32), ""),
            part("artcraft-fonts", "Craft Fonts", 100, &"bb".repeat(32), &variable),
        ])
    }

    #[test]
    fn another_collection_with_the_postscript_name_is_named_with_whether_its_file_is_the_one_in_use() {
        let index = index();
        assert_eq!(index.sources().len(), 2, "both test sources load: {:?}", index.problems());
        let face = |len| Face { postscript: "inter-regular".to_owned(), path: PathBuf::from("/fonts/Inter.ttf"), len };
        let named = |found: Vec<AlsoIn>| found.into_iter().map(|a| (a.name, a.same)).collect::<Vec<_>>();

        // Downloaded from Google Fonts, whose file it is: Craft Fonts offers a different build.
        let found = look_up(&index, Some("google/fonts"), &[face(100)], |_| Some("aa".repeat(32)));
        assert_eq!(named(found), [("Craft Fonts".to_owned(), Some(false))]);

        // From a library folder: both collections offer the name; the file is Craft Fonts' static
        // build, though its variable font has the name too.
        let found = look_up(&index, None, &[face(100)], |_| Some("BB".repeat(32)));
        assert_eq!(named(found), [("Google Fonts".to_owned(), Some(false)), ("Craft Fonts".to_owned(), Some(true))]);

        // A file of another size differs without being read; an unreadable one is not called either.
        let found = look_up(&index, None, &[face(7)], |_| panic!("a file of another size is not read"));
        assert!(found.iter().all(|a| a.same == Some(false)), "{found:?}");
        let found = look_up(&index, Some("artcraft-fonts"), &[face(100)], |_| None);
        assert_eq!(named(found), [("Google Fonts".to_owned(), None)]);
    }
}
