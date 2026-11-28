//! An edit as the tool's change, not a whole item (ADR 0003): what it sets
//! and removes, each with what it was on the item the edit was made on, so
//! replayed on the vault's current item it keeps another host's change to
//! anything else, and names each part it overwrote that changed since.
//! Pure: no Client, no clock.
use crate::item::{Category, Item, ItemField, ItemParams, ItemSection};
use serde::{Deserialize, Serialize};

/// A field's place: its section's title (none, outside any), and its title.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct At {
    section: Option<String>,
    title: String,
}

impl At {
    fn of(f: &ItemField, sections: &[ItemSection]) -> At {
        let section = f.section_id.as_ref().map(|id| {
            sections
                .iter()
                .find(|s| &s.id == id)
                .map_or_else(|| id.clone(), |s| s.title.clone())
        });
        At {
            section,
            title: f.title.clone(),
        }
    }

    /// How a warning names it: `section/title`, or `title`.
    fn name(&self) -> String {
        match &self.section {
            Some(s) => format!("{s}/{}", self.title),
            None => self.title.clone(),
        }
    }
}

/// A part set to `to`, which was `from` on the item edited.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Was<T> {
    to: T,
    from: T,
}

/// A field set to `field` (in `section`, if any), which was `from` there.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Set {
    at: At,
    field: ItemField,
    section: Option<ItemSection>,
    from: Option<ItemField>,
}

/// A field removed, which was `from` there.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Removed {
    at: At,
    from: ItemField,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Change {
    title: Option<Was<String>>,
    category: Option<Category>,
    notes: Option<Was<String>>,
    tags: Option<Was<Vec<String>>>,
    set: Vec<Set>,
    removed: Vec<Removed>,
}

/// The same field for a change: its type and value.
fn same(a: &ItemField, b: &ItemField) -> bool {
    a.field_type == b.field_type && a.value == b.value
}

impl<T: PartialEq + Clone> Was<T> {
    /// Sets `now` to what `w` sets, if anything; whether that overwrote a
    /// part that was neither as the edit found it nor as it leaves it.
    fn apply(w: &Option<Was<T>>, now: &mut T) -> bool {
        let Some(w) = w else {
            return false;
        };
        let overwrote = *now != w.from && *now != w.to;
        *now = w.to.clone();
        overwrote
    }
}

fn was<T: PartialEq + Clone>(to: &T, from: &T) -> Option<Was<T>> {
    (to != from).then(|| Was {
        to: to.clone(),
        from: from.clone(),
    })
}

impl Change {
    /// What `template` changes of `base`, as `Client::edit` would write it.
    pub(crate) fn between(base: &Item, template: &ItemParams) -> Change {
        let theirs: Vec<(At, &ItemField)> = base
            .fields
            .iter()
            .map(|f| (At::of(f, &base.sections), f))
            .collect();
        let mine: Vec<(At, &ItemField)> = template
            .fields
            .iter()
            .map(|f| (At::of(f, &template.sections), f))
            .collect();
        let set = mine
            .iter()
            .filter_map(|(at, f)| {
                let from = theirs.iter().find(|(a, _)| a == at).map(|(_, g)| *g);
                (!from.is_some_and(|g| same(g, f))).then(|| Set {
                    at: at.clone(),
                    field: (*f).clone(),
                    section: f
                        .section_id
                        .as_ref()
                        .and_then(|id| template.sections.iter().find(|s| &s.id == id).cloned()),
                    from: from.cloned(),
                })
            })
            .collect();
        let removed = theirs
            .iter()
            .filter(|(at, _)| !mine.iter().any(|(a, _)| a == at))
            .map(|(at, f)| Removed {
                at: at.clone(),
                from: (*f).clone(),
            })
            .collect();
        Change {
            title: was(&template.title, &base.title),
            category: (template.category != base.category).then_some(template.category),
            notes: was(&template.notes, &base.notes),
            tags: was(&template.tags, &base.tags),
            set,
            removed,
        }
    }

    /// Makes the change on `item`; the names of what it overwrote that was
    /// neither as the edit found it nor as it leaves it: another host's
    /// change since (`title`, `notes`, `tags`, or a field's `section/title`).
    pub(crate) fn apply(&self, item: &mut Item) -> Vec<String> {
        let mut overwrote = Vec::new();
        for (name, overwritten) in [
            ("title", Was::apply(&self.title, &mut item.title)),
            ("notes", Was::apply(&self.notes, &mut item.notes)),
            ("tags", Was::apply(&self.tags, &mut item.tags)),
        ] {
            if overwritten {
                overwrote.push(name.to_string());
            }
        }
        if let Some(c) = self.category {
            item.category = c;
        }
        for r in &self.removed {
            let sections = &item.sections;
            if let Some(i) = item.fields.iter().position(|f| At::of(f, sections) == r.at) {
                if !same(&item.fields[i], &r.from) {
                    overwrote.push(r.at.name());
                }
                item.fields.remove(i);
            }
        }
        for s in &self.set {
            let sections = &item.sections;
            match item.fields.iter_mut().find(|f| At::of(f, sections) == s.at) {
                Some(f) => {
                    if !s.from.as_ref().is_some_and(|g| same(f, g)) && !same(f, &s.field) {
                        overwrote.push(s.at.name());
                    }
                    f.field_type = s.field.field_type;
                    f.value = s.field.value.clone();
                }
                None => {
                    if s.from.is_some() {
                        overwrote.push(s.at.name());
                    }
                    let mut field = s.field.clone();
                    field.section_id = s.section.as_ref().map(|t| section(item, t));
                    item.fields.push(field);
                }
            }
        }
        overwrote
    }
}

