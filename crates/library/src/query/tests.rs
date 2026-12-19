use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use craft::i18n::Folder;

use super::{LookRange, Property, QueryEngine, Request, Sort, Source, Standing, View};
use crate::activity::{ActivationIndex, FaceActivity};
use crate::coverage::Coverage;
use crate::face::{FaceFlags, FamilyKey, ScannedFace};
use crate::id::{FaceId, FileKey, Stamp};
use crate::marks::{Field, MarkId, MarksStore, Op, Rule};
use crate::scan::FileEntry;
use crate::snapshot::{ClassHints, Snapshot};
use crate::traits::{Category, Class, Measure, Traits};

/// The day the synthetic library is looked at, in days since 1970.
const TODAY: u32 = 20_000;

/// SplitMix64: a small deterministic generator for synthetic data and random edits.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const SYLLABLES: [&str; 24] = [
    "ro", "bo", "ta", "sans", "li", "ber", "mon", "ser", "ka", "é", "ñe", "gro", "tesk", "di", "ne", "ma", "zen", "quo", "ö", "lu", "va", "ri", "co",
    "dé",
];
const SUFFIXES: [&str; 6] = ["", " Sans", " Serif", " Mono", " Display", " Text"];
const STYLES: [(&str, f32, bool); 8] = [
    ("Thin", 100.0, false),
    ("Light", 300.0, false),
    ("Regular", 400.0, false),
    ("Italic", 400.0, true),
    ("Medium", 500.0, false),
    ("Bold", 700.0, false),
    ("Bold Italic", 700.0, true),
    ("Black", 900.0, false),
];
const DESIGNERS: [&str; 6] = ["Ada Lindqvist", "Bruno Okafor", "Chiara Rossi", "Dmitri Volkov", "Émile Garnier", "Fumiko Sato"];
const FOUNDRIES: [&str; 4] = ["Northtype", "Letterwerk", "Fonderie Sud", "Kitsune Type"];
const CLASSES: [Class; 8] =
    [Class::Serif, Class::Slab, Class::Sans, Class::Script, Class::Mono, Class::Handwritten, Class::Blackletter, Class::Decorative];

fn word(rng: &mut Rng) -> String {
    let n = 2 + rng.below(3);
    let mut word: String = (0..n).map(|_| *rng.pick(&SYLLABLES)).collect();
    if let Some(first) = word.chars().next() {
        let upper: String = first.to_uppercase().collect();
        word.replace_range(..first.len_utf8(), &upper);
    }
    word
}

/// The files of a synthetic library of about `faces` faces in families of one to eight styles,
/// under three root folders, every face already analyzed.
struct Synthetic {
    roots: Vec<PathBuf>,
    files: Vec<Arc<FileEntry>>,
}

impl Synthetic {
    fn new(faces: usize, seed: u64) -> Synthetic {
        let mut rng = Rng(seed);
        let roots: Vec<PathBuf> = ["/library/a", "/library/b", "/library/c"].iter().map(PathBuf::from).collect();
        let mut files = Vec::new();
        let mut made = 0;
        let mut family_no = 0;
        while made < faces {
            family_no += 1;
            let family = format!("{}{}", word(&mut rng), rng.pick(&SUFFIXES));
            let localized = if rng.chance(10) { vec![word(&mut rng)] } else { Vec::new() };
            let designer = rng.pick(&DESIGNERS).to_string();
            let foundry = rng.pick(&FOUNDRIES).to_string();
            let class = *rng.pick(&CLASSES);
            let category = if rng.chance(10) { *rng.pick(&[Category::Symbols, Category::Maths, Category::Emoji]) } else { *rng.pick(&Category::ALL) };
            let scripts = 1 | (rng.next() as u128 & 0b1110) | if rng.chance(5) { 1 << 26 } else { 0 };
            let variable = rng.chance(10);
            let root = rng.pick(&roots).clone();
            let folder = root.join(format!("f{family_no}"));
            let styles = 1 + rng.below(8);
            // The class tags are bits 0 to 7, in the order of `CLASSES`.
            let class_bit = 1 << CLASSES.iter().position(|c| *c == class).unwrap_or(0);
            let mut faces_of: Vec<ScannedFace> = Vec::new();
            for (style, weight, italic) in STYLES.iter().take(styles) {
                let extra = (rng.next() as u32) & (1 << 10 | 1 << 14 | 1 << 16);
                let flags = FaceFlags::default().with(FaceFlags::ITALIC, *italic).with(FaceFlags::VARIABLE, variable);
                let traits = Traits {
                    class: Some(class),
                    category,
                    primary_script: if scripts & 1 << 26 != 0 && rng.chance(50) { 1 << 26 } else { 1 },
                    auto_tags: class_bit | extra | if variable { 1 << 8 } else { 0 } | if *italic { 1 << 9 } else { 0 },
                    scripts,
                    // Every seventh family has nothing to measure its contrast and x-height on.
                    contrast: (family_no % 7 != 0).then_some(1.0 + (family_no % 6) as f32),
                    x_height: (family_no % 7 != 0).then_some(0.38 + 0.04 * (family_no % 6) as f32),
                    width_ratio: 1.0,
                    weight: *weight as u16,
                    italic: *italic,
                    variable,
                    colour: false,
                    own_sample: String::new(),
                    coverage: Coverage::default(),
                };
                faces_of.push(ScannedFace {
                    id: FaceId(u128::from(rng.next()) << 64 | u128::from(rng.next())),
                    index: 0,
                    family: family.clone(),
                    localized_families: localized.clone(),
                    style: (*style).to_owned(),
                    postscript_name: Some(format!("{}-{}", family.replace(' ', ""), style.replace(' ', ""))),
                    weight: *weight,
                    width: 100.0,
                    variations: Vec::new(),
                    flags,
                    version: None,
                    designer: Some(designer.clone()),
                    manufacturer: Some(foundry.clone()),
                    traits: Some(traits),
                });
            }
            made += faces_of.len();
            let stamp = Stamp { len: 0, modified: None, platform: [0; 4] };
            if rng.chance(15) {
                for (index, face) in (0u32..).zip(&mut faces_of) {
                    face.index = index;
                }
                let path = folder.join("family.ttc");
                files.push(Arc::new(FileEntry { key: FileKey { path, stamp }, faces: faces_of, analyzed: true, check: None }));
            } else {
                for face in faces_of {
                    let ext = if rng.chance(50) { "otf" } else { "ttf" };
                    let path = folder.join(format!("{}.{ext}", face.postscript_name.as_deref().unwrap_or("face")));
                    files.push(Arc::new(FileEntry { key: FileKey { path, stamp }, faces: vec![face], analyzed: true, check: None }));
                }
            }
        }
        Synthetic { roots, files }
    }

