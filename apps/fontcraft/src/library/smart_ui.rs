//! Smart filters in the window: the editor dialog, the sidebar's New, Edit, Duplicate and Delete,
//! and Save Search as Smart Filter.

use std::collections::HashMap;

use craft::egui::{Context, Ui};
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Segmented;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _, Sizing};
use craft::ui::dialog::{
    Dialog, DialogHost, DialogId, DialogResult, DialogStack, PromptAnswer, PromptChoice, StackDialog, StandardPrompt, dialog_id,
};
use craft::ui::form::Field as FormField;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::pickers::Select;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::text::TextField;
use craft_font_library::marks::{Field, Op, Rule, SmartFilter};
use craft_font_library::traits::{
    TAG_BLACKLETTER, TAG_DECORATIVE, TAG_HANDWRITTEN, TAG_MONO, TAG_SANS, TAG_SCRIPT, TAG_SERIF, TAG_SLAB, script_codes, tag_names,
};
use craft_font_library::{ACTIVATION, Category, MarkId, Problem, View, Warning};

use super::filters::{measure_name, step_name};
use super::sidebar::Head;
use super::view::tag_word;
use super::{Library, Place, describe};
use crate::words::LibraryWords;

/// What the sidebar and the toolbar ask of the smart filters.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// Open the editor on a new filter.
    New,
    /// Open the editor on a new filter that holds a Name rule for each word of the search.
    FromSearch(String),
    /// Open the editor on this filter.
    Edit(MarkId),
    /// Copy this filter under a new name.
    Duplicate(MarkId),
    /// Ask whether to delete this filter, then delete it.
    Delete(MarkId),
}

/// The fields a rule can look at, in the order the editor offers them.
const FIELDS: [Field; 21] = [
    Field::Name,
    Field::Designer,
    Field::Foundry,
    Field::Category,
    Field::Class,
    Field::AutoTag,
    Field::Tag,
    Field::Collection,
    Field::Folder,
    Field::PrimaryScript,
    Field::Script,
    Field::Format,
    Field::Variable,
    Field::Favourite,
    Field::Styles,
    Field::Added,
    Field::Activation,
    Field::Weight,
    Field::Width,
    Field::XHeight,
    Field::Contrast,
];

/// The automatic tags that name a design class, as the query engine reads a Class rule.
const CLASS_TAGS: [u32; 8] = [TAG_SERIF, TAG_SLAB, TAG_SANS, TAG_SCRIPT, TAG_MONO, TAG_HANDWRITTEN, TAG_BLACKLETTER, TAG_DECORATIVE];

/// The file formats a Format rule names.
const FORMATS: [&str; 7] = ["ttf", "otf", "ttc", "otc", "woff", "woff2", "suitcase"];

/// The value of a yes-or-no rule.
const YES: &str = "yes";
const NO: &str = "no";

/// The days a new "added" rule looks back.
const DEFAULT_DAYS: &str = "30";

/// The number a new rule on the number of styles compares with.
const DEFAULT_STYLES: &str = "2";

/// How the editor lets the user give a rule's value.
enum Editor {
    Text,
    Number,
    Date,
    YesNo,
    Choice,
}

fn editor_of(field: &Field) -> Editor {
    match field {
        Field::Name | Field::Designer | Field::Foundry | Field::Folder | Field::Other(_) => Editor::Text,
        Field::Class
        | Field::AutoTag
        | Field::Tag
        | Field::Collection
        | Field::Script
        | Field::Format
        | Field::Activation
        | Field::Category
        | Field::PrimaryScript
        | Field::Weight
        | Field::Width
        | Field::XHeight
        | Field::Contrast => Editor::Choice,
        Field::Variable | Field::Favourite => Editor::YesNo,
        Field::Styles => Editor::Number,
        Field::Added => Editor::Date,
    }
}

/// The comparisons a field accepts, as the query engine reads them.
fn ops_of(field: &Field) -> &'static [Op] {
    const TEXT: &[Op] = &[Op::Is, Op::IsNot, Op::Contains, Op::NotContains];
    const ORDERED: &[Op] = &[Op::Is, Op::IsNot, Op::Before, Op::After];
    const SET: &[Op] = &[Op::Is, Op::IsNot];
    match field {
        Field::Name | Field::Designer | Field::Foundry => TEXT,
        Field::Styles | Field::Added | Field::Weight | Field::Width | Field::XHeight | Field::Contrast => ORDERED,
        Field::Other(_) => &[],
        _ => SET,
    }
}

