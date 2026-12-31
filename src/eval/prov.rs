//! The provenance machine — `spec/02-memory-model.md` §6 and §7, executable.
//!
//! # What this is
//!
//! `[mem.model.machine]` names four components of the abstract machine state;
//! [`super::region::Store`] owns components 3 and 4, and this module owns
//! component 2: the **provenance forest**. Every pointer value carries a tag
//! ([`Prov`]); every allocation carries a *tree* of tags rooted at the tag its
//! creator got ([`Alloc::root`]); a new tag is a child of the tag it derives
//! from (`[mem.prov.tag]`). Each tag holds a permission **per location**
//! (`[mem.prov.state]` says "per allocation range"; a per-byte vector is the
//! finest reading of that and the one a reference interpreter should take).
//!
//! The lineage is Stacked Borrows, the shape is Tree Borrows, and the shape is
//! the point: a *tree* tolerates the two-phase and pointer-arithmetic patterns
//! a stack rejects, which is where reports/01's −54% false-rejection number
//! comes from. `corpus/memory/prov_two_phase.lu` is that number as a program.
//!
//! # The transition table, verbatim
//!
//! `[mem.prov.state]`:
//!
//! | state | child read | child write | foreign read | foreign write |
//! |---|---|---|---|---|
//! | Reserved | ok (stays Reserved) | → Active | ok | → Disabled |
//! | Active | ok | ok | → Frozen | → Disabled |
//! | Frozen | ok | **UB §7/P2** | ok | → Disabled |
//! | Disabled | **UB §7/P1** | **UB §7/P1** | ok | ok |
//!
//! Upstream `8b04edf` repaired the Reserved row: the original table *activated
//! on child reads* by transcription error, which closed the two-phase window
//! one access early (a read between the retag and the first write flipped the
//! tag to Active, so a subsequent foreign read froze it — published Tree
//! Borrows keeps Reserved until the first child **write**). This machine
//! implemented the bugged table verbatim, as it must; it implements the
//! repaired one now, for the same reason.
//!
//! "child" is the clause's own definition — *access through this tag or a
//! descendant* — so for a node `n` and an access through `t`, the access is a
//! child access iff `n` is `t` or an ancestor of `t`. Everything else is
//! foreign, **including** an access through `n`'s own parent, which is what
//! makes a reborrow invalidate its children.
//!
//! **Protectors.** `[mem.prov.state]`: "Protected tags escalate the
//! foreign-write transition to immediate UB for the protection's duration."
//! That single sentence is the whole of D3's `mut`-noalias call-extent fact:
//! a `mut`/`read` parameter's tag is protected for the call, so a foreign write
//! during the call is UB *at the write* rather than a later use of a Disabled
//! tag. See `docs/approximation-contract.md` §7.2 for the row this lands on and
//! why the enumeration is thin there.
//!
//! # Wildcards are the raw tier
//!
//! `[mem.prov.expose]`: an int→ptr cast produces a pointer whose provenance is
//! "resolved angelically among exposed tags (a defined execution is chosen if
//! one exists)". [`Provenance::access`] implements *angelically* literally: it
//! snapshots the allocation, tries each exposed tag in turn, and commits the
//! first candidate that keeps the execution defined. Raw code therefore commits
//! provenance UB only by touching an allocation with no exposed tags or a dead
//! one — which is `[mem.unsafe.raw.1]`'s "no aliasing assumptions" made
//! operational, and "simpler than safe" made checkable.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::Trace;
use super::borrows::{Borrows, Refused};
use super::numbered::{Numbered, Runs};
use super::region::RegionId;
use super::rules::Rule;
use crate::diag::Span;

pub type AllocId = usize;
pub type TagId = usize;

// ---------------------------------------------------------------------------
// §7 — the closed UB enumeration
// ---------------------------------------------------------------------------

/// One row of `[mem.ub]`'s closed enumeration.
///
/// The table is **closed** ("behavior not listed here is defined … Adding UB
/// requires a spec amendment naming its licensed optimization"), so this enum
/// is closed too, and `tests/ub_coverage.rs` walks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UbRow {
    P1,
    P2,
    P3,
    P4,
    P5,
    P6,
    L1,
    L2,
    /// #201 (wolf-lang#564, K3 = B; wolf-interp#185): a volatile access through an
    /// address that is not a multiple of the pointee's size
    /// (`[mem.unsafe.volatile.3]`).
    L3,
    /// #193 (wolf-lang#574): an ordinary raw access
    /// through an address not aligned to its pointee
    /// (`[mem.unsafe.raw.4]`).
    L4,
    T1,
    T2,
    C1,
}

/// Whether this machine detects a row, and if not, why not.
///
/// `[proto.record.unsupported]`'s honesty contract applied to the coverage
/// matrix: a row this machine cannot reach is *listed* as unreachable with the
/// reason, never silently absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Implemented here and exercised by a program.
    Detected,
    /// spec/03's model, the concurrency machine. The sprint's `deferred(concurrency)`.
    DeferredConcurrency,
    /// Reachable in principle, not with the surface this tier has.
    Unreachable(&'static str),
}

impl UbRow {
    /// Every row, in `[mem.ub]`'s order.
    pub const ALL: [UbRow; 13] = [
        UbRow::P1,
        UbRow::P2,
        UbRow::P3,
        UbRow::P4,
        UbRow::P5,
        UbRow::P6,
        UbRow::L1,
        UbRow::L2,
        UbRow::L3,
        UbRow::L4,
        UbRow::T1,
        UbRow::T2,
        UbRow::C1,
    ];

    /// The row id, as it appears on `x-ub-row` (`[proto.record.ub]`).
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            UbRow::P1 => "P1",
            UbRow::P2 => "P2",
            UbRow::P3 => "P3",
            UbRow::P4 => "P4",
            UbRow::P5 => "P5",
            UbRow::P6 => "P6",
            UbRow::L1 => "L1",
            UbRow::L2 => "L2",
            UbRow::L3 => "L3",
            UbRow::L4 => "L4",
            UbRow::T1 => "T1",
            UbRow::T2 => "T2",
            UbRow::C1 => "C1",
        }
    }

    /// The row's own words.
    #[must_use]
    pub const fn what(self) -> &'static str {
        match self {
            // 8b04edf named the protector escalation in the row itself; this
            // machine always landed protected foreign writes on P1, and the
            // row's words now say so rather than leaving it to the state table.
            UbRow::P1 => {
                "access through a Disabled tag (use-after-free, use of an invalidated borrow), \
                 or a foreign write to a protected tag"
            }
            UbRow::P2 => "write through a Frozen tag",
            UbRow::P3 => "access outside an allocation's bounds",
            UbRow::P4 => "access to an allocation whose region was freed",
            UbRow::P5 => "violated `assume noalias p, q`",
            UbRow::P6 => "false discharge of a re-entry door",
            UbRow::L1 => "read of uninitialized or moved-from memory via raw pointers",
            UbRow::L2 => "deref of a dangling raw pointer",
            UbRow::L3 => {
                "a volatile access through an address that is not a multiple of the pointee's size"
            }
            UbRow::L4 => {
                "an ordinary raw access or an atomic operation through an address that is not a \
                 multiple of the pointee's alignment"
            }
            UbRow::T1 => "producing an invalid value of a restricted type in unsafe code",
            UbRow::T2 => {
                "torn write producing a partially-updated wide value observed through another tag"
            }
            UbRow::C1 => "data race on non-atomic memory reachable only from unsafe/FFI code",
        }
    }

    /// The optimization the row licenses — **the D2 pairing, executable**.
    ///
    /// `[mem.ub.closed]`: "zero rows without a named optimization is an
    /// invariant of this table". Carrying the pairing here means a UB report
    /// can print *why the language pays for this rule*, which is the whole
    /// point of D2.
    #[must_use]
    pub const fn optimization(self) -> &'static str {
        match self {
            UbRow::P1 => {
                "O1: `mut` params lower to `noalias` + `dereferenceable`; unique-tag stores forward without memory checks"
            }
            UbRow::P2 => {
                "O2: `read` params are immutable-for-the-call — loads hoist/CSE across opaque calls (the SB \"holy grail\"); `imm` data const-propagates"
            }
            UbRow::P3 => {
                "O3a: `dereferenceable(n)` on known-size accesses; bounds-based alias disproof between distinct allocations"
            }
            UbRow::P4 => {
                "O3b: one alias-scope domain per region — pointers into distinct regions never alias; O4: regions not open in the current scope yield `invariant.load`"
            }
            UbRow::P5 => {
                "O5: the asserted ranges get `noalias` treatment in Tier-3 code — vectorization/reordering as if proven"
            }
            UbRow::P6 => {
                "O6: safe-tier code after the door keeps all safe-tier entitlements (O1–O4) — the door is where trust concentrates"
            }
            UbRow::L1 => {
                "O7: moves lower to memcpy-and-forget; dead-store elimination on moved-from places; no zero-init of locals"
            }
            UbRow::L2 => {
                "O8: escape analysis / stack promotion without conservatively pinning addresses"
            }
            UbRow::L3 => {
                "O11: each volatile call is one aligned machine access of its width — no split into narrower accesses, no alignment check"
            }
            UbRow::L4 => {
                "O12: every ordinary raw access is emitted at the pointee's natural alignment — no alignment check, no split into narrower accesses; every atomic operation as its aligned atomic instruction(s), with no check"
            }
            UbRow::T1 => {
                "O9: niche packing; match jump tables without default arms; UTF-8 fast paths without re-validation"
            }
            UbRow::T2 => {
                "O10: layout freedom — field reorder, no address identity for value fields outside `#[repr(c)]`; wide stores split freely"
            }
            UbRow::C1 => "spec/03 §(DRF-SC): sync-free stretches permit store motion/combining",
        }
    }

    /// The most specific clause this machine can cite for the row.
    ///
    /// The *verdict* always carries `mem.ub` (`[proto.record.ub]`'s own
    /// example); this rides `x-ub-clause`, where a second implementation is
    /// free to disagree without producing a spurious divergence
    /// (`[proto.cmp.defined-divergence]`: `x-` keys absent on one side).
    #[must_use]
    pub const fn clause(self) -> &'static str {
        match self {
            UbRow::P1 | UbRow::P2 => "mem.prov.state",
            UbRow::P4 => "mem.prov.region",
            UbRow::P5 => "mem.unsafe.raw.2",
            UbRow::P6 => "mem.unsafe.door",
            UbRow::L2 => "mem.unsafe.raw.1",
            UbRow::L3 => "mem.unsafe.volatile",
            UbRow::L4 => "mem.unsafe.raw.4",
            UbRow::C1 => "conc.mm.race.3",
            UbRow::P3 | UbRow::L1 | UbRow::T1 | UbRow::T2 => "mem.ub",
        }
    }

    /// The rule this machine fires when the row is reported.
    #[must_use]
    pub const fn rule(self) -> Rule {
        match self {
            UbRow::P1 | UbRow::P2 => Rule::ProvState,
            UbRow::P4 => Rule::ProvRegion,
            UbRow::P5 => Rule::AssumeNoalias,
            UbRow::P6 => Rule::UnsafeDoor,
            UbRow::L2 | UbRow::L4 => Rule::UnsafeRaw,
            UbRow::L3 => Rule::Volatile,
            UbRow::P3 | UbRow::L1 | UbRow::T1 | UbRow::T2 | UbRow::C1 => Rule::Ub,
        }
    }

    /// Whether this machine detects the row, and the reason when it does not.
    #[must_use]
    pub const fn coverage(self) -> Coverage {
        match self {
            UbRow::P1
            | UbRow::P2
            | UbRow::P3
            | UbRow::P4
            | UbRow::P5
            | UbRow::P6
            | UbRow::L1
            | UbRow::L2
            | UbRow::L3
            | UbRow::L4 => Coverage::Detected,
            // T1's only modelled production door was `int as bool`, and the
            // cast matrix's bool column closed statically at pin f0da6e6
            // (E0805 at resolve, issue #18 item 2 — the counterparty rejects
            // the cast in unsafe code too, observed on the retired trigger).
            // The detection logic stays (`eval_cast`'s §7/T1 path still
            // reports the row for a frontend-bypassing caller), but no source
            // program reaches it: an invalid bool now needs a Tier-3
            // typed-raw door this machine does not model.
            UbRow::T1 => Coverage::Unreachable(
                "the one production door this machine modelled, `int as bool` in unsafe code, is \
                 statically outside the language since the cast matrix's bool column closed \
                 (E0805 at resolve, pin f0da6e6); an invalid bool now needs a Tier-3 typed-raw \
                 door that is not modelled here — the detection logic remains for callers that \
                 bypass the frontend",
            ),
            // A tear needs a *second observer* of a wide store mid-flight.
            // This machine executes one thread with atomic whole-value stores
            // (`[mem.model.value]`: a store transfers the whole value), and the
            // language surface has no split/volatile wide-store form to spell
            // one with. the concurrency schedules make T2 reachable; until then it is
            // listed, not silently absent.
            UbRow::T2 => Coverage::Unreachable(
                "a torn write needs a second observer of a wide store in flight; this machine is \
                 single-threaded and every store is whole-value, so no execution reaches the row \
                 (ic03's interleavings make it reachable)",
            ),
            UbRow::C1 => Coverage::DeferredConcurrency,
        }
    }
}

