//! Fonts of one name from two places. No OS tells two installed fonts of one name apart reliably, so an install never
//! adds a second one: a family of another collection installed in the font store under the family's name or one of
//! its PostScript names is replaced, once the user says so, and a font of the name installed outside the store stops
//! the install.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use craft::egui::Ui;
use craft::font_manager::index::{Index, source_label};
use craft::font_manager::store::RemoveRequest;
use craft::font_manager::{FaceInfo, Source};
use craft::host::Host;
use craft::ui::contract::Bind;
use craft::ui::dialog::Prompt;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::words::CommonWords;
use craft::ui::sections::{DialogRole, FooterButton};

use crate::remote::app::{FontsPanel, Pending};
use crate::remote::jobs::Kind;

craft::ui::words! {
    /// The words of an install that meets an installed font of the same name.
    #[non_exhaustive]
    pub struct ClashWords {
        /// `{family}`: the installed family.
        replace_title: template "fontsClash.replaceTitle" = "Replace {family}?";
        /// `{family}`: the installed family; `{source}`: the collections it was installed from; `{this}`: the
        /// collection of the family being installed.
        replace_text: template "fontsClash.replaceText" = "{family} is already installed from {source}. Replace it with the {this} version?";
        replace: "fontsClash.replace" = "Replace";
        /// `{family}`: the family being installed.
        refused_title: template "fontsClash.refusedTitle" = "Can't install {family}";
        /// `{font}`: the installed font's family name.
        refused_text: template "fontsClash.refusedText" = "{font} is installed on this system outside the font store, so it can't be replaced from here. Remove it with your system's font tools, then install again.";
        /// `{family}`: the family being installed; `{source}`: the collection its install is from.
        busy_text: template "fontsClash.busyText" = "{family} from {source} is being installed. Wait for it to finish, then install again.";
    }
}

/// A family of another collection installed in the font store, which an install would replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Installed {
    /// Its position in the index.
    pub position: usize,
    pub family: String,
    /// Its collection's display name.
    pub source: String,
    /// Removes all of it from the font store.
    pub remove: RemoveRequest,
}

/// An install that met an installed font of its name, waiting for the user's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Clash {
    /// Families of other collections are installed in the font store: Replace removes them, then installs.
    Replace {
        pending: Pending,
        /// The collection of the family being installed.
        this: String,
        installed: Vec<Installed>,
    },
    /// A font is installed outside the font store: the install doesn't run.
    Refused {
        /// The family being installed.
        family: String,
        /// The installed font's family name.
        font: String,
    },
    /// A family of the name from another collection is being installed: the install doesn't run.
    Busy {
        /// The family being installed.
        family: String,
        /// The collection the running install is from.
        source: String,
    },
}

/// The position in `index` of the family whose folder in the font store holds `face`: of the families named as the
/// face's family, the one with the longest folder its path ends in (`artcraft-fonts/inter` before google/fonts'
/// `inter`).
pub(crate) fn store_owner(index: &Index, face: &FaceInfo) -> Option<usize> {
    let dir = face.path.as_deref()?.parent()?;
    let families = index.families();
    let key = face.family.to_lowercase();
    // Families are sorted by lower-case name, so those of one name are side by side.
    let start = families.partition_point(|f| f.family.to_lowercase() < key);
    families
        .iter()
        .enumerate()
        .skip(start)
        .take_while(|(_, f)| f.family.to_lowercase() == key)
        .filter(|(_, f)| dir.ends_with(f.dir()))
        .max_by_key(|(_, f)| f.dir().len())
        .map(|(at, _)| at)
}

/// The installed faces, of `by_name` (by lower-case family name), that are the family at `i` of `index`: those in its
/// own folder of the font store, those in a folder of the store no family of the index claims, and those installed
/// outside the store. A face in another collection's folder is that collection's family.
pub(crate) fn own_faces<'a>(by_name: &'a HashMap<String, Vec<FaceInfo>>, index: &'a Index, i: usize) -> impl Iterator<Item = &'a FaceInfo> + 'a {
    let named = index.families().get(i).and_then(|f| by_name.get(&f.family.to_lowercase()));
    named.into_iter().flatten().filter(move |face| face.source != Source::Store || store_owner(index, face).is_none_or(|at| at == i))
}