/// A rule's row as the editor keeps it: the rule, and for an "added" rule whether its value counts
/// days back or names a date.
#[derive(Clone, Debug, PartialEq)]
struct RuleRow {
    rule: Rule,
    days: bool,
}

impl RuleRow {
    fn of(rule: Rule) -> Self {
        let days = rule.field == Field::Added && rule.value.trim().parse::<u32>().is_ok();
        RuleRow { rule, days }
    }
}

/// The filter the editor works on, apart from the window: its name, whether all rules must match,
/// and its rules. Rules of a field this version doesn't know stay as they are.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    id: Option<MarkId>,
    name: String,
    all: bool,
    rows: Vec<RuleRow>,
}

impl Draft {
    /// An empty filter that matches all of its rules.
    fn new() -> Self {
        Draft { id: None, name: String::new(), all: true, rows: vec![RuleRow::of(new_rule())] }
    }

    /// The editor's copy of `filter`.
    pub fn of(filter: &SmartFilter) -> Self {
        Draft { id: Some(filter.id), name: filter.name.clone(), all: filter.all, rows: filter.rules.iter().cloned().map(RuleRow::of).collect() }
    }

    /// The rules as the filter stores them.
    pub fn rules(&self) -> Vec<Rule> {
        self.rows.iter().map(|row| row.rule.clone()).collect()
    }

    /// The filter as the editor stands, for the query engine to count.
    fn filter(&self) -> SmartFilter {
        SmartFilter { id: self.id.unwrap_or(MarkId(0)), name: self.name.clone(), all: self.all, rules: self.rules() }
    }
}

/// The rule a new row starts with.
fn new_rule() -> Rule {
    Rule { field: Field::Name, op: Op::Contains, value: String::new() }
}

/// What the dialog hands back on Save.
#[derive(Debug)]
pub struct Saved {
    /// The filter to change, or none for a new one.
    id: Option<MarkId>,
    name: String,
    all: bool,
    rules: Vec<Rule>,
}

/// The editor dialog of one smart filter.
pub struct SmartFilterDialog {
    draft: Draft,
    open: bool,
    /// The collections and tags rules can name, with the ids their values hold.
    collections: Vec<(MarkId, String)>,
    tags: Vec<(MarkId, String)>,
    /// The count and warnings for the filter as it stood when the library last counted it.
    preview: Option<(SmartFilter, usize, Vec<Warning>)>,
    /// The snapshot generation and user data revision the preview was counted for.
    counted_at: (u64, u64),
    /// The library data can't be changed now.
    read_only: bool,
}

impl SmartFilterDialog {
    fn new(library: &Library, mut draft: Draft) -> Self {
        let data = library.marks.data();
        let collections: Vec<(MarkId, String)> = data.collections.iter().map(|c| (c.id, c.name.clone())).collect();
        let tags: Vec<(MarkId, String)> = data.tags.iter().map(|t| (t.id, t.name.clone())).collect();
        // A rule may name a collection or tag by its name; the choice lists hold ids.
        for row in &mut draft.rows {
            let list = match &row.rule.field {
                Field::Collection => &collections,
                Field::Tag => &tags,
                _ => continue,
            };
            let value = row.rule.value.trim();
            if let Some((id, _)) = list.iter().find(|(_, name)| name.eq_ignore_ascii_case(value)) {
                row.rule.value = id.to_string();
            }
        }
        SmartFilterDialog { draft, open: true, collections, tags, preview: None, counted_at: (0, 0), read_only: library.marks.read_only().is_some() }
    }

    /// The filter to count, when it changed since the last count.
    fn stale(&self, at: (u64, u64)) -> Option<SmartFilter> {
        let filter = self.draft.filter();
        match &self.preview {
            Some((counted, _, _)) if self.counted_at == at && counted.all == filter.all && counted.rules == filter.rules => None,
            _ => Some(filter),
        }
    }

