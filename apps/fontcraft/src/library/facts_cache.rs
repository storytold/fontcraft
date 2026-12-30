//! The facts of faces (`FaceFacts`), read off the UI thread. The UI asks with [`FactsCache::get`]
//! and gets the facts when the read has finished: the first ask starts the read on a background
//! thread, which wakes the window when it lands. Facts are keyed by `FaceId`, so a face keeps its
//! facts for as long as its tables are the same.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use craft_font_library::{FaceFacts, FaceId, FaceRecord, Snapshot};

use super::faces::{FaceLoader, MAX_FILE_BYTES};

/// How a face's facts stand.
#[derive(Clone, Debug)]
pub enum Facts {
    /// The read has started; the window is woken when it lands.
    Loading,
    /// The facts.
    Ready(Arc<FaceFacts>),
    /// The face has no readable file, its file is over [`MAX_FILE_BYTES`], or it is not a font.
    Unavailable,
}

/// The facts read so far, by face.
#[derive(Clone)]
pub struct FactsCache {
    entries: Arc<Mutex<HashMap<FaceId, Facts>>>,
    loader: FaceLoader,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl FactsCache {
    /// A cache reading file bytes through `loader`; `wake` runs when a read lands.
    pub fn new(loader: FaceLoader, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        FactsCache { entries: Arc::default(), loader, wake }
    }

    /// Keeps the face `id` at `Loading`, as while a large file is read, or forgets it so the next ask
    /// reads it.
    #[cfg(test)]
    pub fn hold_loading(&self, id: FaceId, on: bool) {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if on {
            entries.insert(id, Facts::Loading);
        } else {
            entries.remove(&id);
        }
    }

    /// The facts of `face` in `snapshot`. The first ask starts the read and answers `Loading`.
    pub fn get(&self, snapshot: &Snapshot, face: &FaceRecord) -> Facts {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(facts) = entries.get(&face.id) {
            return facts.clone();
        }
        let Some((file, scanned)) = snapshot.preferred(face) else { return Facts::Unavailable };
        if file.key.stamp.len > MAX_FILE_BYTES {
            entries.insert(face.id, Facts::Unavailable);
            return Facts::Unavailable;
        }
        entries.insert(face.id, Facts::Loading);
        let (id, path, index) = (face.id, file.key.path.clone(), scanned.index);
        let (entries, loader, wake) = (Arc::clone(&self.entries), self.loader.clone(), Arc::clone(&self.wake));
        let job = move || {
            let facts = loader.bytes(&path).and_then(|bytes| FaceFacts::read(&bytes, index));
            let facts = facts.map_or(Facts::Unavailable, |facts| Facts::Ready(Arc::new(facts)));
            entries.lock().unwrap_or_else(PoisonError::into_inner).insert(id, facts);
            wake();
        };
        if std::thread::Builder::new().name("face-facts".to_owned()).spawn(job).is_err() {
            // The job was dropped: forget the entry so a later ask tries again.
            self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(&face.id);
            return Facts::Unavailable;
        }
        Facts::Loading
    }
}
