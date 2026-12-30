//! Tables whose numbers outlive their entries.
//!
//! An allocation, a tag and a region are named by number, in traces, in
//! findings and in the values a program holds, and a number names one thing
//! for the whole run. A `Vec` gives that for free and never forgets; these
//! give it and let a dead entry go.

use std::collections::BTreeMap;
use std::ops::{Index, IndexMut};

#[cfg(test)]
thread_local! {
    /// Entries looked at by a walk over any of these tables, for the rows
    /// about long runs.
    pub(super) static WALKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Entries by number. Numbers count up from 0 and are never used again.
#[derive(Debug, Clone)]
pub(crate) struct Numbered<T> {
    live: BTreeMap<usize, T>,
    next: usize,
}

impl<T> Default for Numbered<T> {
    fn default() -> Self {
        Numbered {
            live: BTreeMap::new(),
            next: 0,
        }
    }
}

impl<T> Numbered<T> {
    /// The number the next [`Numbered::push`] gives, which is also how many
    /// entries there have ever been.
    pub(crate) fn next_number(&self) -> usize {
        self.next
    }

    pub(crate) fn push(&mut self, entry: T) -> usize {
        let number = self.next;
        self.next += 1;
        self.live.insert(number, entry);
        number
    }

    pub(crate) fn get(&self, number: usize) -> Option<&T> {
        self.live.get(&number)
    }

    pub(crate) fn get_mut(&mut self, number: usize) -> Option<&mut T> {
        self.live.get_mut(&number)
    }

    /// Forgets the entry. Its number stays spent.
    pub(crate) fn remove(&mut self, number: usize) {
        self.live.remove(&number);
    }

    /// Whether `number` named an entry that is gone.
    pub(crate) fn is_spent(&self, number: usize) -> bool {
        number < self.next && !self.live.contains_key(&number)
    }

    /// How many entries are held.
    pub(crate) fn len(&self) -> usize {
        self.live.len()
    }

    /// The entries held, by number.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        #[cfg(test)]
        return self.live.values().inspect(|_| WALKED.set(WALKED.get() + 1));
        #[cfg(not(test))]
        self.live.values()
    }
}

impl<T> Index<usize> for Numbered<T> {
    type Output = T;

    fn index(&self, number: usize) -> &T {
        &self.live[&number]
    }
}

impl<T> IndexMut<usize> for Numbered<T> {
    fn index_mut(&mut self, number: usize) -> &mut T {
        self.live.get_mut(&number).expect("an entry still held")
    }
}

/// A set of numbers that mostly come one after another, kept as runs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Runs {
    /// First number of a run → one past its last. Runs never touch.
    runs: BTreeMap<usize, usize>,
}

impl Runs {
    pub(crate) fn contains(&self, number: usize) -> bool {
        self.runs
            .range(..=number)
            .next_back()
            .is_some_and(|(_, end)| number < *end)
    }

    pub(crate) fn insert(&mut self, number: usize) {
        if self.contains(number) {
            return;
        }
        let end = self.runs.remove(&(number + 1)).unwrap_or(number + 1);
        match self.runs.range_mut(..number).next_back() {
            Some((_, before)) if *before == number => *before = end,
            _ => {
                self.runs.insert(number, end);
            }
        }
    }

    /// How many runs are held.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.runs.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_spent_once() {
        let mut table = Numbered::default();
        assert_eq!((table.push('a'), table.push('b')), (0, 1));
        table.remove(0);
        assert!(table.is_spent(0) && !table.is_spent(1) && !table.is_spent(2));
        assert_eq!(table.get(0), None);
        assert_eq!(table.push('c'), 2);
        assert_eq!((table.len(), table.next_number()), (2, 3));
        table[1] = 'd';
        assert_eq!(table.iter().collect::<String>(), "dc");
    }

    #[test]
    fn runs_join_in_any_order() {
        // Every order of five numbers, against a plain set after each step.
        fn orders(rest: &[usize], done: &mut Vec<usize>) {
            if rest.is_empty() {
                let (mut runs, mut plain) = (Runs::default(), std::collections::BTreeSet::new());
                for number in done.iter() {
                    runs.insert(*number);
                    runs.insert(*number);
                    plain.insert(*number);
                    for probe in 0..9 {
                        assert_eq!(runs.contains(probe), plain.contains(&probe), "{done:?}");
                    }
                }
                assert_eq!(runs.len(), 2, "{done:?}");
            }
            for (at, number) in rest.iter().enumerate() {
                let mut left = rest.to_vec();
                left.remove(at);
                done.push(*number);
                orders(&left, done);
                done.pop();
            }
        }
        orders(&[1, 2, 3, 6, 7], &mut Vec::new());
    }
}