    /// The choices of a rule on `field`: the value a rule holds and the words it shows.
    fn choices(&self, field: &Field, words: &LibraryWords) -> Vec<Entry<String>> {
        match field {
            Field::Class => CLASS_TAGS.iter().filter_map(|&bit| auto_tag(bit, words)).collect(),
            Field::AutoTag => tag_names().iter().filter_map(|&(bit, _)| auto_tag(bit, words)).collect(),
            Field::Category => Category::ALL.iter().map(|&c| Entry::new(c.id().to_owned(), words.category_name(c).clone())).collect(),
            Field::Script | Field::PrimaryScript => {
                let name = |code| if *field == Field::Script { words.script_name(code) } else { words.main_script_name(code) };
                let mut scripts: Vec<(Label, &str)> = script_codes().map(|(code, _)| (name(code), code)).collect();
                scripts.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
                scripts.into_iter().map(|(name, code)| Entry::new(code.to_owned(), name)).collect()
            }
            Field::Format => FORMATS
                .iter()
                .map(|&name| {
                    Entry::new(
                        name.to_owned(),
                        if name == "suitcase" { words.smart_suitcase.clone() } else { Label::from(name.to_ascii_uppercase()) },
                    )
                })
                .collect(),
            Field::Tag => self.tags.iter().map(|(id, name)| Entry::new(id.to_string(), name.clone())).collect(),
            Field::Collection => self.collections.iter().map(|(id, name)| Entry::new(id.to_string(), name.clone())).collect(),
            Field::Activation => ACTIVATION.iter().map(|&(name, _)| Entry::new(name.to_owned(), activation_word(name, words).clone())).collect(),
            Field::Weight | Field::Width | Field::XHeight | Field::Contrast => field
                .measure()
                .map(|measure| {
                    (0..=measure.top())
                        .zip(measure.steps())
                        .map(|(at, id)| Entry::new((*id).to_owned(), step_name(measure, at, words).clone()))
                        .collect()
                })
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// A value a new rule on `field` starts with.
    fn first_value(&self, field: &Field, words: &LibraryWords) -> String {
        match editor_of(field) {
            Editor::Choice => self.choices(field, words).first().and_then(|entry| entry.value().cloned()).unwrap_or_default(),
            Editor::YesNo => YES.to_owned(),
            Editor::Number => DEFAULT_STYLES.to_owned(),
            Editor::Date => DEFAULT_DAYS.to_owned(),
            Editor::Text => String::new(),
        }
    }

    /// The comparison `Add rule` and a changed field start with.
    fn start_rule(&self, field: Field, words: &LibraryWords) -> RuleRow {
        let op = match &field {
            Field::Added => Op::After,
            Field::Name | Field::Designer | Field::Foundry => Op::Contains,
            _ => Op::Is,
        };
        let value = self.first_value(&field, words);
        RuleRow::of(Rule { field, op, value })
    }

    /// The reason Save is off, if it is.
    fn why_not(&self, words: &LibraryWords) -> Option<Label> {
        if self.read_only {
            Some(words.smart_read_only.clone())
        } else if self.draft.name.trim().is_empty() {
            Some(words.smart_name_needed.clone())
        } else {
            None
        }
    }
}

/// The automatic tag `bit` as a choice: its English name is the value, its translation the label.
fn auto_tag(bit: u32, words: &LibraryWords) -> Option<Entry<String>> {
    let (_, name) = tag_names().iter().find(|(have, _)| *have == bit)?;
    Some(Entry::new((*name).to_owned(), tag_word(bit, words)?.clone()))
}

impl StackDialog for SmartFilterDialog {
    type Result = Saved;

    fn id(&self) -> DialogId {
        dialog_id(DIALOG_KEY)
    }

    fn key(&self) -> Option<&str> {
        Some(DIALOG_KEY)
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<Saved>> {
        let words = Env::of(ui).words::<LibraryWords>().clone();
        let cancel = Env::of(ui).words::<craft::ui::runtime::words::CommonWords>().cancel.clone();
        let why_not = self.why_not(&words);
        let mut save = FooterButton::new(words.smart_save.clone(), DialogRole::Accept);
        if let Some(reason) = &why_not {
            save = save.enabled(false).disabled_reason(reason.clone());
        }
        let title = if self.draft.id.is_some() { words.smart_title_edit.clone() } else { words.smart_title_new.clone() };
        let before = self.draft.clone();
        let mut open = self.open;
        let shown = Dialog::new(title)
            .opened(Bind::bound(&mut open))
            .resizable(true)
            .close_on_enter(false)
            .buttons([save, FooterButton::new(cancel, DialogRole::Cancel)])
            .show(ui, |ui, _| self.body(ui, &words));
        self.open = open;
        if self.draft != before {
            ui.ctx().request_repaint();
        }
        shown.output.closed.map(|_| match shown.output.picked {
            Some(0) if why_not.is_none() => {
                DialogResult::Ok(Saved { id: self.draft.id, name: self.draft.name.trim().to_owned(), all: self.draft.all, rules: self.draft.rules() })
            }
            _ => DialogResult::Cancel,
        })
    }

    fn confirm(&mut self, _: &Context) -> Option<Saved> {
        self.why_not_plain().is_none().then(|| Saved {
            id: self.draft.id,
            name: self.draft.name.trim().to_owned(),
            all: self.draft.all,
            rules: self.draft.rules(),
        })
    }
}

/// The key of the editor in the window's dialog stack.
const DIALOG_KEY: &str = "smart-filter";

impl SmartFilterDialog {
    /// Whether Save is off, without the words.
    fn why_not_plain(&self) -> Option<()> {
        (self.read_only || self.draft.name.trim().is_empty()).then_some(())
    }

    /// The dialog's rows: name, All or Any, the rules and the count.
    fn body(&mut self, ui: &mut Ui, words: &LibraryWords) {
        let warnings: HashMap<usize, Problem> =
            self.preview.iter().flat_map(|(_, _, warnings)| warnings.iter().map(|w| (w.rule, w.problem))).collect();
        let count = self.preview.as_ref().map(|(_, count, _)| *count);
        Stack::new().show(ui, |ui, _| {
            FormField::new(words.smart_name.clone())
                .show(ui, |ui, _| TextField::new(words.smart_name.clone(), Bind::bound(&mut self.draft.name)).sizing(Sizing::FillWidth).show(ui));
            let matches = [Entry::new(true, words.smart_all.clone()), Entry::new(false, words.smart_any.clone())];
            FormField::new(words.smart_match.clone())
                .show(ui, |ui, _| Segmented::new(words.smart_match.clone(), Bind::bound(&mut self.draft.all), &matches).show(ui));
            let mut remove = None;
            let mut rows = std::mem::take(&mut self.draft.rows);
            for (at, row) in rows.iter_mut().enumerate() {
                ui.push_id(at, |ui| {
                    if self.rule_row(ui, words, row, warnings.get(&at).copied()) {
                        remove = Some(at);
                    }
                });
            }
            if let Some(at) = remove {
                rows.remove(at);
            }
            self.draft.rows = rows;
            if Button::new(words.smart_add_rule.clone()).show(ui).clicked() {
                self.draft.rows.push(RuleRow::of(new_rule()));
            }
            if let Some(count) = count {
                let n = count as u64;
                let format = Env::of(ui).format().integer(n);
                craft::ui::display::Text::new(words.smart_matches.text(n, &format)).show(ui);
            }
        });
    }

    /// One rule's row; whether its Remove button was pressed.
    fn rule_row(&self, ui: &mut Ui, words: &LibraryWords, row: &mut RuleRow, warning: Option<Problem>) -> bool {
        let mut remove = false;
        Stack::new().show(ui, |ui, _| {
            // A rule a newer version wrote shows as written and stays as it is.
            if matches!(row.rule.field, Field::Other(_)) || matches!(row.rule.op, Op::Other(_)) {
                let written = format!("{} {} {}", row.rule.field.name(), row.rule.op.name(), row.rule.value);
                Row::new().show(ui, |ui, _| {
                    Notice::new(Tone::Neutral, words.smart_unknown_rule.clone()).layout(NoticeLayout::Inline).lines(vec![written.clone()]).show(ui);
                    remove = remove_button(ui, words);
                });
                return;
            }
            Row::new().show(ui, |ui, _| {
                let fields: Vec<Entry<Field>> = FIELDS.iter().map(|f| Entry::new(f.clone(), field_word(f, words).clone())).collect();
                let before = row.rule.field.clone();
                Select::new(words.smart_field.clone(), Bind::bound(&mut row.rule.field), &fields).show(ui);
                if row.rule.field != before {
                    *row = self.start_rule(row.rule.field.clone(), words);
                }
                let ops: Vec<Entry<Op>> =
                    ops_of(&row.rule.field).iter().map(|op| Entry::new(op.clone(), op_word(op, &row.rule.field, words).clone())).collect();
                Select::new(words.smart_op.clone(), Bind::bound(&mut row.rule.op), &ops).show(ui);
                self.value_editor(ui, words, row);
                remove = remove_button(ui, words);
            });
            if let Some(problem) = warning {
                Notice::new(Tone::Warn, problem_word(problem, words).clone()).layout(NoticeLayout::Inline).show(ui);
            }
        });
        remove
    }

    /// The control for the value of `row`'s rule.
    fn value_editor(&self, ui: &mut Ui, words: &LibraryWords, row: &mut RuleRow) {
        let label = words.smart_value.clone();
        let value = &mut row.rule.value;
        match editor_of(&row.rule.field) {
            Editor::Text => {
                TextField::new(label, Bind::bound(value)).sizing(Sizing::FillWidth).show(ui);
            }
            Editor::Number => {
                TextField::new(label, Bind::bound(value)).placeholder(words.smart_number_hint.clone()).show(ui);
            }
            Editor::YesNo => {
                let entries = [Entry::new(YES.to_owned(), words.smart_yes.clone()), Entry::new(NO.to_owned(), words.smart_no.clone())];
                let mut shown = if value.eq_ignore_ascii_case(NO) { NO.to_owned() } else { YES.to_owned() };
                Select::new(label, Bind::bound(&mut shown), &entries).show(ui);
                *value = shown;
            }
            Editor::Choice => {
                let entries = self.choices(&row.rule.field, words);
                let known = entries
                    .iter()
                    .find(|entry| entry.value().is_some_and(|v| v.eq_ignore_ascii_case(value.trim())))
                    .and_then(|entry| entry.value().cloned());
                let mut shown = known.unwrap_or_else(|| value.clone());
                Select::new(label, Bind::bound(&mut shown), &entries).enabled(!entries.is_empty()).show(ui);
                *value = shown;
            }
            Editor::Date => {
                let modes = [Entry::new(false, words.smart_on_date.clone()), Entry::new(true, words.smart_days_ago.clone())];
                let before = row.days;
                Select::new(words.smart_date_kind.clone(), Bind::bound(&mut row.days), &modes).show(ui);
                if row.days != before {
                    *value = if row.days { DEFAULT_DAYS.to_owned() } else { String::new() };
                }
                let hint = if row.days { &words.smart_number_hint } else { &words.smart_date_hint };
                TextField::new(label, Bind::bound(value)).placeholder(hint.clone()).show(ui);
            }
        }
    }
}

fn field_word<'a>(field: &Field, words: &'a LibraryWords) -> &'a Label {
    match field {
        Field::Name | Field::Other(_) => &words.smart_f_name,
        Field::Designer => &words.smart_f_designer,
        Field::Foundry => &words.smart_f_foundry,
        Field::Class => &words.smart_f_class,
        Field::Category => &words.smart_f_category,
        Field::AutoTag => &words.smart_f_auto_tag,
        Field::Tag => &words.smart_f_tag,
        Field::Collection => &words.smart_f_collection,
        Field::Folder => &words.smart_f_folder,
        Field::Script => &words.smart_f_script,
        Field::PrimaryScript => &words.smart_f_main_script,
        Field::Format => &words.smart_f_format,
        Field::Variable => &words.smart_f_variable,
        Field::Favourite => &words.smart_f_favourite,
        Field::Styles => &words.smart_f_styles,
        Field::Added => &words.smart_f_added,
        Field::Activation => &words.smart_f_activation,
        Field::Weight | Field::Width | Field::XHeight | Field::Contrast => field.measure().map_or(&words.smart_f_name, |m| measure_name(m, words)),
    }
}

/// The words of the Activation rule value `name` (one of [`ACTIVATION`]).
fn activation_word<'a>(name: &str, words: &'a LibraryWords) -> &'a Label {
    match name {
        "partly-active" => &words.smart_a_partly,
        "inactive" => &words.smart_a_inactive,
        "waiting" => &words.smart_a_waiting,
        "conflict" => &words.smart_a_conflict,
        "damaged" => &words.smart_a_damaged,
        "installed" => &words.smart_a_installed,
        _ => &words.smart_a_active,
    }
}