/// The id of `item`'s section titled as `wanted`, added as `wanted` if it
/// has none.
fn section(item: &mut Item, wanted: &ItemSection) -> String {
    if let Some(s) = item.sections.iter().find(|s| s.title == wanted.title) {
        return s.id.clone();
    }
    item.sections.push(wanted.clone());
    wanted.id.clone()
}

/// The item a create of `params` will be, as a read shows it until pushed:
/// id `id`, version 0, no vault.
pub(crate) fn created(id: &str, params: &ItemParams) -> Item {
    Item {
        id: id.to_string(),
        title: params.title.clone(),
        category: params.category,
        tags: params.tags.clone(),
        notes: params.notes.clone(),
        fields: params.fields.clone(),
        sections: params.sections.clone(),
        ..Item::default()
    }
}

/// The params of a create, `changes` made on them in order: one create of
/// the final item, for a create and its edits not pushed yet (ADR 0006).
pub(crate) fn edited(params: &ItemParams, changes: &[&Change]) -> ItemParams {
    let mut item = created("", params);
    for c in changes {
        c.apply(&mut item);
    }
    ItemParams {
        category: item.category,
        title: item.title,
        fields: item.fields,
        sections: item.sections,
        notes: item.notes,
        tags: item.tags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::FieldType;

    fn field(title: &str, value: &str) -> ItemField {
        ItemField {
            id: title.to_lowercase(),
            title: title.into(),
            field_type: FieldType::Concealed,
            value: value.into(),
            ..Default::default()
        }
    }

    fn item(fields: Vec<ItemField>) -> Item {
        Item {
            title: "t".into(),
            notes: "n".into(),
            tags: vec!["sesame".into()],
            fields,
            ..Default::default()
        }
    }

    fn params(i: &Item) -> ItemParams {
        ItemParams {
            category: i.category,
            title: i.title.clone(),
            fields: i.fields.clone(),
            sections: i.sections.clone(),
            notes: i.notes.clone(),
            tags: i.tags.clone(),
        }
    }

    fn values(i: &Item) -> Vec<(&str, &str)> {
        i.fields
            .iter()
            .map(|f| (f.title.as_str(), f.value.as_str()))
            .collect()
    }

    #[test]
    fn a_change_keeps_another_hosts_change_to_any_other_part() {
        let base = item(vec![field("A", "a1"), field("B", "b1"), field("C", "c1")]);
        let mut mine = params(&base);
        mine.fields[0].value = "a2".into();
        mine.fields.remove(2);
        mine.notes = "n2".into();
        let change = Change::between(&base, &mine);
        let mut current = base.clone();
        current.fields[1].value = "b-theirs".into();
        current.title = "t-theirs".into();
        assert_eq!(change.apply(&mut current), Vec::<String>::new());
        assert_eq!(values(&current), [("A", "a2"), ("B", "b-theirs")]);
        assert_eq!(
            (current.title.as_str(), current.notes.as_str()),
            ("t-theirs", "n2")
        );
    }

    #[test]
    fn a_change_overwrites_what_another_host_changed_too_and_names_it() {
        let base = item(vec![field("A", "a1"), field("B", "b1")]);
        let mut mine = params(&base);
        mine.fields[0].value = "a2".into();
        mine.fields.remove(1);
        mine.notes = "n2".into();
        let change = Change::between(&base, &mine);
        let mut current = base.clone();
        current.fields[0].value = "a-theirs".into();
        current.fields[1].value = "b-theirs".into();
        current.notes = "n-theirs".into();
        assert_eq!(change.apply(&mut current), ["notes", "B", "A"]);
        assert_eq!(values(&current), [("A", "a2")]);
        // Replayed where it already landed, it overwrites nothing.
        assert_eq!(change.apply(&mut current), Vec::<String>::new());
    }

    #[test]
    fn a_field_set_in_a_section_finds_or_adds_it_by_title() {
        let base = item(vec![]);
        let mut mine = params(&base);
        mine.sections = vec![ItemSection {
            id: "s1".into(),
            title: "Keys".into(),
        }];
        let mut f = field("K", "k1");
        f.section_id = Some("s1".into());
        mine.fields = vec![f];
        let change = Change::between(&base, &mine);
        let mut current = base.clone();
        current.sections = vec![ItemSection {
            id: "theirs".into(),
            title: "Keys".into(),
        }];
        assert_eq!(change.apply(&mut current), Vec::<String>::new());
        assert_eq!(current.fields[0].section_id.as_deref(), Some("theirs"));
        let mut bare = base.clone();
        change.apply(&mut bare);
        assert_eq!(bare.sections, mine.sections);
        assert_eq!(At::of(&bare.fields[0], &bare.sections).name(), "Keys/K");
    }

    #[test]
    fn an_unchanged_template_is_no_change() {
        let base = item(vec![field("A", "a1")]);
        let change = Change::between(&base, &params(&base));
        assert!(change == Change::default());
    }
}