    /// Generation `generation` of the library with the files `keep` keeps, each face first seen
    /// on a day within 90 days of [`TODAY`].
    fn snapshot(&self, generation: u64, mut keep: impl FnMut(usize) -> bool) -> Snapshot {
        let files = self.files.iter().enumerate().filter(|(i, _)| keep(*i)).map(|(_, f)| Arc::clone(f));
        let mut snapshot = Snapshot::build(generation, &self.roots, Arc::default(), files);
        for face in &mut snapshot.faces {
            face.added_day = TODAY - (face.id.0 % 90) as u32;
        }
        snapshot
    }
}

/// Takes `item` out of `list` when it is in, puts it in otherwise.
fn toggle<T: PartialEq>(list: &mut Vec<T>, item: T) {
    match list.iter().position(|have| *have == item) {
        Some(at) => {
            list.remove(at);
        }
        None => list.push(item),
    }
}

fn new_engine() -> QueryEngine {
    let mut engine = QueryEngine::new(Folder::new("en"));
    engine.set_today(TODAY);
    engine
}

fn random_rule(rng: &mut Rng, marks: &MarksStore) -> Rule {
    let data = marks.data();
    let fields = [
        Field::Name,
        Field::Designer,
        Field::Foundry,
        Field::Class,
        Field::AutoTag,
        Field::Tag,
        Field::Collection,
        Field::Folder,
        Field::Script,
        Field::Format,
        Field::Variable,
        Field::Favourite,
        Field::Styles,
        Field::Added,
        Field::Activation,
        Field::Category,
        Field::PrimaryScript,
        Field::Other("optical-size".to_owned()),
    ];
    let ops = [Op::Is, Op::IsNot, Op::Contains, Op::NotContains, Op::Before, Op::After];
    let field = rng.pick(&fields).clone();
    let value = match field {
        Field::Name => rng.pick(&SYLLABLES).to_string(),
        Field::Designer => rng.pick(&DESIGNERS).to_string(),
        Field::Foundry => rng.pick(&["type", "Northtype", "werk"]).to_string(),
        Field::Class => rng.pick(&["serif", "sans", "Mono", "fancy"]).to_string(),
        Field::AutoTag => rng.pick(&["light", "high contrast", "variable", "italic"]).to_string(),
        Field::Tag => data.tags.get(rng.below(data.tags.len() + 1)).map_or_else(|| "nope".to_owned(), |t| t.name.clone()),
        Field::Collection => data.collections.get(rng.below(data.collections.len() + 1)).map_or_else(|| MarkId(7).to_string(), |c| c.id.to_string()),
        Field::Folder => rng.pick(&["/library/a", "/library/b/f3", ""]).to_string(),
        Field::Script => rng.pick(&["Latn", "grek", "Hani", "Xxxx"]).to_string(),
        Field::Format => rng.pick(&["otf", "TTC", "woff"]).to_string(),
        Field::Variable | Field::Favourite => rng.pick(&["", "no", "maybe"]).to_string(),
        Field::Styles => rng.pick(&["1", "4", "x"]).to_string(),
        Field::Added => rng.pick(&["10", "2024-09-01", "soon"]).to_string(),
        Field::Activation => rng.pick(&["active", "Partly-Active", "inactive", "waiting", "installed", "asleep"]).to_string(),
        Field::Category => rng.pick(&["sans", "Emoji", "maths", "fancy"]).to_string(),
        Field::PrimaryScript => rng.pick(&["Latn", "hani", "Xxxx"]).to_string(),
        Field::Other(_) | Field::Weight | Field::Width | Field::XHeight | Field::Contrast => String::new(),
    };
    Rule { field, op: rng.pick(&ops).clone(), value }
}

