//! The borrow tree of one C allocation, or of a region's own block
//! (`[mem.prov.state]`), with its states
//! kept by the byte (wolf-interp#480).
//!
//! A tag has no state of its own here. For each byte the tree remembers who
//! wrote it last, how many borrows there were then, and where the readers
//! since meet; a tag's state follows from those three:
//!
//! - **One writer is enough.** Had an earlier foreign write disabled a tag, a
//!   later write through it would have been undefined and ended the run. So a
//!   last write that came through a tag proves there was none.
//! - **One meeting point is enough.** Somebody outside a tag has read exactly
//!   when the lowest tag above all the readers is outside it.
//! - **A use looks at a few tags, not at all above it.** Of the tags above the
//!   one used, the oldest that refuses is the first below the point where its
//!   path parts from the writer's, or from the readers', or the oldest that
//!   was made read-only, or the root.
//!
//! Paths are climbed by jumps, so a use costs by the logarithm of the depth.

use super::prov::{AccessKind, Perm, TagId};

/// One tag of the tree. Tags are numbered here from the root, which is 0, in
/// the order they were made, so a tag's number is above its parent's.
#[derive(Debug, Clone)]
struct Node {
    tag: TagId,
    parent: u32,
    /// A tag further up, which makes a climb logarithmic.
    jump: u32,
    depth: u32,
    /// Made read-only.
    shared: bool,
    /// The oldest tag made read-only at or above this one, plus one; 0 for
    /// none.
    read_only: u32,
}

/// What was last done to each byte. All zero is the state before the first
/// borrow: the root wrote, there was no borrow, nobody has read since.
#[derive(Debug, Clone)]
struct Bytes {
    writer: Vec<u32>,
    /// The last borrow there was at that write.
    borrows: Vec<u32>,
    /// The lowest tag above every reader since that write, plus one; 0 for
    /// none.
    reader: Vec<u32>,
}

/// Why a tag refuses an access. In the order a tag that has two reasons gives
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Refused {
    Disabled,
    Frozen,
    Protected,
}

#[derive(Debug, Clone)]
pub(super) struct Borrows {
    nodes: Vec<Node>,
    /// From the first borrow on.
    bytes: Option<Bytes>,
    /// Tags numbered below this were there when the region was frozen.
    frozen: usize,
    /// Tags numbered below this were there when it was freed, by itself or with
    /// its region.
    gone: usize,
    /// The tags protected for a call's extent.
    protected: Vec<u32>,
}

impl Borrows {
    pub(super) fn new(root: TagId) -> Borrows {
        Borrows {
            nodes: vec![Node {
                tag: root,
                parent: 0,
                jump: 0,
                depth: 0,
                shared: false,
                read_only: 0,
            }],
            bytes: None,
            frozen: 0,
            gone: 0,
            protected: Vec::new(),
        }
    }

    pub(super) fn len(&self) -> usize {
        self.nodes.len()
    }

    /// The tag numbered `number`.
    pub(super) fn tag(&self, number: u32) -> TagId {
        self.node(number).tag
    }

    pub(super) fn number(&self, tag: TagId) -> u32 {
        let found = self.nodes.binary_search_by_key(&tag, |node| node.tag);
        small(found.expect("a tag of this allocation"))
    }

    fn node(&self, number: u32) -> &Node {
        &self.nodes[number as usize]
    }

    /// Adds a tag under `parent` to the tree of an allocation of `size`.
    pub(super) fn borrow(
        &mut self,
        tag: TagId,
        parent: TagId,
        kind: Perm,
        protected: bool,
        size: usize,
    ) {
        let number = small(self.nodes.len());
        let parent = self.number(parent);
        let above = self.node(parent);
        let over = self.node(above.jump);
        let far = self.node(over.jump);
        // Jumps double in length where two of one length meet.
        let jump = if parent != 0 && above.depth - over.depth == over.depth - far.depth {
            over.jump
        } else {
            parent
        };
        let shared = kind == Perm::Frozen;
        let read_only = match above.read_only {
            0 if shared => number + 1,
            oldest => oldest,
        };
        let depth = above.depth + 1;
        self.nodes.push(Node {
            tag,
            parent,
            jump,
            depth,
            shared,
            read_only,
        });
        if protected {
            self.protected.push(number);
        }
        if self.bytes.is_none() && self.gone == 0 {
            self.bytes = Some(Bytes {
                writer: vec![0; size],
                borrows: vec![0; size],
                reader: vec![0; size],
            });
        }
    }

    pub(super) fn unprotect(&mut self, tag: TagId) {
        let number = self.number(tag);
        self.protected.retain(|one| *one != number);
    }

    /// The allocation is freed, or its region is: every tag there is, is
    /// Disabled.
    pub(super) fn end(&mut self) {
        self.gone = self.nodes.len();
        self.bytes = None;
    }

    /// Its region is frozen: so is every tag there is.
    pub(super) fn freeze(&mut self) {
        self.frozen = self.nodes.len();
    }

    /// The writer, the last borrow there was then, and the readers' meeting
    /// point plus one.
    fn byte(&self, off: usize) -> (u32, u32, u32) {
        self.bytes.as_ref().map_or((0, 0, 0), |bytes| {
            (bytes.writer[off], bytes.borrows[off], bytes.reader[off])
        })
    }