fn op_word<'a>(op: &Op, field: &Field, words: &'a LibraryWords) -> &'a Label {
    match (op, field) {
        (Op::Before, Field::Styles) => &words.smart_op_fewer,
        (Op::After, Field::Styles) => &words.smart_op_more,
        (Op::Before, Field::Weight | Field::Width | Field::XHeight | Field::Contrast) => &words.smart_op_below,
        (Op::After, Field::Weight | Field::Width | Field::XHeight | Field::Contrast) => &words.smart_op_above,
        (Op::Is | Op::Other(_), _) => &words.smart_op_is,
        (Op::IsNot, _) => &words.smart_op_is_not,
        (Op::Contains, _) => &words.smart_op_contains,
        (Op::NotContains, _) => &words.smart_op_not_contains,
        (Op::Before, _) => &words.smart_op_before,
        (Op::After, _) => &words.smart_op_after,
    }
}

fn problem_word(problem: Problem, words: &LibraryWords) -> &Label {
    match problem {
        Problem::UnknownField => &words.smart_unknown_rule,
        Problem::UnknownOp => &words.smart_warn_op,
        Problem::WrongOp => &words.smart_warn_wrong_op,
        Problem::BadValue => &words.smart_warn_value,
        Problem::NoSuchMark => &words.smart_warn_no_mark,
    }
}