#[test]
fn a_script_keeps_only_the_families_that_cover_it() {
    let library = Synthetic::new(300, 3);
    let marks = MarksStore::in_memory();
    let snapshot = library.snapshot(1, |_| true);
    let mut engine = new_engine();
    let mut request = Request::default();
    let all = engine.results(&snapshot, &marks, &request).len();
    for (code, bit) in crate::traits::script_codes().take(4) {
        request.script = code.to_lowercase();
        let found = engine.results(&snapshot, &marks, &request);
        let expected = snapshot.families.iter().filter(|f| f.scripts & bit != 0).count();
        assert_eq!(found.len(), expected, "{code}");
    }
    request.script = "Qqqq".into();
    assert_eq!(engine.results(&snapshot, &marks, &request).len(), 0);
    request.script.clear();
    assert_eq!(engine.results(&snapshot, &marks, &request).len(), all);
}

#[test]
fn categories_and_standings_narrow_and_hide_the_results() {
    let library = Synthetic::new(600, 7);
    let mut marks = MarksStore::in_memory();
    let snapshot = library.snapshot(1, |_| true);
    let mut engine = new_engine();
    let all = Request::default();
    let everything = engine.results(&snapshot, &marks, &all).len();
    assert_eq!(everything, snapshot.families.len());

    // A category keeps exactly its families, and its facet count says how many.
    let counts = engine.facet_counts(&snapshot, &marks, &all).clone();
    assert_eq!(counts.categories.iter().sum::<u32>() as usize, everything);
    assert_eq!(counts.hidden, 0);
    for category in Category::ALL {
        let request = Request { categories: vec![category], ..Request::default() };
        let found = engine.results(&snapshot, &marks, &request);
        assert!(found.families(&snapshot).all(|f| f.category == category));
        assert_eq!(found.len() as u32, counts.category(category), "{category:?}");
    }

    // Hidden: symbol, maths and emoji families leave All, stay in a collection and come back when
    // their category is chosen.
    let non_text: Vec<_> = snapshot.families.iter().filter(|f| !f.category.is_text()).collect();
    assert!(!non_text.is_empty());
    let hide = Request { show_non_text: false, ..Request::default() };
    let shown = engine.results(&snapshot, &marks, &hide);
    assert!(shown.families(&snapshot).all(|f| f.category.is_text()));
    assert_eq!(shown.len() + non_text.len(), everything);
    let hidden_counts = engine.facet_counts(&snapshot, &marks, &hide).clone();
    assert_eq!(hidden_counts.hidden as usize, non_text.len());
    assert_eq!(hidden_counts.any_script as usize, shown.len());
    let collection = marks.create_collection("Pictures", 0).unwrap();
    let members: Vec<FaceId> = non_text.iter().map(|f| snapshot.faces_of(f)[0].id).collect();
    marks.add_to_collection(collection, &members).unwrap();
    let in_collection = Request { view: View::Collection(collection), ..hide.clone() };
    assert_eq!(engine.results(&snapshot, &marks, &in_collection).len(), non_text.len());
    let emoji = Request { categories: vec![Category::Emoji], ..hide.clone() };
    assert_eq!(engine.results(&snapshot, &marks, &emoji).len() as u32, counts.category(Category::Emoji));

    // A standing keeps what its activation view holds, and its facet count says how many, within
    // a category too.
    let states = [FaceActivity::Inactive, FaceActivity::Active, FaceActivity::Installed];
    engine.set_activation(Arc::new(ActivationIndex::build(&snapshot, |id| states[id.0 as usize % states.len()])));
    let counts = engine.facet_counts(&snapshot, &marks, &all).clone();
    assert_eq!(counts.standing(Standing::Any) as usize, everything);
    for (standing, view) in [(Standing::Active, View::Active), (Standing::Inactive, View::Inactive)] {
        let request = Request { standing, ..Request::default() };
        let found = engine.results(&snapshot, &marks, &request);
        assert_eq!(found, engine.results(&snapshot, &marks, &Request { view, ..Request::default() }), "{standing:?}");
        assert_eq!(found.len() as u32, counts.standing(standing), "{standing:?}");
        let category = found.families(&snapshot).next().map_or(Category::Sans, |f| f.category);
        let narrowed = engine.results(&snapshot, &marks, &Request { categories: vec![category], ..request.clone() });
        assert_eq!(narrowed.len() as u32, engine.facet_counts(&snapshot, &marks, &request).category(category), "{standing:?}");
    }
    assert!(counts.standing(Standing::Active) > 0 && counts.standing(Standing::Active) < counts.standing(Standing::Any));
}