impl fmt::Display for UbRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// One UB finding: the two spans and the tree dump the sprint asks for.
///
/// > The report carries the item id, the access span, the tag-creation span,
/// > and a rendered slice of the borrow tree at the violation — the
/// > two-spans-plus-tree dump that makes provenance bugs debuggable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UbFinding {
    pub row: UbRow,
    /// Where the offending access happened.
    pub span: Span,
    /// Where the tag it went through (or the tag it violated) was created.
    pub tag_span: Option<Span>,
    pub message: String,
    /// The borrow tree at the violation, one line per tag.
    pub tree: Vec<String>,
}

impl UbFinding {
    /// The verdict anchor. `[proto.record.ub]`'s own example is `ub(mem.ub)`,
    /// with the row id on `x-ub-row`; the specific clause rides `x-ub-clause`
    /// so the two implementations compare the *row*, not each other's taste in
    /// anchors.
    #[must_use]
    pub const fn anchor(&self) -> &'static str {
        "mem.ub"
    }
}

impl fmt::Display for UbFinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ub({}) §7/{}: {} [{}] at {}",
            self.anchor(),
            self.row,
            self.message,
            self.row.clause(),
            self.span
        )?;
        if let Some(span) = self.tag_span {
            write!(f, "; tag created at {span}")?;
        }
        write!(f, "\n  licenses {}", self.row.optimization())?;
        for line in &self.tree {
            write!(f, "\n  {line}")?;
        }
        Ok(())
    }
}

impl UbFinding {
    /// The human finding for a caller holding the source: the
    /// [`fmt::Display`] grammar with both locations spelled `line:col` —
    /// the `[conf.trap.render]` one-spelling rule applied to the fault line
    /// the run door prints. Byte offsets stay on `--json`
    /// (`[proto.record.ext]`); the REPL keeps entry-relative offsets
    /// deliberately (`docs/repl.md`).
    #[must_use]
    pub fn render(&self, source: &str) -> String {
        let mut out = format!(
            "ub({}) §7/{}: {} [{}] at {}",
            self.anchor(),
            self.row,
            self.message,
            self.row.clause(),
            self.span.position(source)
        );
        if let Some(span) = self.tag_span {
            out.push_str(&format!("; tag created at {}", span.position(source)));
        }
        out.push_str(&format!("\n  licenses {}", self.row.optimization()));
        for line in &self.tree {
            out.push_str(&format!("\n  {line}"));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// The machine state
// ---------------------------------------------------------------------------

/// A tag's permission at one location (`[mem.prov.state]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Perm {
    /// Created, unused — the two-phase window.
    Reserved,
    /// Live unique/mutable.
    Active,
    /// Shared/read-only.
    Frozen,
    /// Dead.
    Disabled,
}

impl fmt::Display for Perm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Perm::Reserved => "Reserved",
            Perm::Active => "Active",
            Perm::Frozen => "Frozen",
            Perm::Disabled => "Disabled",
        })
    }
}

/// What a pointer value carries (`[mem.prov.tag]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prov {
    Tag(TagId),
    /// `[mem.prov.expose]`: from an int→ptr cast or the FFI boundary. Resolved
    /// angelically among the allocation's exposed tags.
    Wildcard,
}

impl fmt::Display for Prov {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Prov::Tag(id) => write!(f, "tag#{id}"),
            Prov::Wildcard => f.write_str("wildcard"),
        }
    }
}

/// What a raw pointer's pointee is, as far as the volatile and atomic
/// methods ask (`[mem.unsafe.volatile.1]`, `[conc.mm.atomic.raw.1]`; #201).
/// The width and signedness beside it say how an access reads; this says
/// whether the methods admit the pointee at all, which width cannot: `*int`
/// and `*i64` have one width, `*bool`, `*byte` and `*u8` another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointee {
    /// `u8`…`u64`, `i8`…`i64`: one machine access of a fixed width.
    Width,
    /// `byte`: a volatile pointee, never an atomic one (no arithmetic).
    Byte,
    /// `int`, `uint`: the platform's integer, not a width.
    Platform,
    /// Anything else — `bool`, a float, an aggregate, a name this machine
    /// cannot read as one of the above (an alias), and a C allocation's
    /// untyped result — so the methods decline it rather than guess.
    Other,
}

impl Pointee {
    /// The class a pointee type's name spells.
    #[must_use]
    pub fn of_name(name: &str) -> Pointee {
        match name {
            "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64" => Pointee::Width,
            "byte" => Pointee::Byte,
            "int" | "uint" => Pointee::Platform,
            _ => Pointee::Other,
        }
    }
}

/// A raw pointer value: `(address, tag)` with the address split into the
/// allocation it names and a byte offset, because a reference interpreter that
/// invented numeric addresses would be inventing the one thing
/// `[proto.cmp.defined-divergence]` says is never compared (layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawPtr {
    /// `None` is a pointer no allocation owns: the null pointer when
    /// `offset` is 0, otherwise an integer-made address (`N as *T`), whose
    /// address word lives in `offset` (wolf-interp#184).
    pub alloc: Option<AllocId>,
    /// The byte offset into `alloc`; with no allocation, the address word
    /// itself, in `0..2^64`.
    pub offset: i128,
    pub prov: Prov,
    /// The pointee's size in bytes — `*u8` is 1, `*int` is 8. Fixes what
    /// `p[i]` addresses and what `assume noalias` compares.
    pub elem: usize,
    /// Whether the pointee is a signed integer, so a load sign-extends.
    pub signed: bool,
    /// The pointee's class, for the volatile and atomic methods.
    pub kind: Pointee,
    /// #212 (`[mem.unsafe.raw.5]`, wolf-lang#577): when the pointee is a
    /// `#[repr(c)]` struct, its index in the machine's struct table — what
    /// `p[i].f` lays the field out by. `elem` is then the struct's C size.
    pub strukt: Option<u32>,
}

impl RawPtr {
    #[must_use]
    pub const fn null() -> RawPtr {
        RawPtr {
            alloc: None,
            offset: 0,
            prov: Prov::Wildcard,
            elem: 1,
            signed: false,
            kind: Pointee::Other,
            strukt: None,
        }
    }

    /// The same pointer, `n` pointees along — `p[n]`, and the unrestricted
    /// pointer arithmetic of `[mem.unsafe.raw.1]`.
    #[must_use]
    pub const fn offset_by(self, n: i128) -> RawPtr {
        RawPtr {
            offset: self.offset + n * self.elem as i128,
            ..self
        }
    }

    /// `p.is_null()` compares the address with zero (`[mem.prov.expose]`).
    #[must_use]
    pub const fn is_null(&self) -> bool {
        self.alloc.is_none() && self.offset == 0
    }

    /// A pointer at address `word` that no allocation owns — `N as *T` when
    /// `N` lands in none (`[mem.prov.device]`: an access through it is
    /// foreign memory, UB row L2 on a hosted target).
    #[must_use]
    pub const fn foreign(word: i128, elem: usize, signed: bool, kind: Pointee) -> RawPtr {
        RawPtr {
            alloc: None,
            offset: word,
            prov: Prov::Wildcard,
            elem,
            signed,
            kind,
            strukt: None,
        }
    }
}

/// The address word an integer names: `N` widened to 64 bits by its own
/// signedness, as unsigned bits (`[mem.prov.expose]`: `N as *T` "widens `N`
/// to the address word by `N`'s own signedness and never traps").
#[must_use]
pub const fn address_word(n: i128) -> i128 {
    n.rem_euclid(1i128 << 64)
}

impl fmt::Display for RawPtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.alloc {
            None if self.offset == 0 => f.write_str("*null"),
            None => write!(f, "*addr {:#x}", self.offset),
            Some(alloc) => write!(f, "*alloc#{alloc}+{}@{}", self.offset, self.prov),
        }
    }
}

/// Where an allocation came from — which decides who kills it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// A `c.malloc` allocation: C's until `c.free`. No region owns it
    /// (wolf-interp#487).
    HostC,
    /// The block a region's own base points at (`r as *T`), which the region
    /// owns: see [`Provenance::region_block`].
    Region,
    /// A Tier-0 place: the storage behind a local, a field, an element. Size 1,
    /// because the unit of a Tier-0 place is the place.
    Place,
}

/// The bytes a region's own block holds ([`Provenance::region_block`]).
///
/// The specification gives no number. This is the size this machine chose, the
/// one the compiler's checked machine has, so that both say the same of an
/// offset. It bounds what `r as *T` can reach here, not what a region holds.
pub const REGION_BLOCK_SIZE: usize = 4096;

/// The size of an [`Origin::Place`] allocation.
const PLACE_SIZE: usize = 1;

/// How many tags of a C allocation's or a region block's borrow tree a finding
/// prints.
const SHOWN: usize = 32;

/// One allocation and its tag tree.
#[derive(Debug, Clone)]
pub struct Alloc {
    pub id: AllocId,
    pub size: usize,
    pub bytes: Vec<u8>,
    /// Per-byte initialization, for §7/L1.
    pub init: Vec<bool>,
    pub live: bool,
    pub origin: Origin,
    /// The region that owns it (`[mem.prov.region]`: "freeing a region Disables
    /// every tag tree of every allocation it owns").
    pub owner: Option<RegionId>,
    pub root: TagId,
    pub tags: Vec<TagId>,
    /// `[mem.prov.expose]`'s exposed set — the candidates a wildcard resolves
    /// among.
    pub exposed: Vec<TagId>,
    /// The borrow tree of a C allocation or a region's block, and its states.
    /// A place's are in `tags`
    /// and in the tags themselves ([`Tag::perms`]).
    borrows: Option<Box<Borrows>>,
    pub label: String,
    pub span: Span,
}

/// One node of an allocation's borrow tree.
#[derive(Debug, Clone)]
pub struct Tag {
    pub id: TagId,
    pub alloc: AllocId,
    pub parent: Option<TagId>,
    /// One permission per byte of the allocation (`[mem.prov.state]`: "per
    /// allocation range"). A C allocation's or a region block's tag has
    /// none: its states are kept
    /// by the byte ([`super::borrows`]).
    pub perms: Vec<Perm>,
    /// Protected for a call's extent. `[mem.prov.state]`: a protected tag
    /// escalates the foreign-write transition to immediate UB.
    pub protected: bool,
    pub label: String,
    pub span: Span,
}

/// An `assume noalias p, q` assertion in force (`[mem.unsafe.raw.2]`).
#[derive(Debug, Clone)]
pub struct Assumption {
    pub ranges: Vec<(Option<AllocId>, i128, i128)>,
    pub span: Span,
}

/// How memory is being touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessKind {
    Read,
    Write,
}

impl fmt::Display for AccessKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AccessKind::Read => "read",
            AccessKind::Write => "write",
        })
    }
}

/// How a retag creates its child (`[mem.prov.tag]`'s retag points).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetagKind {
    /// `mut` passing / `&mut` — a Reserved child. Reserved, not Active:
    /// "creation is NOT a use", which is the two-phase window.
    Mutable,
    /// `read` passing / `&` — a Frozen child.
    Shared,
}

impl RetagKind {
    const fn perm(self) -> Perm {
        match self {
            RetagKind::Mutable => Perm::Reserved,
            RetagKind::Shared => Perm::Frozen,
        }
    }
}

/// The provenance forest: component 2 of `[mem.model.machine]`.
#[derive(Debug, Default)]
pub struct Provenance {
    /// The allocations something can still reach. A place's allocation goes,
    /// with its tags, when no place names it any more ([`Provenance::prune`]);
    /// a C allocation or a region's block stays, because pointer values carry
    /// its number.
    allocs: Numbered<Alloc>,
    tags: Numbered<Tag>,
    /// Place key (`"<frame>:<path>"`) → the tag reads and writes of that place
    /// go through. A parameter's key maps to the *retagged child*, which is how
    /// a callee's access is a child access and the caller's is foreign.
    places: BTreeMap<String, (AllocId, TagId)>,
    assumptions: Vec<Assumption>,
    /// Regions whose wholesale free this machine has been told about.
    ///
    /// Kept here rather than read back out of the region store, because the
    /// provenance machine must stay usable on its own in tests — and because a
    /// region id is never reused (`Store::create` only appends), so a set of
    /// ids is exact.
    region_dead: Runs,
    /// Allocations whose tag set or bindings changed since the last
    /// [`Provenance::prune`] — the only ones a prune must revisit. An
    /// allocation not in this set has exactly the prunable-set it had after
    /// the last prune (nothing that feeds prunability changed for it), so
    /// walking it again would keep everything it kept. Keyed on: a retag
    /// (new tag), a protector release, and every binding removal or
    /// replacement (a tag that *was* bound becoming unbound). This is what
    /// keeps a prune O(what changed) instead of O(every allocation the
    /// program ever made) — wolf-interp#41 measured the latter as
    /// per-iteration cost growing linearly with program age. A `Vec` with
    /// consecutive-duplicate suppression at the insert and sort+dedup at
    /// the prune, because the insert sits on the per-retag hot path.
    dirty: Vec<AllocId>,
    /// The allocations that take more than one stride of the address space,
    /// by number, each with the strides that it and those before it take
    /// beyond one each. Only a C allocation can be so large, and its record is
    /// kept for the whole run too.
    wide: Vec<(AllocId, i128)>,
    /// Each region's own block, once something has asked for its base.
    region_blocks: BTreeMap<RegionId, AllocId>,
    /// Which rules the trace keeps: the only ones noted.
    tracing: Trace,
    /// Rule firings waiting for the machine to drain into `--trace`.
    notes: Vec<(Rule, Span, String)>,
}