/// Carries out `ask`.
pub(super) fn carry_out(library: &mut Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, ask: Ask) {
    if library.marks.read_only().is_some() {
        return;
    }
    match ask {
        Ask::New => {
            dialogs.open(SmartFilterDialog::new(library, Draft::new()));
        }
        Ask::FromSearch(search) => {
            let mut draft = Draft::new();
            draft.name = search.split_whitespace().collect::<Vec<_>>().join(" ");
            draft.rows =
                search.split_whitespace().map(|word| RuleRow::of(Rule { field: Field::Name, op: Op::Contains, value: word.to_owned() })).collect();
            dialogs.open(SmartFilterDialog::new(library, draft));
        }
        Ask::Edit(id) => {
            if let Some(filter) = library.marks.data().smart_filters.iter().find(|f| f.id == id) {
                let draft = Draft::of(filter);
                dialogs.open(SmartFilterDialog::new(library, draft));
            }
        }
        Ask::Duplicate(id) => {
            let name =
                library.marks.data().smart_filters.iter().find(|f| f.id == id).map(|f| words.smart_copy_name.fill(&[("name", &f.name)]).to_string());
            if let Some(name) = name {
                match library.marks.duplicate_filter(id, &name) {
                    Ok(copy) => {
                        super::sidebar::unhide(library, Head::SmartFilters);
                        library.place = Place::Library(View::SmartFilter(copy));
                    }
                    Err(e) => library.problem = Some(super::Problem::Change(describe(&e))),
                }
            }
        }
        Ask::Delete(id) => ask_delete(library, dialogs, words, cancel, id),
    }
}