#[test]
fn choices_within_a_filter_add_up_filters_narrow_each_other_and_each_count_is_what_its_choice_shows() {
    let library = Synthetic::new(600, 13);
    let mut marks = MarksStore::in_memory();
    for root in &library.roots {
        marks.add_folder(root.clone()).unwrap();
    }
    let snapshot = library.snapshot(1, |_| true);
    let mut engine = new_engine();
    let len = |engine: &mut QueryEngine, request: &Request| engine.results(&snapshot, &marks, request).len() as u32;

    // Two categories show the families of either.
    let (serif, mono) =
        (Request { categories: vec![Category::Serif], ..Request::default() }, Request { categories: vec![Category::Mono], ..Request::default() });
    let both = Request { categories: vec![Category::Serif, Category::Mono], ..Request::default() };
    let (n_serif, n_mono) = (len(&mut engine, &serif), len(&mut engine, &mono));
    assert!(n_serif > 0 && n_mono > 0);
    assert_eq!(len(&mut engine, &both), n_serif + n_mono);

    // Two folders show the families under either; each folder's count is what ticking it adds.
    let (a, b) = (Source::Folder(library.roots[0].clone()), Source::Folder(library.roots[1].clone()));
    let in_a = Request { sources: vec![a.clone()], ..both.clone() };
    let in_ab = Request { sources: vec![a.clone(), b.clone()], ..both.clone() };
    let counts = engine.facet_counts(&snapshot, &marks, &in_a).clone();
    assert_eq!(counts.source(&a), len(&mut engine, &in_a));
    assert_eq!(counts.source(&b), len(&mut engine, &Request { sources: vec![b.clone()], ..both.clone() }));
    assert_eq!(len(&mut engine, &in_ab), counts.source(&a) + counts.source(&b));
    assert!(len(&mut engine, &in_ab) < len(&mut engine, &both), "the third folder's families leave");
    assert_eq!(counts.source(&Source::System), 0, "no family is installed");

    // A category's count leaves the categories out and keeps the other filters.
    assert_eq!(counts.category(Category::Slab), len(&mut engine, &Request { categories: vec![Category::Slab], ..in_a.clone() }));

    // Properties must all hold; each count is what ticking it shows.
    let variable = Request { properties: vec![Property::Variable], ..in_ab.clone() };
    let italic_variable = Request { properties: vec![Property::Variable, Property::Italics], ..in_ab.clone() };
    let counts = engine.facet_counts(&snapshot, &marks, &variable).clone();
    assert_eq!(counts.property(Property::Italics), len(&mut engine, &italic_variable));
    assert_eq!(counts.property(Property::Variable), len(&mut engine, &variable));
    assert!(len(&mut engine, &italic_variable) <= len(&mut engine, &variable));
    let italics = Request { properties: vec![Property::Italics], ..Request::default() };
    assert!(len(&mut engine, &italics) < len(&mut engine, &Request::default()), "families without an italic leave");
    assert!(engine.results(&snapshot, &marks, &italic_variable).families(&snapshot).all(|f| {
        let faces = snapshot.faces_of(f);
        faces.iter().any(|face| face.flags.contains(FaceFlags::VARIABLE)) && faces.iter().any(|face| face.flags.contains(FaceFlags::ITALIC))
    }));

    // A script keeps the families that cover it, not only those mainly for it, and its count is
    // what choosing it shows.
    let han = Request { script: "Hani".into(), ..Request::default() };
    let found = engine.results(&snapshot, &marks, &han);
    assert!(found.families(&snapshot).any(|f| f.primary_script != crate::traits::SCRIPT_HAN), "covering is enough");
    assert_eq!(found.len() as u32, engine.facet_counts(&snapshot, &marks, &Request::default()).script("hani"));
}

#[test]
fn a_class_hint_changes_only_the_family_it_names() {
    let library = Synthetic::new(100, 9);
    let mut snapshot = library.snapshot(1, |_| true);
    let before = snapshot.families.clone();
    let named = &before[3];
    let other = if named.category == Category::Emoji { Category::Serif } else { Category::Emoji };
    let hints: ClassHints = [(FamilyKey::of(&named.name), (Some(other), crate::traits::SCRIPT_ARABIC))].into();
    snapshot.apply_hints(&hints);
    for (was, now) in before.iter().zip(&snapshot.families) {
        if was.key == named.key {
            assert_eq!((now.category, now.primary_script), (other, crate::traits::SCRIPT_ARABIC));
        } else {
            assert_eq!((now.category, now.primary_script), (was.category, was.primary_script));
        }
    }
}

#[test]
fn a_look_range_keeps_the_families_on_its_steps_and_a_rule_on_the_measure_finds_the_same() {
    let library = Synthetic::new(300, 3);
    let mut marks = MarksStore::in_memory();
    let snapshot = library.snapshot(1, |_| true);
    let mut engine = new_engine();
    let measure = Measure::Contrast;
    let high = measure.step_of_id("high").unwrap();
    let step = |i: usize| snapshot.families[i].look.as_ref().and_then(|look| measure.step(look));
    let unknown = (0..snapshot.families.len()).filter(|&i| step(i).is_none()).count();
    assert!(unknown > 0, "some families have no contrast to measure");

    let mut request = Request { looks: vec![LookRange { measure, from: measure.top(), to: high }], ..Request::default() };
    let found = engine.results(&snapshot, &marks, &request);
    let expected: Vec<u32> = (0..snapshot.families.len()).filter(|&i| step(i).is_some_and(|s| s >= high)).map(|i| i as u32).collect();
    assert!(!expected.is_empty() && expected.len() < snapshot.families.len() - unknown);
    assert_eq!(found.indices(), expected, "the range keeps the families on its steps and no unmeasured one");
    let counts = engine.facet_counts(&snapshot, &marks, &request).look(measure);
    assert_eq!(counts.unknown as usize, unknown, "the unmeasured families are counted apart");
    assert_eq!(counts.shown(&request.looks[0]) as usize, expected.len(), "the range's count is what it shows");

    request.looks = vec![LookRange::any(measure)];
    assert_eq!(engine.results(&snapshot, &marks, &request).len(), snapshot.families.len(), "a range over every step keeps every family");

    let rule = Rule { field: Field::Contrast, op: Op::After, value: "medium".into() };
    let filter = marks.create_filter("High contrast", true, vec![rule]).unwrap();
    let by_rule = engine.results(&snapshot, &marks, &Request { view: View::SmartFilter(filter), ..Request::default() });
    assert_eq!(by_rule.indices(), expected, "a rule above medium finds what the range from high up finds");
}