impl FontsPanel {
    /// [`own_faces`] of the installed fonts.
    pub(crate) fn own_faces<'a>(&'a self, index: &'a Index, i: usize) -> impl Iterator<Item = &'a FaceInfo> + 'a {
        own_faces(&self.installed_by_name, index, i)
    }

    /// The collection a family of the same name as the one at `i` was installed from, when that one is installed in
    /// the font store and the family at `i` is not installed.
    pub(crate) fn installed_from(&self, index: &Index, i: usize) -> Option<String> {
        let family = index.families().get(i)?;
        if self.own_faces(index, i).next().is_some() {
            return None;
        }
        let faces = self.installed_by_name.get(&family.family.to_lowercase())?;
        let other = faces.iter().filter_map(|face| store_owner(index, face)).find_map(|at| index.families().get(at))?;
        Some(source_label(index, other).0.to_owned())
    }

    /// What installing `pending` meets: an installed font of the family's name or of one of its files' PostScript
    /// names, outside the font store or from another collection's folder in it. `None` for no such font, and for
    /// what isn't an install.
    pub(crate) fn clash(&self, pending: &Pending) -> Option<Clash> {
        let (Pending::Install(i, _) | Pending::InstallFile(i, _)) = pending else { return None };
        let index = self.index()?;
        let family = index.families().get(*i)?;
        // The installed-font maps only change once a job ends, so an install of another collection's family of the
        // name that is queued or running counts too.
        let busy = self.jobs.unfinished().filter(|r| matches!(r.kind, Kind::Install | Kind::Replace)).find_map(|r| {
            if r.source == family.source || !r.family.eq_ignore_ascii_case(&family.family) {
                return None;
            }
            index.families().iter().find(|f| f.source == r.source && f.family.eq_ignore_ascii_case(&r.family))
        });
        if let Some(other) = busy {
            return Some(Clash::Busy { family: family.family.clone(), source: source_label(&index, other).0.to_owned() });
        }
        let postscript: Vec<String> = family.files.iter().flat_map(|f| &f.postscript).map(|name| name.to_lowercase()).collect();
        let named = self.installed_by_name.get(&family.family.to_lowercase()).into_iter().flatten();
        let outside = postscript.iter().filter_map(|name| self.outside_by_postscript.get(name)).flatten();
        if let Some(face) = named.clone().chain(outside).find(|face| face.source != Source::Store) {
            return Some(Clash::Refused { family: family.family.clone(), font: face.family.clone() });
        }
        let in_store = postscript.iter().filter_map(|name| self.store_by_postscript.get(name)).flatten();
        let mut installed: Vec<Installed> = Vec::new();
        for face in named.chain(in_store) {
            let Some(at) = store_owner(&index, face) else { continue };
            let Some(other) = index.families().get(at) else { continue };
            if other.source == family.source || installed.iter().any(|x| x.position == at) {
                continue;
            }
            installed.push(Installed {
                position: at,
                family: other.family.clone(),
                source: source_label(&index, other).0.to_owned(),
                remove: RemoveRequest::new(other.family.clone(), self.store_files(&index, at), true),
            });
        }
        if installed.is_empty() {
            return None;
        }
        Some(Clash::Replace { pending: pending.clone(), this: source_label(&index, family).0.to_owned(), installed })
    }

    /// The files in the font store of the family at `at`, sorted.
    fn store_files(&self, index: &Index, at: usize) -> Vec<std::path::PathBuf> {
        let mut files: Vec<_> = self
            .own_faces(index, at)
            .filter(|face| face.source == Source::Store && store_owner(index, face) == Some(at))
            .filter_map(|face| face.path.clone())
            .collect();
        files.sort();
        files.dedup();
        files
    }

    /// Answers the question of an install that met an installed font of its name. `replace` removes the other
    /// collections' families and installs, as one job, once downloads are allowed; otherwise nothing changes. A refused
    /// install has nothing to replace: any answer closes it.
    pub(crate) fn answer_clash(&mut self, host: Option<&Arc<Host>>, replace: bool) {
        let Some(clash) = self.clash.take() else { return };
        if let (true, Clash::Replace { pending, installed, .. }) = (replace, clash) {
            let removals = installed.into_iter().map(|x| x.remove).collect();
            self.ask_unchecked(host, Pending::Replace(Box::new(pending), removals));
        }
    }

    /// The question of an install that met an installed font of its name, while it waits for an answer. Escape
    /// cancels.
    pub(crate) fn clash_prompt(&mut self, ui: &mut Ui, env: &Env, host: Option<&Arc<Host>>) {
        let Some(clash) = &self.clash else { return };
        let words = env.words::<ClashWords>();
        let common = env.words::<CommonWords>();
        // Open while the panel holds the question, so asking again after an answer opens it again.
        let mut open = true;
        let out = match clash {
            Clash::Replace { this, installed, .. } => {
                let family = installed.iter().map(|x| x.family.as_str()).collect::<Vec<_>>().join(", ");
                let family = family.as_str();
                let sources: BTreeSet<&str> = installed.iter().map(|x| x.source.as_str()).collect();
                let sources = sources.into_iter().collect::<Vec<_>>().join(", ");
                let text = words.replace_text.fill(&[("family", family), ("source", &sources), ("this", this)]);
                let answers =
                    [FooterButton::new(words.replace.clone(), DialogRole::Accept), FooterButton::new(common.cancel.clone(), DialogRole::Cancel)];
                Prompt::new(Label::from(words.replace_title.fill(&[("family", family)])), Label::from(text))
                    .answers(answers)
                    .opened(Bind::bound(&mut open))
                    .automation_key("fonts.replace")
                    .show(ui)
                    .picked
                    .map(|picked| picked == 0)
            }
            Clash::Refused { family, font } => {
                let text = words.refused_text.fill(&[("font", font)]);
                Prompt::new(Label::from(words.refused_title.fill(&[("family", family)])), Label::from(text))
                    .answers([FooterButton::new(common.ok.clone(), DialogRole::Accept)])
                    .opened(Bind::bound(&mut open))
                    .automation_key("fonts.install-refused")
                    .show(ui)
                    .picked
                    .map(|_| false)
            }
            Clash::Busy { family, source } => {
                let text = words.busy_text.fill(&[("family", family), ("source", source)]);
                Prompt::new(Label::from(words.refused_title.fill(&[("family", family)])), Label::from(text))
                    .answers([FooterButton::new(common.ok.clone(), DialogRole::Accept)])
                    .opened(Bind::bound(&mut open))
                    .automation_key("fonts.install-busy")
                    .show(ui)
                    .picked
                    .map(|_| false)
            }
        };
        if let Some(replace) = out {
            self.answer_clash(host, replace);
        }
    }
}