    /// The tag at `depth` on the way from the root to `from`.
    fn at(&self, mut from: u32, depth: u32) -> u32 {
        while self.node(from).depth > depth {
            let node = self.node(from);
            from = if self.node(node.jump).depth >= depth {
                node.jump
            } else {
                node.parent
            };
        }
        from
    }

    /// The lowest tag at or above both.
    fn meet(&self, a: u32, b: u32) -> u32 {
        let depth = self.node(a).depth.min(self.node(b).depth);
        let (mut a, mut b) = (self.at(a, depth), self.at(b, depth));
        while a != b {
            // Tags of one depth jump equally far.
            let (up, over) = (self.node(a), self.node(b));
            (a, b) = if up.jump == over.jump {
                (up.parent, over.parent)
            } else {
                (up.jump, over.jump)
            };
        }
        a
    }

    /// Whether `tag` is `other`, or above it.
    fn above(&self, tag: u32, other: u32) -> bool {
        self.at(other, self.node(tag).depth) == tag
    }

    /// The state of a tag at a byte.
    pub(super) fn state(&self, number: u32, off: usize) -> Perm {
        let (writer, borrows, reader) = self.byte(off);
        let written = number <= borrows;
        if (number as usize) < self.gone || (written && !self.above(number, writer)) {
            Perm::Disabled
        } else if (number as usize) < self.frozen || self.node(number).shared {
            Perm::Frozen
        } else if !written {
            Perm::Reserved
        } else if reader != 0 && !self.above(number, reader - 1) {
            Perm::Frozen
        } else {
            Perm::Active
        }
    }

    /// The tag that refuses an access through `through`, the byte and the
    /// reason: the oldest tag that does, at its first byte.
    pub(super) fn refusal(
        &self,
        through: u32,
        bytes: std::ops::Range<usize>,
        kind: AccessKind,
    ) -> Option<(u32, usize, Refused)> {
        if self.gone > 0 && !bytes.is_empty() {
            return Some((0, bytes.start, Refused::Disabled));
        }
        let used = self.node(through);
        let mut first: Option<(u32, usize, Refused)> = None;
        let mut refuse = |tag: u32, off: usize, why: Refused| {
            let found = (tag, off, why);
            first = Some(first.map_or(found, |other| other.min(found)));
        };
        let mut before: Option<(u32, u32, u32)> = None;
        for off in bytes {
            let byte = self.byte(off);
            // A byte like the one before it adds nothing.
            if before.replace(byte) == Some(byte) {
                continue;
            }
            let (writer, borrows, reader) = byte;
            let written = self.meet(through, writer);
            let written_depth = self.node(written).depth;
            if written != through {
                let below = self.at(through, written_depth + 1);
                if below <= borrows {
                    refuse(below, off, Refused::Disabled);
                }
            }
            if kind == AccessKind::Read {
                continue;
            }
            if self.frozen > 0 {
                refuse(0, off, Refused::Frozen);
            }
            if used.read_only != 0 {
                refuse(used.read_only - 1, off, Refused::Frozen);
            }
            if reader != 0 {
                let read_depth = self.node(self.meet(through, reader - 1)).depth;
                // The writer's path has to reach the tag: only an Active one
                // is frozen by a read.
                if read_depth < written_depth {
                    let below = self.at(through, read_depth + 1);
                    if below <= borrows {
                        refuse(below, off, Refused::Frozen);
                    }
                }
            }
            for guard in &self.protected {
                if !self.above(*guard, through) && self.state(*guard, off) != Perm::Disabled {
                    refuse(*guard, off, Refused::Protected);
                }
            }
        }
        first
    }

    /// Records an access that nothing refused.
    pub(super) fn record(&mut self, through: u32, bytes: std::ops::Range<usize>, kind: AccessKind) {
        let last = small(self.nodes.len() - 1);
        let Some(mut seen) = self.bytes.take() else {
            return;
        };
        match kind {
            AccessKind::Write => {
                seen.writer[bytes.clone()].fill(through);
                seen.borrows[bytes.clone()].fill(last);
                seen.reader[bytes].fill(0);
            }
            AccessKind::Read => {
                let mut before: Option<(u32, u32)> = None;
                for reader in &mut seen.reader[bytes] {
                    let now = match before {
                        Some((was, now)) if was == *reader => now,
                        _ if *reader == 0 => through + 1,
                        _ => self.meet(through, *reader - 1) + 1,
                    };
                    before = Some((*reader, now));
                    *reader = now;
                }
            }
        }
        self.bytes = Some(seen);
    }

    /// The tags made from `parent`, in order.
    pub(super) fn children(&self, parent: u32) -> impl Iterator<Item = u32> + '_ {
        (parent + 1..small(self.nodes.len())).filter(move |one| self.node(*one).parent == parent)
    }

    /// `number` and the tags above it, nearest first, without the root.
    pub(super) fn path(&self, number: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors(Some(number), move |one| Some(self.node(*one).parent))
            .take_while(|one| *one != 0)
    }
}

/// A number of a tag. Each one takes more than sixteen bytes, so they run out
/// of memory before they run out of numbers.
fn small(number: usize) -> u32 {
    u32::try_from(number).expect("fewer than 2^32 borrows of one allocation")
}