#[test]
fn cached_results_equal_a_fresh_evaluation_after_random_edits() {
    let library = Synthetic::new(600, 11);
    let mut rng = Rng(5);
    let mut words = Rng(17);
    let mut marks = MarksStore::in_memory();
    for root in &library.roots {
        marks.add_folder(root.clone()).unwrap();
    }
    for name in ["Wedding", "Posters"] {
        marks.create_collection(name, 0).unwrap();
    }
    for name in ["clean", "retro", "body text"] {
        marks.create_tag(name, 0).unwrap();
    }
    let mut generation = 1;
    let mut snapshot = library.snapshot(generation, |_| true);
    let mut engine = new_engine();
    let mut request = Request::default();
    let mut activation = Arc::new(ActivationIndex::default());
    let mut found_some = 0;
    for step in 0..500 {
        let data = marks.data().clone();
        let face = |rng: &mut Rng, snapshot: &Snapshot| snapshot.faces[rng.below(snapshot.faces.len())].id;
        match rng.below(17) {
            0 => {
                generation += 1;
                let seed = rng.next();
                snapshot = library.snapshot(generation, |i| !(seed ^ i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).is_multiple_of(10));
            }
            1 => {
                marks.toggle_favourite(face(&mut rng, &snapshot)).unwrap();
            }
            2 => {
                let faces: Vec<FaceId> = (0..1 + rng.below(20)).map(|_| face(&mut rng, &snapshot)).collect();
                if rng.chance(50) {
                    let id = rng.pick(&data.collections).id;
                    if rng.chance(70) { marks.add_to_collection(id, &faces) } else { marks.remove_from_collection(id, &faces) }.unwrap();
                } else {
                    let id = rng.pick(&data.tags).id;
                    if rng.chance(70) { marks.add_to_tag(id, &faces) } else { marks.remove_from_tag(id, &faces) }.unwrap();
                }
            }
            3 => {
                let tag = rng.pick(&data.tags).id;
                marks.rename_tag(tag, &format!("{} tag", rng.pick(&SYLLABLES))).unwrap();
            }
            4 => {
                let rules = (0..1 + rng.below(3)).map(|_| random_rule(&mut rng, &marks)).collect();
                let all = rng.chance(50);
                match data.smart_filters.get(rng.below(data.smart_filters.len() + 1)) {
                    Some(filter) if data.smart_filters.len() > 3 => marks.edit_filter(filter.id, &filter.name, all, rules).unwrap(),
                    _ => {
                        marks.create_filter(&format!("filter {step}"), all, rules).unwrap();
                    }
                }
            }
            5 => {
                request.view = match rng.below(8) {
                    0 => View::All,
                    1 => View::Recent,
                    2 => View::Favourites,
                    3 => View::Collection(rng.pick(&data.collections).id),
                    4 => View::Tag(rng.pick(&data.tags).id),
                    5 => data.smart_filters.first().map_or(View::SmartFilter(MarkId(1)), |_| View::SmartFilter(rng.pick(&data.smart_filters).id)),
                    6 => View::Folder(PathBuf::from(format!("/library/b/f{}", rng.below(60)))),
                    _ => View::Folder(rng.pick(&library.roots).clone()),
                };
            }
            6 => request.sort = *rng.pick(&[Sort::Name, Sort::NameDescending, Sort::RecentlyAdded, Sort::Styles]),
            15 => match rng.below(6) {
                0 => toggle(&mut request.categories, *rng.pick(&Category::ALL)),
                1 => request.show_non_text = !request.show_non_text,
                2 => {
                    let folder = Source::Folder(rng.pick(&library.roots).clone());
                    toggle(&mut request.sources, if rng.chance(20) { Source::System } else { folder });
                }
                3 => request.script = rng.pick(&["", "Latn", "hani", "Grek"]).to_string(),
                4 => toggle(&mut request.properties, *rng.pick(&Property::ALL)),
                _ => request.standing = *rng.pick(&Standing::ALL),
            },
            7 => engine.set_today(TODAY + rng.below(3) as u32),
            13 if rng.chance(30) => {
                let seed = rng.next();
                let states = [FaceActivity::Inactive, FaceActivity::Active, FaceActivity::Implied, FaceActivity::Installed, FaceActivity::Waiting];
                activation = Arc::new(ActivationIndex::build(&snapshot, |id| {
                    let pick = (id.0 as u64 ^ seed).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 61;
                    states.get(pick as usize).copied().unwrap_or_default()
                }));
                engine.set_activation(Arc::clone(&activation));
            }
            14 if rng.chance(20) => {
                request.view = rng.pick(&[View::Active, View::Inactive, View::NeedsAttention]).clone();
            }
            8 | 9 => {
                request.query.pop();
            }
            10 => request.query = String::new(),
            11 | 12 => request.query.push_str(rng.pick(&SYLLABLES)),
            _ => {
                request.query.push(*rng.pick(&['a', 'e', 'o', 'r', 's', 'n', 't', ' ', 'é', 'Ö']));
                // The search language too, so a narrowing it allows is checked against a fresh search.
                // Its own generator leaves the edits above as they were.
                if words.chance(5) {
                    request.query.push_str(words.pick(&[
                        " -ro ",
                        " +ta ",
                        " +sans ",
                        " in:a ",
                        " style:bold ",
                        " is:variable ",
                        " \"ro\" ",
                        " -tag:re ",
                    ]));
                }
            }
        }

        let mut fresh = new_engine();
        fresh.set_today(engine.state.today);
        fresh.set_activation(Arc::clone(&activation));
        let cached = engine.results(&snapshot, &marks, &request);
        assert_eq!(cached, fresh.results(&snapshot, &marks, &request), "step {step}: {request:?}");
        found_some += usize::from(!cached.is_empty() && !request.query.trim().is_empty());
        assert_eq!(engine.counts(&snapshot, &marks), fresh.counts(&snapshot, &marks), "step {step}");
        assert_eq!(engine.facet_counts(&snapshot, &marks, &request), fresh.facet_counts(&snapshot, &marks, &request), "step {step}");
        assert_eq!(engine.sidebar_matches(&marks, &request.query), fresh.sidebar_matches(&marks, &request.query), "step {step}");
        for filter in &marks.data().smart_filters {
            assert_eq!(engine.warnings(&snapshot, &marks, filter.id), fresh.warnings(&snapshot, &marks, filter.id), "step {step}");
        }
    }
    assert!(found_some > 40, "the searches found too little to test: {found_some}");
}