/// The tag of the Delete prompt: the filter it asks about.
struct DeleteFilter(MarkId);

fn ask_delete(library: &Library, dialogs: &mut DialogHost, words: &LibraryWords, cancel: &Label, id: MarkId) {
    let Some(name) = library.marks.data().smart_filters.iter().find(|f| f.id == id).map(|f| f.name.clone()) else { return };
    dialogs.open(
        StandardPrompt::custom(words.smart_delete_question.fill(&[("name", &name)]))
            .paragraph(words.smart_delete_note.clone())
            .button(PromptChoice::Proceed, words.smart_delete.clone())
            .button(PromptChoice::Cancel, cancel.clone())
            .tag(DeleteFilter(id)),
    );
}

/// Deletes the filter the Delete prompt asked about, when `answer` is its confirmation.
pub(super) fn take_delete_answer(library: &mut Library, answer: &mut PromptAnswer) {
    if answer.choice == PromptChoice::Proceed
        && let Some(DeleteFilter(id)) = answer.take_tag::<DeleteFilter>()
    {
        match library.marks.delete_filter(id) {
            Ok(()) => {
                if library.place == Place::Library(View::SmartFilter(id)) {
                    library.place = Place::Library(View::All);
                }
            }
            Err(e) => library.problem = Some(super::Problem::Change(describe(&e))),
        }
    }
}