/// Notes a rule firing, if the trace keeps the rule. The sentence is built
/// only then (wolf-interp#476).
macro_rules! note {
    ($prov:expr, $rule:expr, $span:expr, $($text:tt)+) => {{
        let rule = $rule;
        if $prov.tracing.keeps(rule) {
            #[cfg(test)]
            super::quiet_trace::wrote();
            let detail = format!($($text)+);
            $prov.notes.push((rule, $span, detail));
        }
    }};
}

impl Provenance {
    #[must_use]
    pub fn new() -> Provenance {
        Provenance::default()
    }

    /// Trace lines produced since the last drain.
    pub fn take_notes(&mut self) -> Vec<(Rule, Span, String)> {
        std::mem::take(&mut self.notes)
    }

    pub fn set_tracing(&mut self, trace: Trace) {
        self.tracing = trace;
    }

    /// How much this machine is holding: allocations, tags, and entries of the
    /// dead-region set. For the rows about long runs.
    #[cfg(test)]
    fn held(&self) -> [usize; 3] {
        [self.allocs.len(), self.tags.len(), self.region_dead.len()]
    }

    /// Queues an allocation for the next [`Provenance::prune`]. Consecutive
    /// duplicates (the common shape: one place retagged and released per
    /// call) collapse at the push; the prune sorts and dedups the rest.
    fn mark_dirty(&mut self, alloc: AllocId) {
        if self.dirty.last() != Some(&alloc) {
            self.dirty.push(alloc);
        }
    }

    #[must_use]
    pub fn alloc(&self, id: AllocId) -> Option<&Alloc> {
        self.allocs.get(id)
    }

    #[must_use]
    pub fn tag(&self, id: TagId) -> Option<&Tag> {
        self.tags.get(id)
    }

    /// Host allocations that were never freed at program exit — the C-side
    /// half of `ad995d98`'s leak assertion. Leaks are *defined and safe*
    /// (`[mem.ub.defined]`), so this is a report, never a fault.
    #[must_use]
    pub fn live_host_allocs(&self) -> Vec<AllocId> {
        self.allocs
            .iter()
            .filter(|a| a.live && a.origin == Origin::HostC)
            .map(|a| a.id)
            .collect()
    }

    // -- creation ----------------------------------------------------------

    fn new_alloc(
        &mut self,
        size: usize,
        origin: Origin,
        owner: Option<RegionId>,
        label: String,
        span: Span,
        root_perm: Perm,
    ) -> AllocId {
        let id = self.allocs.next_number();
        // Its bytes, the address one past them, and one that is nobody's.
        let more = (size as i128 + 1) / Provenance::STRIDE;
        if more > 0 {
            let before = self.wide.last().map_or(0, |(_, strides)| *strides);
            self.wide.push((id, before + more));
        }
        let root = self.tags.next_number();
        self.tags.push(Tag {
            id: root,
            alloc: id,
            parent: None,
            perms: match origin {
                Origin::HostC | Origin::Region => Vec::new(),
                Origin::Place => vec![root_perm; size],
            },
            protected: false,
            label: format!("{label}#root"),
            span,
        });
        self.allocs.push(Alloc {
            id,
            size,
            bytes: vec![0; size],
            init: vec![false; size],
            live: true,
            origin,
            owner,
            root,
            tags: vec![root],
            exposed: Vec::new(),
            borrows: (origin != Origin::Place).then(|| Box::new(Borrows::new(root))),
            label,
            span,
        });
        id
    }

    /// A host C allocation (`c.malloc`). Modelled, not linked: see
    /// `docs/approximation-contract.md` §8.
    ///
    /// The root tag is **exposed** on creation, because `[mem.prov.expose]`
    /// says "wildcard pointers from FFI behave as exposed" and a malloc result
    /// is exactly that — the wolf side receives a pointer the C library also
    /// holds.
    pub fn host_alloc(&mut self, size: usize, span: Span) -> RawPtr {
        let id = self.new_alloc(
            size,
            Origin::HostC,
            None,
            format!("c.malloc({size})"),
            span,
            Perm::Active,
        );
        let root = self.allocs[id].root;
        self.allocs[id].exposed.push(root);
        note!(
            self,
            Rule::BoundaryFfi,
            span,
            "alloc#{id}: {size} byte(s) from the C heap, in no region; root tag#{root} exposed"
        );
        RawPtr {
            alloc: Some(id),
            offset: 0,
            prov: Prov::Tag(root),
            elem: 1,
            signed: false,
            kind: Pointee::Other,
            strukt: None,
        }
    }

    /// `r as *T`: the base of region `region`'s own block, made and zeroed at
    /// the first cast and the same at every later one.
    ///
    /// The region owns it, so the region's end is §7/P4 for it, a freeze is
    /// §7/P2 for a write, and `borrow r from` its base discharges the door.
    /// `frozen` says that the region froze before anything asked. What the
    /// region's values hold is not in it: `docs/approximation-contract.md`
    /// §7.9.
    pub fn region_block(&mut self, region: RegionId, frozen: bool, span: Span) -> RawPtr {
        let id = match self.region_blocks.get(&region) {
            Some(id) => *id,
            None => {
                let id = self.new_alloc(
                    REGION_BLOCK_SIZE,
                    Origin::Region,
                    Some(region),
                    format!("region #{region}'s block"),
                    span,
                    Perm::Active,
                );
                let block = &mut self.allocs[id];
                block.init.fill(true);
                if frozen && let Some(borrows) = &mut block.borrows {
                    borrows.freeze();
                }
                self.region_blocks.insert(region, id);
                note!(
                    self,
                    Rule::UnsafeRaw,
                    span,
                    "alloc#{id}: region #{region}'s own block, {REGION_BLOCK_SIZE} zeroed bytes"
                );
                id
            }
        };
        RawPtr {
            alloc: Some(id),
            offset: 0,
            prov: Prov::Tag(self.allocs[id].root),
            elem: 1,
            signed: false,
            kind: Pointee::Other,
            strukt: None,
        }
    }

    /// `c.free`. Disables the whole tag tree, exactly as a region free does
    /// (`[mem.prov.region]`) — a later access through any tag of it is §7/P1,
    /// and a later access through a *wildcard* is §7/L2.
    ///
    /// Returns `false` when the pointer does not name a live host allocation
    /// (a double free / a free of a non-heap pointer), which the caller turns
    /// into UB.
    pub fn host_free(&mut self, ptr: RawPtr, span: Span) -> bool {
        let Some(id) = ptr.alloc else { return false };
        let Some(alloc) = self.allocs.get(id) else {
            return false;
        };
        if !alloc.live || alloc.origin != Origin::HostC || ptr.offset != 0 {
            return false;
        }
        let alloc = &mut self.allocs[id];
        alloc.live = false;
        if let Some(borrows) = &mut alloc.borrows {
            borrows.end();
        }
        note!(
            self,
            Rule::ProvRegion,
            span,
            "alloc#{id} freed: every tag in its tree is Disabled"
        );
        true
    }

    /// The storage behind a Tier-0 place, created on first use.
    ///
    /// Size 1: `[mem.model.place]` makes the place the unit (paths are already
    /// field-granular), so one location per place is the faithful granularity —
    /// and it keeps the tree over safe-tier places cheap enough to run on every
    /// access of every corpus program.
    fn place_alloc(&mut self, key: &str, owner: Option<RegionId>, span: Span) -> (AllocId, TagId) {
        let _ = &owner;
        if let Some(found) = self.places.get(key) {
            return *found;
        }
        let id = self.new_alloc(
            PLACE_SIZE,
            Origin::Place,
            owner,
            format!("place `{key}`"),
            span,
            Perm::Active,
        );
        // §7/L1 is "read of uninitialized or moved-from memory **via raw
        // pointers**". A Tier-0 place's initialization is [`super::value::Slot`]'s
        // business, and reading a moved-from one is `trap(use-after-move)`
        // (`[mem.tier0.move.2]`) — a *defined* execution, not a UB row. So a
        // place allocation is born initialized and L1 never speaks about it.
        self.allocs[id].init.fill(true);
        let root = self.allocs[id].root;
        let entry = (id, root);
        self.places.insert(key.to_owned(), entry);
        entry
    }

    /// Binds a place key to an existing `(allocation, tag)` — how a callee's
    /// parameter comes to name the child tag its caller minted.
    pub fn bind_place(&mut self, key: &str, alloc: AllocId, tag: TagId) {
        if let Some((was, _)) = self.places.insert(key.to_owned(), (alloc, tag)) {
            // The displaced binding's tag may be unreachable now.
            self.mark_dirty(was);
        }
    }

    /// Binds a place key and returns what it was bound to, for a scoped swap.
    pub fn rebind_place(
        &mut self,
        key: &str,
        alloc: AllocId,
        tag: TagId,
    ) -> Option<(AllocId, TagId)> {
        let was = self.places.insert(key.to_owned(), (alloc, tag));
        if let Some((displaced, _)) = was {
            self.mark_dirty(displaced);
        }
        was
    }

    /// Restores a binding taken by [`Provenance::rebind_place`].
    pub fn restore_place(&mut self, key: &str, previous: Option<(AllocId, TagId)>) {
        let was = match previous {
            Some(entry) => self.places.insert(key.to_owned(), entry),
            None => self.places.remove(key),
        };
        if let Some((displaced, _)) = was {
            // The displaced binding's tag may be unreachable now.
            self.mark_dirty(displaced);
        }
    }

    /// The tag a place's reads and writes currently go through, if it has one.
    #[must_use]
    pub fn place(&self, key: &str) -> Option<(AllocId, TagId)> {
        self.places.get(key).copied()
    }

    /// One Tier-0 place access.
    ///
    /// A place no borrow ever named has no tag tree and no obligations: this
    /// returns `Ok` without allocating, which is what keeps the machine's cost
    /// proportional to the borrows a program creates rather than to its reads.
    ///
    /// # Errors
    ///
    /// The `[mem.ub]` row the access violates.
    pub fn access_place(
        &mut self,
        key: &str,
        kind: AccessKind,
        span: Span,
    ) -> Result<(), UbFinding> {
        let Some((alloc, tag)) = self.places.get(key).copied() else {
            return Ok(());
        };
        let ptr = RawPtr {
            alloc: Some(alloc),
            offset: 0,
            prov: Prov::Tag(tag),
            elem: 1,
            signed: false,
            kind: Pointee::Other,
            strukt: None,
        };
        self.access(ptr, 1, kind, span)
    }

    /// Drops tags nothing can reach any more.
    ///
    /// The sprint permits exactly this and no more: "no tag GC beyond
    /// correctness (dead-tag pruning only if tests need it)". The tests need
    /// it — without it a loop that passes one place a thousand times leaves a
    /// thousand dead siblings for every later access to walk, and the tree walk
    /// is per-access. A tag is prunable when it is not a root, not protected,
    /// has no children, is not bound to any place, and is not exposed: nothing
    /// can ever observe it again, so removing it changes no verdict.
    ///
    /// A place's tags are then forgotten, and its allocation too once only an
    /// unnamed root is left: nothing outside the place table ever holds their
    /// numbers. The tags of a C allocation or a region's block
    /// stay: a pointer value may carry one, and
    /// what happens to the allocation meanwhile still decides what that
    /// pointer may do. They cost an access nothing ([`super::borrows`]).
    pub fn prune(&mut self) {
        if self.dirty.is_empty() {
            return;
        }
        let bound: Vec<TagId> = self.places.values().map(|(_, tag)| *tag).collect();
        let mut dirty = std::mem::take(&mut self.dirty);
        dirty.sort_unstable();
        dirty.dedup();
        for index in dirty.drain(..) {
            let Some(alloc) = self.allocs.get(index) else {
                continue;
            };
            // A C allocation or a region's block stays, whatever names it.
            if alloc.borrows.is_some() {
                continue;
            }
            let root = alloc.root;
            let keep = self.in_use(index, &bound);
            for tag in std::mem::replace(&mut self.allocs[index].tags, keep) {
                if !self.allocs[index].tags.contains(&tag) {
                    self.tags.remove(tag);
                }
            }
            if self.allocs[index].tags == [root] && !bound.contains(&root) {
                self.tags.remove(root);
                self.allocs.remove(index);
            }
        }
        // Hand the emptied buffer back so the hot path keeps its capacity.
        self.dirty = dirty;
    }