#[test]
#[ignore = "timing bench over 20k faces; run with --release -- --ignored --nocapture"]
fn bench_twenty_thousand_faces() {
    let library = Synthetic::new(20_000, 3);
    let snapshot = library.snapshot(1, |_| true);
    let mut marks = MarksStore::in_memory();
    for root in &library.roots {
        marks.add_folder(root.clone()).unwrap();
    }
    let collection = marks.create_collection("Favourites for posters", 0).unwrap();
    let faces: Vec<FaceId> = snapshot.faces.iter().step_by(7).map(|f| f.id).collect();
    marks.add_to_collection(collection, &faces).unwrap();
    let tag = marks.create_tag("retro", 0).unwrap();
    marks.add_to_tag(tag, &faces[..faces.len() / 2]).unwrap();
    let rules = vec![
        Rule { field: Field::Class, op: Op::Is, value: "sans".into() },
        Rule { field: Field::Styles, op: Op::After, value: "3".into() },
        Rule { field: Field::Designer, op: Op::Contains, value: "rossi".into() },
    ];
    let filter = marks.create_filter("Big sans", true, rules).unwrap();
    println!("{} faces in {} families", snapshot.faces.len(), snapshot.families.len());

    let mut engine = new_engine();
    let time = |label: &str, run: &mut dyn FnMut() -> usize| {
        let start = Instant::now();
        let n = run();
        println!("{label:<44} {:>9.3} ms  ({n})", start.elapsed().as_secs_f64() * 1000.0);
    };
    let mut request = Request::default();
    time("first query (builds the generation layer)", &mut || engine.results(&snapshot, &marks, &request).len());
    for query in ["r", "ro", "rob", "robo", "robo b", "robo bo"] {
        request.query = query.into();
        time(&format!("typed {query:?}"), &mut || engine.results(&snapshot, &marks, &request).len());
    }
    request.query = "dé light".into();
    time("new query \"dé light\"", &mut || engine.results(&snapshot, &marks, &request).len());
    time("same request again", &mut || engine.results(&snapshot, &marks, &request).len());
    request.sort = Sort::RecentlyAdded;
    time("sorted by recently added", &mut || engine.results(&snapshot, &marks, &request).len());
    request = Request { view: View::SmartFilter(filter), ..Request::default() };
    time("smart filter view", &mut || engine.results(&snapshot, &marks, &request).len());
    time("sidebar counts", &mut || engine.counts(&snapshot, &marks).marks.len());
    time("sidebar counts, cached", &mut || engine.counts(&snapshot, &marks).marks.len());
    marks.toggle_favourite(snapshot.faces[0].id).unwrap();
    time("counts after a marks change", &mut || engine.counts(&snapshot, &marks).marks.len());
    let next = library.snapshot(2, |i| !i.is_multiple_of(50));
    request = Request { query: "sans".into(), ..Request::default() };
    time("new generation, query \"sans\"", &mut || engine.results(&next, &marks, &request).len());
    time("counts for the new generation", &mut || engine.counts(&next, &marks).marks.len());
    let mut cold = super::QueryEngine::new(Folder::new("en"));
    time("new generation in a cold engine", &mut || cold.results(&next, &marks, &request).len());
}