/// Once a pass: counts the filter the editor shows and saves the one it handed back.
pub(super) fn pump(library: &mut Library, dialogs: &mut DialogHost) {
    if let Some(DialogResult::Ok(saved)) = dialogs.take::<SmartFilterDialog>() {
        let result = match saved.id {
            Some(id) => library.marks.edit_filter(id, &saved.name, saved.all, saved.rules).map(|()| id),
            None => library.marks.create_filter(&saved.name, saved.all, saved.rules),
        };
        match result {
            Ok(id) => {
                super::sidebar::unhide(library, Head::SmartFilters);
                library.place = Place::Library(View::SmartFilter(id));
            }
            Err(e) => library.problem = Some(super::Problem::Change(describe(&e))),
        }
    }
    let read_only = library.marks.read_only().is_some();
    let Some(dialog) = dialogs.get_mut::<SmartFilterDialog>() else { return };
    dialog.read_only = read_only;
    let at = (library.snapshot.generation, library.marks.revision());
    if let Some(filter) = dialog.stale(at) {
        let (count, warnings) = library.query.preview_filter(&library.snapshot, &library.marks, &filter);
        dialog.preview = Some((filter, count, warnings));
        dialog.counted_at = at;
    }
}

/// The button that removes a rule's row; whether it was pressed.
fn remove_button(ui: &mut Ui, words: &LibraryWords) -> bool {
    IconButton::new(craft::behavior::IconId::new("close")).label(words.smart_remove_rule.clone()).show(ui).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_font_library::MarksStore;

    /// A filter a newer version wrote, with a rule on a field and a comparison this version
    /// doesn't know, comes back from the editor's model with that rule unchanged, and a save after
    /// an edit writes the rule's names and value as they were written.
    #[test]
    fn unknown_rule_survives_the_editor() {
        let written = r#"{"id":"00000000-0000-4000-8000-000000000001","name":"Mixed","all":false,"rules":[
            {"field":"name","op":"contains","value":"sans"},
            {"field":"optical-size","op":"between","value":"8-12"}]}"#;
        let filter: SmartFilter = serde_json::from_str(written).expect("a filter from a newer version loads");
        let draft = Draft::of(&filter);
        assert_eq!(draft.rules(), filter.rules);
        assert_eq!(draft.rules()[1].field, Field::Other("optical-size".to_owned()));

        let dir = std::env::temp_dir().join(format!("fontcraft-smart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = MarksStore::open(&dir);
        let id = store.create_filter(&filter.name, filter.all, filter.rules.clone()).expect("the filter is created");
        store.flush().expect("the store saves");

        // Load, edit the name in the editor's model, save.
        let mut store = MarksStore::open(&dir);
        let loaded = store.data().smart_filters.iter().find(|f| f.id == id).cloned().expect("the filter loads");
        let mut draft = Draft::of(&loaded);
        draft.name = "Mixed sizes".to_owned();
        store.edit_filter(id, &draft.name, draft.all, draft.rules()).expect("the edit saves");
        store.flush().expect("the store saves");

        let toml = std::fs::read_to_string(dir.join(craft::settings::store::CONFIG_FILE)).expect("the file is there");
        let _ = std::fs::remove_dir_all(&dir);
        for raw in ["\"optical-size\"", "\"between\"", "\"8-12\""] {
            assert!(toml.contains(raw), "{raw} is in the saved file:\n{toml}");
        }
        assert!(toml.contains("Mixed sizes"));
    }
}
