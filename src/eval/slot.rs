//! A resolved place can borrow a frame slot or a guarded pool payload.
//! No guard survives a call back into the evaluator or scheduler.
//!
//! There are two ways to borrow it. A [`SlotRef`] only looks. A [`SlotMut`]
//! is for a write, and the walk to one duplicates every shared list it goes
//! through ([`own`]), so a caller that only reads or asks never takes it.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

use super::place::Proj;
use super::region::{PoolId, Store};
use super::value::{HandleValue, ListItems, Slot, SlotState, Value};
use crate::diag::Span;

/// The list's own storage, for a write: a list something else holds too is
/// duplicated first.
pub(super) fn own(items: &mut Arc<ListItems>) -> &mut ListItems {
    #[cfg(test)]
    if Arc::strong_count(items) > 1 {
        cost::COPIED.set(cost::COPIED.get() + items.len());
    }
    Arc::make_mut(items)
}

pub(super) enum SlotMut<'a> {
    Local(&'a mut Slot),
    Pool(PoolPlace<'a>),
}

pub(super) enum SlotRef<'a> {
    Local(&'a Slot),
    Pool(PoolPlace<'a>),
}

/// A place inside a pool, with the store held.
pub(super) struct PoolPlace<'a> {
    store: MutexGuard<'a, Store>,
    handle: HandleValue,
    tail: Vec<Proj>,
}

/// Where a walk met the first moved-out slot, and how deep.
pub(super) type FirstMove = Option<(Span, usize)>;

/// The rest of a walk that stands `depth` steps in, at a reference to `pool`,
/// and goes on through `handle` and then `rest`.
pub(super) fn enter_pool<'a>(
    store: &'a Mutex<Store>,
    pool: PoolId,
    handle: HandleValue,
    rest: &[Proj],
    moved: FirstMove,
    depth: usize,
) -> Option<(PoolPlace<'a>, FirstMove)> {
    if pool != handle.pool {
        return None;
    }
    let store = store.lock().expect("store lock");
    let PoolAddress {
        handle,
        tail,
        moved,
    } = pool_address(&store, handle, rest, moved, depth + 1)?;
    let place = PoolPlace {
        store,
        handle,
        tail,
    };
    Some((place, moved))
}

pub(super) fn project<'a>(slot: &'a Slot, step: &Proj) -> Option<&'a Slot> {
    match (&slot.value, step) {
        (Value::Struct { fields, .. }, Proj::Field(name)) => {
            fields.iter().find(|(n, _)| n == name).map(|(_, s)| s)
        }
        (Value::Tuple(items), Proj::Index(i)) => items.get(usize::try_from(*i).ok()?),
        (Value::List(items, _, _), Proj::Index(i)) => items.get(usize::try_from(*i).ok()?),
        (Value::Map(pairs, _), Proj::Key(key)) => {
            pairs.iter().find(|(k, _)| key.names(k)).map(|(_, s)| s)
        }
        _ => None,
    }
}

pub(super) fn project_mut<'a>(slot: &'a mut Slot, step: &Proj) -> Option<&'a mut Slot> {
    match (&mut slot.value, step) {
        (Value::Struct { fields, .. }, Proj::Field(name)) => {
            fields.iter_mut().find(|(n, _)| n == name).map(|(_, s)| s)
        }
        (Value::Tuple(items), Proj::Index(i)) => items.get_mut(usize::try_from(*i).ok()?),
        (Value::List(items, _, _), Proj::Index(i)) => own(items).get_mut(usize::try_from(*i).ok()?),
        (Value::Map(pairs, _), Proj::Key(key)) => {
            pairs.iter_mut().find(|(k, _)| key.names(k)).map(|(_, s)| s)
        }
        _ => None,
    }
}

struct PoolAddress {
    handle: HandleValue,
    tail: Vec<Proj>,
    moved: FirstMove,
}

/// Resolve nested pool hops by identity while retaining the earliest move.
/// The final guard needs only the last hop and ordinary projections below it.
fn pool_address(
    store: &Store,
    mut handle: HandleValue,
    tail: &[Proj],
    mut moved: FirstMove,
    depth: usize,
) -> Option<PoolAddress> {
    let mut slot = &store
        .slot(handle.pool, handle.index, handle.generation)?
        .payload;
    let mut suffix = Vec::new();
    if moved.is_none()
        && let SlotState::Moved(at) = slot.state
    {
        moved = Some((at, depth));
    }
    for (i, step) in tail.iter().enumerate() {
        slot = if let (Value::PoolRef(pool), Proj::Pool(next)) = (&slot.value, step) {
            if *pool != next.pool {
                return None;
            }
            handle = *next;
            suffix.clear();
            &store
                .slot(handle.pool, handle.index, handle.generation)?
                .payload
        } else {
            suffix.push(step.clone());
            project(slot, step)?
        };
        if moved.is_none()
            && let SlotState::Moved(at) = slot.state
        {
            moved = Some((at, depth + i + 1));
        }
    }
    Some(PoolAddress {
        handle,
        tail: suffix,
        moved,
    })
}

impl PoolPlace<'_> {
    fn slot(&self) -> &Slot {
        let mut slot = &self
            .store
            .slot(self.handle.pool, self.handle.index, self.handle.generation)
            .expect("guarded handle")
            .payload;
        for step in &self.tail {
            slot = project(slot, step).expect("guarded projection");
        }
        slot
    }

    fn slot_mut(&mut self) -> &mut Slot {
        let mut slot = &mut self
            .store
            .slot_mut(self.handle.pool, self.handle.index, self.handle.generation)
            .expect("guarded handle")
            .payload;
        for step in &self.tail {
            slot = project_mut(slot, step).expect("guarded projection");
        }
        slot
    }
}

impl Deref for SlotRef<'_> {
    type Target = Slot;
    fn deref(&self) -> &Slot {
        match self {
            Self::Local(slot) => slot,
            Self::Pool(place) => place.slot(),
        }
    }
}

impl Deref for SlotMut<'_> {
    type Target = Slot;
    fn deref(&self) -> &Slot {
        match self {
            Self::Local(slot) => slot,
            Self::Pool(place) => place.slot(),
        }
    }
}

impl DerefMut for SlotMut<'_> {
    fn deref_mut(&mut self) -> &mut Slot {
        match self {
            Self::Local(slot) => slot,
            Self::Pool(place) => place.slot_mut(),
        }
    }
}

/// What list elements cost, counted for the rows in `shared_lists.rs`.
#[cfg(test)]
pub(super) mod cost {
    use std::cell::Cell;

    thread_local! {
        /// Elements duplicated because a list was shared when a place in it
        /// was looked up.
        pub static COPIED: Cell<usize> = const { Cell::new(0) };
        /// List elements in the way of a search for a moved-out part.
        pub static SEARCHED: Cell<usize> = const { Cell::new(0) };
    }
}