#[test]
fn a_text_hides_the_families_that_draw_less_than_half_of_it_and_every_char_hides_any_gap() {
    // A family whose name is three, four or five characters long draws all of the text, all but
    // two of its ten letters, or only Latin.
    let text = "あいうえお、かきくけこ。";
    let kana: Vec<u32> = text.chars().map(u32::from).collect();
    let coverage = |name: &str| match name.chars().count() % 3 {
        0 => Coverage::from_code_points((0x20..0x7F).chain(kana.iter().copied())),
        1 => Coverage::from_code_points((0x20..0x7F).chain(kana.iter().copied().filter(|&c| c != u32::from('き') && c != u32::from('こ')))),
        _ => Coverage::from_code_points(0x20..0x7F),
    };
    let mut library = Synthetic::new(300, 11);
    for file in &mut library.files {
        for face in &mut Arc::get_mut(file).unwrap().faces {
            face.traits.as_mut().unwrap().coverage = coverage(&face.family);
        }
    }
    let marks = MarksStore::in_memory();
    let snapshot = library.snapshot(1, |_| true);
    let kind = |i: u32| snapshot.families[i as usize].name.chars().count() % 3;
    let mut engine = new_engine();
    let mut request = Request::default();
    let all = engine.results(&snapshot, &marks, &request).len();
    let latin = (0..all as u32).filter(|&i| kind(i) == 2).count();
    assert!(latin > 0 && latin < all);

    request.text = text.into();
    let found = engine.results(&snapshot, &marks, &request);
    assert_eq!(found.len(), all - latin);
    assert_eq!(found.unfit() as usize, latin);
    assert!(found.indices().iter().all(|&i| kind(i) != 2 && found.can_show(i)));
    assert!(found.indices().iter().all(|&i| (found.missing(i) > 0) == (kind(i) == 1)));
    let facets = engine.facet_counts(&snapshot, &marks, &request).clone();
    assert_eq!(facets.any_script as usize, found.len());

    request.show_unfit = true;
    let shown = engine.results(&snapshot, &marks, &request);
    assert_eq!(shown.len(), all);
    assert_eq!(shown.indices().iter().filter(|&&i| !shown.can_show(i)).count(), latin);

    request.show_unfit = false;
    request.every_char = true;
    let every = engine.results(&snapshot, &marks, &request);
    assert!(every.len() < found.len());
    assert!(every.indices().iter().all(|&i| kind(i) == 0 && every.missing(i) == 0));

    request.text.clear();
    assert_eq!(engine.results(&snapshot, &marks, &request).len(), all);
}

#[test]
fn name_z_to_a_lists_what_a_to_z_lists_backwards() {
    let library = Synthetic::new(300, 17);
    let marks = MarksStore::in_memory();
    let snapshot = library.snapshot(1, |_| true);
    let mut engine = new_engine();
    let names = |engine: &mut QueryEngine, request: &Request| -> Vec<String> {
        engine.results(&snapshot, &marks, request).families(&snapshot).map(|f| f.name.to_string()).collect()
    };
    for query in ["", "sans"] {
        let mut request = Request { query: query.into(), ..Request::default() };
        let forwards = names(&mut engine, &request);
        request.sort = Sort::NameDescending;
        let mut backwards = names(&mut engine, &request);
        assert!(forwards.len() > 1, "the query {query:?} finds families to order");
        backwards.reverse();
        assert_eq!(backwards, forwards, "Z–A is A–Z reversed for {query:?}");
    }
}

/// The synthetic library with its roots as library folders, a collection and a tag holding
/// faces, and an engine over it.
fn searchable(seed: u64) -> (Snapshot, MarksStore, QueryEngine, MarkId, MarkId) {
    let library = Synthetic::new(500, seed);
    let mut marks = MarksStore::in_memory();
    for root in &library.roots {
        marks.add_folder(root.clone()).unwrap();
    }
    let snapshot = library.snapshot(1, |_| true);
    let collection = marks.create_collection("Posters", 0).unwrap();
    let tag = marks.create_tag("retro", 0).unwrap();
    let every_third: Vec<FaceId> = snapshot.faces.iter().step_by(3).map(|f| f.id).collect();
    let every_fifth: Vec<FaceId> = snapshot.faces.iter().step_by(5).map(|f| f.id).collect();
    marks.add_to_collection(collection, &every_third).unwrap();
    marks.add_to_tag(tag, &every_fifth).unwrap();
    (snapshot, marks, new_engine(), collection, tag)
}

/// The families `query` finds in every family.
fn found(engine: &mut QueryEngine, snapshot: &Snapshot, marks: &MarksStore, query: &str) -> std::collections::BTreeSet<u32> {
    let request = Request { query: query.to_owned(), ..Request::default() };
    engine.results(snapshot, marks, &request).indices().iter().copied().collect()
}

/// The families `view` holds.
fn held(engine: &mut QueryEngine, snapshot: &Snapshot, marks: &MarksStore, view: View) -> std::collections::BTreeSet<u32> {
    engine.view(snapshot, marks, &view).indices().iter().copied().collect()
}

#[test]
fn a_minus_word_leaves_out_what_it_finds_and_plus_words_keep_what_any_of_them_finds() {
    let (snapshot, marks, mut engine, ..) = searchable(21);
    let all = found(&mut engine, &snapshot, &marks, "");
    let (ro, ta) = (found(&mut engine, &snapshot, &marks, "ro"), found(&mut engine, &snapshot, &marks, "ta"));
    assert!(!ro.is_empty() && !ta.is_empty() && ro != ta, "the words find different families");

    let without = found(&mut engine, &snapshot, &marks, "-ro");
    assert!(without.is_disjoint(&ro), "-ro finds none of what ro finds");
    assert_eq!(without.len() + ro.len(), all.len(), "and the two make up the whole library");

    let either = found(&mut engine, &snapshot, &marks, "+ro +ta");
    assert_eq!(either, ro.union(&ta).copied().collect(), "+ro +ta finds what either word finds");

    let sans = found(&mut engine, &snapshot, &marks, "sans");
    let sans_without = found(&mut engine, &snapshot, &marks, "sans -ro");
    assert_eq!(sans_without, sans.difference(&ro).copied().collect(), "a minus word narrows what the plain words find");
    let sans_either = found(&mut engine, &snapshot, &marks, "sans +ro +ta");
    assert_eq!(sans_either, sans.intersection(&either).copied().collect(), "plus words pick among what the plain words find");
}