    /// The tags on an allocation's list that something on record still uses:
    /// a place, a call, the exposed set, or a tag below that is itself used.
    fn in_use(&self, index: AllocId, bound: &[TagId]) -> Vec<TagId> {
        let alloc = &self.allocs[index];
        // A tag is made after its parent, so one pass from the newest down
        // has seen every child before it asks about the parent.
        let mut parents = BTreeSet::new();
        let mut used: Vec<TagId> = alloc
            .tags
            .iter()
            .rev()
            .copied()
            .filter(|tag| {
                let entry = &self.tags[*tag];
                let used = *tag == alloc.root
                    || entry.protected
                    || parents.contains(tag)
                    || bound.contains(tag)
                    || alloc.exposed.contains(tag);
                if used {
                    parents.extend(entry.parent);
                }
                used
            })
            .collect();
        used.reverse();
        used
    }

    /// Forgets every place of `task`'s frame `frame` and deeper: a frame's
    /// locals dying takes their tags with them.
    ///
    /// Keys are `t<task>:<frame>:<path>` (`Machine::place_key`). Until 0.1.2
    /// this parsed the pre-task `<frame>:<path>` shape and so retained
    /// *everything*: a callee's parameter binding survived its call, and the
    /// next call reusing that frame index and parameter name resolved its
    /// accesses through the stale (possibly Disabled) tag — the false
    /// `ub(mem.ub)` pair of issue #7 (wolf-std F-0013).
    pub fn drop_frame(&mut self, task: usize, frame: usize) {
        let prefix = format!("t{task}:");
        let dirty = &mut self.dirty;
        self.places.retain(|key, entry| {
            let keep = key
                .strip_prefix(&prefix)
                .and_then(|rest| {
                    // The separator is ASCII, so its byte index is also a
                    // UTF-8 boundary. Keep the search in this hot predicate.
                    let end = rest.as_bytes().iter().position(|&byte| byte == b':')?;
                    rest.get(..end)?.parse::<usize>().ok()
                })
                .is_none_or(|f| f < frame);
            if !keep && dirty.last() != Some(&entry.0) {
                // The dying binding's tag may be unreachable now.
                dirty.push(entry.0);
            }
            keep
        });
    }

    // -- retagging (`[mem.prov.tag]`) --------------------------------------

    /// Mints a child tag under `parent` (`[mem.prov.tag]`: "New tags are
    /// children of the tag they derive from").
    pub fn retag(
        &mut self,
        alloc: AllocId,
        parent: TagId,
        kind: RetagKind,
        protected: bool,
        label: &str,
        span: Span,
    ) -> TagId {
        let id = self.tags.next_number();
        let of = &mut self.allocs[alloc];
        let perms = if let Some(borrows) = &mut of.borrows {
            borrows.borrow(id, parent, kind.perm(), protected, of.size);
            Vec::new()
        } else {
            of.tags.push(id);
            vec![kind.perm(); of.size]
        };
        self.tags.push(Tag {
            id,
            alloc,
            parent: Some(parent),
            perms,
            protected,
            label: label.to_owned(),
            span,
        });
        if self.allocs[alloc].borrows.is_none() {
            self.mark_dirty(alloc);
        }
        note!(
            self,
            Rule::ProvTag,
            span,
            "retag {label}: tag#{id} is a child of tag#{parent} in alloc#{alloc}, {}{}",
            kind.perm(),
            if protected {
                " and PROTECTED for the call's extent"
            } else {
                ""
            }
        );
        id
    }

    /// Retags a Tier-0 place for a call, and returns the child.
    ///
    /// `[mem.prov.tag]`'s retag points include "`mut`/`read` parameter entry
    /// (parameter entry is protector-equivalent: the tag is protected for the
    /// whole call)".
    pub fn retag_place(
        &mut self,
        key: &str,
        kind: RetagKind,
        protected: bool,
        span: Span,
    ) -> (AllocId, TagId) {
        // A place's storage is **stack**, never region data:
        // `[mem.model.machine]` puts an allocation's owner at "a region (or
        // *stack* for locals)", and a local is the second. Giving it a region
        // owner would make §7/P4 fire on ordinary safe-tier reads after a
        // region free, which is a spurious fault in the one direction the
        // approximation contract forbids.
        let (alloc, parent) = self.place_alloc(key, None, span);
        let child = self.retag(alloc, parent, kind, protected, &format!("`{key}`"), span);
        (alloc, child)
    }

    /// Ends a protection extent.
    pub fn unprotect(&mut self, tag: TagId, span: Span) {
        if let Some(entry) = self.tags.get_mut(tag) {
            if !entry.protected {
                return;
            }
            entry.protected = false;
            let label = entry.label.clone();
            let alloc = entry.alloc;
            if let Some(borrows) = &mut self.allocs[alloc].borrows {
                borrows.unprotect(tag);
            } else {
                // No longer protected: the next prune must revisit its tree.
                self.mark_dirty(alloc);
            }
            note!(
                self,
                Rule::ProvTag,
                span,
                "protector on tag#{tag} ({label}) released: the call's extent ended"
            );
        }
    }

    // -- exposure (`[mem.prov.expose]`) ------------------------------------

    /// ptr→int: the tag becomes exposed.
    pub fn expose(&mut self, ptr: RawPtr, span: Span) {
        let (Some(alloc), Prov::Tag(tag)) = (ptr.alloc, ptr.prov) else {
            return;
        };
        if let Some(entry) = self.allocs.get_mut(alloc)
            && !entry.exposed.contains(&tag)
        {
            entry.exposed.push(tag);
            note!(
                self,
                Rule::ProvExpose,
                span,
                "ptr→int exposes tag#{tag} of alloc#{alloc}"
            );
        }
    }

    /// Is this tag exposed?
    #[must_use]
    pub fn is_exposed(&self, alloc: AllocId, tag: TagId) -> bool {
        self.allocs
            .get(alloc)
            .is_some_and(|a| a.exposed.contains(&tag))
    }

    // -- region composition (`[mem.prov.region]`) --------------------------

    /// "Freeing a region **Disables every tag tree** of every allocation it
    /// owns."
    pub fn region_freed(&mut self, regions: &[RegionId], span: Span) {
        for region in regions {
            self.region_dead.insert(*region);
        }
        // `live` is about the *allocation*: whether `c.free` released it. A
        // region's death Disables the tags that reach it and makes further
        // access §7/P4, but the block itself is still allocated — which is why
        // the host-leak report is a report about `free`, not about scopes.
        let mut hit = Vec::new();
        for alloc in self.allocs.iter() {
            if alloc.owner.is_some_and(|owner| regions.contains(&owner)) {
                hit.push((alloc.id, alloc.tags.clone()));
            }
        }
        for (id, tags) in hit {
            if let Some(borrows) = &mut self.allocs[id].borrows {
                borrows.end();
            }
            for tag in tags {
                for perm in &mut self.tags[tag].perms {
                    *perm = Perm::Disabled;
                }
            }
            note!(
                self,
                Rule::ProvRegion,
                span,
                "alloc#{id}'s owning region was freed: its whole tag tree is Disabled"
            );
        }
    }

    /// "`freeze` transitions all its tags to Frozen."
    pub fn region_frozen(&mut self, regions: &[RegionId], span: Span) {
        let mut hit = Vec::new();
        for alloc in self.allocs.iter() {
            if alloc.owner.is_some_and(|owner| regions.contains(&owner)) {
                hit.push((alloc.id, alloc.tags.clone()));
            }
        }
        for (id, tags) in hit {
            if let Some(borrows) = &mut self.allocs[id].borrows {
                borrows.freeze();
            }
            for tag in tags {
                for perm in &mut self.tags[tag].perms {
                    if *perm != Perm::Disabled {
                        *perm = Perm::Frozen;
                    }
                }
            }
            note!(
                self,
                Rule::ProvRegion,
                span,
                "alloc#{id}'s owning region froze: every tag in its tree is Frozen"
            );
        }
    }

    // -- `assume noalias` (`[mem.unsafe.raw.2]`) ---------------------------

    /// Asserts that the pointed-to ranges do not overlap.
    ///
    /// # Errors
    ///
    /// §7/P5 when two of them do: "A false assertion is UB — the only
    /// *assertion-created* UB in the language."
    pub fn assume_noalias(&mut self, ptrs: &[RawPtr], span: Span) -> Result<(), UbFinding> {
        let ranges: Vec<(Option<AllocId>, i128, i128)> = ptrs
            .iter()
            .map(|p| (p.alloc, p.offset, p.offset + p.elem as i128))
            .collect();
        for (i, a) in ranges.iter().enumerate() {
            for b in ranges.iter().skip(i + 1) {
                let Some(alloc) = a.0 else { continue };
                if a.0 == b.0 && a.1 < b.2 && b.1 < a.2 {
                    return Err(UbFinding {
                        row: UbRow::P5,
                        span,
                        tag_span: self.allocs.get(alloc).map(|a| a.span),
                        message: format!(
                            "`assume noalias` asserts these ranges are disjoint, and \
                             alloc#{alloc}[{}..{}) overlaps alloc#{alloc}[{}..{}) — the assertion \
                             is false",
                            a.1, a.2, b.1, b.2
                        ),
                        tree: self.tree(alloc),
                    });
                }
            }
        }
        self.assumptions.push(Assumption { ranges, span });
        note!(
            self,
            Rule::AssumeNoalias,
            span,
            "{} range(s) asserted disjoint; Tier-3 code may treat them as `noalias`",
            ptrs.len()
        );
        Ok(())
    }

    /// Assertions currently in force, for the trace and for tests.
    #[must_use]
    pub fn assumptions(&self) -> &[Assumption] {
        &self.assumptions
    }

    // -- the access check --------------------------------------------------

    /// Is `node` `access`'s tag or one of its ancestors?
    ///
    /// `[mem.prov.state]`: "child" = access through this tag **or a
    /// descendant". So the access is a child access for `node` exactly when the
    /// accessing tag lies in `node`'s subtree.
    fn is_child_access(&self, node: TagId, through: TagId) -> bool {
        let mut at = Some(through);
        let mut guard = 0usize;
        while let Some(current) = at {
            if current == node {
                return true;
            }
            guard += 1;
            if guard > self.tags.len() {
                return false;
            }
            at = self.tags.get(current).and_then(|tag| tag.parent);
        }
        false
    }

    /// One access through one tag, against the whole tree. Returns the
    /// transitions to apply, or the row it violates.
    // The Ok arm is a list of (tag, offset, permission) transitions consumed
    // immediately by the two access paths; naming the triple would add a type
    // for one line of destructuring.
    #[allow(clippy::type_complexity)]
    fn plan(
        &self,
        alloc: AllocId,
        through: TagId,
        lo: usize,
        hi: usize,
        kind: AccessKind,
        span: Span,
    ) -> Result<Vec<(TagId, usize, Perm)>, UbFinding> {
        let mut plan = Vec::new();
        for node in self.allocs[alloc].tags.iter().copied() {
            let child = self.is_child_access(node, through);
            let tag = &self.tags[node];
            for off in lo..hi {
                let current = tag.perms[off];
                let next = match (current, child, kind) {
                    // -- child accesses -------------------------------------
                    // A child *read* leaves Reserved alone; activation happens
                    // at the first child *write* — the repaired `[mem.prov.state]`
                    // row (8b04edf; the original activated on reads by
                    // transcription error, closing the two-phase window early).
                    (Perm::Reserved, true, AccessKind::Read) => None,
                    (Perm::Reserved, true, AccessKind::Write) => Some(Perm::Active),
                    (Perm::Active, true, _) => None,
                    (Perm::Frozen, true, AccessKind::Read) => None,
                    (Perm::Frozen, true, AccessKind::Write) => {
                        return Err(self.refused(Refused::Frozen, node, off, kind, span));
                    }
                    (Perm::Disabled, true, _) => {
                        return Err(self.refused(Refused::Disabled, node, off, kind, span));
                    }
                    // -- foreign accesses -----------------------------------
                    // The TB fix for SB's "reference created but never used"
                    // spurious UB: a foreign read leaves Reserved alone.
                    (Perm::Reserved, false, AccessKind::Read) => None,
                    (Perm::Active, false, AccessKind::Read) => Some(Perm::Frozen),
                    (Perm::Frozen | Perm::Disabled, false, AccessKind::Read) => None,
                    (Perm::Disabled, false, AccessKind::Write) => None,
                    (Perm::Reserved | Perm::Active | Perm::Frozen, false, AccessKind::Write) => {
                        if tag.protected {
                            return Err(self.refused(Refused::Protected, node, off, kind, span));
                        }
                        Some(Perm::Disabled)
                    }
                };
                if let Some(next) = next {
                    plan.push((node, off, next));
                }
            }
        }
        Ok(plan)
    }

    /// One access through one tag, checked and done, or the row it violates.
    /// A refused access changes nothing.
    fn admit(
        &mut self,
        alloc: AllocId,
        through: TagId,
        bytes: std::ops::Range<usize>,
        kind: AccessKind,
        span: Span,
    ) -> Result<(), UbFinding> {
        let Some(borrows) = &mut self.allocs[alloc].borrows else {
            let plan = self.plan(alloc, through, bytes.start, bytes.end, kind, span)?;
            self.commit(plan);
            return Ok(());
        };
        let number = borrows.number(through);
        if let Some((tag, off, why)) = borrows.refusal(number, bytes.clone(), kind) {
            let tag = borrows.tag(tag);
            return Err(self.refused(why, tag, off, kind, span));
        }
        borrows.record(number, bytes, kind);
        Ok(())
    }

