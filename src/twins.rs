//! Types and traits that share a name across modules.
//!
//! A struct value, an `impl` and a trait-qualified call name their type or
//! trait by its last segment, and for most programs that is enough. Where two
//! modules declare one name (`view.Shape` and `lib.view.Shape`,
//! wolf-interp#485), the name alone would let one answer for the other, so
//! such a name, and no other, carries the declaration it means: `Shape#@1`.
//! `#` cannot stand in a source identifier. The mark is never shown.

use std::collections::BTreeMap;

use crate::sema::{Def, Program};

const MARK: &str = "#@";

/// The names more than one file declares: name → module key → which
/// declaration. One directory under two keys is one declaration.
#[derive(Debug, Clone, Default)]
pub struct Twins(BTreeMap<String, BTreeMap<String, usize>>);

impl Twins {
    fn of(program: &Program) -> Twins {
        let mut declared: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
        for (key, module) in &program.modules {
            for (name, (def, _)) in &module.items {
                if matches!(def, Def::Struct(_) | Def::Opaque("enum" | "trait" | "type"))
                    && let Some(file) = module.item_files.get(name)
                {
                    declared.entry(name).or_default().push((key, file));
                }
            }
        }
        declared.retain(|_, homes| homes.iter().any(|(_, file)| *file != homes[0].1));
        let numbered = |homes: Vec<(&str, &str)>| {
            homes
                .iter()
                .map(|(key, file)| {
                    let first = homes.iter().position(|(_, other)| other == file);
                    ((*key).to_owned(), first.unwrap_or_default())
                })
                .collect()
        };
        Twins(
            declared
                .into_iter()
                .map(|(name, homes)| (name.to_owned(), numbered(homes)))
                .collect(),
        )
    }
}

/// The name as the program wrote it.
#[must_use]
pub fn shown(name: &str) -> &str {
    name.split_once(MARK).map_or(name, |(name, _)| name)
}

/// Whether the name says which declaration it means.
pub(crate) fn is_marked(name: &str) -> bool {
    name.contains(MARK)
}

impl Program {
    fn twins(&self) -> &Twins {
        self.twins.get_or_init(|| Twins::of(self))
    }

    /// `name` as `module` declares it, marked if it has a twin.
    pub(crate) fn nominal(&self, module: &str, name: &str) -> String {
        match self.twins().0.get(name).and_then(|homes| homes.get(module)) {
            Some(which) => format!("{name}{MARK}{which}"),
            None => name.to_owned(),
        }
    }

    /// The name of the type or trait that `path` means in `module`, marked if
    /// it has a twin.
    pub(crate) fn nominal_of(&self, module: &str, path: &[String]) -> String {
        let last = path.last().map_or("", String::as_str);
        if self.twins().0.is_empty() {
            return last.to_owned();
        }
        match self.declaration(module, path) {
            Some((module, name)) if name == last => self.nominal(&module, &name),
            _ => last.to_owned(),
        }
    }

    /// The module that declares what `path` means in `module`, and its name
    /// there: an item of its own, one a file imported, or one reached through
    /// a module.
    pub(crate) fn declaration(&self, module: &str, path: &[String]) -> Option<(String, String)> {
        let home = self.modules.get(module)?;
        match path {
            [name] if home.items.contains_key(name) => Some((module.to_owned(), name.clone())),
            [name] => home
                .scopes
                .iter()
                .flat_map(|scope| &scope.uses)
                .find(|used| used.name == *name)?
                .item
                .clone(),
            [head, name] => self
                .modules
                .contains_key(head)
                .then(|| (head.clone(), name.clone())),
            _ => None,
        }
    }
}