#[test]
fn a_place_filter_finds_the_families_of_folders_collections_and_tags_by_name() {
    let (snapshot, marks, mut engine, collection, tag) = searchable(22);
    let posters = held(&mut engine, &snapshot, &marks, View::Collection(collection));
    let retro = held(&mut engine, &snapshot, &marks, View::Tag(tag));
    assert_eq!(found(&mut engine, &snapshot, &marks, "collection:post"), posters, "a collection by part of its name");
    assert_eq!(found(&mut engine, &snapshot, &marks, "tag:retro"), retro);
    assert!(found(&mut engine, &snapshot, &marks, "folder:posters").is_empty(), "folder: looks at folders only");
    assert_eq!(found(&mut engine, &snapshot, &marks, "in:posters"), posters, "in: looks at every kind of place");

    // A library folder by its own name, and the folders inside it by theirs.
    let root = PathBuf::from("/library/b");
    assert_eq!(found(&mut engine, &snapshot, &marks, "in:b"), held(&mut engine, &snapshot, &marks, View::Folder(root.clone())));
    let f3 = found(&mut engine, &snapshot, &marks, "folder:f3");
    assert!(!f3.is_empty());
    for family in &f3 {
        let family = &snapshot.families[*family as usize];
        let in_f3 = snapshot.faces_of(family).iter().any(|face| {
            snapshot.copies(face).iter().any(|copy| {
                snapshot.files[copy.file as usize]
                    .key
                    .path
                    .parent()
                    .and_then(|p| p.file_name())
                    .is_some_and(|name| name.to_string_lossy().contains("f3"))
            })
        });
        assert!(in_f3, "{} has a copy in a folder named f3…", family.name);
    }
    assert!(found(&mut engine, &snapshot, &marks, "in:library").is_empty(), "the folders above a library folder don't count");
    let outside = found(&mut engine, &snapshot, &marks, "-in:b");
    assert!(outside.is_disjoint(&found(&mut engine, &snapshot, &marks, "in:b")), "a place filter takes a minus too");
}

#[test]
fn filters_keep_what_the_filter_column_and_smart_filter_rules_keep() {
    let (snapshot, marks, mut engine, ..) = searchable(23);
    let request = |change: &dyn Fn(&mut Request)| {
        let mut request = Request::default();
        change(&mut request);
        request
    };
    let column = |engine: &mut QueryEngine, request: Request| -> std::collections::BTreeSet<u32> {
        engine.results(&snapshot, &marks, &request).indices().iter().copied().collect()
    };
    let variable = column(&mut engine, request(&|r| r.properties = vec![Property::Variable]));
    assert!(!variable.is_empty());
    assert_eq!(found(&mut engine, &snapshot, &marks, "is:variable"), variable);
    assert_eq!(found(&mut engine, &snapshot, &marks, "-is:variable").len() + variable.len(), snapshot.families.len());
    assert_eq!(found(&mut engine, &snapshot, &marks, "is:italic"), column(&mut engine, request(&|r| r.properties = vec![Property::Italics])));
    assert_eq!(found(&mut engine, &snapshot, &marks, "category:serif"), column(&mut engine, request(&|r| r.categories = vec![Category::Serif])));
    assert_eq!(found(&mut engine, &snapshot, &marks, "script:greek"), column(&mut engine, request(&|r| r.script = "Grek".into())));

    let rule = |engine: &mut QueryEngine, field: Field, op: Op, value: &str| {
        let filter = crate::marks::SmartFilter { rules: vec![Rule { field, op, value: value.into() }], ..Default::default() };
        engine.preview_filter(&snapshot, &marks, &filter).0
    };
    assert_eq!(found(&mut engine, &snapshot, &marks, "styles:>=4").len(), rule(&mut engine, Field::Styles, Op::After, "3"));
    assert_eq!(found(&mut engine, &snapshot, &marks, "added:30d").len(), rule(&mut engine, Field::Added, Op::After, "30"));
    assert_eq!(found(&mut engine, &snapshot, &marks, "format:otf").len(), rule(&mut engine, Field::Format, Op::Is, "otf"));
    let name = snapshot.families[0].name.to_string();
    assert_eq!(found(&mut engine, &snapshot, &marks, &format!("=\"{name}\"")).len(), rule(&mut engine, Field::Name, Op::Is, &name));

    // The seventh style is Bold Italic, so the families of seven styles or more have it.
    let bold_italic = found(&mut engine, &snapshot, &marks, "style:\"bold italic\"");
    assert_eq!(bold_italic.len(), rule(&mut engine, Field::Styles, Op::After, "6"));
    assert!(bold_italic.is_subset(&found(&mut engine, &snapshot, &marks, "bold italic")), "a phrase finds no more than its words");
    assert!(found(&mut engine, &snapshot, &marks, "is:sparkly").is_empty(), "an unknown value finds nothing");
}