    /// The finding for a tag that refuses an access at one byte.
    fn refused(
        &self,
        why: Refused,
        tag: TagId,
        off: usize,
        kind: AccessKind,
        span: Span,
    ) -> UbFinding {
        let Tag { alloc, label, .. } = &self.tags[tag];
        let (row, message) = match why {
            Refused::Frozen => (
                UbRow::P2,
                format!(
                    "write through tag#{tag} ({label}), which is Frozen at alloc#{alloc}[{off}] — \
                     a `read`-mode borrow is immutable for its whole extent"
                ),
            ),
            Refused::Disabled => (
                UbRow::P1,
                format!(
                    "{kind} through tag#{tag} ({label}), which is Disabled at \
                     alloc#{alloc}[{off}]"
                ),
            ),
            Refused::Protected => (
                UbRow::P1,
                format!(
                    "foreign write at alloc#{alloc}[{off}] while tag#{tag} ({label}) is \
                     PROTECTED for a call's extent — the protector makes the \
                     invalidation UB at the write rather than at a later use"
                ),
            ),
        };
        self.finding(row, span, tag, message)
    }

    fn finding(&self, row: UbRow, span: Span, tag: TagId, message: String) -> UbFinding {
        UbFinding {
            row,
            span,
            tag_span: self.tags.get(tag).map(|t| t.span),
            message,
            tree: self.tree_about(self.tags[tag].alloc, Some(tag)),
        }
    }

    /// One memory access, provenance-checked end to end.
    ///
    /// The order of the checks is itself a decision, recorded in
    /// `docs/approximation-contract.md` §7.1: bounds (P3) before ownership
    /// (P4) before the tag tree (P1/P2) before initialization (L1), with the
    /// wildcard branch (L2) taken when the pointer carries no tag. Each row is
    /// the *most specific* thing true about the access, and each licenses a
    /// different optimization, so collapsing them would lose the D2 pairing.
    ///
    /// # Errors
    ///
    /// The `[mem.ub]` row the access violates.
    pub fn access(
        &mut self,
        ptr: RawPtr,
        len: usize,
        kind: AccessKind,
        span: Span,
    ) -> Result<(), UbFinding> {
        let Some(alloc) = ptr.alloc else {
            return Err(UbFinding {
                row: UbRow::L2,
                span,
                tag_span: None,
                message: if ptr.offset == 0 {
                    format!("{kind} through a null raw pointer")
                } else {
                    format!(
                        "{kind} through {ptr}, an address no allocation owns: foreign \
                         memory, which a hosted target does not define ([mem.prov.device])"
                    )
                },
                tree: Vec::new(),
            });
        };
        let Some(entry) = self.allocs.get(alloc) else {
            if self.allocs.is_spent(alloc) {
                return Err(self.dead_place(ptr, alloc, len, kind, span));
            }
            return Err(UbFinding {
                row: UbRow::L2,
                span,
                tag_span: None,
                message: format!("{kind} through a raw pointer into no allocation"),
                tree: Vec::new(),
            });
        };
        let size = entry.size;
        let owner = entry.owner;
        let live = entry.live;
        let exposed = entry.exposed.clone();

        // §7/P3 — outside the allocation.
        let through = match ptr.prov {
            Prov::Tag(tag) => Some(tag),
            Prov::Wildcard => None,
        };
        if ptr.offset < 0 || ptr.offset + (len as i128) > size as i128 {
            return Err(UbFinding {
                row: UbRow::P3,
                span,
                tag_span: Some(self.allocs[alloc].span),
                message: format!(
                    "{kind} of {len} byte(s) at alloc#{alloc}[{}], which holds {size}",
                    ptr.offset
                ),
                tree: self.tree_about(alloc, through),
            });
        }
        let lo = ptr.offset as usize;
        let hi = lo + len;

        // §7/P4 — the owning region died. Checked before the tag tree because
        // `[mem.prov.region]` Disables the tree *as a consequence* of the free,
        // and P4's licensed optimization (O3b/O4, per-region alias domains) is
        // the more specific fact.
        if let Some(owner) = owner
            && self.region_dead.contains(owner)
        {
            return Err(UbFinding {
                row: UbRow::P4,
                span,
                tag_span: Some(self.allocs[alloc].span),
                message: format!(
                    "{kind} at alloc#{alloc}[{lo}], whose owning region #{owner} was freed \
                     wholesale"
                ),
                tree: self.tree_about(alloc, through),
            });
        }

        match ptr.prov {
            Prov::Tag(tag) => {
                self.admit(alloc, tag, lo..hi, kind, span)?;
            }
            Prov::Wildcard => {
                // §7/L2 — a wildcard into a dead allocation has no exposed tag
                // that could keep it defined, and the row that names it is the
                // dangling-raw-pointer one, not the tag one.
                if !live {
                    return Err(UbFinding {
                        row: UbRow::L2,
                        span,
                        tag_span: Some(self.allocs[alloc].span),
                        message: format!(
                            "{kind} through an exposed pointer into alloc#{alloc}, which was freed"
                        ),
                        tree: self.tree_about(alloc, through),
                    });
                }
                // `[mem.prov.expose]`: "resolved angelically among exposed tags
                // (a defined execution is chosen if one exists)". Try each.
                let mut first: Option<UbFinding> = None;
                let mut chosen = None;
                for candidate in exposed {
                    match self.admit(alloc, candidate, lo..hi, kind, span) {
                        Ok(()) => {
                            chosen = Some(candidate);
                            break;
                        }
                        Err(finding) => {
                            if first.is_none() {
                                first = Some(finding);
                            }
                        }
                    }
                }
                match chosen {
                    Some(candidate) => {
                        note!(
                            self,
                            Rule::ProvExpose,
                            span,
                            "wildcard {kind} at alloc#{alloc}[{lo}] resolved angelically to \
                                 exposed tag#{candidate}"
                        );
                    }
                    None => {
                        return Err(first.unwrap_or_else(|| UbFinding {
                            row: UbRow::P1,
                            span,
                            tag_span: Some(self.allocs[alloc].span),
                            message: format!(
                                "{kind} at alloc#{alloc}[{lo}] through a wildcard, and the \
                                 allocation has no exposed tag for it to resolve to"
                            ),
                            tree: self.tree_about(alloc, through),
                        }));
                    }
                }
            }
        }

        // §7/L1 — a read of memory nothing wrote.
        if kind == AccessKind::Read
            && let Some(off) = (lo..hi).find(|off| !self.allocs[alloc].init[*off])
        {
            return Err(UbFinding {
                row: UbRow::L1,
                span,
                tag_span: Some(self.allocs[alloc].span),
                message: format!("read of alloc#{alloc}[{off}], which nothing has written"),
                tree: self.tree_about(alloc, through),
            });
        }
        if kind == AccessKind::Write {
            for off in lo..hi {
                self.allocs[alloc].init[off] = true;
            }
        }
        note!(
            self,
            Rule::ProvState,
            span,
            "{kind} alloc#{alloc}[{lo}..{hi}) through {} — tree consistent",
            ptr.prov
        );
        Ok(())
    }

    /// An access through an address some integer named, landing on a place
    /// that is gone. It was never defined: a place is one byte wide and its
    /// tags are never exposed, so the answer is the one the place gave while
    /// it lived, without its tree.
    fn dead_place(
        &self,
        ptr: RawPtr,
        alloc: AllocId,
        len: usize,
        kind: AccessKind,
        span: Span,
    ) -> UbFinding {
        let outside = ptr.offset < 0 || ptr.offset + (len as i128) > PLACE_SIZE as i128;
        UbFinding {
            row: if outside { UbRow::P3 } else { UbRow::P1 },
            span,
            tag_span: None,
            message: if outside {
                format!(
                    "{kind} of {len} byte(s) at alloc#{alloc}[{}], which holds {PLACE_SIZE}",
                    ptr.offset
                )
            } else {
                format!(
                    "{kind} at alloc#{alloc}[{}] through a wildcard, and the allocation has no \
                     exposed tag for it to resolve to",
                    ptr.offset
                )
            },
            tree: Vec::new(),
        }
    }

    fn commit(&mut self, plan: Vec<(TagId, usize, Perm)>) {
        for (tag, off, perm) in plan {
            self.tags[tag].perms[off] = perm;
        }
    }

    /// Renders the borrow tree of one allocation — the third element of the
    /// sprint's "two spans plus tree" report.
    #[must_use]
    pub fn tree(&self, alloc: AllocId) -> Vec<String> {
        self.tree_about(alloc, None)
    }

    /// [`Provenance::tree`], for a finding about an access through `tag`, or
    /// about the tag that refused it. A C allocation or a region's block may
    /// have had any number of borrows, so of more than [`SHOWN`] tags only
    /// that one, those above it and the root are printed.
    fn tree_about(&self, alloc: AllocId, tag: Option<TagId>) -> Vec<String> {
        let Some(entry) = self.allocs.get(alloc) else {
            return Vec::new();
        };
        let mut out = vec![format!(
            "alloc#{alloc} `{}` {} byte(s), {}{}",
            entry.label,
            entry.size,
            if entry.live { "live" } else { "FREED" },
            match entry.owner {
                Some(owner) => format!(", owned by region #{owner}"),
                None => String::new(),
            }
        )];
        match &entry.borrows {
            Some(borrows) if borrows.len() > SHOWN => {
                let about = tag.map_or(0, |tag| borrows.number(tag));
                let mut shown: Vec<u32> = borrows.path(about).take(SHOWN - 1).collect();
                shown.push(0);
                shown.reverse();
                for (depth, number) in shown.iter().enumerate() {
                    self.render_line(borrows.tag(*number), depth + 1, &mut out);
                }
                out.push(format!("  {} more not shown", borrows.len() - shown.len()));
            }
            _ => self.render(entry.root, 1, &mut out),
        }
        out
    }

    /// The states of a tag, byte by byte.
    fn states(&self, tag: TagId) -> Vec<Perm> {
        let entry = &self.tags[tag];
        let alloc = &self.allocs[entry.alloc];
        match &alloc.borrows {
            None => entry.perms.clone(),
            Some(borrows) => {
                let number = borrows.number(tag);
                (0..alloc.size)
                    .map(|off| borrows.state(number, off))
                    .collect()
            }
        }
    }

    fn render(&self, tag: TagId, depth: usize, out: &mut Vec<String>) {
        let Some(entry) = self.tags.get(tag) else {
            return;
        };
        self.render_line(tag, depth, out);
        let alloc = &self.allocs[entry.alloc];
        let children: Vec<TagId> = match &alloc.borrows {
            Some(borrows) => borrows
                .children(borrows.number(tag))
                .map(|child| borrows.tag(child))
                .collect(),
            None => alloc
                .tags
                .iter()
                .copied()
                .filter(|child| self.tags[*child].parent == Some(tag))
                .collect(),
        };
        for child in children {
            self.render(child, depth + 1, out);
        }
    }

    fn render_line(&self, tag: TagId, depth: usize, out: &mut Vec<String>) {
        let entry = &self.tags[tag];
        let perms: Vec<String> = self.states(tag).iter().map(ToString::to_string).collect();
        let squashed = if perms.iter().all(|p| *p == perms[0]) {
            perms[0].clone()
        } else {
            perms.join("|")
        };
        out.push(format!(
            "{}tag#{} {} {}{}{}",
            "  ".repeat(depth),
            entry.id,
            entry.label,
            squashed,
            if entry.protected { " PROTECTED" } else { "" },
            if self.is_exposed(entry.alloc, entry.id) {
                " exposed"
            } else {
                ""
            }
        ));
    }

    // -- the address space (`[mem.prov.expose]`) ---------------------------

    /// The unit of the modelled address space: every base is a multiple.
    ///
    /// A reference interpreter has no addresses to report, and the protocol
    /// says so: `[proto.cmp.defined-divergence]` lists "unspecified layout
    /// observations (Tier-3 address inspection)" among the things that are
    /// **never** divergences. So this is a deterministic implementation-
    /// specified layout, and its only job is to make `ptr as int as *T`
    /// round-trip. An allocation takes as many strides as hold it, the
    /// address one past its end and one more ([`Provenance::wide`]), so none
    /// reaches the next and the address between them is nobody's.
    pub const STRIDE: i128 = 0x1_0000;

    /// The strides that the wide allocations before `alloc` take beyond one
    /// each.
    fn widened(&self, alloc: AllocId) -> i128 {
        let before = self.wide.partition_point(|(wide, _)| *wide < alloc);
        before.checked_sub(1).map_or(0, |last| self.wide[last].1)
    }

    /// The integer a ptr→int cast yields.
    #[must_use]
    pub fn address_of(&self, ptr: RawPtr) -> i128 {
        match ptr.alloc {
            None => ptr.offset,
            Some(alloc) => {
                (alloc as i128 + 1 + self.widened(alloc)) * Provenance::STRIDE + ptr.offset
            }
        }
    }

    /// The allocation an int→ptr cast lands in, if any.
    #[must_use]
    pub fn resolve_address(&self, address: i128) -> Option<(AllocId, i128)> {
        if address <= 0 {
            return None;
        }
        let stride = address / Provenance::STRIDE - 1;
        // The last wide allocation that starts at or before this stride. The
        // address is in it, or in one of the narrow ones after it.
        let start = |at: usize| {
            let before = at.checked_sub(1).map_or(0, |before| self.wide[before].1);
            self.wide[at].0 as i128 + before
        };
        let mut low = 0;
        let mut high = self.wide.len();
        while low < high {
            let middle = low.midpoint(high);
            if start(middle) <= stride {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let alloc = match low.checked_sub(1) {
            None => stride,
            Some(last) => (self.wide[last].0 as i128).max(stride - self.wide[last].1),
        };
        let alloc = usize::try_from(alloc).ok()?;
        let offset = address - (alloc as i128 + 1 + self.widened(alloc)) * Provenance::STRIDE;
        // Off the end of every allocation is still "no allocation", which is
        // what makes §7/L2 reachable from a stale integer.
        let size = match self.allocs.get(alloc) {
            Some(entry) => entry.size,
            // Only places are ever forgotten.
            None if self.allocs.is_spent(alloc) => PLACE_SIZE,
            None => return None,
        } as i128;
        if offset > size {
            return None;
        }
        Some((alloc, offset))
    }

    // -- byte-level storage -------------------------------------------------

    /// Reads `len` little-endian bytes, sign-extending a signed pointee. The
    /// caller has already run [`Provenance::access`].
    #[must_use]
    pub fn load(&self, ptr: RawPtr, len: usize) -> i128 {
        let Some(alloc) = ptr.alloc.and_then(|id| self.allocs.get(id)) else {
            return 0;
        };
        let lo = ptr.offset.max(0) as usize;
        let mut value: i128 = 0;
        for (i, off) in (lo..lo + len).enumerate() {
            let byte = alloc.bytes.get(off).copied().unwrap_or(0);
            value |= i128::from(byte) << (8 * i);
        }
        let bits = 8 * len;
        if ptr.signed && bits < 128 && (value >> (bits - 1)) & 1 == 1 {
            value -= 1i128 << bits;
        }
        value
    }

    /// Marks a range initialized without writing it — `calloc`'s zeroing, which
    /// §7/L1 has to see or it would report a read of memory `calloc` did write.
    pub fn init_range(&mut self, ptr: RawPtr, len: usize) {
        let Some(alloc) = ptr.alloc.and_then(|id| self.allocs.get_mut(id)) else {
            return;
        };
        let lo = ptr.offset.max(0) as usize;
        for off in lo..(lo + len).min(alloc.init.len()) {
            alloc.init[off] = true;
        }
    }

    /// Writes `len` little-endian bytes. The caller has already run
    /// [`Provenance::access`].
    pub fn store(&mut self, ptr: RawPtr, len: usize, value: i128) {
        let Some(alloc) = ptr.alloc.and_then(|id| self.allocs.get_mut(id)) else {
            return;
        };
        let lo = ptr.offset.max(0) as usize;
        for (i, off) in (lo..lo + len).enumerate() {
            if let Some(byte) = alloc.bytes.get_mut(off) {
                // Masked to one byte the line above; the truncation is the point.
                #[allow(clippy::cast_possible_truncation)]
                {
                    *byte = ((value >> (8 * i)) & 0xff) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Span {
        Span::new(0, 1)
    }

    /// An allocation that region `owner` owns, its root exposed as C's are. No
    /// size but a block's own can come from a program ([`REGION_BLOCK_SIZE`]).
    fn region_alloc(prov: &mut Provenance, size: usize, owner: RegionId) -> RawPtr {
        let label = format!("region({size})");
        let id = prov.new_alloc(
            size,
            Origin::Region,
            Some(owner),
            label,
            span(),
            Perm::Active,
        );
        let root = prov.allocs[id].root;
        prov.allocs[id].exposed.push(root);
        RawPtr {
            alloc: Some(id),
            offset: 0,
            prov: Prov::Tag(root),
            elem: 1,
            signed: false,
            kind: Pointee::Other,
            strukt: None,
        }
    }

    /// A four-byte allocation of region 0 whose bytes are already written, so a
    /// test about the *tag tree* is not also a test about §7/L1.
    fn machine() -> (Provenance, RawPtr) {
        let mut prov = Provenance::new();
        let ptr = region_alloc(&mut prov, 4, 0);
        prov.init_range(ptr, 4);
        prov.take_notes();
        (prov, ptr)
    }

    fn states(prov: &Provenance, tag: TagId) -> Vec<Perm> {
        prov.states(tag)
    }

    fn perm(prov: &Provenance, tag: TagId) -> Perm {
        states(prov, tag)[0]
    }

    fn child(prov: &mut Provenance, parent: TagId, kind: RetagKind, protected: bool) -> RawPtr {
        let alloc = prov.tag(parent).expect("a tag").alloc;
        let tag = prov.retag(alloc, parent, kind, protected, "test", span());
        RawPtr {
            alloc: Some(alloc),
            offset: 0,
            prov: Prov::Tag(tag),
            elem: 1,
            signed: false,
            kind: Pointee::Other,
            strukt: None,
        }
    }

    #[test]
    fn drop_frame_forgets_the_tasks_frame_and_deeper_and_nothing_else() {
        // Issue #7 (wolf-std F-0013): a callee's parameter binding must die
        // with its frame. Keys are `t<task>:<frame>:<path>`; the 0.1.1
        // parser read the pre-task `<frame>:<path>` shape and retained
        // *everything*, so the next call reusing the frame index and
        // parameter name resolved its accesses through the stale — possibly
        // Disabled — tag, which is both filed false-`ub(mem.ub)` shapes.
        let mut prov = Provenance::new();
        let (alloc, tag) = prov.retag_place("t0:1:xs", RetagKind::Mutable, false, span());
        prov.bind_place("t0:2:xs", alloc, tag);
        prov.bind_place("t0:3:tmp", alloc, tag);
        prov.bind_place("t1:2:xs", alloc, tag);
        prov.drop_frame(0, 2);
        assert!(
            prov.place("t0:2:xs").is_none(),
            "the callee binding dies with its frame"
        );
        assert!(
            prov.place("t0:3:tmp").is_none(),
            "deeper frames of the same task die too"
        );
        assert!(
            prov.place("t0:1:xs").is_some(),
            "the caller's own place survives"
        );
        assert!(
            prov.place("t1:2:xs").is_some(),
            "another task's frames are not this task's to drop"
        );
    }

    #[test]
    fn drop_frame_keeps_exact_task_and_frame_key_rules() {
        let kept = [
            "t1:9:caller",
            "t10:10:different_task_prefix",
            "t2:11:different_task",
            "t1:10",
            "t1::empty_frame",
            "t1:é:non_decimal_frame",
            "t1:999999999999999999999999999999999999:overflowing_frame",
        ];
        let removed = [
            "t1:10:current",
            "t1:11:nested",
            "t1:010:path:with:colons",
            "t1:+10:résumé",
        ];
        let mut prov = Provenance::new();
        let (alloc, tag) = prov.retag_place(kept[0], RetagKind::Mutable, false, span());
        for key in kept.into_iter().chain(removed) {
            prov.bind_place(key, alloc, tag);
        }
        prov.drop_frame(1, 10);
        for key in kept {
            assert!(prov.place(key).is_some(), "must keep {key}");
        }
        for key in removed {
            assert!(prov.place(key).is_none(), "must remove {key}");
        }
    }

    #[test]
    fn the_transition_table_is_the_one_the_clause_prints() {
        // `[mem.prov.state]`, row by row. This is the spec-extracted table made
        // executable; a change here is a spec change.
        for (state, kind, child_access, expected) in [
            // The repaired Reserved row (8b04edf): a child read leaves the
            // two-phase window open; only the first child write activates.
            (Perm::Reserved, AccessKind::Read, true, Ok(Perm::Reserved)),
            (Perm::Reserved, AccessKind::Write, true, Ok(Perm::Active)),
            (Perm::Reserved, AccessKind::Read, false, Ok(Perm::Reserved)),
            (Perm::Reserved, AccessKind::Write, false, Ok(Perm::Disabled)),
            (Perm::Active, AccessKind::Read, true, Ok(Perm::Active)),
            (Perm::Active, AccessKind::Write, true, Ok(Perm::Active)),
            (Perm::Active, AccessKind::Read, false, Ok(Perm::Frozen)),
            (Perm::Active, AccessKind::Write, false, Ok(Perm::Disabled)),
            (Perm::Frozen, AccessKind::Read, true, Ok(Perm::Frozen)),
            (Perm::Frozen, AccessKind::Write, true, Err(UbRow::P2)),
            (Perm::Frozen, AccessKind::Read, false, Ok(Perm::Frozen)),
            (Perm::Frozen, AccessKind::Write, false, Ok(Perm::Disabled)),
            (Perm::Disabled, AccessKind::Read, true, Err(UbRow::P1)),
            (Perm::Disabled, AccessKind::Write, true, Err(UbRow::P1)),
            (Perm::Disabled, AccessKind::Read, false, Ok(Perm::Disabled)),
            (Perm::Disabled, AccessKind::Write, false, Ok(Perm::Disabled)),
        ] {
            // The node under test is a child of the root, brought to its state
            // by accesses; the access goes through it (child) or through a
            // *sibling* (foreign). Neither the root nor a fresh sibling
            // refuses anything here.
            let (mut prov, root) = machine();
            let Prov::Tag(root_tag) = root.prov else {
                unreachable!()
            };
            let under = child(&mut prov, root_tag, RetagKind::Mutable, false);
            let Prov::Tag(under_tag) = under.prov else {
                unreachable!()
            };
            let before = match state {
                Perm::Reserved => vec![],
                Perm::Active => vec![(under, AccessKind::Write)],
                Perm::Frozen => vec![(under, AccessKind::Write), (root, AccessKind::Read)],
                Perm::Disabled => vec![(root, AccessKind::Write)],
            };
            for (ptr, how) in before {
                prov.access(ptr, 1, how, span()).expect("defined");
            }
            assert_eq!(perm(&prov, under_tag), state, "the state is reached");
            let through = if child_access {
                under
            } else {
                child(&mut prov, root_tag, RetagKind::Mutable, false)
            };
            let result = prov.access(through, 1, kind, span());
            match (expected, result) {
                (Ok(want), Ok(())) => assert_eq!(
                    perm(&prov, under_tag),
                    want,
                    "{state:?} {kind} child={child_access}"
                ),
                (Err(row), Err(finding)) => {
                    assert_eq!(finding.row, row, "{state:?} {kind} child={child_access}")
                }
                (want, got) => {
                    panic!("{state:?} {kind} child={child_access}: wanted {want:?}, got {got:?}")
                }
            }
        }
    }

    #[test]
    fn a_foreign_read_leaves_reserved_alone_which_is_the_tree_borrows_fix() {
        // reports/01's −54% false-rejection number, encoded: Stacked Borrows
        // pops a reference on a foreign read even when it was "created but never
        // used"; `[mem.prov.state]` says Reserved is unaffected, so the later
        // child write still activates rather than faulting.
        let (mut prov, root) = machine();
        let Prov::Tag(root_tag) = root.prov else {
            unreachable!()
        };
        let borrow = child(&mut prov, root_tag, RetagKind::Mutable, false);
        let Prov::Tag(borrow_tag) = borrow.prov else {
            unreachable!()
        };
        assert_eq!(perm(&prov, borrow_tag), Perm::Reserved);

        prov.access(root, 1, AccessKind::Read, span())
            .expect("a foreign read of a Reserved tag is defined");
        assert_eq!(
            perm(&prov, borrow_tag),
            Perm::Reserved,
            "the reborrow survived the parent's read"
        );
        prov.access(borrow, 1, AccessKind::Write, span())
            .expect("and the reborrow is still usable");
        assert_eq!(perm(&prov, borrow_tag), Perm::Active);
    }

    #[test]
    fn a_protector_turns_the_foreign_write_into_ub_at_the_write() {
        // The D3 `mut`-noalias call-extent fact. Without the protector the same
        // write merely Disables the tag, and the UB arrives later (or never).
        let (mut prov, root) = machine();
        let Prov::Tag(root_tag) = root.prov else {
            unreachable!()
        };
        let unprotected = child(&mut prov, root_tag, RetagKind::Shared, false);
        let Prov::Tag(unprotected_tag) = unprotected.prov else {
            unreachable!()
        };
        prov.access(root, 1, AccessKind::Write, span())
            .expect("a foreign write past an unprotected tag is defined");
        assert_eq!(perm(&prov, unprotected_tag), Perm::Disabled);

        let (mut prov, root) = machine();
        let Prov::Tag(root_tag) = root.prov else {
            unreachable!()
        };
        let protected = child(&mut prov, root_tag, RetagKind::Shared, true);
        let Prov::Tag(protected_tag) = protected.prov else {
            unreachable!()
        };
        let finding = prov
            .access(root, 1, AccessKind::Write, span())
            .expect_err("a protected tag escalates it");
        assert_eq!(finding.row, UbRow::P1);
        assert!(finding.message.contains("PROTECTED"), "{}", finding.message);
        // And the escalation is *only* for the extent.
        prov.unprotect(protected_tag, span());
        prov.access(root, 1, AccessKind::Write, span())
            .expect("the extent ended");
        assert_eq!(perm(&prov, protected_tag), Perm::Disabled);
    }

    #[test]
    fn a_wildcard_resolves_angelically_among_the_exposed_tags() {
        // `[mem.prov.expose]`: "a defined execution is chosen if one exists".
        // The exposed set holds a Disabled tag *and* a usable one; a machine
        // that picked the first candidate would report UB, and the clause says
        // it must not.
        let (mut prov, root) = machine();
        let Prov::Tag(root_tag) = root.prov else {
            unreachable!()
        };
        let dead = child(&mut prov, root_tag, RetagKind::Mutable, false);
        let Prov::Tag(dead_tag) = dead.prov else {
            unreachable!()
        };
        prov.access(root, 1, AccessKind::Write, span())
            .expect("the root may write");
        assert_eq!(perm(&prov, dead_tag), Perm::Disabled);
        // Expose the dead one *first*, so order cannot be what saves it.
        prov.allocs[0].exposed.insert(0, dead_tag);
        prov.allocs[0].init.fill(true);

        let wildcard = RawPtr {
            prov: Prov::Wildcard,
            ..root
        };
        prov.access(wildcard, 1, AccessKind::Read, span())
            .expect("the root is exposed and keeps the execution defined");

        // With no candidate left, the same access has no defined execution.
        let (mut prov, root) = machine();
        prov.allocs[0].exposed.clear();
        prov.allocs[0].init.fill(true);
        let wildcard = RawPtr {
            prov: Prov::Wildcard,
            ..root
        };
        assert!(prov.access(wildcard, 1, AccessKind::Read, span()).is_err());
    }

    #[test]
    fn region_composition_disables_and_freezes_whole_trees() {
        // `[mem.prov.region]`, both halves.
        let mut prov = Provenance::new();
        let ptr = region_alloc(&mut prov, 2, 7);
        let Prov::Tag(root) = ptr.prov else {
            unreachable!()
        };
        prov.region_frozen(&[7], span());
        assert_eq!(perm(&prov, root), Perm::Frozen);
        let write = prov
            .access(ptr, 1, AccessKind::Write, span())
            .expect_err("frozen data is writable from nowhere");
        assert_eq!(write.row, UbRow::P2);

        let mut prov = Provenance::new();
        let ptr = region_alloc(&mut prov, 2, 7);
        let Prov::Tag(root) = ptr.prov else {
            unreachable!()
        };
        prov.region_freed(&[7], span());
        assert_eq!(perm(&prov, root), Perm::Disabled);
        let read = prov
            .access(ptr, 1, AccessKind::Read, span())
            .expect_err("the region died and took the allocation with it");
        // P4, not P1: the *region* is the fact, and it licenses a different
        // optimization (O3b/O4 rather than O1).
        assert_eq!(read.row, UbRow::P4);
    }

    #[test]
    fn out_of_bounds_and_uninitialized_are_their_own_rows() {
        let (mut prov, ptr) = machine();
        let past = RawPtr { offset: 3, ..ptr };
        assert_eq!(
            prov.access(past, 4, AccessKind::Write, span())
                .expect_err("4 bytes at offset 3 of a 4-byte allocation")
                .row,
            UbRow::P3
        );
        // A *fresh* allocation is uninitialized; `machine()` writes its bytes,
        // so L1 needs one that has not been through it.
        let mut fresh = Provenance::new();
        let untouched = fresh.host_alloc(4, span());
        assert_eq!(
            fresh
                .access(untouched, 1, AccessKind::Read, span())
                .expect_err("malloc'd storage is uninitialized")
                .row,
            UbRow::L1
        );
        prov.access(ptr, 1, AccessKind::Write, span())
            .expect("writing it is fine");
        prov.access(ptr, 1, AccessKind::Read, span())
            .expect("and then reading it is too");
    }

    #[test]
    fn a_false_noalias_assertion_is_ub_where_it_is_written() {
        let (mut prov, ptr) = machine();
        let same = ptr;
        let finding = prov
            .assume_noalias(&[ptr, same], span())
            .expect_err("the same range is not disjoint from itself");
        assert_eq!(finding.row, UbRow::P5);

        let apart = RawPtr { offset: 2, ..ptr };
        prov.assume_noalias(&[ptr, apart], span())
            .expect("`[0,1)` and `[2,3)` are disjoint");
        assert_eq!(prov.assumptions().len(), 1);
    }

    #[test]
    fn the_address_space_round_trips_and_stops_at_the_allocation() {
        let mut prov = Provenance::new();
        let a = prov.host_alloc(8, span());
        let b = prov.host_alloc(8, span());
        assert_ne!(prov.address_of(a), prov.address_of(b));
        assert_eq!(prov.resolve_address(prov.address_of(a)), Some((0, 0)));
        let inside = RawPtr { offset: 5, ..a };
        assert_eq!(prov.resolve_address(prov.address_of(inside)), Some((0, 5)));
        // Past the end of the allocation is no allocation at all, which is what
        // keeps §7/L2 reachable from a stale integer.
        let past = RawPtr { offset: 99, ..a };
        assert_eq!(prov.resolve_address(prov.address_of(past)), None);
        assert_eq!(prov.resolve_address(0), None);
        assert_eq!(prov.resolve_address(-1), None);
    }

    #[test]
    fn allocations_of_any_size_have_addresses_of_their_own() {
        // wolf-interp#497, at the sizes where a stride fills up.
        let sizes = [
            8, 65_535, 65_536, 1, 65_537, 131_071, 131_072, 0, 200_000, 200_000, 3,
        ];
        let mut prov = Provenance::new();
        let blocks: Vec<RawPtr> = sizes
            .iter()
            .map(|size| prov.host_alloc(*size, span()))
            .collect();
        let mut reached = 0;
        for (number, (ptr, size)) in blocks.iter().zip(sizes).enumerate() {
            let base = prov.address_of(*ptr);
            assert_eq!(base % Provenance::STRIDE, 0);
            assert!(base > reached, "#{number} starts at {base}, inside another");
            for offset in [0, size / 2, size.saturating_sub(1), size] {
                let offset = offset as i128;
                assert_eq!(
                    prov.resolve_address(base + offset),
                    Some((number, offset)),
                    "#{number} of {size} at {offset}"
                );
            }
            reached = base + size as i128;
            let after = prov.resolve_address(reached + 1);
            assert_eq!(after, None, "past #{number} of {size}");
        }
    }

    #[test]
    fn an_address_no_allocation_owns_keeps_its_word() {
        // wolf-interp#184: `N as *T` widens by N's sign into a 64-bit word.
        assert_eq!(address_word(-1), (1i128 << 64) - 1);
        assert_eq!(address_word(4_294_967_295), 4_294_967_295);
        assert_eq!(address_word(0), 0);
        let (prov, _) = machine();
        let foreign = RawPtr::foreign(0xb8000, 2, false, Pointee::Width);
        assert!(!foreign.is_null());
        assert_eq!(prov.address_of(foreign), 0xb8000);
        assert_eq!(foreign.to_string(), "*addr 0xb8000");
        assert!(RawPtr::null().is_null());
        assert_eq!(prov.address_of(RawPtr::null()), 0);
        // Arithmetic on it moves the address, as on any pointer.
        assert_eq!(prov.address_of(foreign.offset_by(3)), 0xb8000 + 6);
    }

    #[test]
    fn the_tree_dump_shows_the_shape_and_the_states() {
        let (mut prov, root) = machine();
        let Prov::Tag(root_tag) = root.prov else {
            unreachable!()
        };
        let borrow = child(&mut prov, root_tag, RetagKind::Shared, true);
        let Prov::Tag(borrow_tag) = borrow.prov else {
            unreachable!()
        };
        let _ = borrow_tag;
        let tree = prov.tree(0);
        assert!(tree[0].contains("4 byte(s), live"), "{tree:?}");
        assert!(tree[1].contains("Active"), "{tree:?}");
        assert!(tree[1].contains("exposed"), "{tree:?}");
        assert!(tree[2].contains("Frozen"), "{tree:?}");
        assert!(tree[2].contains("PROTECTED"), "{tree:?}");
        // Depth is indentation, so the parent/child relation is readable.
        assert!(tree[2].starts_with("    "), "{tree:?}");
    }

    #[test]
    fn pruning_keeps_everything_that_can_still_be_observed() {
        let mut prov = Provenance::new();
        let (alloc, bound) = prov.retag_place("0:x", RetagKind::Mutable, false, span());
        prov.bind_place("0:x", alloc, bound);
        let root = prov.allocs[alloc].root;
        let protected = prov.retag(alloc, root, RetagKind::Shared, true, "test", span());
        let dead = prov.retag(alloc, root, RetagKind::Mutable, false, "test", span());
        assert_eq!(prov.allocs[alloc].tags.len(), 4);

        prov.prune();
        let kept = prov.allocs[alloc].tags.clone();
        assert!(kept.contains(&root), "the root is never pruned");
        assert!(kept.contains(&protected), "a protector is live");
        assert!(kept.contains(&bound), "a bound place is live");
        assert!(!kept.contains(&dead), "nothing can reach this one again");

        // Releasing the protector makes it prunable in turn — the release
        // alone re-dirties the allocation, no new tag needed (`ec4b9c45`, #41).
        prov.unprotect(protected, span());
        prov.prune();
        assert!(!prov.allocs[alloc].tags.contains(&protected));

        // A binding's death re-dirties too: unbind the placed tag, and the
        // next prune drops it and the allocation nothing names any more.
        prov.restore_place("0:x", None);
        prov.prune();
        assert!(prov.alloc(alloc).is_none());
    }

    /// One call that lends a caller's local and one of its own, as the
    /// evaluator makes it: the numbers of the callee's own allocation and tag.
    fn call(prov: &mut Provenance) -> (AllocId, TagId) {
        let (alloc, lent) = prov.retag_place("t0:0:xs", RetagKind::Mutable, true, span());
        prov.bind_place("t0:1:xs", alloc, lent);
        let own = prov.retag_place("t0:1:tmp", RetagKind::Shared, true, span());
        prov.bind_place("t0:2:n", own.0, own.1);
        prov.unprotect(own.1, span());
        prov.unprotect(lent, span());
        prov.drop_frame(0, 1);
        prov.prune();
        prov.take_notes();
        own
    }

    #[test]
    fn a_long_run_holds_only_what_can_still_be_reached() {
        // wolf-interp#458: ten thousand calls, and one local alive.
        let mut prov = Provenance::new();
        for _ in 0..10_000 {
            call(&mut prov);
        }
        let [allocs, tags, _] = prov.held();
        assert!(allocs <= 8, "{allocs} allocations held for one live local");
        assert!(tags <= 16, "{tags} tags held for one live local");
        assert!(prov.place("t0:0:xs").is_some());
    }

    #[test]
    fn numbers_keep_counting_whatever_was_freed() {
        // A number names one allocation or tag for the whole run: traces and
        // findings print it.
        let mut prov = Provenance::new();
        let first = call(&mut prov);
        for turn in 1..100 {
            let own = call(&mut prov);
            // Each call mints one allocation (its root) and two borrows.
            assert_eq!(own, (first.0 + turn, first.1 + 3 * turn));
        }
    }

    #[test]
    fn no_regions_end_or_freeze_reaches_a_block_of_cs() {
        let mut prov = Provenance::new();
        let ptr = prov.host_alloc(4, span());
        assert_eq!(prov.alloc(0).expect("an alloc").owner, None);
        prov.region_frozen(&[0, 1], span());
        assert_eq!(prov.access(ptr, 4, AccessKind::Write, span()), Ok(()));
        prov.region_freed(&[0, 1], span());
        assert_eq!(prov.access(ptr, 4, AccessKind::Read, span()), Ok(()));
        assert!(prov.host_free(ptr, span()));
        let found = prov
            .access(ptr, 1, AccessKind::Read, span())
            .expect_err("C freed it");
        assert_eq!(found.row, UbRow::P1);
    }

    #[test]
    fn a_raw_pointers_tag_outlives_every_prune() {
        // A tag a pointer value carries is reachable, although no place names
        // it.
        let (mut prov, root) = machine();
        let Prov::Tag(root_tag) = root.prov else {
            unreachable!()
        };
        let borrow = child(&mut prov, root_tag, RetagKind::Mutable, false);
        for _ in 0..100 {
            call(&mut prov);
        }
        assert_eq!(prov.access(borrow, 1, AccessKind::Read, span()), Ok(()));
        // Nor does freeing its owner forget which allocation it was.
        prov.region_freed(&[0], span());
        let found = prov
            .access(borrow, 1, AccessKind::Read, span())
            .expect_err("its region is gone");
        assert_eq!(found.row, UbRow::P4);
    }

    /// `[mem.prov.state]` written out for four bytes: every access visits
    /// every tag there is. Whatever way the machine keeps its states, this is
    /// what it has to answer.
    struct Table {
        parent: Vec<Option<TagId>>,
        perms: Vec<[Perm; 4]>,
        protected: BTreeSet<TagId>,
    }

    /// Why an access is refused, by which tag, at which byte.
    type Refusal = (Perm, bool, TagId, usize);

    impl Table {
        fn new() -> Table {
            Table {
                parent: vec![None],
                perms: vec![[Perm::Active; 4]],
                protected: BTreeSet::new(),
            }
        }

        fn borrow(&mut self, parent: TagId, kind: RetagKind, protected: bool) {
            if protected {
                self.protected.insert(self.perms.len());
            }
            self.parent.push(Some(parent));
            self.perms.push([kind.perm(); 4]);
        }

        fn access(
            &mut self,
            through: TagId,
            bytes: std::ops::Range<usize>,
            kind: AccessKind,
        ) -> Result<(), Refusal> {
            let above: BTreeSet<TagId> =
                std::iter::successors(Some(through), |tag| self.parent[*tag]).collect();
            let mut after = self.perms.clone();
            for (tag, perms) in after.iter_mut().enumerate() {
                for off in bytes.clone() {
                    perms[off] = match (perms[off], above.contains(&tag), kind) {
                        (Perm::Reserved, true, AccessKind::Write) => Perm::Active,
                        (Perm::Frozen, true, AccessKind::Write) => {
                            return Err((Perm::Frozen, false, tag, off));
                        }
                        (Perm::Disabled, true, _) => {
                            return Err((Perm::Disabled, false, tag, off));
                        }
                        (Perm::Active, false, AccessKind::Read) => Perm::Frozen,
                        (state, false, AccessKind::Write) => {
                            if state != Perm::Disabled && self.protected.contains(&tag) {
                                return Err((state, true, tag, off));
                            }
                            Perm::Disabled
                        }
                        (state, _, _) => state,
                    };
                }
            }
            self.perms = after;
            Ok(())
        }
    }

    /// Whether a finding says what the table says.
    fn agree(found: &Result<(), UbFinding>, told: &Result<(), Refusal>, kind: AccessKind) -> bool {
        match (found, told) {
            (Ok(()), Ok(())) => true,
            (Err(finding), Err((_, true, tag, off))) => {
                finding.row == UbRow::P1
                    && finding.message.starts_with(&format!(
                        "foreign write at alloc#0[{off}] while tag#{tag} ("
                    ))
            }
            (Err(finding), Err((state, false, tag, off))) => {
                let row = match state {
                    Perm::Frozen => UbRow::P2,
                    _ => UbRow::P1,
                };
                let start = format!("{kind} through tag#{tag} (");
                let rest = format!("which is {state} at alloc#0[{off}]");
                finding.row == row
                    && finding.message.starts_with(&start)
                    && finding.message.contains(&rest)
            }
            _ => false,
        }
    }

    /// Random borrows, accesses of one to three bytes, exposures and protected
    /// tags. Every other run has a region's block, which freezes and ends with
    /// its region; the rest have a block of C's. `deep` makes chains of borrows,
    /// not bushes.
    fn answers_as_the_table_says(mut seed: u64, deep: bool) {
        let mut below = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed >> 33).expect("31 bits") % n
        };
        let borrows = if deep { 20 } else { 14 };
        let mut refused = 0;
        for run in 0..300 {
            let regions = run % 2 == 0;
            let (mut prov, root) = if regions {
                machine()
            } else {
                let mut prov = Provenance::new();
                let ptr = prov.host_alloc(4, span());
                prov.init_range(ptr, 4);
                (prov, ptr)
            };
            let mut table = Table::new();
            let mut pointers = vec![root];
            let (mut protected, mut exposed) = (Vec::new(), vec![0]);
            let freeze_at = 100 + below(300);
            for step in 0..300 {
                let last = pointers.len() - 1;
                let nth = if deep && below(4) > 0 {
                    last - below(3_usize.min(last + 1))
                } else {
                    below(last + 1)
                };
                let mut ptr = pointers[nth];
                if regions && step == freeze_at {
                    prov.region_frozen(&[0], span());
                    for state in table.perms.iter_mut().flatten() {
                        if *state != Perm::Disabled {
                            *state = Perm::Frozen;
                        }
                    }
                }
                let what = below(40);
                if what < borrows {
                    let kind = if below(if deep { 8 } else { 2 }) == 1 {
                        RetagKind::Shared
                    } else {
                        RetagKind::Mutable
                    };
                    let guard = below(30) == 0;
                    if guard {
                        protected.push(pointers.len());
                    }
                    pointers.push(child(&mut prov, nth, kind, guard));
                    table.borrow(nth, kind, guard);
                } else if what == 20 && !protected.is_empty() {
                    let tag = protected.swap_remove(below(protected.len()));
                    prov.unprotect(tag, span());
                    table.protected.remove(&tag);
                } else if what == 21 && below(4) == 0 {
                    prov.expose(ptr, span());
                    if !exposed.contains(&nth) {
                        exposed.push(nth);
                    }
                } else {
                    let lo = below(4);
                    let bytes = lo..4_usize.min(lo + 1 + below(3));
                    let kind = [AccessKind::Read, AccessKind::Write][below(2)];
                    ptr.offset = lo as i128;
                    let told = if what == 22 {
                        ptr.prov = Prov::Wildcard;
                        let mut first = None;
                        let chosen = exposed.iter().any(|tag| {
                            match table.access(*tag, bytes.clone(), kind) {
                                Ok(()) => true,
                                Err(refusal) => {
                                    first.get_or_insert(refusal);
                                    false
                                }
                            }
                        });
                        if chosen {
                            Ok(())
                        } else {
                            Err(first.expect("the root is exposed"))
                        }
                    } else {
                        table.access(nth, bytes.clone(), kind)
                    };
                    let found = prov.access(ptr, bytes.len(), kind, span());
                    assert!(
                        agree(&found, &told, kind),
                        "run {run}, step {step}: {found:?}, and the table says {told:?}"
                    );
                    refused += usize::from(told.is_err());
                    if step % 10 == 0 {
                        for (tag, told) in table.perms.iter().enumerate() {
                            assert_eq!(
                                states(&prov, tag),
                                *told,
                                "run {run}, step {step}, tag {tag}"
                            );
                        }
                    }
                    if what != 22 {
                        assert_eq!(
                            states(&prov, nth),
                            table.perms[nth],
                            "run {run}, step {step}"
                        );
                    }
                }
                prov.prune();
            }
            // Every tag there is dies with the allocation. One made later is
            // new, and the root refuses for it.
            if regions {
                prov.region_freed(&[0], span());
            } else {
                assert!(prov.host_free(root, span()));
            }
            let late = child(&mut prov, 0, RetagKind::Mutable, false);
            assert_eq!(perm(&prov, 0), Perm::Disabled);
            assert_eq!(perm(&prov, pointers.len()), Perm::Reserved);
            let told = Err((Perm::Disabled, false, 0, 0));
            let found = prov.access(late, 1, AccessKind::Read, span());
            if regions {
                assert_eq!(found.expect_err("its region ended").row, UbRow::P4);
            } else {
                assert!(agree(&found, &told, AccessKind::Read), "{found:?}");
            }
        }
        assert!(refused > 10_000, "{refused} accesses refused");
    }

    #[test]
    fn a_borrow_answers_as_the_table_says() {
        // wolf-interp#462, wolf-interp#480.
        answers_as_the_table_says(0x9e37_79b9_7f4a_7c15, false);
        answers_as_the_table_says(0x1234_5678_8765_4321, true);
    }

    #[test]
    fn a_borrow_holds_nothing_for_each_byte() {
        // wolf-interp#480: a hundred borrows of 64 KiB held a hundred times
        // 64 KiB of states.
        let size = 64 << 10;
        let mut prov = Provenance::new();
        let ptr = prov.host_alloc(size, span());
        for _ in 0..100 {
            let borrow = child(&mut prov, 0, RetagKind::Mutable, false);
            assert_eq!(prov.access(borrow, 1, AccessKind::Write, span()), Ok(()));
        }
        assert_eq!(prov.access(ptr, 1, AccessKind::Write, span()), Ok(()));
        let held: usize = (0..=100)
            .filter_map(|tag| prov.tag(tag))
            .map(|tag| tag.perms.len())
            .sum();
        assert!(
            held <= size,
            "{held} states held for an allocation of {size}"
        );
    }

    #[test]
    fn a_long_chain_prints_a_short_tree() {
        // wolf-interp#480: the refusing tag, those above it and the root. All
        // of a long chain is a page of spaces a line.
        let (mut prov, root) = machine();
        let mut last = 0;
        for _ in 0..1000 {
            let borrow = child(&mut prov, last, RetagKind::Mutable, false);
            let Prov::Tag(tag) = borrow.prov else {
                unreachable!()
            };
            last = tag;
        }
        assert_eq!(prov.access(root, 1, AccessKind::Write, span()), Ok(()));
        let ptr = RawPtr {
            prov: Prov::Tag(last),
            ..root
        };
        let tree = prov
            .access(ptr, 1, AccessKind::Read, span())
            .expect_err("the root wrote past the chain")
            .tree;
        assert!(tree.len() <= 40, "{} lines", tree.len());
        assert!(tree[1].trim_start().starts_with("tag#0 "), "{tree:?}");
        assert!(
            tree.iter()
                .any(|line| line.trim_start().starts_with("tag#1 ")),
            "{tree:?}"
        );
    }

    #[test]
    fn a_protected_or_named_place_is_held_through_other_calls() {
        let mut prov = Provenance::new();
        let (alloc, lent) = prov.retag_place("t0:0:held", RetagKind::Mutable, true, span());
        let (bound, tag) = prov.retag_place("t0:0:named", RetagKind::Mutable, false, span());
        prov.bind_place("t0:0:alias", bound, tag);
        prov.restore_place("t0:0:held", None);
        prov.restore_place("t0:0:named", None);
        for _ in 0..100 {
            call(&mut prov);
        }
        assert!(prov.tag(lent).is_some_and(|tag| tag.protected));
        assert!(prov.alloc(alloc).is_some());
        assert_eq!(prov.place("t0:0:alias"), Some((bound, tag)));
        assert_eq!(
            prov.access_place("t0:0:alias", AccessKind::Read, span()),
            Ok(())
        );
    }

    #[test]
    fn the_dead_region_set_does_not_grow_with_every_region() {
        // wolf-interp#459: one region an event, each freed before the next.
        let mut prov = Provenance::new();
        for region in 1..=10_000 {
            prov.region_freed(&[region], span());
            prov.take_notes();
        }
        let [_, _, dead] = prov.held();
        assert!(dead <= 8, "{dead} entries for one run of dead regions");
    }

    #[test]
    fn prune_revisits_only_what_changed() {
        // wolf-interp#41: prune ran over EVERY allocation the program had
        // ever made, on every call return — per-iteration cost grew linearly
        // with program age (129 CAVP vectors: 27s as four programs, 132s as
        // one). The fix keys prune on a dirty set; an allocation nothing
        // touched since the last prune is not revisited.
        let mut prov = Provenance::new();
        for i in 0..100 {
            let key = format!("0:aged{i}");
            let _ = prov.retag_place(&key, RetagKind::Mutable, false, span());
            prov.restore_place(&key, None);
        }
        prov.prune();
        assert!(prov.dirty.is_empty(), "a prune consumes the dirty set");

        // New work dirties exactly its own allocation.
        let (alloc, _) = prov.retag_place("0:fresh", RetagKind::Mutable, false, span());
        assert_eq!(
            prov.dirty,
            vec![alloc],
            "one retag dirties one allocation, not the program's whole history"
        );
        prov.prune();
        assert!(prov.dirty.is_empty());
    }

    #[test]
    fn a_place_never_reports_uninitialized_or_region_freed() {
        // The two approximations that keep safe-tier code out of §7 by
        // construction: a place's storage is *stack* (so no region owns it) and
        // its initialization is `Slot`'s business (so L1 never speaks about it).
        let mut prov = Provenance::new();
        let (alloc, _) = prov.retag_place("0:x", RetagKind::Mutable, false, span());
        assert_eq!(prov.alloc(alloc).expect("an alloc").owner, None);
        assert!(prov.alloc(alloc).expect("an alloc").init.iter().all(|i| *i));
        prov.region_freed(&[0], span());
        prov.access_place("0:x", AccessKind::Read, span())
            .expect("freeing every region does not touch a stack place");
    }

    #[test]
    fn a_place_with_no_tag_costs_nothing() {
        // The laziness that keeps the machine affordable: a place no borrow ever
        // named has no allocation at all.
        let mut prov = Provenance::new();
        prov.access_place("0:never-borrowed", AccessKind::Write, span())
            .expect("defined");
        assert_eq!(prov.allocs.len(), 0);
    }

    #[test]
    fn every_row_of_the_enumeration_names_its_licensed_optimization() {
        // `[mem.ub.closed]`, at the unit level; `tests/ub_coverage.rs` is the
        // matrix that also demands a program per row.
        for row in UbRow::ALL {
            assert!(!row.optimization().is_empty(), "{row}");
            assert!(!row.what().is_empty(), "{row}");
        }
        // #201 added L3, wolf-lang#564's misaligned volatile access.
        assert_eq!(UbRow::ALL.len(), 13);
    }
}
