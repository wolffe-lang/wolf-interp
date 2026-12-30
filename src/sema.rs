//! Sema-lite: the static analysis needed to *run* programs, and no more.
//!
//! This is the load-bearing design decision of the interpreter track, decided
//! at `7e138967` and codified here (README §"The sema boundary"):
//!
//! > The interpreter implements **full dynamic semantics but only the static
//! > analysis needed to run programs**. It does *not* implement the type
//! > checker proper, the borrow checker, or the region checker. Every safety
//! > property those enforce statically is enforced dynamically instead.
//!
//! What lives here, therefore, is exactly the module machinery a call needs
//! in order to find its callee:
//!
//! - **directory = module**, every `.lu` file in a directory is one module, and
//!   forward references across sibling files are unrestricted;
//! - `use <name>` binds a sibling module of the *package root* (the entry
//!   file's directory), file-scoped;
//! - `pub` / `pub(pkg)` gate cross-module access — cheap, and refusing to
//!   honour it would make a private call silently succeed, which is worse than
//!   declining to run it;
//! - item signatures are taken at **face value**: nothing here checks a
//!   type.
//!
//! The E03xx module-law family lives here too, since `859df403`. `2db56b73` deliberately
//! deferred it; the first corpus differential (`069d5e0f`) filed DIV-2026-002..005
//! against that posture — this machine claims the `resolve` rung on the phase
//! ladder, and `[proto.record.phase]` makes claiming a rung mean *performing*
//! it. So [`resolve_check`] now enforces the module-graph laws the rung
//! owns: import cycles (E0303, `[mod.cycle]`), duplicate definitions (E0302,
//! `[mod.dup]`), cross-module private access (E0304, `[mod.vis.private]`) and
//! unused imports (E0305, `[mod.use.unused]`). Everything else the checker
//! owns (types, arity, exhaustiveness) still is not here, and using it is
//! still `unsupported`, never a guess.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ast::{
    Arg, BinOp, BindingKind, Block, ElseHandler, Expr, ExprKind, FnDecl, IndexArg, Item, ItemKind,
    ParamMode, PatKind, Pattern, SelectArmKind, Stmt, StmtKind, StrLit, StrPart, StructDef, Type,
    TypeArg, TypeKind, UnOp, Unit,
};
use crate::diag::{Diag, Help, Span};

/// The [`Def::Opaque`] kind of an `extern "c" let` (`[abi.link.extern]`).
pub const LINK_SYMBOL: &str = "link-time symbol";

/// What a name in a module denotes.
#[derive(Debug, Clone)]
pub enum Def {
    /// Shared, so that finding a function costs nothing by its length
    /// (wolf-interp#466). So are the methods and the trait defaults below.
    Fn(Arc<FnDecl>),
    Struct(Box<StructDef>),
    /// An item-level `let`/`var`/`const`, evaluated once at program start.
    Binding(Box<crate::ast::Binding>),
    /// A type alias, an enum, a trait, an impl — recorded so the name resolves,
    /// with no semantics attached at `2db56b73`.
    Opaque(&'static str),
    /// Defined more than once in the same module (file boundaries create
    /// no scopes). Dispatch is ambiguous, so using it is `unsupported`.
    Ambiguous,
}

/// A `use` decl as one file wrote it, with the spans E0303/E0305 report.
#[derive(Debug, Clone)]
pub struct UseRef {
    /// The name the decl binds (alias, list item, or last path segment).
    pub name: String,
    /// The bound name's own ident span — E0305's primary span.
    pub name_span: Span,
    /// The whole decl through its line terminator — E0303's primary span
    /// (the counterparty spans the statement including its newline, observed
    /// through the spec/06 protocol at pin 67c977f).
    pub decl_span: Span,
    /// Selected function: declaring module key and original name, never its alias.
    pub(crate) function: Option<(String, String)>,
    /// The same for a selected item of any kind.
    pub(crate) item: Option<(String, String)>,
}

/// A dotted-path reference as one file wrote it: `alpha.ping`, `vault.secret`.
#[derive(Debug, Clone)]
pub struct PathRef {
    pub head: String,
    /// The second segment, when there is one — the cross-module member E0304
    /// reports, at its own ident span.
    pub tail: Option<(String, Span)>,
}

/// What one source file contributes to the module-law checks. The directory-module rule makes `use`
/// **file-scoped**, so usage is judged per file, not per module.
#[derive(Debug, Clone, Default)]
pub struct FileScope {
    pub file: String,
    pub uses: Vec<UseRef>,
    pub refs: Vec<PathRef>,
    /// Bare capitalized names in **value** position, with their spans
    /// (`[gram.expr.variant]`, wolf-interp#118's first clause).
    ///
    /// Value position is the whole discrimination this clause needs, and the
    /// walk already draws the line: a nullary variant in a `match` arm parses
    /// as `PatKind::Binding`, which `collect_pattern_refs` deliberately does
    /// not walk as a path, so an arm's `Less` never lands here while a tail
    /// expression's `Less` does. `[gram.pat.nullary]` keeps the bare name in
    /// an arm and this check must not reach it.
    pub bare_caps: Vec<(String, Span)>,
    /// Every name this file BINDS — parameters, closure parameters, `let`/`var`
    /// and `match` bindings.
    ///
    /// Over-approximated on purpose: it is per file rather than per scope, so
    /// a name bound anywhere shadows everywhere for this check's purposes.
    /// That errs towards saying nothing, which is the safe direction for a
    /// refusal whose fix-it rewrites the source.
    pub binders: BTreeSet<String>,
    /// #363 (wolf-lang#1085): every bare name an error row might take, met in
    /// an expression — a capitalized one, or one its function spells in a row
    /// — with where it stood. [`undeclared_tag_check`] reads them.
    pub tag_sites: Vec<TagSite>,
    /// The functions those sites sit in, by [`TagSite::func`].
    pub tag_fns: Vec<TagFn>,
    /// Where the walk is, for the sites it records.
    pub tag_ctx: TagCtx,
    /// wolf-interp#398: the head of every dotted value path and type path
    /// this file spells (`geometry` in `geometry.area(1)` and in
    /// `geometry.Sq`), at its own span — what [`use_scope_check`] judges
    /// against this file's own imports.
    pub dotted_heads: Vec<(String, Span)>,
}

/// One function, as [`undeclared_tag_check`] needs it.
#[derive(Debug, Clone, Default)]
pub struct TagFn {
    pub name: String,
    /// The declared result can carry an error row (`-> !T`, `-> T ! {…}`).
    pub fallible: bool,
    /// Every tag the function spells in a row: its signature's, and its body's
    /// annotations' (the compiler's lexical set, `lexical_row_tags`).
    pub row_tags: BTreeSet<String>,
    pub generics: BTreeSet<String>,
}

/// A bare name in an expression that an error row might take.
#[derive(Debug, Clone)]
pub struct TagSite {
    pub name: String,
    pub span: Span,
    /// The operand of `return`, or the function's tail (through a block's,
    /// an `if`'s or a `match` arm's tail): where the function's result row
    /// is the expected one.
    pub raise: bool,
    /// A call argument, an annotated `let`'s initializer, a closure's body: a
    /// row this machine cannot see may take the tag, so it says nothing.
    pub lenient: bool,
    pub func: Option<usize>,
}

/// The walk's position, for the sites ([`FileScope::tag_ctx`]).
#[derive(Debug, Clone, Default)]
pub struct TagCtx {
    /// An enclosing `impl`'s or `trait`'s generic parameters, which its
    /// members' bodies name too.
    pub outer_generics: BTreeSet<String>,
    pub func: Option<usize>,
    /// The expression whose value the function's result row takes.
    pub raise: Option<Span>,
    pub lenient: u32,
}

/// A second definition of a name in one module (file boundaries create no
/// scopes). E0302's primary span is the *second* definition site.
#[derive(Debug, Clone)]
pub struct DupDef {
    pub name: String,
    pub again: Span,
    pub file: String,
}

/// One parsed source file, retained beside the collected definitions.
///
/// The lint pass (wolf-lang `955bb58`, issue #19) needs what [`collect`] drops: item and
/// statement attributes (`#[allow]` — spec/01 §9.3, part of the program),
/// statement shapes, and the file's own bytes for the spans that extend
/// through a statement terminator or point inside a literal.
#[derive(Debug, Clone)]
pub struct SourceUnit {
    pub file: String,
    pub source: String,
    pub unit: Unit,
    /// Loaded through the configured std root. The std tree is exempt from
    /// the shadow lint (W0304) per the wolf-lang `955bb58` triage.
    pub from_std: bool,
}

/// The paths of an `impl Trait for Subject`, as written: subject, then trait.
pub type ImplPaths = (Vec<String>, Vec<String>);

/// One module: a directory's worth of `.lu` files.
#[derive(Debug, Clone, Default)]
pub struct Module {
    pub name: String,
    /// Name → definition, plus whether the definition is visible outside the
    /// module (`pub` or `pub(pkg)`).
    pub items: BTreeMap<String, (Def, bool)>,
    /// Item-level bindings in declaration order, so program start can evaluate
    /// them in the order they were written.
    pub bindings: Vec<String>,
    /// Modules this one `use`s, in declaration order.
    pub uses: Vec<String>,
    /// Per-file `use` decls and references, for [`resolve_check`].
    pub scopes: Vec<FileScope>,
    /// The file each item was defined in, as the loader named it — what lets
    /// an item-walking check attribute its diagnostic to a sibling file
    /// (`[proto.record.diag]`'s file index, wolf-lang#437). Filled by
    /// [`define`] for the first definition of a name; the later checks
    /// (#172's) read it, the older ones still report entry-relative
    /// (wolf-interp#136).
    pub item_files: BTreeMap<String, String>,
    /// Duplicate definitions, in collection order.
    pub dups: Vec<DupDef>,
    /// Headers this module pulled in with `import c "…"`. The importer
    /// is c10's; what `resolve` needs is that the name `c` is bound, so
    /// `c.malloc` resolves to a namespace rather than to nothing.
    pub c_headers: Vec<String>,
    /// The module's error-set aliases (`[gram.item.error]`, wolf-lang#357), by name,
    /// with the row as written. Every row in the module's units has already
    /// been rewritten through them by [`expand_error_aliases`] before
    /// collection — an alias is a spelling, and the spelling is gone by the
    /// time anything reads a row (`[type.err.alias.transparent]`).
    pub error_aliases: BTreeMap<String, crate::ast::ErrorRow>,
    /// The refusals the expansion found (E0610 a cycle, E0601 a payload on
    /// an alias entry), reported by [`resolve_check`] at the resolve rung.
    pub alias_diags: Vec<Diag>,
    /// Variant name → the enums of this module that declare it, in declaration
    /// order. What makes a bare identifier in a pattern a *variant pattern*
    /// rather than a binding (`[gram.pat]`; the checker resolves an in-scope
    /// variant name to its case — issue #5, wolf-std F-0007).
    pub variants: BTreeMap<String, Vec<String>>,
    /// Each `use` decl's bound name with its full dotted path, in declaration
    /// order — what lets the loader resolve `use std.x.deque_int` against a
    /// std root (issue #6, wolf-std F-0010) instead of only trying the flat
    /// `<package root>/<last segment>` directory.
    pub use_paths: Vec<(String, Vec<String>)>,
    /// Impl-block methods: subject type name → method name → every decl of
    /// that name, with the trait each impl names (`None` for an inherent
    /// impl). All of them are kept because the resolution order is
    /// positional — the type's own impl wins over a trait's, and the
    /// trait-qualified form (`Speak.speak(d)`) reaches the shadowed one
    /// explicitly. `[mem.iter.for]` dispatch needs the trait too: user types
    /// implement `Iter` **by name** — no structural conformance.
    pub methods: BTreeMap<String, BTreeMap<String, Vec<MethodDef>>>,
    /// A trait's **default method bodies**: trait name → method name → the
    /// decl as written in the `trait` item. Consulted only when a subject's
    /// own table misses (the order: the type's impl wins; the default is
    /// the floor under it) — wolf-interp#32's fix. Inside a default body,
    /// `self` is the concrete receiver, so `self.name()` re-enters ordinary
    /// dispatch and the impl's override wins: dispatch-back-through-Self
    /// without a Self machinery this face-value tier never had.
    pub trait_defaults: BTreeMap<String, BTreeMap<String, Arc<FnDecl>>>,
    /// Every method a `trait` item declares, body or not: trait name →
    /// method name → the decl as written. What `[type.trait.op]`'s shape
    /// rule reads (`Add.add` must be `fn add(self, other: Self) -> Self`,
    /// E0514 otherwise) — `trait_defaults` above carries bodies alone.
    pub trait_members: BTreeMap<String, BTreeMap<String, Box<FnDecl>>>,
    /// The alias bounds (`trait Num = Add + Sub + …`, `[type.trait.op.alias]`):
    /// alias name → the trait names in its list, as written. A bound naming
    /// an alias means every trait in its list; an alias may name an alias.
    pub trait_aliases: BTreeMap<String, Vec<String>>,
    /// `type Cover = distinct media.Song`: alias name → the target's head
    /// name (`Song`). What lets an adapter cast MOVE the nominal identity
    /// (`s as Cover` renames the value, both directions), which is the layout-identity rule
    /// layout-identity fact plus the one thing a by-name dispatcher needs:
    /// dispatch follows the name, so the name must follow the cast
    /// (wolf-interp#32's adapter case).
    pub distincts: BTreeMap<String, String>,
    /// Which traits each subject implements, from its `impl T for S` items —
    /// including an EMPTY impl block, which is exactly the case where every
    /// method comes from the defaults and the `methods` table alone cannot
    /// even name the subject.
    pub trait_impls: BTreeMap<String, Vec<String>>,
    /// The same impls with both paths as written: subject name → each
    /// (subject path, trait path). Which of two declarations a name means
    /// ([`crate::twins`]) is read from these.
    pub trait_links: BTreeMap<String, Vec<ImplPaths>>,
    /// Every lowercase tag a function signature of this module declares in an
    /// error row (return rows and postfix rows alike). The pattern-resolution
    /// rule (issue #12, the interpreter half of wolf-lang#4): a lowercase
    /// identifier pattern over a tag-shaped scrutinee that names a *declared*
    /// tag is a row-tag pattern; everything else still binds.
    pub row_tags: std::collections::BTreeSet<String>,
    /// The module's parsed files, in load order — the lint pass's input.
    pub units: Vec<SourceUnit>,
    /// The directory's standalone entries (`[conf.directive.standalone]`,
    /// `[conf.directive.standalone]`) — files that opted OUT of this module, kept so the resolve-time
    /// teach-notes can name the file, the marker, and the fix when a lookup
    /// misses something a standalone sibling defines.
    pub standalone: Vec<StandaloneSibling>,
}

impl Module {
    /// Function imports belong to the file that defined a body, not the
    /// file that happened to call it. Methods are not top-level items.
    pub(crate) fn function_scope(&self, decl: &FnDecl) -> Option<&FileScope> {
        if let Some(file) = self.item_files.get(&decl.name.name)
            && matches!(self.items.get(&decl.name.name), Some((Def::Fn(f), _)) if f.span == decl.span)
        {
            return self.scopes.iter().find(|scope| &scope.file == file);
        }
        self.units
            .iter()
            .zip(&self.scopes)
            .find_map(|(unit, scope)| {
                unit.unit
                    .items
                    .iter()
                    .any(|item| {
                        let members = match &item.kind {
                            ItemKind::Trait(block) => &block.members,
                            ItemKind::Impl(block) => &block.members,
                            _ => return false,
                        };
                        members
                            .iter()
                            .any(|member| matches!(&member.kind, ItemKind::Fn(f) if **f == *decl))
                    })
                    .then_some(scope)
            })
    }
}

/// One file that opted out of its directory's module: the spelling it
/// used, and the top-level names it defines (empty when the file does not
/// parse — a standalone sibling's syntax is its own program's problem).
#[derive(Debug, Clone)]
pub struct StandaloneSibling {
    /// Display path, `/`-separated.
    pub file: String,
    /// The standalone spelling, human-named — e.g. "`//! member: false`".
    pub marker: &'static str,
    /// Top-level item names the file defines.
    pub names: Vec<String>,
}

/// One impl-block method: `impl Iter for RangeIter { fn next(…) }` records
/// `next → MethodDef { decl, trait_name: Some("Iter") }` under `RangeIter`.
#[derive(Debug, Clone)]
pub struct MethodDef {
    pub decl: Arc<FnDecl>,
    pub trait_name: Option<String>,
    /// The impl block's subject and trait, as written.
    pub subject: Vec<String>,
    pub trait_path: Vec<String>,
    /// The impl block's own generic parameters, by name —
    /// `impl[K, V] Pair[K, V] { … }` records `["K", "V"]`.
    ///
    /// wolf-interp#79's method half. A method's annotations are checked
    /// against the names in scope AT the method, and an impl block's
    /// parameters are in scope throughout its members: without them
    /// `impl[T] Stack[T]`'s `fn push(self, v: T)` has no scope the
    /// annotation check could read `T` from, so #82 left every method out
    /// rather than guess — "refusing it would be the wrong-guess failure the
    /// sema boundary exists to prevent, and reconstructing impl generics is
    /// a collector change, not an annotation check". This is that collector
    /// change; the decl's own generics stack on top of these.
    pub impl_generics: Vec<String>,
}

/// A whole program: the root module plus every module reachable through `use`.
#[derive(Debug, Clone)]
pub struct Program {
    /// `""` is the root module — the entry file's directory.
    pub modules: BTreeMap<String, Module>,
    /// Corpus-relative path of the entry file, for diagnostics.
    pub entry: String,
    /// Files that were loaded, in load order.
    pub files: Vec<String>,
    /// `[type.method.home]` (#120): each home type constructor (`List`,
    /// `Map`, `str`, `range`) whose home module this program loaded, with the
    /// module key it lives under. A home module binds no name, so a module
    /// loaded only for its methods has the unspellable key `std.<dir>`; one the
    /// program also `use`s is that module, under its bound name.
    pub homes: BTreeMap<String, String>,
    /// Whether a std root was configured (`--std-root`, `LUPIN_STD`) — what
    /// separates `[type.method.root]`'s E0301 from a plain "no method".
    pub std_configured: bool,

    /// #177 (wolf-interp#176): every `-> !T` fn's private row, inferred from
    /// its body (`rowinfer`), computed on first read. Anything that changes
    /// the program's items after that resets it (the REPL's `install_def`).
    pub inferred_rows: std::sync::OnceLock<crate::rowinfer::Rows>,
    /// The type and trait names more than one module declares, computed on
    /// first read and reset with the rows above.
    pub twins: std::sync::OnceLock<crate::twins::Twins>,
}

impl Program {
    #[must_use]
    pub fn root(&self) -> &Module {
        self.modules.get("").expect("the root module always exists")
    }

    /// Did `module` pull a C header in with `import c "…"`?
    ///
    /// The name `c` is bound by the import ("`import c` pulls a real
    /// header through the importer"), and the interpreter needs exactly that
    /// much: whether `c.malloc` names the C namespace or nothing at all.
    #[must_use]
    pub fn imports_c(&self, module: &str) -> bool {
        self.modules
            .get(module)
            .is_some_and(|module| !module.c_headers.is_empty())
    }

    /// Looks a name up in `module`, honouring visibility when the lookup comes
    /// from outside.
    #[must_use]
    pub fn lookup(&self, module: &str, name: &str, from_outside: bool) -> Option<&Def> {
        let module = self.modules.get(module)?;
        let (def, visible) = module.items.get(name)?;
        if from_outside && !visible {
            return None;
        }
        Some(def)
    }
}

/// Why a program could not be loaded at all.
#[derive(Debug, Clone)]
pub enum LoadError {
    /// A file in the program failed to lex or parse. Carries the file and the
    /// diagnostic — the record reports `fail(CODE)` at the phase that failed.
    Syntax { file: String, diag: Box<Diag> },
    /// The entry file, or a directory the program needs, could not be read.
    Io(String),
}

/// Loads the program rooted at `entry`, resolving `use std.*` against the
/// `LUPIN_STD` environment variable when it is set.
///
/// # Errors
///
/// [`LoadError::Syntax`] when any file of the program fails the frontend, and
/// [`LoadError::Io`] when a file the program names cannot be read.
pub fn load(entry: &Path) -> Result<Program, LoadError> {
    load_with(entry, None)
}

/// The default std root (wolf-lang's std-root ruling, #415): a `std` directory
/// beside the running `lupin` binary — the compiler's own default, found the
/// same way (the directory of `current_exe`, no PATH search, no ancestor
/// walk), so a lupin unpacked beside a `wolf` whose release archive carries
/// wolf-std as `std/` reads the very tree the compiler reads. It answers only
/// when nothing else did: `--std-root`, `LUPIN_STD` and a `std/` beside the
/// entry each win over it. A `std` that is not a directory is not a root.
pub fn default_std_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?.join("std");
    root.is_dir().then_some(root)
}

/// As [`load`], with an explicit std root — `--std-root DIR`, falling back to
/// the `LUPIN_STD` environment variable (issue #6, wolf-std F-0010; the
/// mechanism mirrors the compiler's `--std-root`/`WOLF_STD` loader).
///
/// `use std.X[.Y]` resolves the module directory `<root>/X[/Y]/` and binds it
/// under the path's last segment, exactly as the flat loader binds a sibling
/// directory. Without a root — or when the named directory does not exist —
/// the loader falls back to `<package root>/<bound name>`, which keeps flat
/// mirrors and ordinary sibling modules working unchanged.
///
/// # Errors
///
/// As [`load`].
pub fn load_with(entry: &Path, std_root: Option<&Path>) -> Result<Program, LoadError> {
    let env_root = std::env::var_os("LUPIN_STD").map(PathBuf::from);
    let std_root: Option<&Path> = std_root.or(env_root.as_deref());
    // A bare filename (`lupin hello.lu` from the program's own directory)
    // has `parent() == Some("")`; the package root is the current directory.
    let package_root = match entry.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    // The fixture convention (wolf-lang#409, `[type.method.root]`): an entry with a
    // `std/` tree BESIDE it runs with that tree as its std root, so a
    // method-surface witness carries its own home modules and needs no flag —
    // which is how `corpus/methods/*.lu` reach `corpus/methods/std/` and how
    // `corpus/typecheck/method_home_no_std.lu`, with no `std/` beside it,
    // stays E0301. An explicit `--std-root`/`LUPIN_STD` still wins, and the
    // search is exactly one directory: never an ancestor walk that could
    // adopt a stranger's `std/`. Last of all, the std beside the binary
    // ([`default_std_root`]).
    let beside = package_root.join("std");
    let default = default_std_root();
    let std_root: Option<&Path> = match std_root {
        Some(root) => Some(root),
        None if beside.is_dir() => Some(beside.as_path()),
        None => default.as_deref(),
    };

    let mut program = Program {
        modules: BTreeMap::new(),
        entry: crate::slash_path(entry),
        files: Vec::new(),
        homes: BTreeMap::new(),
        std_configured: std_root.is_some(),
        inferred_rows: std::sync::OnceLock::new(),
        twins: std::sync::OnceLock::new(),
    };
    // `[type.method.root]`: a home module is loaded when some method call in
    // the program names one of its `pub fn`s, and not otherwise. The ones not
    // yet loaded wait here until a pass finds such a call.
    let mut pending_homes: Vec<(&'static str, &'static str)> = crate::eval::builtin::HOMES.to_vec();

    let mut queue = vec![(
        String::new(),
        package_root.clone(),
        Some(entry.to_path_buf()),
        false,
    )];
    let mut loaded: Vec<String> = Vec::new();
    // #39 (module identity is the FULL path): the directory of every module
    // key, program-wide. A key is the name the first file to import the
    // directory gave it. A later file whose name for a directory is already
    // another one's key is rewritten to a key of its own ([`rebind`],
    // wolf-interp#485); one file that gives two directories one name is E0306.
    let mut resolved: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut selections = Vec::new();

    loop {
        while let Some((name, dir, entry, from_std)) = queue.pop() {
            if loaded.contains(&name) {
                // An import cycle is a compile error the compiler owns (E0303).
                // Here it is simply a module already loaded — the graph is walked
                // once, so a cycle terminates instead of recursing forever.
                continue;
            }
            loaded.push(name.clone());

            let mut module =
                load_module(&name, &dir, entry.as_deref(), &mut program.files, from_std)?;
            let targets: Vec<Option<Import>> = module
                .use_paths
                .iter()
                .map(|(bound, segments)| import(bound, segments, &package_root, std_root))
                .collect();
            if rebind(&mut module, &targets, &mut resolved)? {
                // In the same order: `targets` still stands beside the names.
                recollect(&mut module);
            }
            let mut queued: Vec<String> = Vec::new();
            for (index, (target, (bound, _))) in
                targets.into_iter().zip(&module.use_paths).enumerate()
            {
                let Some(target) = target else { continue };
                let key = match &target.item {
                    None => bound.clone(),
                    // The owner is named in no file: any key will do.
                    Some(_) => claim(&target, &mut resolved),
                };
                if !loaded.contains(&key) && !queued.contains(&key) {
                    queue.push((key.clone(), target.dir, None, target.from_std));
                    queued.push(key.clone());
                }
                if let Some(item) = target.item {
                    selections.push((name.clone(), index, key, item));
                }
            }
            // The heads of dotted `use` paths (`std` in `use std.prelude`) sit in
            // `module.uses` without a `use_paths` entry of their own; a sibling
            // directory by that name is still a module of this program.
            for used in &module.uses {
                let candidate = package_root.join(used);
                if candidate.is_dir()
                    && !loaded.contains(used)
                    && !queued.contains(used)
                    && same_dir(
                        resolved
                            .entry(used.clone())
                            .or_insert_with(|| candidate.clone()),
                        &candidate,
                    )
                {
                    queue.push((used.clone(), candidate, None, false));
                    queued.push(used.clone());
                }
            }
            program.modules.insert(name, module);
        }
        // Every `use` is loaded. Now the home modules the method calls reach, and
        // then again for the calls THEY make, until a pass queues nothing.
        let Some(root) = std_root else {
            break;
        };
        let called = method_call_names(&program);
        let mut queued_home = false;
        pending_homes.retain(|(ctor, dir)| {
            let candidate = root.join(dir);
            if !candidate.is_dir() {
                return true;
            }
            // A home module the program already loaded through `use std.list` is
            // that module: one directory, one module (#39).
            let already = resolved
                .iter()
                .find(|(_, seen)| same_dir(seen, &candidate))
                .map(|(bound, _)| bound.clone());
            if let Some(bound) = already {
                let hit = program.modules.get(&bound).is_some_and(|module| {
                    module.items.iter().any(|(name, (def, public))| {
                        *public && matches!(def, Def::Fn(_)) && called.contains(name)
                    })
                });
                if hit {
                    program.homes.insert((*ctor).to_owned(), bound);
                }
                return !hit;
            }
            if !pub_fn_names(&candidate)
                .iter()
                .any(|name| called.contains(name))
            {
                return true;
            }
            let key = format!("std.{dir}");
            resolved.insert(key.clone(), candidate.clone());
            queue.push((key.clone(), candidate, None, true));
            program.homes.insert((*ctor).to_owned(), key);
            queued_home = true;
            false
        });
        if !queued_home {
            break;
        }
    }

    expand_foreign_aliases(&mut program);
    // Alias expansion can rebuild the scopes. Attach the resolved target
    // afterwards, in the same file/declaration order as collect_use.
    for (module, index, owner, name) in selections {
        let Some(def) = program.lookup(&owner, &name, false) else {
            continue;
        };
        let function = matches!(def, Def::Fn(_));
        let scope_use = program
            .modules
            .get_mut(&module)
            .unwrap()
            .scopes
            .iter_mut()
            .flat_map(|scope| &mut scope.uses)
            .nth(index)
            .unwrap();
        scope_use.item = Some((owner, name));
        if function {
            scope_use.function.clone_from(&scope_use.item);
        }
    }
    Ok(program)
}

/// What one `use` names: a module's directory, and the item of it when the
/// path went one segment further.
struct Import {
    /// The key the module gets if no other directory has it.
    name: String,
    /// The path that names the directory, dotted.
    path: String,
    dir: PathBuf,
    from_std: bool,
    item: Option<String>,
}

/// The directory a `use` path names, if there is one. A complete directory
/// path wins; only a final item may instead name its parent.
fn import(
    bound: &str,
    segments: &[String],
    package_root: &Path,
    std_root: Option<&Path>,
) -> Option<Import> {
    let module = |dir: PathBuf, from_std: bool| Import {
        name: bound.to_owned(),
        path: segments.join("."),
        dir,
        from_std,
        item: None,
    };
    // `use std.X[.Y]` against a configured root: `<root>/X[/Y]/`.
    if let Some(root) = std_root
        && segments.len() >= 2
        && segments[0] == "std"
    {
        let dir = segments[1..]
            .iter()
            .fold(root.to_path_buf(), |dir, segment| dir.join(segment));
        if dir.is_dir() {
            return Some(module(dir, true));
        }
    }
    // #39: a dotted `use` names the directory at its FULL path — `use
    // fmt.float` is `<package root>/fmt/float`. The flat `<package
    // root>/<bound>` spelling stays as the fallback, which keeps
    // single-segment imports and flat mirrors working unchanged.
    let full = segments
        .iter()
        .fold(package_root.to_path_buf(), |dir, segment| dir.join(segment));
    // An alias names the directory its path spells, one segment or more
    // (`use math as renamed`, wolf-interp#299): the bound name is not a
    // directory of its own.
    let aliased = segments.last().is_some_and(|last| last != bound);
    if (segments.len() >= 2 || aliased) && full.is_dir() {
        return Some(module(full, false));
    }
    // Never treat the bound alias as a directory when the source path
    // selected a function.
    if let Some((item, prefix)) = segments.split_last()
        && !prefix.is_empty()
        && prefix != ["std"]
    {
        let from_std = prefix[0] == "std";
        let root = if from_std { std_root? } else { package_root };
        let dir = prefix[usize::from(from_std)..]
            .iter()
            .fold(root.to_path_buf(), |dir, segment| dir.join(segment));
        if dir.is_dir() {
            let path = prefix.join(".");
            return Some(Import {
                name: path.clone(),
                path,
                dir,
                from_std,
                item: Some(item.clone()),
            });
        }
    }
    let flat = package_root.join(bound);
    flat.is_dir().then(|| module(flat, false))
}

/// The key of the import's module: its name, or, where another directory has
/// that, its whole path, or the directory itself.
fn claim(import: &Import, resolved: &mut BTreeMap<String, PathBuf>) -> String {
    let dir = crate::slash_path(&import.dir);
    let key = [&import.name, &import.path, &dir]
        .into_iter()
        .find(|key| {
            resolved
                .get(*key)
                .is_none_or(|held| same_dir(held, &import.dir))
        })
        .unwrap_or(&dir)
        .clone();
    resolved
        .entry(key.clone())
        .or_insert_with(|| import.dir.clone());
    key
}

/// Gives every module this one's files import its key, and rewrites a file
/// whose own name for one is another module's key. Answers whether any was.
///
/// # Errors
///
/// E0306: one file gives two directories the same name.
fn rebind(
    module: &mut Module,
    targets: &[Option<Import>],
    resolved: &mut BTreeMap<String, PathBuf>,
) -> Result<bool, LoadError> {
    let mut targets = targets.iter();
    let mut changed = false;
    for (scope, unit) in module.scopes.iter().zip(&mut module.units) {
        let mut here: BTreeMap<&str, &Path> = BTreeMap::new();
        let mut keys: BTreeMap<String, String> = BTreeMap::new();
        for (used, target) in scope.uses.iter().zip(&mut targets) {
            let Some(target) = target.as_ref().filter(|target| target.item.is_none()) else {
                continue;
            };
            let first = *here.entry(&used.name).or_insert(&target.dir);
            if !same_dir(first, &target.dir) {
                return Err(LoadError::Syntax {
                    file: scope.file.clone(),
                    diag: Box::new(Diag::new(
                        "E0306",
                        used.name_span,
                        "gram.item.use",
                        format!(
                            "`{}` is already bound to the module at `{}`; this import names \
                             `{}` — module identity is the full path (#39), so give one side \
                             its own name with `use … as`",
                            used.name,
                            first.display(),
                            target.dir.display()
                        ),
                    )),
                });
            }
            let key = claim(target, resolved);
            if key != used.name {
                keys.insert(used.name.clone(), key);
            }
        }
        if !keys.is_empty() {
            crate::rebind::rebind(&mut unit.unit, &keys);
            changed = true;
        }
    }
    Ok(changed)
}

/// `[type.err.alias.qualified]` across a module boundary (wolf-interp#302):
/// "a bare name is this module's alias or one this file bound with `use
/// m.Alias`; `m.Alias` reaches it through the module binding. Whichever
/// spelling names it, the entry expands to the alias's tags." Each module's
/// own aliases were spliced out when it loaded ([`expand_error_aliases`]);
/// a foreign one can only be read once its home is loaded too, so this pass
/// runs over the whole program and rewrites every row that spells one — the
/// raise site's vocabulary, `?`'s widening and a match's arms then read
/// tags, as inside one module. A PRIVATE alias named from another module is
/// E0304 at the entry, the resolver's refusal for a private member, never a
/// silent row. A module whose rows moved is collected again from its
/// rewritten units, so no table it built at load still holds the alias.
fn expand_foreign_aliases(program: &mut Program) {
    let tables: BTreeMap<String, BTreeMap<String, (Vec<crate::ast::RowEntry>, bool)>> = program
        .modules
        .iter()
        .map(|(key, module)| (key.clone(), alias_table(&module.units)))
        .filter(|(_, table)| !table.is_empty())
        .collect();
    if tables.is_empty() {
        return;
    }
    for (key, module) in &mut program.modules {
        let mut flat: BTreeMap<String, Vec<crate::ast::RowEntry>> = BTreeMap::new();
        let mut private: BTreeSet<String> = BTreeSet::new();
        let mut add = |spelling: String, entries: &Vec<crate::ast::RowEntry>, public: bool| {
            if public {
                flat.insert(spelling, entries.clone());
            } else {
                private.insert(spelling);
            }
        };
        // `m.Alias`, through a module this one binds.
        for (home, table) in &tables {
            if home == key || !module.uses.iter().any(|bound| bound == home) {
                continue;
            }
            for (alias, (entries, public)) in table {
                add(format!("{home}.{alias}"), entries, *public);
            }
        }
        // `Alias`, bound by `use m.Alias`.
        for (bound, segments) in &module.use_paths {
            if let [.., home, alias] = segments.as_slice()
                && home != key
                && let Some((entries, public)) = tables.get(home).and_then(|t| t.get(alias))
            {
                add(bound.clone(), entries, *public);
            }
        }
        if flat.is_empty() && private.is_empty() {
            continue;
        }
        let mut changed = false;
        let mut diags = Vec::new();
        // Per file, the heads its spliced spellings reached through: `use`
        // is file-scoped, and so is its use.
        let mut heads: Vec<(String, BTreeSet<String>)> = Vec::new();
        for unit in &mut module.units {
            let mut rewriter = RowRewriter {
                flat: &flat,
                private: &private,
                diags: Vec::new(),
                changed: false,
                spelled: BTreeSet::new(),
                judge: None,
                rewrite: true,
            };
            for item in &mut unit.unit.items {
                if !matches!(item.kind, ItemKind::ErrorAlias(_)) {
                    rewriter.item(item);
                }
            }
            changed |= rewriter.changed;
            diags.extend(rewriter.diags);
            let used: BTreeSet<String> = rewriter
                .spelled
                .iter()
                .filter_map(|spelling| spelling.split('.').next().map(str::to_owned))
                .collect();
            heads.push((unit.file.clone(), used));
        }
        if !changed {
            continue;
        }
        module.alias_diags.extend(diags);
        module.alias_diags.sort_by_key(|diag| diag.span.start);
        recollect(module);
        // The row named the alias; the import it reached through is used,
        // as `collect_row_refs` would have counted it before the splice.
        for (file, used) in heads {
            if let Some(scope) = module.scopes.iter_mut().find(|scope| scope.file == file) {
                for head in used {
                    scope.refs.push(PathRef { head, tail: None });
                }
            }
        }
    }
}

/// A module's error-set aliases, each flattened through the module's own
/// aliases it names, with whether it is visible outside the module.
fn alias_table(units: &[SourceUnit]) -> BTreeMap<String, (Vec<crate::ast::RowEntry>, bool)> {
    let mut declared: BTreeMap<String, (crate::ast::ErrorRow, bool)> = BTreeMap::new();
    for unit in units {
        for item in &unit.unit.items {
            if let ItemKind::ErrorAlias(alias) = &item.kind
                && !declared.contains_key(&alias.name.name)
            {
                declared.insert(
                    alias.name.name.clone(),
                    (alias.row.clone(), item.visibility.is_some()),
                );
            }
        }
    }
    fn flatten(
        name: &str,
        declared: &BTreeMap<String, (crate::ast::ErrorRow, bool)>,
        visiting: &mut Vec<String>,
    ) -> Vec<crate::ast::RowEntry> {
        if visiting.iter().any(|v| v == name) {
            return Vec::new();
        }
        visiting.push(name.to_owned());
        let mut out: Vec<crate::ast::RowEntry> = Vec::new();
        for entry in &declared[name].0.entries {
            let nested = match entry.path.segments.as_slice() {
                [segment] if declared.contains_key(&segment.name) => {
                    flatten(&segment.name, declared, visiting)
                }
                _ => vec![entry.clone()],
            };
            for tag in nested {
                if !out.iter().any(|e| same_tag(&e.path, &tag.path)) {
                    out.push(tag);
                }
            }
        }
        visiting.pop();
        out
    }
    declared
        .keys()
        .map(|name| {
            (
                name.clone(),
                (flatten(name, &declared, &mut Vec::new()), declared[name].1),
            )
        })
        .collect()
}

/// Collects a module again from its (rewritten) units: every table
/// [`collect`] builds, rebuilt; the load-time facts carried over.
fn recollect(module: &mut Module) {
    let units = std::mem::take(&mut module.units);
    let mut fresh = Module {
        name: std::mem::take(&mut module.name),
        alias_diags: std::mem::take(&mut module.alias_diags),
        standalone: std::mem::take(&mut module.standalone),
        ..Module::default()
    };
    for unit in &units {
        collect(&unit.unit, &mut fresh, &unit.file, &unit.source);
    }
    fresh.units = units;
    *module = fresh;
}

/// Every `name` spelled `.name(` anywhere in the program: the method calls a
/// home module could answer (`[type.method.root]`). A token scan, so it also
/// reads `module.f(` — which at worst loads a home module no call reaches,
/// never misses one a call does.
fn method_call_names(program: &Program) -> std::collections::BTreeSet<String> {
    use crate::lex::Tok;
    let mut names = std::collections::BTreeSet::new();
    for module in program.modules.values() {
        for unit in &module.units {
            let tokens = crate::lex::lex(&unit.source).tokens;
            for window in tokens.windows(3) {
                if let [dot, ident, paren] = window
                    && matches!(dot.tok, Tok::Dot)
                    && matches!(paren.tok, Tok::LParen)
                    && let Tok::Ident(name) = &ident.tok
                {
                    names.insert(name.clone());
                }
            }
        }
    }
    names
}

/// The `pub fn` names a module directory's `.lu` files declare, by token scan
/// — enough to decide whether a home module is worth loading.
fn pub_fn_names(dir: &Path) -> std::collections::BTreeSet<String> {
    use crate::lex::Tok;
    let mut names = std::collections::BTreeSet::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return names;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if !path.extension().is_some_and(|ext| ext == "lu") {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        let tokens = crate::lex::lex(&source).tokens;
        for window in tokens.windows(3) {
            if let [public, func, ident] = window
                && matches!(public.tok, Tok::Kw("pub"))
                && matches!(func.tok, Tok::Kw("fn"))
                && let Tok::Ident(name) = &ident.tok
            {
                names.insert(name.clone());
            }
        }
    }
    names
}

/// Loads one program from a single source buffer, with no filesystem module
/// graph. The shape unit tests and `--eval` want.
///
/// # Errors
///
/// [`LoadError::Syntax`] if the source does not lex or parse.
pub fn load_source(name: &str, source: &str) -> Result<Program, LoadError> {
    let parsed = crate::parse::parse_source(source).map_err(|diag| LoadError::Syntax {
        file: name.to_owned(),
        diag: Box::new(diag),
    })?;
    let mut module = Module {
        name: String::new(),
        ..Module::default()
    };
    let mut units = vec![parsed.unit];
    module.alias_diags = expand_error_aliases(&mut units);
    let unit = units.pop().expect("one unit");
    collect(&unit, &mut module, name, source);
    module.units.push(SourceUnit {
        file: name.to_owned(),
        source: source.to_owned(),
        unit,
        from_std: false,
    });
    let mut modules = BTreeMap::new();
    modules.insert(String::new(), module);
    Ok(Program {
        modules,
        entry: name.to_owned(),
        files: vec![name.to_owned()],
        homes: BTreeMap::new(),
        std_configured: false,
        inferred_rows: std::sync::OnceLock::new(),
        twins: std::sync::OnceLock::new(),
    })
}

fn load_module(
    name: &str,
    dir: &Path,
    entry: Option<&Path>,
    files: &mut Vec<String>,
    from_std: bool,
) -> Result<Module, LoadError> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| LoadError::Io(format!("{}: {e}", dir.display())))?
        .flatten()
        .map(|path| path.path())
        .filter(|path| {
            // The entry belongs to its own program whatever it is named —
            // `lupin run repl` runs a file literally named `repl` (the front door's
            // collision rule); everything else needs the `.lu` extension.
            path.is_file()
                && (path.extension().is_some_and(|e| e == "lu")
                    || entry.is_some_and(|entry| same_file(entry, path)))
        })
        .collect();
    // `read_dir` order is platform noise; the directory-module rule says the files are one module, so
    // the order must not change what the module contains.
    paths.sort();

    let mut module = Module {
        name: name.to_owned(),
        ..Module::default()
    };
    let mut parsed_units: Vec<(String, String, Unit)> = Vec::new();
    for path in paths {
        let source = std::fs::read_to_string(&path)
            .map_err(|e| LoadError::Io(format!("{}: {e}", path.display())))?;
        if let Some(marker) = standalone_mark(&path, entry, &source, from_std) {
            // The display name is the bare file name — the loader reads a
            // directory's direct children only, and a note that travels on a
            // record must not carry a machine-local path prefix.
            let file = path.file_name().map_or_else(
                || crate::slash_path(&path),
                |name| name.to_string_lossy().into_owned(),
            );
            module.standalone.push(StandaloneSibling {
                file,
                marker,
                names: top_level_names(&source),
            });
            continue;
        }
        let parsed = crate::parse::parse_source(&source).map_err(|diag| LoadError::Syntax {
            file: crate::slash_path(&path),
            diag: Box::new(diag),
        })?;
        let display = crate::slash_path(&path);
        files.push(display.clone());
        parsed_units.push((display, source, parsed.unit));
    }
    // `[type.err.alias]`: an alias declared in any file of the module names
    // tags in every file of it (one directory, one module), so the rows
    // are rewritten once every unit is parsed and before any is collected.
    let (names, mut units): (Vec<(String, String)>, Vec<Unit>) = parsed_units
        .into_iter()
        .map(|(display, source, unit)| ((display, source), unit))
        .unzip();
    module.alias_diags = expand_error_aliases(&mut units);
    for ((display, source), unit) in names.into_iter().zip(units) {
        collect(&unit, &mut module, &display, &source);
        module.units.push(SourceUnit {
            file: display,
            source,
            unit,
            from_std,
        });
    }
    Ok(module)
}

/// The standalone mark a `.lu` file carries, or `None` when the file is a
/// member of its directory's module — `[conf.directive.standalone]`.
///
/// Membership is the default: a plain `.lu` file joins its directory's module
/// with no marker. A file opts OUT by being a standalone entry, and the
/// standalone set is exactly the four spellings `[conf.directive.standalone]` names:
///
/// 1. `//! member: false` — the user-facing opt-out (several programs in one
///    directory is one header line per program);
/// 2. both `//! check:` and `//! phase:` — the corpus entry pair
///    (`[conf.directive.member]`);
/// 3. a script announcement — a `#!` first line (`#![` is the file-wide
///    attribute opener, not a script — `[gram.lex.shebang]`) or a
///    `pkg { … }` frontmatter block (wolf-lang `de9ad24`: a script is a single-file package);
/// 4. a `_test.lu` name (wolf-lang `dae8ea0`: `wolf test` runs each test file alone).
///
/// An explicit `member:` key always decides. Two boundaries the clause
/// draws: the NAMED ENTRY of a compilation always belongs to its own root
/// module, whatever its markers say; and std/dep trees stay whole-package —
/// every file participates, so a std file is never excluded.
fn standalone_mark(
    path: &Path,
    entry: Option<&Path>,
    source: &str,
    from_std: bool,
) -> Option<&'static str> {
    if from_std || entry.is_some_and(|entry| same_file(entry, path)) {
        return None;
    }
    if let Some(member) = crate::directive::member_key(source) {
        return (!member).then_some("`//! member: false`");
    }
    if crate::directive::entry_pair(source) {
        return Some("the `//! check:` + `//! phase:` entry pair");
    }
    if source.starts_with("#!") && !source.starts_with("#![") {
        return Some("a `#!` script line");
    }
    if has_pkg_frontmatter(source) {
        return Some("a `pkg { … }` frontmatter block");
    }
    if path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with("_test.lu"))
    {
        return Some("a `_test.lu` file name");
    }
    None
}

/// Whether the file's first non-trivia line opens a `pkg { … }` frontmatter
/// block (wolf-lang `de9ad24`'s script mode: a script is a single-file package carrying its
/// manifest in-file). Trivia here is the shebang line, blank lines, and `//`
/// comments of every stripe — exactly what may precede the frontmatter.
fn has_pkg_frontmatter(source: &str) -> bool {
    for (index, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if (index == 0 && raw.starts_with("#!") && !raw.starts_with("#!["))
            || line.is_empty()
            || line.starts_with("//")
        {
            continue;
        }
        let Some(rest) = line.strip_prefix("pkg") else {
            return false;
        };
        return rest.trim_start().starts_with('{');
    }
    false
}

/// The top-level item names a source defines, for the module-membership teach-notes — best
/// effort: a file that does not parse defines nothing nameable.
fn top_level_names(source: &str) -> Vec<String> {
    let Ok(parsed) = crate::parse::parse_source(source) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for item in &parsed.unit.items {
        let name = match &item.kind {
            crate::ast::ItemKind::Fn(decl) => Some(decl.name.name.clone()),
            crate::ast::ItemKind::Struct(def) => def.name.as_ref().map(|n| n.name.clone()),
            crate::ast::ItemKind::Enum(def) => def.name.as_ref().map(|n| n.name.clone()),
            crate::ast::ItemKind::TypeAlias(alias) => Some(alias.name.name.clone()),
            crate::ast::ItemKind::Trait(def) => Some(def.name.name.clone()),
            crate::ast::ItemKind::Binding(binding) => {
                if let crate::ast::PatKind::Binding(ident) = &*binding.pattern.kind {
                    Some(ident.name.clone())
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(name) = name {
            names.push(name);
        }
    }
    names
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Two directory paths naming the same directory (#39's collision check
/// compares module *identities*, which are full paths).
fn same_dir(a: &Path, b: &Path) -> bool {
    same_file(a, b)
}

/// The head name of a type, for impl-subject and trait naming: the path's
/// last segment, through prefix keywords. `None` for shapes an impl subject
/// does not take at this machine's depth (tuples, fn types, …).
/// The head name of a type as written — `distinct media.Song` → `Song`.
/// The eval tier's adapter-cast rebranding wants the same reading the
/// method tables were built with, so the one function serves both.
#[must_use]
pub fn head_name(ty: &Type) -> Option<String> {
    type_head_name(ty)
}

fn type_head_name(ty: &Type) -> Option<String> {
    type_path(ty).pop()
}

/// The path that names a type, as written; empty where none does.
pub(crate) fn type_path(ty: &Type) -> Vec<String> {
    match &*ty.kind {
        TypeKind::Path { path, .. } => path.segments.iter().map(|s| s.name.clone()).collect(),
        TypeKind::Prefixed { ty, .. }
        | TypeKind::ErrorUnion(ty)
        | TypeKind::Fallible { ty, .. } => type_path(ty),
        _ => Vec::new(),
    }
}

/// The row tags a type spells — the *expected declared row* of a checked
/// position (`[gram.expr.tagident]`): a callee parameter's type at
/// argument position, a `let`/`var` annotation at initializer position.
#[must_use]
pub fn type_tags(ty: &Type) -> Vec<String> {
    let mut tags = Vec::new();
    type_row_tags(ty, &mut tags);
    tags
}

/// Collects every single-segment tag name a type's postfix rows declare —
/// `int ! {none}` yields `none`; rows nest ( `(int ! {none}) ! {stale}` ).
fn type_row_tags(ty: &Type, out: &mut Vec<String>) {
    match &*ty.kind {
        TypeKind::Fallible { ty, row } => {
            for entry in &row.entries {
                if let [segment] = entry.path.segments.as_slice() {
                    out.push(segment.name.clone());
                }
            }
            type_row_tags(ty, out);
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => type_row_tags(inner, out),
        TypeKind::Tuple(items) => {
            for item in items {
                type_row_tags(item, out);
            }
        }
        _ => {}
    }
}

/// The tags a `raise` inside `decl` may name: the declared *return* row —
/// `-> int ! {none}` in either spelling (`ret_type`'s own `'!' error_row` or
/// the postfix-row type). Parameter rows describe arguments, not raises.
#[must_use]
pub fn declared_raise_tags(decl: &FnDecl) -> Vec<String> {
    let mut tags = Vec::new();
    if let Some(ret) = &decl.ret {
        if let Some(row) = &ret.row {
            for entry in &row.entries {
                if let [segment] = entry.path.segments.as_slice() {
                    tags.push(segment.name.clone());
                }
            }
        }
        type_row_tags(&ret.ty, &mut tags);
    }
    tags
}

/// Every row tag a signature declares — return row and parameter rows alike —
/// into the module's pattern-resolution vocabulary.
fn collect_signature_tags(decl: &FnDecl, out: &mut std::collections::BTreeSet<String>) {
    out.extend(declared_raise_tags(decl));
    for param in &decl.params {
        if let crate::ast::ParamKind::Named { ty, .. } = &param.kind {
            let mut tags = Vec::new();
            type_row_tags(ty, &mut tags);
            out.extend(tags);
        }
    }
}

fn collect(unit: &Unit, module: &mut Module, file: &str, source: &str) {
    let mut scope = FileScope {
        file: file.to_owned(),
        ..FileScope::default()
    };
    for item in &unit.items {
        let visible = item.visibility.is_some();
        collect_item_refs(item, &mut scope);
        match &item.kind {
            ItemKind::Fn(decl) => {
                collect_signature_tags(decl, &mut module.row_tags);
                define(
                    module,
                    decl.name.name.clone(),
                    Def::Fn(Arc::new((**decl).clone())),
                    visible,
                    Some(decl.name.span),
                    file,
                );
            }
            ItemKind::Struct(def) => {
                if let Some(name) = &def.name {
                    define(
                        module,
                        name.name.clone(),
                        Def::Struct(def.clone()),
                        // wolf-interp#399: a type carries the visibility it
                        // was written with, as a function does, so a private
                        // one named from another module is E0304 at the
                        // member (`private_check`), in every position.
                        visible,
                        Some(name.span),
                        file,
                    );
                }
            }
            ItemKind::Binding(binding) => {
                if let crate::ast::PatKind::Binding(ident) = &*binding.pattern.kind {
                    define(
                        module,
                        ident.name.clone(),
                        Def::Binding(binding.clone()),
                        visible,
                        Some(ident.span),
                        file,
                    );
                    module.bindings.push(ident.name.clone());
                }
            }
            ItemKind::ExternLet(def) => {
                // `[abi.link.extern]` (wolf-lang#576): the name is defined, so a
                // reference resolves; the machines model no link, so
                // evaluating it is refused by name (`eval::value_of_def`).
                define(
                    module,
                    def.name.name.clone(),
                    Def::Opaque(LINK_SYMBOL),
                    visible,
                    Some(def.name.span),
                    file,
                );
            }
            ItemKind::ErrorAlias(alias) => {
                // `[gram.item.error]`: an item like any other — the name is
                // defined (so a second `error X` is E0302 and `X` resolves),
                // and the row is kept as written for the lints and the REPL.
                let name = alias.name.name.clone();
                define(
                    module,
                    name.clone(),
                    Def::Opaque("error"),
                    visible,
                    Some(alias.name.span),
                    file,
                );
                module
                    .error_aliases
                    .entry(name)
                    .or_insert_with(|| alias.row.clone());
            }
            ItemKind::TypeAlias(alias) => {
                // `type Name = struct { … }` defines a constructible type.
                match &alias.def {
                    crate::ast::TypeDef::Struct(def) => define(
                        module,
                        alias.name.name.clone(),
                        Def::Struct(def.clone()),
                        visible,
                        Some(alias.name.span),
                        file,
                    ),
                    crate::ast::TypeDef::Alias(ty)
                        if matches!(
                            &*ty.kind,
                            crate::ast::TypeKind::Prefixed {
                                kw: crate::ast::PrefixTypeKw::Distinct,
                                ..
                            }
                        ) =>
                    {
                        if let Some(target) = type_head_name(ty) {
                            module.distincts.insert(alias.name.name.clone(), target);
                        }
                        define(
                            module,
                            alias.name.name.clone(),
                            Def::Opaque("type"),
                            visible,
                            Some(alias.name.span),
                            file,
                        );
                    }
                    _ => define(
                        module,
                        alias.name.name.clone(),
                        Def::Opaque("type"),
                        visible,
                        Some(alias.name.span),
                        file,
                    ),
                }
            }
            ItemKind::Enum(def) => {
                if let Some(name) = &def.name {
                    define(
                        module,
                        name.name.clone(),
                        Def::Opaque("enum"),
                        visible,
                        Some(name.span),
                        file,
                    );
                    for variant in &def.variants {
                        module
                            .variants
                            .entry(variant.name.name.clone())
                            .or_default()
                            .push(name.name.clone());
                    }
                }
            }
            ItemKind::Trait(def) => {
                define(
                    module,
                    def.name.name.clone(),
                    Def::Opaque("trait"),
                    true,
                    Some(def.name.span),
                    file,
                );
                if let Some(crate::ast::Bound::Paths(paths)) = &def.alias {
                    module.trait_aliases.insert(
                        def.name.name.clone(),
                        paths
                            .iter()
                            .filter_map(|path| path.segments.last().map(|s| s.name.clone()))
                            .collect(),
                    );
                }
                for member in &def.members {
                    if let ItemKind::Fn(decl) = &member.kind {
                        module
                            .trait_members
                            .entry(def.name.name.clone())
                            .or_default()
                            .insert(decl.name.name.clone(), decl.clone());
                        if decl.body.is_some() {
                            collect_signature_tags(decl, &mut module.row_tags);
                            module
                                .trait_defaults
                                .entry(def.name.name.clone())
                                .or_default()
                                .insert(decl.name.name.clone(), Arc::new((**decl).clone()));
                        }
                    }
                }
            }
            ItemKind::Impl(def) => {
                // `impl X { … }` is an inherent impl; `impl Iter for X { … }`
                // implements the trait by name (`[gram.item.trait]`,
                // `[mem.iter.impl]`). Methods land under the subject type's
                // name; nothing here checks a type (face value).
                let subject = def.subject.as_ref().unwrap_or(&def.trait_or_subject);
                let trait_name = def
                    .subject
                    .is_some()
                    .then(|| type_head_name(&def.trait_or_subject))
                    .flatten();
                let subject_path = type_path(subject);
                let trait_path = match &def.subject {
                    Some(_) => type_path(&def.trait_or_subject),
                    None => Vec::new(),
                };
                if let Some(subject) = type_head_name(subject) {
                    if let Some(trait_name) = &trait_name {
                        module
                            .trait_links
                            .entry(subject.clone())
                            .or_default()
                            .push((subject_path.clone(), trait_path.clone()));
                        let traits = module.trait_impls.entry(subject.clone()).or_default();
                        if !traits.contains(trait_name) {
                            traits.push(trait_name.clone());
                        }
                    }
                    for member in &def.members {
                        if let ItemKind::Fn(decl) = &member.kind {
                            collect_signature_tags(decl, &mut module.row_tags);
                            module
                                .methods
                                .entry(subject.clone())
                                .or_default()
                                .entry(decl.name.name.clone())
                                .or_default()
                                .push(MethodDef {
                                    decl: Arc::new((**decl).clone()),
                                    trait_name: trait_name.clone(),
                                    subject: subject_path.clone(),
                                    trait_path: trait_path.clone(),
                                    impl_generics: def
                                        .generics
                                        .iter()
                                        .map(|generic| generic.name.name.clone())
                                        .collect(),
                                });
                        }
                    }
                }
            }
            ItemKind::Use(decl) => collect_use(decl, module, &mut scope, source),
            ItemKind::ImportC(header) => {
                let name = header
                    .parts
                    .iter()
                    .filter_map(|part| match part {
                        crate::ast::StrPart::Text(text) => Some(text.as_str()),
                        crate::ast::StrPart::Interp(_) => None,
                    })
                    .collect::<String>();
                if !module.c_headers.contains(&name) {
                    module.c_headers.push(name);
                }
            }
        }
    }
    module.scopes.push(scope);
}

fn collect_use(
    decl: &crate::ast::UseDecl,
    module: &mut Module,
    scope: &mut FileScope,
    source: &str,
) {
    // The decl through its line terminator — the counterparty's E0303 span
    // shape, observed at pin 67c977f: `[18,28]` on `use alpha\n`.
    let end = source
        .get(decl.span.end..)
        .and_then(|rest| rest.find('\n'))
        .map_or(source.len(), |at| decl.span.end + at + 1);
    let decl_span = Span::new(decl.span.start, end);
    let path_segments: Vec<String> = decl.path.segments.iter().map(|s| s.name.clone()).collect();
    let mut bind = |name: String, name_span: Span, segments: Vec<String>, module: &mut Module| {
        scope.uses.push(UseRef {
            name: name.clone(),
            name_span,
            decl_span,
            function: None,
            item: None,
        });
        module.use_paths.push((name.clone(), segments));
        module.uses.push(name);
    };
    // `use std.fs` and friends name the ambient prelude when no std root is
    // configured — the loader tries the directories and simply finds nothing.
    // With a std root (issue #6), the recorded path resolves against it.
    let head = decl.path.segments.first().cloned();
    if decl.list.is_empty() {
        let bound = decl.alias.as_ref().map_or_else(
            || decl.path.segments.last().cloned(),
            |alias| Some(alias.clone()),
        );
        if let Some(bound) = bound {
            bind(bound.name.clone(), bound.span, path_segments, module);
        }
    } else {
        for item in &decl.list {
            let mut segments = path_segments.clone();
            segments.push(item.name.clone());
            bind(item.name.clone(), item.span, segments, module);
        }
    }
    // `use math as renamed` binds `renamed` and nothing else (wolf-interp
    // #299): the directory loads under the alias, and `math.value()` is the
    // compiler's unresolved name. A dotted path keeps its head, as before.
    let aliased_head = decl.alias.is_some() && decl.list.is_empty() && decl.path.is_single();
    if let Some(head) = head
        && !aliased_head
        && !module.uses.contains(&head.name)
    {
        module.uses.push(head.name);
    }
}

fn define(
    module: &mut Module,
    name: String,
    def: Def,
    visible: bool,
    span: Option<Span>,
    file: &str,
) {
    match module.items.entry(name.clone()) {
        std::collections::btree_map::Entry::Vacant(slot) => {
            slot.insert((def, visible));
            module.item_files.insert(name, file.to_owned());
        }
        std::collections::btree_map::Entry::Occupied(mut slot) => {
            // the directory-module rule: every `.lu` file in a directory is ONE module, so a second
            // definition is a duplicate, not a shadow. The compiler rejects it
            // (E0302); [`resolve_check`] reports it at the resolve rung, and
            // the ambiguity marker keeps dispatch honest for callers that
            // bypass the check (`load` consumers running a single buffer).
            slot.insert((Def::Ambiguous, visible));
            if let Some(again) = span {
                module.dups.push(DupDef {
                    name,
                    again,
                    file: file.to_owned(),
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The resolve rung: the module laws (E0302–E0305)
// ---------------------------------------------------------------------------

/// Runs the module-law checks the `resolve` rung owns and returns the first
/// failure as a protocol-shaped diagnostic.
///
/// Check order is fixed and deterministic: cycle (E0303), duplicate (E0302),
/// private access (E0304), unused import (E0305), `let` reassignment (E0410),
/// call-site mode (E1007), take-mode reuse (E1001, issue #48), then the
/// pin-`f0da6e6` tier statics — raw signature boundary (E1302), the unsafe
/// ring plus the cast matrix's bool column, char indexing, format specs, and
/// the wolf-lang `3d5cee6` `else` handler row-coverage rule
/// (E1301/E0805/E0411/E0412/E0413/E0809, one source-order body walk). Each
/// corpus law file exercises exactly one; a program violating several
/// reports the first in this order, which is a defensible choice the spec
/// does not pin.
#[must_use]
/// `[gram.expr.variant]` (wolf-lang#348; wolf-interp#118's first clause) — a
/// variant value is spelled with its enum.
///
/// `Ordering.Less` names both, because the variant belongs to its enum. A
/// BARE capitalized name in value position is an error row tag's spelling
/// (`[gram.expr.tagident]`), so a bare `Less` that no local, item,
/// import or declared row resolves is **E0301** — and when an enum this
/// module declares carries a variant of that name, the diagnostic names the
/// enum and offers `Ordering.` as the edit, machine-applicable when exactly
/// one such enum exists.
///
/// **What this must not touch, and why it does not.** lupin's "an unresolved
/// capitalized name is a row tag" posture (`eval::eval_path_expr`) is
/// load-bearing across the corpus — #116 priced this clause as the risky one
/// for exactly that reason. The refusal is therefore gated on
/// `module.variants`, not on capitalization: a name is refused only when an
/// enum of this module actually declares it as a variant. Measured over the
/// 654-file corpus at this pin, eight files return a bare capitalized name as
/// a row tag (`return Failed`, `return Boom`, `return Timeout`, …) and **not
/// one of those names is a declared variant**, so the gate leaves all eight
/// alone. Thirteen files declare an enum and twelve of them already spell
/// every variant VALUE qualified, using bare names only in `match` arms.
/// The blast radius is one file, `typecheck/variant_bare_value.lu`, which is
/// the witness.
///
/// A `match` arm is the other position and keeps the bare name
/// (`[gram.pat.nullary]`): there the scrutinee's type already says which enum.
/// `FileScope::bare_caps` is fed from the expression-path arm alone, so an
/// arm can never reach here.
///
/// Runs LAST in the chain: a file that trips an older check keeps the
/// diagnostic it had, so adding this moves no row but the witness's.
fn variant_value_check(program: &Program) -> Option<Diag> {
    let mut earliest: Option<Diag> = None;
    for module in program.modules.values() {
        for scope in &module.scopes {
            for (name, span) in &scope.bare_caps {
                let Some(enums) = module.variants.get(name) else {
                    continue;
                };
                if enums.is_empty() {
                    continue;
                }
                // Everything that DOES resolve the name, in the order
                // `[gram.expr.variant]` states: a local, an item, an import,
                // a module. A declared row tag reaches none of these and is
                // excluded by the `variants` gate above instead.
                if scope.binders.contains(name)
                    || module.items.contains_key(name)
                    || module.uses.iter().any(|bound| bound == name)
                    || program.modules.contains_key(name)
                {
                    continue;
                }
                let sole = (enums.len() == 1).then(|| enums[0].clone());
                let message = match &sole {
                    Some(owner) => format!(
                        "a variant value is spelled with its enum: write `{owner}.{name}`. A bare                          capitalized name in value position is an error row tag's spelling                          (`[gram.expr.tagident]`), and no local, item, import or module resolves                          `{name}` here"
                    ),
                    None => format!(
                        "a variant value is spelled with its enum, and `{name}` is a variant of                          {} enums in this module ({}), so no single edit is machine-applicable",
                        enums.len(),
                        enums.join(", ")
                    ),
                };
                let mut diag = Diag::new("E0301", *span, "gram.expr.variant", message)
                    .in_file(scope.file.clone());
                if let Some(owner) = sole {
                    diag =
                        diag.with_help(crate::diag::Help::insert(span.start, format!("{owner}.")));
                }
                if earliest
                    .as_ref()
                    .is_none_or(|held| span.start < held.span.start)
                {
                    earliest = Some(diag);
                }
            }
        }
    }
    earliest
}

/// `[gram.expr.tagident]` (#363, wolf-lang#1085) — a bare name that no
/// error row takes is not a tag.
///
/// A capitalized name that nothing declares reads as an error tag, and a tag
/// is a value only where an error row takes it: as the operand of `return` or
/// the tail of a function that can fail, a call argument against a row, an
/// annotated `let`. Anywhere else the name names nothing, and the compiler
/// says E0301 at it ("nothing named `OPEN` is in scope"), where this machine
/// used to read it as a tag value and run (`error: OPEN`, exit 1). A tag the
/// function does spell in some row, used in a function whose result cannot
/// fail, is the compiler's E0604.
///
/// **What this must not touch.** A raise in a fallible function stays a
/// raise, and a fallible function's own tag anywhere else is left to the
/// machine (`[type.unit.discard]` discards one in a unit position). A call
/// argument, an annotated `let`'s initializer and a closure's body may meet a
/// row this machine cannot see, so a name there is left alone: the check errs
/// toward saying nothing. A name resolves as the variant check's do (a binder
/// of the file, an item, an import, a module), and also as an ambient name, a
/// generic parameter of its function, a variant (the variant check's own) or
/// an error-set alias.
///
/// Runs after the variant check, so a bare variant keeps its E0301 and fix.
fn undeclared_tag_check(program: &Program) -> Option<Diag> {
    let mut earliest: Option<Diag> = None;
    for module in program.modules.values() {
        for scope in &module.scopes {
            for site in &scope.tag_sites {
                let func = site.func.map(|f| &scope.tag_fns[f]);
                let name = site.name.as_str();
                let resolved = scope.binders.contains(name)
                    || module.items.contains_key(name)
                    || module.uses.iter().any(|bound| bound == name)
                    || scope.uses.iter().any(|u| u.name == name)
                    || program.modules.contains_key(name)
                    || module.variants.contains_key(name)
                    || module.error_aliases.contains_key(name)
                    || crate::eval::builtin::AMBIENT_NAMES.contains(&name)
                    || name == "Self"
                    || func.is_some_and(|f| f.generics.contains(name));
                if resolved {
                    continue;
                }
                let Some(func) = func else { continue };
                let diag = if func.row_tags.contains(name) {
                    if func.fallible || site.lenient {
                        continue;
                    }
                    Diag::new(
                        "E0604",
                        site.span,
                        "gram.expr.tagident",
                        format!(
                            "`{name}` is an error tag, and `{f}` cannot fail: its signature \
                             declares no error row, so the error would have nowhere to go; \
                             make `{f}` fallible (`! {{{name}}}`), or handle the error with \
                             `else`",
                            f = func.name
                        ),
                    )
                } else {
                    if site.lenient || (func.fallible && site.raise) {
                        continue;
                    }
                    let advice = if func.fallible {
                        format!("; to raise it as an error here, write `return {name}`")
                    } else if site.raise {
                        format!(
                            "; if it is an error, make `{}` fallible (`-> !T`): it returns \
                             no error row",
                            func.name
                        )
                    } else {
                        String::new()
                    };
                    Diag::new(
                        "E0301",
                        site.span,
                        "gram.expr.tagident",
                        format!(
                            "nothing named `{name}` is in scope: a bare capitalized name that \
                             names nothing is read as an error tag, and no error row takes \
                             one here. If `{name}` is a constant, declare it, or import the \
                             module that defines it{advice}"
                        ),
                    )
                };
                let diag = diag.in_file(scope.file.clone());
                if earliest
                    .as_ref()
                    .is_none_or(|held| site.span.start < held.span.start)
                {
                    earliest = Some(diag);
                }
            }
        }
    }
    earliest
}

/// The resolve rung's first refusal, when there is one ([`resolve_refusal`]).
pub fn resolve_check(program: &Program) -> Option<Diag> {
    resolve_refusal(program).and_then(|diags| diags.into_iter().next())
}

/// The resolve rung's refusal: the first check in the chain that finds
/// anything decides. A check that judges one family reports every finding of
/// it, as the compiler lists them (#356: the error-row diagnostics the load
/// recorded, E0302 for a member declared twice, E0404 for each cycle, and
/// E0827, E0828 and E0401 over patterns); every other check reports its first.
/// The first diagnostic returned is the record's verdict.
pub fn resolve_refusal(program: &Program) -> Option<Vec<Diag>> {
    fn one(diag: Option<Diag>) -> Option<Vec<Diag>> {
        diag.map(|diag| vec![diag])
    }
    fn all(diags: Vec<Diag>) -> Option<Vec<Diag>> {
        (!diags.is_empty()).then_some(diags)
    }
    one(cycle_check(program))
        .or_else(|| all(error_alias_check(program)))
        .or_else(|| one(dup_check(program)))
        // #356 (`[gram.item.type.names]`): the item collector's other half.
        .or_else(|| all(member_dup_check(program)))
        .or_else(|| one(private_check(program)))
        .or_else(|| one(unused_check(program)))
        // wolf-interp#398: a `use` binds for its file.
        .or_else(|| one(use_scope_check(program)))
        .or_else(|| one(reassign_check(program)))
        .or_else(|| one(mode_check(program)))
        .or_else(|| one(move_check(program)))
        .or_else(|| one(unsafe_sig_check(program)))
        // #201: E1307, E1308, E1309 — wolf-lang#564's and wolf-lang#593's resolve-phase codes,
        // before the ring's E1301 (typecheck) in the tier walk.
        .or_else(|| one(crate::rawops::raw_op_check(program)))
        .or_else(|| one(tier_check(program)))
        .or_else(|| one(scalar_check(program)))
        .or_else(|| one(list_lit_check(program)))
        .or_else(|| one(tail_check(program)))
        .or_else(|| one(never_check(program)))
        .or_else(|| one(bound_check(program)))
        .or_else(|| one(row_operand_check(program)))
        .or_else(|| one(annotation_check(program)))
        .or_else(|| one(variant_value_check(program)))
        // #363: `[gram.expr.tagident]`'s E0301 and E0604, after the variant
        // check so a bare variant keeps its own E0301.
        .or_else(|| one(undeclared_tag_check(program)))
        // #168: `[type.row.defer]`'s E0611 and `[type.row.match]`'s E0801,
        // last in the chain so a file that trips an older check keeps the
        // diagnostic it had.
        .or_else(|| one(crate::rowmatch::defer_try_check(program)))
        .or_else(|| one(crate::rowmatch::row_match_check(program)))
        // #172: `[type.unit.context]`'s static half (wolf-interp#103) and
        // `[mem.str.ws]`'s arity (wolf-interp#125), then `str` and `bool` in
        // the declared-scalar lattice (wolf-interp#138), last in the chain
        // for the same reason.
        .or_else(|| one(tier_late_check(program)))
        .or_else(|| one(scalar_wide_check(program)))
        // #189: `errdefer` in a function that cannot fail is E0607
        // (wolf-interp#179's second half), last for the same reason.
        .or_else(|| one(crate::rowmatch::errdefer_unit_check(program)))
        // #356: `[type.rec]`'s E0404, a declaration's own refusal, then
        // `[gram.pat.names]`'s E0827 and `[gram.pat.or]`'s E0828 and E0401
        // over every pattern, last in the chain for the same reason.
        .or_else(|| all(crate::recursion::check(program)))
        .or_else(|| all(crate::rowmatch::pattern_names_check(program)))
        // wolf-interp#402 and #404: `[mem.tier0.mode.read]`'s static rule,
        // E1002 for a `read` parameter's value returned or stored into a
        // `mut` parameter. Last in the chain: the compiler finds it at its
        // memory rung, after every other refusal here.
        .or_else(|| one(crate::lend::read_param_escape_check(program)))
        // #435: `[mem.list.copy-within]`'s E1017, a memory-rung code like
        // E1002, last for the same reason.
        .or_else(|| one(copy_within_check(program)))
}

/// `[type.list.lit]` (wolf-lang#357, wolf-lang#154; wolf-interp#106) — the list
/// literal's static half, at the width this machine can state it.
///
/// Three clauses, one walk over every body (items, methods, closures):
///
/// - `[type.list.lit.elem]` **the first element fixes the type and the
///   FIRST element that does not fit is the error site** — E0401 at that
///   element, with the first element's span as the "because"; never the
///   whole literal and never the last element. The comparison is between
///   literal SHAPES (`1` is an int, `"two"` a str, `'c'` a char, `[…]` a
///   list …): a name, a call, a member read has no shape this pass can see,
///   and an element it cannot classify never refuses — the sema boundary's
///   rule that a guess never becomes a diagnostic.
/// - `[type.list.lit.expect]` an annotated `let`/`var` pushes its element
///   type into every element (`let xs: List[str] = [1]` is E0401 at the
///   `1`), and an annotation that is not a `List` is E0401 at the literal
///   (`let n: int = [1]`) — the shape is wrong before the contents are.
///   Only the annotation is read here: a call argument, a field
///   initializer and a declared return supply a context this pass does
///   not check, which is the permissive direction.
/// - `[type.list.lit.empty]` **bare `let xs = []` is E0419**, at the
///   literal, and the message spells the annotation for THIS binding. It
///   is the one position nothing supplies an element type to; `[]` in a
///   call argument, a field, a return or an annotated binding takes its
///   type from there and is not refused.
fn list_lit_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let methods = module
            .methods
            .values()
            .flat_map(|by_name| by_name.values().flatten())
            .map(|method| &*method.decl);
        let items = module.items.values().filter_map(|(def, _)| match def {
            Def::Fn(decl) => Some(&**decl),
            _ => None,
        });
        let mut walk = ListLitWalk { found: None };
        for decl in items.chain(methods) {
            if let Some(body) = &decl.body {
                walk.block(body);
                if let Some(diag) = walk.found.take() {
                    return Some(diag);
                }
            }
        }
    }
    None
}

/// What a list element spells, when a literal spells it outright.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LitShape {
    Int,
    Float,
    Str,
    Char,
    Bool,
    List,
}

impl LitShape {
    fn name(self) -> &'static str {
        match self {
            LitShape::Int => "int",
            LitShape::Float => "float",
            LitShape::Str => "str",
            LitShape::Char => "char",
            LitShape::Bool => "bool",
            LitShape::List => "List",
        }
    }

    /// The shape an expression spells, or `None` when it names, calls or
    /// projects — anything whose type this pass would have to guess.
    fn of(expr: &Expr) -> Option<LitShape> {
        match &*expr.kind {
            ExprKind::Int(_) => Some(LitShape::Int),
            ExprKind::Float(_) => Some(LitShape::Float),
            ExprKind::Str(_) => Some(LitShape::Str),
            ExprKind::Char(_) => Some(LitShape::Char),
            ExprKind::Bool(_) => Some(LitShape::Bool),
            ExprKind::List(_) => Some(LitShape::List),
            ExprKind::Group(inner) => LitShape::of(inner),
            ExprKind::Unary {
                op: UnOp::Neg,
                operand,
            } => match LitShape::of(operand) {
                shape @ Some(LitShape::Int | LitShape::Float) => shape,
                _ => None,
            },
            _ => None,
        }
    }

    /// The shape an annotation's element type names: `int` and its widths,
    /// `f32`/`f64`, `str`, `char`, `bool`, `List[…]`. A `byte` names none
    /// (it adopts no literal; `scalar_check` owns that refusal), and so does
    /// a user type, an alias or a generic parameter.
    fn of_type(ty: &Type) -> Option<LitShape> {
        match &*ty.kind {
            TypeKind::Path { path, args } if path.segments.len() == 1 => {
                match path.segments[0].name.as_str() {
                    "int" | "i8" | "i16" | "i32" | "i64" | "i128" | "uint" | "u8" | "u16"
                    | "u32" | "u64" | "u128" => Some(LitShape::Int),
                    "f32" | "f64" => Some(LitShape::Float),
                    "str" => Some(LitShape::Str),
                    "char" => Some(LitShape::Char),
                    "bool" => Some(LitShape::Bool),
                    "List" if args.len() == 1 => Some(LitShape::List),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// The element type an annotation pushes into a literal: `List[T]` gives
/// `T`; anything else that names a known non-list type refuses the literal.
enum ListExpect<'a> {
    /// No annotation: the literal's own first element fixes the type.
    Own,
    /// `List[T]`, with `T` — the element type flows in.
    Elem(&'a Type),
    /// A known type that is not a `List`.
    NotList,
    /// A type this pass cannot read (an alias, a generic, a path).
    Unknown,
}

fn list_expect(ty: Option<&Type>) -> ListExpect<'_> {
    let Some(ty) = ty else {
        return ListExpect::Own;
    };
    match &*ty.kind {
        TypeKind::Path { path, args } if path.segments.len() == 1 => {
            let head = path.segments[0].name.as_str();
            if head == "List" {
                return match args.as_slice() {
                    [TypeArg::Type(elem)] => ListExpect::Elem(elem),
                    _ => ListExpect::Unknown,
                };
            }
            if BUILTIN_SCALAR_TYPES.contains(&head)
                || matches!(head, "Map" | "Set" | "Option" | "Pool" | "range")
            {
                ListExpect::NotList
            } else {
                ListExpect::Unknown
            }
        }
        TypeKind::Tuple(_) | TypeKind::Fn { .. } | TypeKind::Dyn(_) | TypeKind::Region => {
            ListExpect::NotList
        }
        _ => ListExpect::Unknown,
    }
}

struct ListLitWalk {
    found: Option<Diag>,
}

impl ListLitWalk {
    fn block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            if self.found.is_some() {
                return;
            }
            match &stmt.kind {
                StmtKind::Binding(binding) => self.binding(binding),
                StmtKind::Assign { place, value, .. } => {
                    self.expr(place);
                    self.expr(value);
                }
                StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => self.expr(expr),
                StmtKind::AssumeNoalias(operands) => {
                    for operand in operands {
                        self.expr(operand);
                    }
                }
                StmtKind::Item(item) => {
                    if let ItemKind::Fn(decl) = &item.kind
                        && let Some(body) = &decl.body
                    {
                        self.block(body);
                    }
                }
            }
        }
        if let Some(tail) = &block.tail {
            self.expr(tail);
        }
    }

    fn binding(&mut self, binding: &crate::ast::Binding) {
        if let ExprKind::List(items) = &*binding.value.kind {
            let name = match &*binding.pattern.kind {
                PatKind::Binding(ident) => ident.name.clone(),
                _ => "xs".to_owned(),
            };
            let keyword = match binding.kind {
                BindingKind::Let => "let",
                BindingKind::Var => "var",
                BindingKind::Const => "const",
            };
            match list_expect(binding.ty.as_ref()) {
                ListExpect::Own if items.is_empty() => {
                    self.found = Some(Diag::new(
                        "E0419",
                        binding.value.span,
                        "type.list.lit.empty",
                        format!(
                            "`{name}` binds an empty list literal and nothing here says what it \
                             holds: `[]` takes its element type from the context, and a bare \
                             `{keyword}` is the one position that supplies none \
                             (`[type.list.lit.empty]`) — annotate the binding, \
                             `{keyword} {name}: List[T] = []`, with the element type in place \
                             of `T`"
                        ),
                    ));
                    return;
                }
                ListExpect::Own | ListExpect::Unknown => {}
                ListExpect::Elem(elem) => {
                    if let Some(want) = LitShape::of_type(elem)
                        && let Some(diag) = misfit(items, Some((want, elem.span)))
                    {
                        self.found = Some(diag);
                        return;
                    }
                }
                ListExpect::NotList => {
                    self.found = Some(Diag::new(
                        "E0401",
                        binding.value.span,
                        "type.list.lit.expect",
                        format!(
                            "`{name}` is declared as something that is not a `List`, and a \
                             list literal builds a `List` and nothing else \
                             (`[type.list.lit.expect]`): the shape is wrong before the \
                             elements are read"
                        ),
                    ));
                    return;
                }
            }
        }
        self.expr(&binding.value);
    }

    fn expr(&mut self, expr: &Expr) {
        if self.found.is_some() {
            return;
        }
        match &*expr.kind {
            ExprKind::List(items) => {
                if let Some(diag) = misfit(items, None) {
                    self.found = Some(diag);
                    return;
                }
                for item in items {
                    self.expr(item);
                }
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Closure { body, .. } => self.expr(body),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Wildcard
            | ExprKind::Path(_)
            | ExprKind::Continue
            | ExprKind::RegionValue { .. }
            | ExprKind::UnsafeC { .. } => {}
            ExprKind::Str(lit) => {
                for part in &lit.parts {
                    if let StrPart::Interp(interp) = part {
                        self.expr(&interp.expr);
                    }
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for field in fields {
                    self.expr(&field.value);
                }
            }
            ExprKind::Tuple(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            ExprKind::Group(inner)
            | ExprKind::Try(inner)
            | ExprKind::FromEnd(inner)
            | ExprKind::Freeze(inner)
            | ExprKind::Unary { operand: inner, .. }
            | ExprKind::Cast { expr: inner, .. }
            | ExprKind::Member { base: inner, .. }
            | ExprKind::ModedReceiver { place: inner, .. } => self.expr(inner),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    self.expr(&arg.expr);
                }
            }
            ExprKind::BracketApply { base, args, .. } => {
                self.expr(base);
                for arg in args {
                    if let IndexArg::Value(arg) = arg {
                        self.expr(&arg.expr);
                    }
                }
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start);
                }
                if let Some(end) = end {
                    self.expr(end);
                }
            }
            ExprKind::ElseDefault {
                expr: inner,
                handler,
            } => {
                self.expr(inner);
                match &**handler {
                    ElseHandler::Block(block) => self.block(block),
                    ElseHandler::Expr(fallback) | ElseHandler::Handler { body: fallback, .. } => {
                        self.expr(fallback);
                    }
                }
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.expr(cond);
                self.block(then);
                if let Some(otherwise) = otherwise {
                    self.expr(otherwise);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::For { iter, body, .. } => {
                self.expr(iter);
                self.block(body);
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::Loop { body }
            | ExprKind::RegionSugar { body, .. }
            | ExprKind::In { body, .. }
            | ExprKind::Scope { body, .. }
            | ExprKind::Unsafe { body }
            | ExprKind::When { body, .. } => self.block(body),
            ExprKind::Return(value) | ExprKind::Break(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::SpawnProc { args, .. } => {
                for arg in args {
                    self.expr(&arg.expr);
                }
            }
            ExprKind::Select { arms } => {
                for arm in arms {
                    match &arm.kind {
                        SelectArmKind::Recv { channel, .. } => self.expr(channel),
                        SelectArmKind::Timeout(deadline) => self.expr(deadline),
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::Asm { operands, .. } => {
                for operand in operands {
                    self.expr(&operand.value);
                }
            }
            ExprKind::Borrow { place, from } => {
                self.expr(place);
                self.expr(from);
            }
        }
    }
}

/// `[type.list.lit.elem]`: the first element that does not fit. With an
/// `expected` shape (from an annotation, `[type.list.lit.expect]`) every
/// element is checked against it and the "because" is the annotation;
/// without one the first classifiable element fixes the shape and is the
/// "because". An element with no readable shape neither fixes nor fails.
fn misfit(items: &[Expr], expected: Option<(LitShape, Span)>) -> Option<Diag> {
    let mut fixed: Option<(LitShape, Span, &str)> =
        expected.map(|(shape, span)| (shape, span, "the declared element type"));
    for item in items {
        let Some(shape) = LitShape::of(item) else {
            continue;
        };
        match fixed {
            None => fixed = Some((shape, item.span, "the first element")),
            Some((want, because, who)) if want != shape => {
                return Some(
                    Diag::new(
                        "E0401",
                        item.span,
                        if expected.is_some() {
                            "type.list.lit.expect"
                        } else {
                            "type.list.lit.elem"
                        },
                        format!(
                            "this element is a `{}` in a list of `{}`: {who} fixes the element \
                             type and every element unifies with it, left to right \
                             (`[type.list.lit.elem]`)",
                            shape.name(),
                            want.name()
                        ),
                    )
                    .with_help(Help {
                        span: because,
                        note: format!("because {who} is a `{}`", want.name()),
                    }),
                );
            }
            Some(_) => {}
        }
    }
    None
}

/// `[type.err.alias]` (wolf-lang#357, wolf-lang#36; wolf-interp#106): the refusals
/// [`expand_error_aliases`] recorded while rewriting the module's rows —
/// E0610 for a cycle, E0601 for a payload on an alias entry, and since #356
/// E0601 for a tag a row spells twice and E0609 for a tag an alias brings
/// with another payload — reported at the resolve rung, every one, earliest
/// span first, right after the import-cycle check they are the sibling of.
fn error_alias_check(program: &Program) -> Vec<Diag> {
    let mut diags: Vec<Diag> = program
        .modules
        .values()
        .flat_map(|module| module.alias_diags.iter())
        .cloned()
        .collect();
    diags.sort_by_key(|diag| diag.span.start);
    diags
}

/// Rewrites every error row in `units` through the module's error-set
/// aliases, so that downstream nothing ever sees an alias name in a row.
///
/// **An alias is a spelling, never a type** (`[type.err.alias.transparent]`):
/// `T ! IoErrors` and `T ! {none, parse}` are the SAME type, and the way to
/// make two machines agree on that by construction is to make the spelling
/// disappear where it is read. Every reader of a row — the raise-tag
/// vocabulary (`[gram.expr.tagident]`), `?`'s widening, the `else` handler
/// coverage, the lints, every rendered type in a diagnostic
/// (`[type.err.alias.diag]`) — then works on tags, as it always did.
///
/// **Aliases compose by naming** (`[type.err.alias.union]`): a row entry
/// whose single-segment path names an alias in this module contributes that
/// alias's tags; every other path is a tag. The union is
/// `[gram.type.row.flatten]`'s — a repeated tag is one tag, first spelling
/// kept. The alias check diagnoses conflicting payloads here; the row
/// walk checks a function's nested result layers. An alias entry carries no payload of its own:
/// `{IoErrors(int)}` is **E0601** at the entry.
///
/// **A cycle is E0610** (`[type.err.alias.cycle]`), reported once, at the
/// entry that closes it, with the loop named in full — the tri-colour walk
/// `cycle_check` runs over imports, in declaration order. Any terminating
/// depth is fine. (The clause's prose says "E0515" at the v0.2.14 pin; the
/// diagnostic registry, `docs/diagnostics.md`, the compiler and the witness
/// `rows/negative/error_alias_cycle.lu` all say E0610, which is the code
/// here; the prose nit is filed upstream.) A cycle's aliases expand to what
/// terminates below them, so the program still loads and the refusal is
/// the one diagnostic.
///
/// Returns the refusals; the rows are rewritten either way.
pub fn expand_error_aliases(units: &mut [Unit]) -> Vec<Diag> {
    use crate::ast::{ErrorRow, RowEntry};

    // 1. The aliases, in declaration order across the module's files. A
    //    name declared twice is `dup_check`'s E0302; the first wins here.
    let mut order: Vec<String> = Vec::new();
    let mut declared: BTreeMap<String, ErrorRow> = BTreeMap::new();
    for unit in units.iter() {
        for item in &unit.items {
            if let ItemKind::ErrorAlias(alias) = &item.kind
                && !declared.contains_key(&alias.name.name)
            {
                order.push(alias.name.name.clone());
                declared.insert(alias.name.name.clone(), alias.row.clone());
            }
        }
    }
    // #356 (`[gram.type.row.dup]`): every row is judged for a tag it spells
    // twice, with or without an alias in the module. A name a `use` binds may
    // be a foreign alias, which only `expand_foreign_aliases` can read, so it
    // is never judged as a tag here.
    let bound: Vec<BTreeSet<String>> = units.iter().map(use_bound_names).collect();
    if declared.is_empty() {
        let flat = BTreeMap::new();
        let private = BTreeSet::new();
        let mut diags = Vec::new();
        for (unit, bound) in units.iter_mut().zip(&bound) {
            let mut judge = RowRewriter {
                flat: &flat,
                private: &private,
                diags: Vec::new(),
                changed: false,
                spelled: BTreeSet::new(),
                judge: Some(bound),
                rewrite: false,
            };
            for item in &mut unit.items {
                judge.item(item);
            }
            diags.extend(judge.diags);
        }
        diags.sort_by_key(|d| d.span.start);
        return diags;
    }
    let mut diags = Vec::new();

    // 2. E0601 — an alias entry with a payload, wherever the entry sits.
    //    (Checked over the alias rows here; ordinary rows are checked in the
    //    rewrite below, where every row passes.)
    let alias_of = |entry: &RowEntry| -> Option<String> {
        match entry.path.segments.as_slice() {
            [segment] if declared.contains_key(&segment.name) => Some(segment.name.clone()),
            _ => None,
        }
    };
    let payload_refusal = |entry: &RowEntry, name: &str| -> Diag {
        Diag::new(
            "E0601",
            entry.span,
            "type.err.alias.union",
            format!(
                "`{name}` is an error-set alias and carries no payload of its own: the tags it \
                 names already declare what they carry, so `{name}(…)` adds nothing a row can \
                 hold (`[type.err.alias.union]`)"
            ),
        )
    };

    // 3. The cycle walk: tri-colour DFS over alias → alias edges, in
    //    declaration order, the back edge reported at the ENTRY that closes
    //    the loop, the loop spelled out from where it starts.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        White,
        Grey,
        Black,
    }
    let mut marks: BTreeMap<String, Mark> =
        declared.keys().map(|k| (k.clone(), Mark::White)).collect();
    let mut path: Vec<String> = Vec::new();
    fn visit(
        name: &str,
        declared: &BTreeMap<String, ErrorRow>,
        marks: &mut BTreeMap<String, Mark>,
        path: &mut Vec<String>,
        diags: &mut Vec<Diag>,
    ) {
        marks.insert(name.to_owned(), Mark::Grey);
        path.push(name.to_owned());
        let row = &declared[name];
        for entry in &row.entries {
            let [segment] = entry.path.segments.as_slice() else {
                continue;
            };
            let Some(mark) = marks.get(&segment.name).copied() else {
                continue; // a tag, not an alias
            };
            match mark {
                Mark::White => visit(&segment.name, declared, marks, path, diags),
                Mark::Grey => {
                    let start = path.iter().position(|p| p == &segment.name).unwrap_or(0);
                    let mut loop_names: Vec<&str> =
                        path[start..].iter().map(String::as_str).collect();
                    loop_names.push(&segment.name);
                    let self_loop = path.len() - start == 1;
                    diags.push(Diag::new(
                        "E0610",
                        entry.span,
                        "type.err.alias.cycle",
                        if self_loop {
                            format!(
                                "the error-set alias `{}` names itself: an alias is a spelling for \
                                 the tags it lists, and a loop lists none (`[type.err.alias.cycle]`)",
                                segment.name
                            )
                        } else {
                            format!(
                                "the error-set alias `{}` names itself through `{}`: an alias is a \
                                 spelling for the tags it lists, and a loop lists none \
                                 (`[type.err.alias.cycle]`)",
                                segment.name,
                                loop_names.join("` → `")
                            )
                        },
                    ));
                }
                Mark::Black => {}
            }
        }
        path.pop();
        marks.insert(name.to_owned(), Mark::Black);
    }
    for name in &order {
        if marks[name] == Mark::White {
            visit(name, &declared, &mut marks, &mut path, &mut diags);
        }
    }
    for name in &order {
        for entry in &declared[name].entries {
            if let Some(inner) = alias_of(entry)
                && !entry.payload.is_empty()
            {
                diags.push(payload_refusal(entry, &inner));
            }
        }
    }

    // 4. Each alias's flattened tags, memoized; a cycle is cut where it
    //    closes (the diagnostic above is the one report of it).
    let mut flat: BTreeMap<String, Vec<RowEntry>> = BTreeMap::new();
    fn flatten(
        name: &str,
        declared: &BTreeMap<String, ErrorRow>,
        flat: &mut BTreeMap<String, Vec<RowEntry>>,
        visiting: &mut Vec<String>,
    ) -> Vec<RowEntry> {
        if let Some(done) = flat.get(name) {
            return done.clone();
        }
        if visiting.iter().any(|v| v == name) {
            return Vec::new();
        }
        visiting.push(name.to_owned());
        let mut out: Vec<RowEntry> = Vec::new();
        for entry in &declared[name].entries {
            let nested = match entry.path.segments.as_slice() {
                [segment] if declared.contains_key(&segment.name) => {
                    Some(flatten(&segment.name, declared, flat, visiting))
                }
                _ => None,
            };
            match nested {
                Some(tags) => {
                    for tag in tags {
                        if !out.iter().any(|e| same_tag(&e.path, &tag.path)) {
                            out.push(tag);
                        }
                    }
                }
                None => {
                    if !out.iter().any(|e| same_tag(&e.path, &entry.path)) {
                        out.push(entry.clone());
                    }
                }
            }
        }
        visiting.pop();
        flat.insert(name.to_owned(), out.clone());
        out
    }
    for name in &order {
        flatten(name, &declared, &mut flat, &mut Vec::new());
    }

    // #356: each alias's own row, judged where it is declared, used or not
    // (`[gram.type.row.dup]`, `[type.err.alias.union]`): a tag it spells
    // twice is E0601, and a tag a named alias brings with another payload is
    // E0609, as in any row.
    let every_bound: BTreeSet<String> = bound.iter().flatten().cloned().collect();
    let private = BTreeSet::new();
    for name in &order {
        let mut judge = RowRewriter {
            flat: &flat,
            private: &private,
            diags: Vec::new(),
            changed: false,
            spelled: BTreeSet::new(),
            judge: Some(&every_bound),
            rewrite: false,
        };
        judge.judge_row(&declared[name]);
        diags.extend(judge.diags);
    }

    // 5. The rewrite: every row in every unit, alias entries spliced out for
    //    their tags, each judged first. The alias items themselves are left
    //    as written (the REPL and the lints read them by name).
    for (unit, bound) in units.iter_mut().zip(&bound) {
        let mut rewriter = RowRewriter {
            flat: &flat,
            private: &private,
            diags: Vec::new(),
            changed: false,
            spelled: BTreeSet::new(),
            judge: Some(bound),
            rewrite: true,
        };
        for item in &mut unit.items {
            if !matches!(item.kind, ItemKind::ErrorAlias(_)) {
                rewriter.item(item);
            }
        }
        diags.extend(rewriter.diags);
    }
    diags.sort_by_key(|d| d.span.start);
    diags
}

/// The names the `use` decls of one file bind (alias, list item, or last
/// segment), as `collect_use` reads them.
fn use_bound_names(unit: &Unit) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in &unit.items {
        let ItemKind::Use(decl) = &item.kind else {
            continue;
        };
        if decl.list.is_empty() {
            if let Some(name) = decl.alias.as_ref().or_else(|| decl.path.segments.last()) {
                out.insert(name.name.clone());
            }
        } else {
            out.extend(decl.list.iter().map(|item| item.name.clone()));
        }
    }
    out
}

/// `[type.err.alias.union]`'s E0609 at `at`, naming the tag's two shapes.
fn payload_conflict(tag: &str, at: Span, shapes: &str) -> Diag {
    Diag::new(
        "E0609",
        at,
        "type.err.alias.union",
        format!(
            "the tag `{tag}` reaches this error row with two different payloads ({shapes}): an \
             error-set alias is one more layer of the row it is named in \
             ([type.err.alias.union]), so its tags meet the row's own and every other alias's as \
             one set, and one tag carries one payload shape ([gram.type.row.flatten]); give one \
             of the two tags another name, or wrap one payload in a nominal type of its own"
        ),
    )
}

/// A tag as a diagnostic spells it: `Bad(int)`, or a bare `x`.
pub(crate) fn tag_spelling(entry: &crate::ast::RowEntry) -> String {
    let payload: Vec<String> = entry.payload.iter().map(Type::spelling).collect();
    if payload.is_empty() {
        entry.path.spelling()
    } else {
        format!("{}({})", entry.path.spelling(), payload.join(", "))
    }
}

/// Two row-entry paths spell the same tag when their segments do — spans
/// differ between an alias's declaration and its use, and a tag is a name.
fn same_tag(a: &crate::ast::Path, b: &crate::ast::Path) -> bool {
    a.segments.len() == b.segments.len()
        && a.segments
            .iter()
            .zip(&b.segments)
            .all(|(x, y)| x.name == y.name)
}

/// The `&mut` walk [`expand_error_aliases`] runs: every `ErrorRow` reachable
/// from an item — signatures, fields, aliases, annotations, casts, closure
/// parameters, index type arguments — rewritten in place.
struct RowRewriter<'a> {
    /// Alias spelling → its tags. A spelling is the entry's path joined by
    /// `.`: a bare name for this module's own aliases, and for a foreign one
    /// the bare name a `use m.Alias` bound or the qualified `m.Alias`
    /// ([`expand_foreign_aliases`]).
    flat: &'a BTreeMap<String, Vec<crate::ast::RowEntry>>,
    /// Foreign spellings that name a PRIVATE alias: E0304 at the entry,
    /// never a silent row (`[type.err.alias.qualified]`).
    private: &'a BTreeSet<String>,
    diags: Vec<Diag>,
    /// Whether any entry was spliced or refused.
    changed: bool,
    /// Every spelling spliced or refused, so the import it reached through
    /// still counts as used once the row holds only tags (E0305).
    spelled: BTreeSet<String>,
    /// #356: judge each row before it is rewritten ([`RowRewriter::judge_row`]),
    /// never reading a name a `use` binds (this set) as a tag. `None` for the
    /// foreign pass, whose rows were judged when their module loaded.
    judge: Option<&'a BTreeSet<String>>,
    /// Rewrite the rows; `false` only judges them, leaving every row as
    /// written (a module with no alias of its own).
    rewrite: bool,
}

impl RowRewriter<'_> {
    /// #356: one row's own refusals, read off its entries as written.
    ///
    /// - **E0601** (`[gram.type.row.dup]`, wolf-lang#1065): the entries a row
    ///   spells itself name each tag once, so `{x, x}` and `{Io(str), Io}`
    ///   are E0601 at each later spelling's tag name. An alias entry is not a
    ///   spelling of this row (`{A, A}` runs), and neither is a name a `use`
    ///   binds, which may be a foreign alias. A qualified tag (`io.Eof`) is
    ///   not judged here: the permissive direction.
    /// - **E0609** (`[type.err.alias.union]`): an alias's tags meet the row's
    ///   own in any order, and a tag whose two sources disagree on its
    ///   payload is E0609 — at the row's own spelling, payload included, when
    ///   one source is the row's own, and at the later alias entry when two
    ///   aliases disagree.
    ///
    /// The pinned spec (`5f1f1c94`) has neither `[gram.type.row.dup]` nor the
    /// amended `[type.err.alias.union]`, so E0601 cites `[gram.type.row]` and
    /// both name the clause in their words.
    fn judge_row(&mut self, row: &crate::ast::ErrorRow) {
        let Some(bound) = self.judge else {
            return;
        };
        // (tag, its spelling with the payload, where it came from: the row's
        // own entry, or the alias entry that brought it)
        let mut seen: Vec<(String, String, Option<String>, Span)> = Vec::new();
        let mut own: Vec<&str> = Vec::new();
        for entry in &row.entries {
            let spelling = entry.path.spelling();
            if self.private.contains(&spelling) {
                continue;
            }
            if let Some(tags) = self.flat.get(&spelling) {
                let alias = spelling.clone();
                for tag in tags {
                    let name = tag.path.spelling();
                    let shape = tag_spelling(tag);
                    match seen.iter().find(|(seen, ..)| *seen == name) {
                        Some((_, other, from, site)) if *other != shape => {
                            let (at, message) = match from {
                                None => (
                                    *site,
                                    format!("`{other}` here, `{shape}` from the alias `{alias}`"),
                                ),
                                Some(earlier) => (
                                    entry.span,
                                    format!(
                                        "`{shape}` from the alias `{alias}`, `{other}` from the \
                                         alias `{earlier}`"
                                    ),
                                ),
                            };
                            self.diags.push(payload_conflict(&name, at, &message));
                        }
                        Some(_) => {}
                        None => seen.push((name, shape, Some(alias.clone()), entry.span)),
                    }
                }
                continue;
            }
            let name = spelling;
            let shape = tag_spelling(entry);
            if entry.path.is_single() && !bound.contains(&name) {
                if own.contains(&name.as_str()) {
                    self.diags.push(Diag::new(
                        "E0601",
                        entry.path.span,
                        "gram.type.row",
                        format!(
                            "the tag `{name}` appears twice in this error row: an error row is a \
                             set of tags, not a list — each tag appears once, and its payload is \
                             part of that one entry ([gram.type.row.dup]); delete the duplicate"
                        ),
                    ));
                    continue;
                }
                own.push(&entry.path.segments[0].name);
            }
            match seen.iter().find(|(seen, ..)| *seen == name) {
                Some((_, other, Some(alias), _)) if *other != shape => {
                    let message = format!("`{shape}` here, `{other}` from the alias `{alias}`");
                    self.diags
                        .push(payload_conflict(&name, entry.span, &message));
                }
                Some(_) => {}
                None => seen.push((name, shape, None, entry.span)),
            }
        }
    }

    fn row(&mut self, row: &mut crate::ast::ErrorRow) {
        self.judge_row(row);
        if !self.rewrite {
            for entry in &mut row.entries {
                for ty in &mut entry.payload {
                    self.ty(ty);
                }
            }
            return;
        }
        let mut out: Vec<crate::ast::RowEntry> = Vec::with_capacity(row.entries.len());
        for entry in row.entries.drain(..) {
            let spelling = entry
                .path
                .segments
                .iter()
                .map(|segment| segment.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            if self.private.contains(&spelling) {
                self.changed = true;
                self.spelled.insert(spelling.clone());
                self.diags.push(Diag::new(
                    "E0304",
                    entry.span,
                    "type.err.alias.qualified",
                    format!(
                        "`{spelling}` is a private error-set alias of another module: an alias \
                         named from outside its module must be `pub` (`[type.err.alias.qualified]`)"
                    ),
                ));
                out.push(entry);
                continue;
            }
            let alias = self.flat.get(&spelling).cloned();
            match alias {
                Some(tags) => {
                    self.changed = true;
                    self.spelled.insert(spelling.clone());
                    if !entry.payload.is_empty() {
                        self.diags.push(Diag::new(
                            "E0601",
                            entry.span,
                            "type.err.alias.union",
                            format!(
                                "`{}` is an error-set alias and carries no payload of its own: \
                                 the tags it names already declare what they carry \
                                 (`[type.err.alias.union]`)",
                                entry.path.segments[0].name
                            ),
                        ));
                    }
                    for tag in tags {
                        if !out.iter().any(|e| same_tag(&e.path, &tag.path)) {
                            out.push(tag);
                        }
                    }
                }
                None => {
                    if !out.iter().any(|e| same_tag(&e.path, &entry.path)) {
                        out.push(entry);
                    }
                }
            }
        }
        row.entries = out;
        for entry in &mut row.entries {
            for ty in &mut entry.payload {
                self.ty(ty);
            }
        }
    }

    fn ret(&mut self, ret: &mut crate::ast::RetType) {
        self.ty(&mut ret.ty);
        if let Some(row) = &mut ret.row {
            self.row(row);
        }
    }

    fn ty(&mut self, ty: &mut Type) {
        match &mut *ty.kind {
            TypeKind::Path { args, .. } => {
                for arg in args {
                    match arg {
                        TypeArg::Type(inner) => self.ty(inner),
                        TypeArg::Expr(expr) => self.expr(expr),
                    }
                }
            }
            TypeKind::ErrorUnion(inner)
            | TypeKind::Prefixed { ty: inner, .. }
            | TypeKind::RawPointer(inner) => self.ty(inner),
            TypeKind::Fallible { ty: inner, row } => {
                self.ty(inner);
                self.row(row);
            }
            TypeKind::Tuple(parts) => {
                for part in parts {
                    self.ty(part);
                }
            }
            TypeKind::Fn { params, ret } => {
                for param in params {
                    self.ty(param);
                }
                if let Some(ret) = ret {
                    self.ret(ret);
                }
            }
            TypeKind::Dyn(_) | TypeKind::TypeOfTypes | TypeKind::Region => {}
        }
    }

    fn decl(&mut self, decl: &mut FnDecl) {
        for param in &mut decl.params {
            if let crate::ast::ParamKind::Named { ty, .. } = &mut param.kind {
                self.ty(ty);
            }
        }
        if let Some(ret) = &mut decl.ret {
            self.ret(ret);
        }
        if let Some(body) = &mut decl.body {
            self.block(body);
        }
    }

    fn item(&mut self, item: &mut Item) {
        match &mut item.kind {
            ItemKind::Fn(decl) => self.decl(decl),
            ItemKind::Binding(binding) => self.binding(binding),
            ItemKind::TypeAlias(alias) => match &mut alias.def {
                crate::ast::TypeDef::Struct(def) => self.struct_def(def),
                crate::ast::TypeDef::Enum(def) => self.enum_def(def),
                crate::ast::TypeDef::Alias(ty) => self.ty(ty),
            },
            ItemKind::Struct(def) => self.struct_def(def),
            ItemKind::Enum(def) => self.enum_def(def),
            ItemKind::Trait(def) => {
                for member in &mut def.members {
                    self.item(member);
                }
            }
            ItemKind::Impl(def) => {
                self.ty(&mut def.trait_or_subject);
                if let Some(subject) = &mut def.subject {
                    self.ty(subject);
                }
                for member in &mut def.members {
                    self.item(member);
                }
            }
            ItemKind::ErrorAlias(alias) => self.row(&mut alias.row),
            ItemKind::ExternLet(def) => {
                if let Some(ty) = &mut def.ty {
                    self.ty(ty);
                }
            }
            ItemKind::Use(_) | ItemKind::ImportC(_) => {}
        }
    }

    fn struct_def(&mut self, def: &mut StructDef) {
        for field in &mut def.fields {
            self.ty(&mut field.ty);
        }
    }

    fn enum_def(&mut self, def: &mut crate::ast::EnumDef) {
        for variant in &mut def.variants {
            for ty in &mut variant.payload {
                self.ty(ty);
            }
        }
    }

    fn binding(&mut self, binding: &mut crate::ast::Binding) {
        if let Some(ty) = &mut binding.ty {
            self.ty(ty);
        }
        self.expr(&mut binding.value);
    }

    fn block(&mut self, block: &mut Block) {
        for stmt in &mut block.stmts {
            match &mut stmt.kind {
                StmtKind::Binding(binding) => self.binding(binding),
                StmtKind::Assign { place, value, .. } => {
                    self.expr(place);
                    self.expr(value);
                }
                StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => self.expr(expr),
                StmtKind::AssumeNoalias(operands) => {
                    for operand in operands {
                        self.expr(operand);
                    }
                }
                StmtKind::Item(item) => self.item(item),
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expr(tail);
        }
    }

    fn expr(&mut self, expr: &mut Expr) {
        match &mut *expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Wildcard
            | ExprKind::Path(_)
            | ExprKind::Continue
            | ExprKind::RegionValue { .. }
            | ExprKind::UnsafeC { .. } => {}
            ExprKind::Str(lit) => {
                for part in &mut lit.parts {
                    if let StrPart::Interp(interp) = part {
                        self.expr(&mut interp.expr);
                    }
                }
            }
            ExprKind::StructLit { fields, .. } => {
                for field in fields {
                    self.expr(&mut field.value);
                }
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                for item in items {
                    self.expr(item);
                }
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Group(inner)
            | ExprKind::Try(inner)
            | ExprKind::FromEnd(inner)
            | ExprKind::Freeze(inner)
            | ExprKind::Unary { operand: inner, .. }
            | ExprKind::Member { base: inner, .. }
            | ExprKind::ModedReceiver { place: inner, .. } => self.expr(inner),
            ExprKind::Cast { expr: inner, ty } => {
                self.expr(inner);
                self.ty(ty);
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                for arg in args {
                    self.expr(&mut arg.expr);
                }
            }
            ExprKind::BracketApply { base, args, .. } => {
                self.expr(base);
                for arg in args {
                    match arg {
                        IndexArg::Value(arg) => self.expr(&mut arg.expr),
                        IndexArg::Type(ty) => self.ty(ty),
                    }
                }
            }
            ExprKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.expr(start);
                }
                if let Some(end) = end {
                    self.expr(end);
                }
            }
            ExprKind::ElseDefault {
                expr: inner,
                handler,
            } => {
                self.expr(inner);
                match &mut **handler {
                    ElseHandler::Block(block) => self.block(block),
                    ElseHandler::Expr(fallback) | ElseHandler::Handler { body: fallback, .. } => {
                        self.expr(fallback);
                    }
                }
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.expr(cond);
                self.block(then);
                if let Some(otherwise) = otherwise {
                    self.expr(otherwise);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in arms {
                    if let Some(guard) = &mut arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&mut arm.body);
                }
            }
            ExprKind::For { iter, body, .. } => {
                self.expr(iter);
                self.block(body);
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::Loop { body }
            | ExprKind::RegionSugar { body, .. }
            | ExprKind::In { body, .. }
            | ExprKind::Scope { body, .. }
            | ExprKind::Unsafe { body }
            | ExprKind::When { body, .. } => self.block(body),
            ExprKind::Return(value) | ExprKind::Break(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Closure { params, body, .. } => {
                for param in params {
                    if let Some(ty) = &mut param.ty {
                        self.ty(ty);
                    }
                }
                self.expr(body);
            }
            ExprKind::SpawnProc { args, .. } => {
                for arg in args {
                    self.expr(&mut arg.expr);
                }
            }
            ExprKind::Select { arms } => {
                for arm in arms {
                    match &mut arm.kind {
                        SelectArmKind::Recv { channel, .. } => self.expr(channel),
                        SelectArmKind::Timeout(deadline) => self.expr(deadline),
                    }
                    self.expr(&mut arm.body);
                }
            }
            ExprKind::Asm { operands, .. } => {
                for operand in operands {
                    self.expr(&mut operand.value);
                }
            }
            ExprKind::Borrow { place, from } => {
                self.expr(place);
                self.expr(from);
            }
        }
    }
}

/// `[mod.cycle]`: imports form a DAG. E0303 at the `use` that closes
/// the cycle, found by depth-first walk from the root in declaration order.
fn cycle_check(program: &Program) -> Option<Diag> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        White,
        Gray,
        Black,
    }
    fn walk(
        program: &Program,
        name: &str,
        marks: &mut BTreeMap<String, Mark>,
        path: &mut Vec<String>,
    ) -> Option<Diag> {
        marks.insert(name.to_owned(), Mark::Gray);
        path.push(name.to_owned());
        let module = program.modules.get(name)?;
        for scope in &module.scopes {
            for used in &scope.uses {
                let target = used
                    .function
                    .as_ref()
                    .map_or(&used.name, |(owner, _)| owner);
                if !program.modules.contains_key(target) {
                    // The ambient prelude (`use std.fs`), not a directory.
                    continue;
                }
                match marks.get(target).copied().unwrap_or(Mark::White) {
                    Mark::Gray => {
                        // The back-edge: this `use` closes the cycle.
                        let start = path.iter().position(|at| at == target).unwrap_or_default();
                        let cycle = path[start..]
                            .iter()
                            .map(|at| format!("`{at}`"))
                            .collect::<Vec<_>>()
                            .join(" → ");
                        return Some(
                            Diag::new(
                                "E0303",
                                used.decl_span,
                                "mod.cycle",
                                format!(
                                    "this import completes a cycle: {cycle} → `{}` (in `{}`); \
                                 imports between modules must form a DAG (D32)",
                                    target, scope.file
                                ),
                            )
                            .in_file(scope.file.clone()),
                        );
                    }
                    Mark::Black => {}
                    Mark::White => {
                        if let Some(diag) = walk(program, target, marks, path) {
                            return Some(diag);
                        }
                    }
                }
            }
        }
        path.pop();
        marks.insert(name.to_owned(), Mark::Black);
        None
    }
    let mut marks = BTreeMap::new();
    let mut path = Vec::new();
    walk(program, "", &mut marks, &mut path)
}

/// `[mod.dup]`: every `.lu` file in a directory is one module, so a
/// second definition is a duplicate, not a shadow. E0302 at the second site.
fn dup_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        if let Some(dup) = module.dups.first() {
            return Some(
                Diag::new(
                    "E0302",
                    dup.again,
                    "mod.dup",
                    format!(
                        "the name `{}` is defined twice in this module (defined again in `{}`); \
                     file boundaries create no scopes (D32) — two separate programs sharing a \
                     directory each mark themselves `//! member: false` (D59)",
                        dup.name, dup.file
                    ),
                )
                .in_file(dup.file.clone()),
            );
        }
    }
    None
}

/// `[gram.item.type.names]` (wolf-lang#1060, #356): the variants of one enum
/// have distinct names, and so do the fields of one struct, in all four
/// spellings (`enum E {…}`, `type E = enum {…}`, `struct P {…}`, `type P =
/// struct {…}`). A name declared again is E0302 at the later declaration's
/// name, used or not, as the item collector reports two items of one module.
/// Names compare as spelled, so `a` and `A` are two variants. Every repeat is
/// reported, in source order, as the compiler lists them (an enum with three
/// `A`s is two E0302s).
///
/// The pinned spec (`5f1f1c94`) has no `[gram.item.type.names]` yet, so the
/// diagnostic cites `[gram.item.type]` and names the clause in its words.
fn member_dup_check(program: &Program) -> Vec<Diag> {
    fn members<'a>(
        names: impl Iterator<Item = &'a crate::ast::Ident>,
        kind: &str,
        owner: &str,
        file: &str,
        out: &mut Vec<Diag>,
    ) {
        let (plural, container) = if kind == "variant" {
            ("variants", "enum")
        } else {
            ("fields", "struct")
        };
        let mut seen: Vec<&crate::ast::Ident> = Vec::new();
        for name in names {
            if let Some(first) = seen.iter().find(|ident| ident.name == name.name) {
                out.push(
                    Diag::new(
                        "E0302",
                        name.span,
                        "gram.item.type",
                        format!(
                            "the {kind} `{}` is declared twice in this {container} (`{owner}`, \
                             first declared at {}): the {plural} of one {container} have \
                             distinct names, as the items of one module do \
                             ([gram.item.type.names]), so a name must pick out one {kind}. \
                             Rename or remove one of the declarations",
                            name.name, first.span
                        ),
                    )
                    .in_file(file.to_owned()),
                );
            } else {
                seen.push(name);
            }
        }
    }
    let mut out = Vec::new();
    for module in program.modules.values() {
        for unit in &module.units {
            for item in &unit.unit.items {
                let (owner, def): (_, Option<&crate::ast::TypeDef>) = match &item.kind {
                    ItemKind::TypeAlias(alias) => (Some(&alias.name), Some(&alias.def)),
                    _ => (None, None),
                };
                let owner = owner.map_or("_", |ident| ident.name.as_str());
                let (fields, variants) = match (&item.kind, def) {
                    (ItemKind::Struct(def), _) | (_, Some(crate::ast::TypeDef::Struct(def))) => {
                        (Some(&def.fields), None)
                    }
                    (ItemKind::Enum(def), _) | (_, Some(crate::ast::TypeDef::Enum(def))) => {
                        (None, Some(&def.variants))
                    }
                    _ => (None, None),
                };
                let owner = match &item.kind {
                    ItemKind::Struct(def) => def.name.as_ref().map_or(owner, |n| n.name.as_str()),
                    ItemKind::Enum(def) => def.name.as_ref().map_or(owner, |n| n.name.as_str()),
                    _ => owner,
                };
                if let Some(fields) = fields {
                    members(
                        fields.iter().map(|field| &field.name),
                        "field",
                        owner,
                        &unit.file,
                        &mut out,
                    );
                }
                if let Some(variants) = variants {
                    members(
                        variants.iter().map(|variant| &variant.name),
                        "variant",
                        owner,
                        &unit.file,
                        &mut out,
                    );
                }
            }
        }
    }
    out
}

/// `[mod.vis.private]`: private is the default; only `pub`/`pub(pkg)`
/// items are visible across modules. E0304 at the referencing member ident.
fn private_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        for scope in &module.scopes {
            for used in &scope.uses {
                if let Some((owner, item)) = &used.function
                    && program.lookup(owner, item, true).is_none()
                {
                    return Some(
                        Diag::new(
                            "E0304",
                            used.name_span,
                            "mod.vis.private",
                            format!(
                                "`{item}` is private to `{owner}`; import a public function instead"
                            ),
                        )
                        .in_file(scope.file.clone()),
                    );
                }
            }
            for reference in &scope.refs {
                let Some((member, member_span)) = &reference.tail else {
                    continue;
                };
                if reference.head == module.name {
                    continue;
                }
                let Some(target) = program.modules.get(&reference.head) else {
                    continue;
                };
                if let Some((_, visible)) = target.items.get(member)
                    && !visible
                {
                    return Some(Diag::new(
                        "E0304",
                        *member_span,
                        "mod.vis.private",
                        format!(
                            "`{member}` exists in `{}`, but it is private; only `pub`/`pub(pkg)` \
                             items are visible across modules (D32)",
                            reference.head
                        ),
                    )
                    .in_file(scope.file.clone()));
                }
            }
        }
    }
    None
}

/// `[mod.use.unused]`: an unused import is a hard error, not a lint.
/// `use` is file-scoped, so usage is judged per file. E0305 at the bound name.
fn unused_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        for scope in &module.scopes {
            for used in &scope.uses {
                // The guard this rung has always had: the ambient prelude is
                // not a module this loader resolved, so no law it owns speaks
                // about it.
                //
                // It used to read `!program.modules.contains_key(&used.name)`
                // and that swallowed the ITEM-style import with the prelude
                // (wolf-interp#118, priced by #116). `use cmp.Eq` binds the
                // name `Eq`; `Eq` is a trait, not a module the loader
                // resolved, so the import was skipped before the usage test
                // was ever applied and could never be E0305 whatever the file
                // spelled. lupin agreed with the counterparty on the POSITIVE
                // case by accident and under-reported the negative.
                //
                // So the question is asked of the import's PATH rather than
                // of its bound name: `use a.B` is judged when `a` is a module
                // this loader resolved, because then `B` is an item of
                // something we read.
                let path = module
                    .use_paths
                    .iter()
                    .find(|(bound, _)| *bound == used.name)
                    .map(|(_, segments)| segments.as_slice());
                let resolved = used.function.is_some()
                    || match path {
                        Some([head, _, ..]) => program.modules.contains_key(head),
                        _ => program.modules.contains_key(&used.name),
                    };
                if !resolved {
                    continue;
                }
                let referenced = scope
                    .refs
                    .iter()
                    .any(|reference| reference.head == used.name);
                if !referenced {
                    return Some(
                        Diag::new(
                            "E0305",
                            used.name_span,
                            "mod.use.unused",
                            format!(
                                "the import `{}` is never used in `{}`; an unused import is a hard \
                             error (D32), and deleting the line is machine-applicable",
                                used.name, scope.file
                            ),
                        )
                        .in_file(scope.file.clone()),
                    );
                }
            }
        }
    }
    None
}

/// wolf-interp#398 — a `use` binds its name for the file that wrote it, not
/// for the module ("file-scoped", as this module's doc has always said).
///
/// A call resolves through the module's merged imports, so before this check
/// a module that ONE file imported was reachable from every sibling file, and
/// a file that never wrote `use geometry` ran `geometry.area(1)`. The
/// specification reads per file wherever it says (`[type.err.alias.qualified]`:
/// "one this file bound with `use m.Alias`"; `[type.method.home]`: "in a file
/// that never wrote `use std.list` … `list` is still not in scope there"), and
/// the compiler refuses the program: E0301 at the head, with `add use <name>`.
///
/// Judged only where the rung is certain: the head of a dotted value or type
/// path names a module this program loaded because another file of the same
/// module imports it under that name, while this file binds the name in no
/// `use` of its own and in no parameter, local or item. A module's own name is
/// in scope inside it by an import alone, too: another module may be loaded
/// under that name, and must not answer (wolf-interp#485). Any other head no
/// file of the module imports is not this check's.
fn use_scope_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        for (scope, unit) in module.scopes.iter().zip(&module.units) {
            // The library's own files spell builtin types that share a
            // module's name (`str`, `list`); the root module has no name.
            let own = (!unit.from_std && !module.name.is_empty())
                .then(|| Path::new(&scope.file).parent()?.file_name()?.to_str())
                .flatten();
            let mut earliest: Option<Diag> = None;
            for (head, span) in &scope.dotted_heads {
                let imported_here = scope.uses.iter().any(|used| used.name == *head);
                // The path's last segment too: a rewritten import's own name.
                let imported_elsewhere = module
                    .use_paths
                    .iter()
                    .any(|(bound, path)| bound == head || path.last() == Some(head));
                let is_own = own == Some(head);
                if imported_here
                    || !(imported_elsewhere || is_own)
                    || !(is_own || program.modules.contains_key(head))
                    || scope.binders.contains(head)
                    || module.items.contains_key(head)
                {
                    continue;
                }
                let diag = Diag::new(
                    "E0301",
                    *span,
                    "gram.item.use",
                    format!(
                        "nothing named `{head}` is in scope: `{head}` is a module of this \
                         package, and this file does not import it. A `use` binds its name \
                         for the file that wrote it, so a module's items are reached as \
                         `{head}.item` once this file says `use {head}`"
                    ),
                )
                .in_file(scope.file.clone())
                .with_help(Help::insert(0, format!("use {head}\n")));
                if earliest
                    .as_ref()
                    .is_none_or(|held| span.start < held.span.start)
                {
                    earliest = Some(diag);
                }
            }
            if earliest.is_some() {
                return earliest;
            }
        }
    }
    None
}

// -- E0410: `let` reassignment (`[gram.item.let]`) --------------------------

/// `let` is immutable (spec/01 §2.4: "`let` immutable, `var` mutable"), and
/// assignment — plain or compound, `[gram.expr.assign]` routes both through
/// the same place rules — to a `let`-bound name is rejected here, at the
/// resolve rung this machine claims. E0410 with a `var` fix-it, the primary
/// span on the assigned place, matching the counterparty's shape (observed at
/// pin a0c4564: span is the place ident alone, for `+=` too). The interpreter
/// half of wolf-lang#2 (issue #8, wolf-std F-0017).
///
/// Scope discipline, per the corpus's own non-cases
/// (`typecheck/let_shadow_var_ok.lu`): a second `let x` *shadows* rather than
/// assigns; a `var` shadowing a `let` is assignable again; a parameter is not
/// a `let` binding (its mutability is the mode system's business); pattern
/// bindings in `match`/`for`/`else |pat|`/`select` arms are not `let`
/// bindings either. Only the latest binding of a name in scope speaks.
fn reassign_check(program: &Program) -> Option<Diag> {
    body_walk(program, false, false, false, false).0
}

/// The X1 call-site mode law, statically (issue #15, the book's chapter 7 catch —
/// a book blocker): a call missing (or misspelling) the mode the signature
/// demands must not run to a wrong answer. E1007 is the static rule and
/// `[conf.trap.map]` gives it **no** dynamic meaning — there is no
/// mode-mismatch trap kind, and unlike E1001/E1002 the memory model's tables state no
/// runtime semantics for the disagreement — so the honest place to stop is
/// the rung where the signature is visible: this machine's resolve tier,
/// exactly as E0410 (issue #8). Code, span (the argument expression), and
/// message shape match the counterparty's, observed at pin `ad6cef7`
/// (`corpus/memory/mode_missing_mut.lu` and the three probe shapes: missing
/// mode, extra mode, wrong mode word).
///
/// Scope discipline: only callees whose signature the resolve rung can
/// actually see — a bare name naming a function item of the current module,
/// or `module.fn` naming one of a sibling module — and never a name a local
/// binding shadows (the callee is then a *value*; its signature is dynamic).
/// Method calls are the receiver-mode rule's business (E0804, ledgered
/// conservatism), not this check's. The dynamic residue — calls through
/// function values — is refused at run time (`eval_call`), never executed to
/// a wrong answer.
fn mode_check(program: &Program) -> Option<Diag> {
    body_walk(program, false, true, false, false).0
}

/// The take-mode reuse law, statically (issue #48, wolf-std F-0098): a
/// call-site `mut`/`take` marker over a local whose WHOLE BINDING an earlier
/// `take` marker already consumed is E1001 at the reuse argument — the code,
/// span and message shape the counterparty emits (observed at pin `addcd7f`:
/// primary span the argument identifier, "`s` is used here after its value
/// moved away"), at this machine's only static rung.
///
/// Scope discipline, the E1007 pattern: the walk diagnoses only what the
/// resolve rung can see with certainty — a bare single-segment path taken
/// whole by an explicit call-site marker (argument or moded receiver), then
/// re-marked in straight-line source order with no re-initialization between
/// (`[mem.tier0.move.4]` clears; so does shadowing). Everything narrower
/// stays the DYNAMIC discipline `[mem.tier0.move.2]` states for the
/// interpreter and the corpus pins: a bare READ of a moved-from place still
/// traps `use-after-move` (`memory/move_use_after.lu`'s check is satisfied
/// either way; `faults/use_after_move_field.lu` runs to its pinned trap —
/// field-granular takes are not tracked here), moves recorded inside a
/// branch, loop, closure or `defer` never leak past it, and a callee's
/// signature is never consulted — the MARKER is the spelling, exactly as it
/// is for the dynamic move.
fn move_check(program: &Program) -> Option<Diag> {
    body_walk(program, false, false, true, false).0
}

// ---------------------------------------------------------------------------
// The unsafe-tier statics (issue #18, pin `f0da6e6`): E1302, E1301, E0805,
// E0411 — wolfc-parity code+span at this machine's only static rung
// ---------------------------------------------------------------------------
//
// The book's chapter 9 differential found the unsafe ring unenforced: raw
// operations ran outside `unsafe` blocks the counterparty rejects. Like
// E0410 and E1007 before them, these checks live at the resolve rung —
// sema-lite is this machine's only static tier — while wolfc's emissions
// live deeper (E1301/E1302 at its mem rung, E0805 at typecheck). The rung
// placement is the DIV-2026-011 question again, filed as DIV-2026-012;
// codes and spans match the counterparty, observed at pin `f0da6e6`.
//
// Sema-lite has no types, so the walk tracks the little state the rules
// need: which locals *syntactically* hold raw pointers (bound from an
// `as *T` cast, a `c.malloc`/`c.calloc` call, or an `unsafe { … }` block
// whose tail is one of those — the book's "laundered pointer" shape), and
// which locals have a literal-known class (E0411's "this receiver is a
// `str`"). Unknown stays unknown and is never diagnosed — the checks fire
// only on what the resolve rung can actually see, the E1007 discipline.

/// What a local is syntactically known to hold, for the tier statics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LitClass {
    /// #276 (wolf-interp#274): a value of an adapter (`type R = distinct
    /// bool`, `type N = distinct str`) — a parameter or binding declared
    /// with one, or a cast into one. The adapter casts its base both ways
    ///: `r as bool`, `true as R`, `n as str`, `"a" as N`.
    AdapterBool,
    AdapterStr,
    Str,
    Int,
    Float,
    Bool,
    Raw,
    Unknown,
}

/// A function's declared **closed** error row, for the E0809 handler-coverage
/// rule: the tag names, and a compact rendering for the diagnostic.
struct RowInfo {
    tags: Vec<String>,
    render: String,
}

/// The tier walk's lexical state: one pass per function body, source order,
/// first finding wins (`[proto.cmp.phase]` compares the first diagnostic).
struct TierWalk<'a> {
    /// Whether this module `import c`s — bound once from the module's own
    /// header list, so the answer cannot drift from the map key.
    imports_c: bool,
    unsafe_depth: usize,
    scopes: Vec<Vec<(String, LitClass)>>,
    /// The module's function items' declared closed rows, for E0809.
    rows: &'a BTreeMap<String, RowInfo>,
    /// Every top-level name this module declares, for [`unknown_cast_target`].
    /// A module is a directory, so this is the whole namespace a bare
    /// lower-case type name could resolve into.
    declared: &'a BTreeSet<String>,
    /// Present on [`tier_late_check`]'s walk only: the module's fn items
    /// whose declared result is a plain scalar, so a call to one is a tail
    /// this rung can type. `None` is the original walk, unchanged.
    late: Option<&'a BTreeSet<String>>,
    /// The module's bodyless `extern` fn items: a call to one is a C call,
    /// the ring's op (`[abi.c.import]`; wolf-interp#181).
    externs: BTreeSet<String>,
    /// The module's `var` items: every read and write of one is the ring's
    /// op (`[mem.static.2]`, K11 = A; wolf-interp#190).
    module_vars: BTreeSet<String>,
    /// #276 (wolf-interp#274): every adapter the program declares, alias →
    /// its base's head name ([`Module::distincts`], every module's), so an
    /// adapter of `bool` or `str` is a class this walk can name.
    adapters: &'a BTreeMap<String, String>,
}

/// Every module's `type A = distinct B`, alias → `B`'s head name.
fn program_adapters(program: &Program) -> BTreeMap<String, String> {
    program
        .modules
        .values()
        .flat_map(|m| m.distincts.iter().map(|(a, b)| (a.clone(), b.clone())))
        .collect()
}

impl TierWalk<'_> {
    /// [`class_of_type`], with an adapter of `bool` or `str` named as one.
    fn class_of(&self, ty: &Type) -> LitClass {
        if let TypeKind::Path { path, args } = &*ty.kind
            && args.is_empty()
            && let Some(last) = path.segments.last()
        {
            match self.adapters.get(&last.name).map(String::as_str) {
                Some("bool") => return LitClass::AdapterBool,
                Some("str") => return LitClass::AdapterStr,
                _ => {}
            }
        }
        class_of_type(ty)
    }

    /// Whether some module declares an adapter whose base is `base` — the
    /// walk then says nothing about a cast to `base` from an operand it
    /// cannot class, which may be one.
    fn adapts(&self, base: &str) -> bool {
        self.adapters.values().any(|b| b == base)
    }

    fn lookup(&self, name: &str) -> LitClass {
        for scope in self.scopes.iter().rev() {
            for (n, class) in scope.iter().rev() {
                if n == name {
                    return *class;
                }
            }
        }
        LitClass::Unknown
    }

    /// E0406 (wolf-interp#304) — call syntax applies only to functions and
    /// closures, and a local this walk has classed as a `str`, a number or
    /// a `bool` is neither: the compiler refuses the call at the callee
    /// (`"{k(): zz}"` with `k = "a"`: E0406 at `k`, before the spec's
    /// E0412). Only a single-name callee bound to a classed local is judged
    /// here; a field, a method or anything the walk cannot class is left to
    /// run time (a struct field called, `p.x()`, is the named remainder).
    fn not_callable(&self, callee: &Expr) -> Option<Diag> {
        let ExprKind::Path(path) = &*callee.kind else {
            return None;
        };
        if !path.is_single() {
            return None;
        }
        let name = &path.segments[0].name;
        let what = match self.lookup(name) {
            LitClass::Str => "a `str`",
            LitClass::Int => "an integer",
            LitClass::Float => "a float",
            LitClass::Bool => "a `bool`",
            LitClass::AdapterBool => "an adapter of `bool`",
            LitClass::AdapterStr => "an adapter of `str`",
            LitClass::Raw | LitClass::Unknown => return None,
        };
        Some(Diag::new(
            "E0406",
            callee.span,
            "type.fn.value",
            format!(
                "`{name}` is {what}, not a function, so it cannot be called: call syntax \
                 applies only to functions and closures"
            ),
        ))
    }

    fn declare(&mut self, name: &str, class: LitClass) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.to_owned(), class));
        }
    }

    fn in_unsafe(&self) -> bool {
        self.unsafe_depth > 0
    }

    /// Whether a local of this name is in scope, whatever its class.
    fn binds(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.iter().any(|(n, _)| n == name))
    }

    /// The volatile or atomic method a call's callee names on a receiver
    /// this walk knows is a raw pointer (#201): `p.read_volatile` with `p` a
    /// raw local, or `(m as *u64).atomic_load` and the like.
    fn raw_method_call<'e>(&self, callee: &'e Expr) -> Option<&'e str> {
        let (receiver_raw, method) = match &*callee.kind {
            ExprKind::Path(path) if path.segments.len() == 2 => (
                self.lookup(&path.segments[0].name) == LitClass::Raw,
                path.segments[1].name.as_str(),
            ),
            ExprKind::Member {
                base,
                member: crate::ast::Member::Named(name),
            } => (self.classify(base) == LitClass::Raw, name.name.as_str()),
            _ => return None,
        };
        (receiver_raw && crate::eval::rawop::is_raw_method(method)).then_some(method)
    }

    /// A single-name local the walk knows holds a raw pointer.
    fn raw_local(&self, expr: &Expr) -> bool {
        match &*expr.kind {
            ExprKind::Group(inner) => self.raw_local(inner),
            ExprKind::Path(path) if path.is_single() => {
                self.lookup(&path.segments[0].name) == LitClass::Raw
            }
            _ => false,
        }
    }

    /// The syntactic class of an expression, conservatively. `Unknown` means
    /// "say nothing" — the walk never guesses.
    fn classify(&self, expr: &Expr) -> LitClass {
        match &*expr.kind {
            ExprKind::Int(_) => LitClass::Int,
            ExprKind::Float(_) => LitClass::Float,
            ExprKind::Bool(_) => LitClass::Bool,
            ExprKind::Str(_) => LitClass::Str,
            ExprKind::Group(inner) => self.classify(inner),
            ExprKind::Path(path) if path.is_single() => self.lookup(&path.segments[0].name),
            ExprKind::Unary { operand, .. } => match self.classify(operand) {
                c @ (LitClass::Int | LitClass::Float) => c,
                _ => LitClass::Unknown,
            },
            ExprKind::Binary { op, lhs, rhs } => {
                use crate::ast::BinOp;
                if !matches!(
                    op,
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem
                ) {
                    return LitClass::Unknown;
                }
                match (self.classify(lhs), self.classify(rhs)) {
                    (LitClass::Int, LitClass::Int) => LitClass::Int,
                    (LitClass::Float, LitClass::Float) => LitClass::Float,
                    _ => LitClass::Unknown,
                }
            }
            ExprKind::Cast { ty, .. } if type_contains_raw(ty) => LitClass::Raw,
            ExprKind::Cast { ty, .. }
                if matches!(
                    self.class_of(ty),
                    LitClass::AdapterBool | LitClass::AdapterStr
                ) =>
            {
                self.class_of(ty)
            }
            ExprKind::Call { callee, .. } if self.c_alloc_name(callee).is_some() => LitClass::Raw,
            // The book's laundering shape: `let p = unsafe { … as *u8 }` —
            // the VALUE that leaves the block is raw; holding it is free,
            // using it outside the ring is not.
            ExprKind::Unsafe { body } => {
                body.tail
                    .as_deref()
                    .map_or(LitClass::Unknown, |tail| match self.classify(tail) {
                        LitClass::Raw => LitClass::Raw,
                        _ => LitClass::Unknown,
                    })
            }
            _ => LitClass::Unknown,
        }
    }

    /// `c.NAME` when the module imports C and `c` is not locally shadowed —
    /// the resolution rule the machine applies dynamically, statically. A
    /// dotted name parses as a two-segment *path* (`[gram.expr.primary]`),
    /// the same shape the machine's own `c.*` dispatch reads.
    fn c_member_name(&self, callee: &Expr) -> Option<String> {
        let ExprKind::Path(path) = &*callee.kind else {
            return None;
        };
        if path.segments.len() != 2
            || path.segments[0].name != "c"
            || self.lookup("c") != LitClass::Unknown
            || !self.imports_c
        {
            return None;
        }
        Some(path.segments[1].name.clone())
    }

    fn c_alloc_name(&self, callee: &Expr) -> Option<String> {
        self.c_member_name(callee)
            .filter(|name| matches!(name.as_str(), "malloc" | "calloc"))
    }
}

/// The names of a module's `var` items (`[mem.static.2]`).
fn module_vars(module: &Module) -> BTreeSet<String> {
    module
        .items
        .iter()
        .filter_map(|(name, (def, _))| match def {
            Def::Binding(binding) if binding.kind == crate::ast::BindingKind::Var => {
                Some(name.clone())
            }
            _ => None,
        })
        .collect()
}

/// #212 (`[mem.static.4]`, wolf-lang#579): every module's `var` items,
/// spelled as another module reads them — `counter.COUNT`. A dotted
/// string never collides with a bare name in [`module_vars`]' set, so
/// the two share one field.
fn qualified_vars(program: &Program) -> BTreeSet<String> {
    program
        .modules
        .iter()
        .filter(|(key, _)| !key.is_empty())
        .flat_map(|(key, module)| {
            module_vars(module)
                .into_iter()
                .map(move |name| format!("{key}.{name}"))
        })
        .collect()
}

/// The names of a module's bodyless `extern` fn items.
fn extern_fns(module: &Module) -> BTreeSet<String> {
    module
        .items
        .iter()
        .filter_map(|(name, (def, _))| match def {
            Def::Fn(decl)
                if decl.body.is_none()
                    && decl
                        .quals
                        .iter()
                        .any(|q| matches!(q, crate::ast::FnQual::Extern { .. })) =>
            {
                Some(name.clone())
            }
            _ => None,
        })
        .collect()
}

/// `export fn` and `extern "…" fn` sit at the C membrane, where a `*T` is
/// C's pointer (`[mem.unsafe.sig]`, `[abi.c.types]`).
fn at_c_membrane(decl: &FnDecl) -> bool {
    decl.quals.iter().any(|q| {
        matches!(
            q,
            crate::ast::FnQual::Export(_) | crate::ast::FnQual::Extern { .. }
        )
    })
}

/// Does this type mention `*T` anywhere the signature's reader can see?
fn type_contains_raw(ty: &Type) -> bool {
    match &*ty.kind {
        TypeKind::RawPointer(_) => true,
        TypeKind::ErrorUnion(inner) | TypeKind::Prefixed { ty: inner, .. } => {
            type_contains_raw(inner)
        }
        TypeKind::Fallible { ty: inner, .. } => type_contains_raw(inner),
        TypeKind::Tuple(items) => items.iter().any(type_contains_raw),
        TypeKind::Fn { params, ret } => {
            params.iter().any(type_contains_raw)
                || ret.as_ref().is_some_and(|r| type_contains_raw(&r.ty))
        }
        _ => false,
    }
}

/// Every function of a module, items first then impl methods — the same
/// deterministic order as [`body_walk`].
fn each_fn(module: &Module) -> impl Iterator<Item = &FnDecl> {
    module
        .items
        .values()
        .filter_map(|(def, _)| match def {
            Def::Fn(decl) => Some(&**decl),
            _ => None,
        })
        .chain(
            module
                .methods
                .values()
                .flat_map(|methods| methods.values().flatten().map(|m| &*m.decl)),
        )
}

/// `[mem.unsafe.sig]` (K9(b) = B and R1, STATUS #31 and #32; wolf-lang#549,
/// wolf-interp#181): a `*T` may appear in the signature of a
/// **module-private** fn item — every caller is inside the audit granule —
/// and of a function at the **C membrane** (`export fn`, `extern "c" fn`),
/// where the pointer is C's. Anywhere else this machine reads — a `pub` or
/// `pub(pkg)` fn item, every impl method — it is E1302 at the parameter
/// *name* (the counterparty's span, observed at pin `f0da6e6`:
/// `corpus/memory/unsafe_sig.lu`, span `[329,330]` — the `p` of
/// `fn peek(p: *u8)`); a raw return type reports at the type's span (no
/// pinned witness — this machine's documented choice). Until #189 this
/// machine refused `*T` in every signature, the compiler's older boundary law.
fn unsafe_sig_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        // Items first, then impl methods — [`each_fn`]'s order, judged ones
        // only.
        let items = module
            .items
            .values()
            .filter_map(|(def, visible)| match def {
                Def::Fn(decl) if *visible && !at_c_membrane(decl) => Some(&**decl),
                _ => None,
            });
        let methods = module
            .methods
            .values()
            .flat_map(|methods| methods.values().flatten().map(|m| &*m.decl));
        for decl in items.chain(methods) {
            for param in &decl.params {
                if let crate::ast::ParamKind::Named { name, ty } = &param.kind
                    && type_contains_raw(ty)
                {
                    return Some(Diag::new(
                        "E1302",
                        name.span,
                        "mem.unsafe.scope",
                        format!(
                            "`{}`'s parameter `{}` carries a raw pointer, but this boundary \
                             stays fully safe: there are no `unsafe fn`s — the proof lives \
                             at the `unsafe` block and the module is the audit granule. Pass \
                             a `handle` or a region value, or keep the `*T` in a \
                             module-private field",
                            decl.name.name, name.name
                        ),
                    ));
                }
            }
            if let Some(ret) = &decl.ret
                && type_contains_raw(&ret.ty)
            {
                return Some(Diag::new(
                    "E1302",
                    ret.ty.span,
                    "mem.unsafe.scope",
                    format!(
                        "`{}`'s return type carries a raw pointer, but this boundary stays \
                         fully safe: there are no `unsafe fn`s — keep the `*T` inside the \
                         module and hand out a `handle` or a region value",
                        decl.name.name
                    ),
                ));
            }
        }
    }
    None
}

/// The tier body walk: E1301 (the unsafe ring), E0805 (the cast matrix's
/// `bool` column), E0411 (`s[i]` char indexing), E0412/E0413 (format specs,
/// wolf-lang `5be3dd2`). One deterministic pass per function body; the first finding wins.
fn tier_check(program: &Program) -> Option<Diag> {
    let qualified = qualified_vars(program);
    for module in program.modules.values() {
        // The E0809 signature map: every function item's declared closed row.
        // An open row (`..`) is never judged — a handler cannot enumerate it.
        let mut rows: BTreeMap<String, RowInfo> = BTreeMap::new();
        for (name, (def, _)) in &module.items {
            // `-> int ! {…}`: `parse_type` folds the postfix row into the
            // type itself (`Fallible`), so the row lives there; `RetType::row`
            // carries one only for the shapes `parse_type` cannot swallow.
            if let Def::Fn(decl) = def
                && let Some(ret) = &decl.ret
                && let Some(row) = (match &ret.row {
                    Some(row) => Some(row),
                    None => match &*ret.ty.kind {
                        TypeKind::Fallible { row, .. } => Some(row),
                        _ => None,
                    },
                })
                && !row.open
            {
                let mut tags = Vec::new();
                let mut parts = Vec::new();
                for entry in &row.entries {
                    let [segment] = entry.path.segments.as_slice() else {
                        continue;
                    };
                    tags.push(segment.name.clone());
                    parts.push(if entry.payload.is_empty() {
                        segment.name.clone()
                    } else {
                        format!("{}(…)", segment.name)
                    });
                }
                if tags.len() == row.entries.len() && !tags.is_empty() {
                    let render = format!("{{{}}}", parts.join(", "));
                    rows.insert(name.clone(), RowInfo { tags, render });
                }
            }
        }
        // Every top-level name of the module, whatever it defines. A type
        // name resolves into this namespace (the directory is the
        // module), and `Def` does not distinguish an alias from an enum —
        // both arrive as `Opaque` — so the set is names, not kinds. Used
        // only to decline judging a name that *does* resolve.
        let declared: BTreeSet<String> = module.items.keys().cloned().collect();
        let adapters = program_adapters(program);
        // Items in source order — by file, then by offset — and the impl
        // methods after them, as [`each_fn`] had them: the first finding is
        // the one that starts first (`[proto.record.first]`), and two fns'
        // E1301s are reported by the compiler in that order
        // (`conc/atomic_outside_unsafe.lu`: `peek`'s before `main`'s; #201).
        // [`each_fn`]'s item order is the map's, by name.
        let mut items: Vec<(&str, &FnDecl)> = module
            .items
            .iter()
            .filter_map(|(name, (def, _))| match def {
                Def::Fn(decl) => Some((
                    module.item_files.get(name).map_or("", String::as_str),
                    &**decl,
                )),
                _ => None,
            })
            .collect();
        items.sort_by_key(|(file, decl)| (*file, decl.span.start));
        let methods = module
            .methods
            .values()
            .flat_map(|methods| methods.values().flatten().map(|m| &*m.decl));
        for decl in items.into_iter().map(|(_, decl)| decl).chain(methods) {
            // A `comptime` fn's call into an `extern` fn is the sandbox's
            // E0701 (`comptime/sandbox_ffi.lu`, same span), never the ring's
            // E1301: the compiler answers E0701 there on all three lanes.
            let externs = if decl
                .quals
                .iter()
                .any(|q| matches!(q, crate::ast::FnQual::Comptime(_)))
            {
                BTreeSet::new()
            } else {
                extern_fns(module)
            };
            let mut walk = TierWalk {
                imports_c: !module.c_headers.is_empty(),
                unsafe_depth: 0,
                scopes: vec![Vec::new()],
                rows: &rows,
                declared: &declared,
                late: None,
                externs,
                module_vars: module_vars(module)
                    .into_iter()
                    .chain(qualified.iter().cloned())
                    .collect(),
                adapters: &adapters,
            };
            for param in &decl.params {
                if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
                    let class = walk.class_of(ty);
                    walk.declare(&name.name, class);
                }
            }
            if let Some(body) = &decl.body
                && let Some(diag) = walk.block(body)
            {
                return Some(diag);
            }
        }
        for (def, _) in module.items.values() {
            if let Def::Binding(binding) = def {
                let mut walk = TierWalk {
                    imports_c: !module.c_headers.is_empty(),
                    unsafe_depth: 0,
                    scopes: vec![Vec::new()],
                    rows: &rows,
                    declared: &declared,
                    late: None,
                    externs: extern_fns(module),
                    module_vars: module_vars(module)
                        .into_iter()
                        .chain(qualified.iter().cloned())
                        .collect(),
                    adapters: &adapters,
                };
                if let Some(diag) = walk.expr(&binding.value) {
                    return Some(diag);
                }
            }
        }
    }
    None
}

/// `[type.unit.context]`'s static half (#172, wolf-interp#103): a value at
/// the tail of a unit context is E0401 at the tail, where this rung can type
/// the tail from syntax — the compiler's code and span on every witness in
/// `tests/rulings_is68/` (`u103_*`), measured on wolf 0.2.20.
///
/// The unit contexts the walk reads are the clause's own list as far as the
/// syntax shows it: the then-block of an `if` with no `else`, a `for`,
/// `while` or `loop` body, and the body of a fn or method whose result is
/// `()`, declared or omitted (nested fns included). A closure's body is not
/// one unless a type checks it against `fn(…) -> ()`, which this rung never
/// sees, so closures are left out. A tail is typed when it is a literal, a
/// list or struct literal, arithmetic or concatenation or a comparison over
/// operands the tier walk classes, a local or parameter it classes, a call
/// to a module fn whose declared result is a plain scalar, or an `if … else`
/// whose then-tail is one of those; anything else says nothing, and the
/// evaluator's `()` is the answer there. A chain `if … else if …` with no
/// final `else` reports where the compiler does: at the trailing else-less
/// `if`, against the then-tail before it.
///
/// A second pass of [`TierWalk`] rather than a change to [`tier_check`]'s,
/// so a file that trips an older check keeps the diagnostic it had; the
/// diagnostic names its item's file ([`Module::item_files`]).
fn tier_late_check(program: &Program) -> Option<Diag> {
    let adapters = program_adapters(program);
    for module in program.modules.values() {
        let rows: BTreeMap<String, RowInfo> = BTreeMap::new();
        let declared: BTreeSet<String> = module.items.keys().cloned().collect();
        let scalar_rets: BTreeSet<String> = module
            .items
            .iter()
            .filter_map(|(name, (def, _))| match def {
                Def::Fn(decl) if decl.ret.as_ref().is_some_and(plain_scalar_result) => {
                    Some(name.clone())
                }
                _ => None,
            })
            .collect();
        let walk_fn = |decl: &FnDecl| -> Option<Diag> {
            let mut walk = TierWalk {
                imports_c: !module.c_headers.is_empty(),
                unsafe_depth: 0,
                scopes: vec![Vec::new()],
                rows: &rows,
                declared: &declared,
                late: Some(&scalar_rets),
                // The late walk types unit tails only; the ring was judged
                // by [`tier_check`]'s walk.
                externs: BTreeSet::new(),
                module_vars: BTreeSet::new(),
                adapters: &adapters,
            };
            walk.late_fn_body(decl)
        };
        for (name, (def, _)) in &module.items {
            if let Def::Fn(decl) = def
                && let Some(diag) = walk_fn(decl)
            {
                return Some(match module.item_files.get(name) {
                    Some(file) => diag.in_file(file.clone()),
                    None => diag,
                });
            }
        }
        for methods in module.methods.values() {
            for method in methods.values().flatten() {
                if let Some(diag) = walk_fn(&method.decl) {
                    return Some(diag);
                }
            }
        }
    }
    None
}

/// A declared result this rung can type: a bare built-in scalar name, no
/// row (`-> int`, `-> str`, `-> bool`, `-> char`, `-> byte`, …).
fn plain_scalar_result(ret: &crate::ast::RetType) -> bool {
    if ret.row.is_some() {
        return false;
    }
    let TypeKind::Path { path, args } = &*ret.ty.kind else {
        return false;
    };
    args.is_empty()
        && path.is_single()
        && BUILTIN_SCALAR_TYPES.contains(&path.segments[0].name.as_str())
}

/// Whether `decl` declares no result or `-> ()`: its body is a unit context.
fn fn_returns_unit(decl: &FnDecl) -> bool {
    match &decl.ret {
        None => true,
        Some(ret) => {
            ret.row.is_none() && matches!(&*ret.ty.kind, TypeKind::Tuple(parts) if parts.is_empty())
        }
    }
}

/// E0402 at a whole `[mem.str.ws]`-family call that passes an argument —
/// the compiler's code, span and sentence ("`trim` takes 0 arguments, but
/// this call passes 1"; wolf 0.2.20, `rulings_is68/c125_*`). `lines` is not
/// in the clause's family but takes no argument either, and the compiler
/// refuses it the same way.
fn ws_arity_diag(method: &str, passed: usize, span: Span) -> Diag {
    Diag::new(
        "E0402",
        span,
        "mem.str.ws",
        format!(
            "`{method}` takes 0 arguments, but this call passes {passed} — `[mem.str.ws]`: \
             `trim`, `trim_start`, `trim_end` and `words` test one separator set, Unicode \
             `White_Space`, and the family takes no argument; a cutset is not a parameter. \
             Strip other characters with a loop over the `str`"
        ),
    )
}

/// E0401 at a value the block's unit context consumes no one of.
fn unit_tail_diag(span: Span) -> Diag {
    Diag::new(
        "E0401",
        span,
        "type.unit.context",
        "this is a value, but its block is a unit context and its value is `()` — \
         `[type.unit.context]`: the then-block of an `if` with no `else`, a loop body and \
         the body of a fn whose result is `()` are consumed by no one, whatever the tail's \
         type. End the block with a statement (`let _ = …` keeps a discard visible), give \
         the `if` an `else`, or declare the result",
    )
}

/// Every built-in scalar type name the language spells in lower case.
///
/// One list, two readers: [`class_of_type`] classifies annotations with it and
/// [`unknown_cast_target`] decides what "names nothing" means. Keeping them on
/// one constant is the point — a name known to one and unknown to the other
/// would make a cast both classified and unresolvable.
///
/// The language has no `bytes`: `[mem.str.cmp]`'s note that the string library
/// is "in-library with **no bytes accessor**" is the closest the spec comes,
/// and the counterparty answers E0301 for `as bytes` — the two agree that the
/// name is not a type. `byte` (singular) IS one since wolf-lang#229: an 8-bit
/// unsigned scalar resolved in type position like `int` and `char`, and not a
/// keyword — `[gram.inv.kw]`'s closed set stays at 50.
pub(crate) const BUILTIN_SCALAR_TYPES: &[&str] = &[
    "bool", "byte", "char", "f32", "f64", "i128", "i16", "i32", "i64", "i8", "int", "str", "u128",
    "u16", "u32", "u64", "u8", "uint",
];

/// The class an *annotated* type names, for parameters (`greet(name: str)`).
fn class_of_type(ty: &Type) -> LitClass {
    match &*ty.kind {
        TypeKind::RawPointer(_) => LitClass::Raw,
        TypeKind::Path { path, args } if path.is_single() && args.is_empty() => {
            match path.segments[0].name.as_str() {
                "str" => LitClass::Str,
                "bool" => LitClass::Bool,
                "f32" | "f64" => LitClass::Float,
                "int" | "uint" | "i8" | "i16" | "i32" | "i64" | "i128" | "u8" | "u16" | "u32"
                | "u64" | "u128" => LitClass::Int,
                _ => LitClass::Unknown,
            }
        }
        _ => LitClass::Unknown,
    }
}

/// E0301's sentence for a cast target that resolves nowhere (wolf-interp#60).
///
/// wolf-web#10 put `corpus/typecheck/byte_casts.lu` on the playground at the 0.1.24
/// pin and found the report saying the wrong thing: `200 as itn` (a typo) and
/// `200 as byte` (a scalar the pinned specification declares, which that
/// release did not carry) answered **byte-identically**, and the sentence
/// named a misspelling that was not there. The verdict and the span were
/// right; the words beside them were not doing their job — #56's shape one
/// diagnostic over.
///
/// The pin runs ahead of this implementation BY DESIGN — that lag is what the
/// differential measures — so the two readings will collide again at every
/// tag where the compiler lands a type first. What separates them for good is
/// the **closed set**: the note names every built-in type name this release
/// carries, so a reader can see at a glance whether the name they wrote is a
/// near-miss of one of them or absent from a list that is complete. The list
/// is rendered from [`BUILTIN_SCALAR_TYPES`] rather than typed out, so it
/// cannot drift from the set the check actually consults.
fn unknown_cast_target_note() -> String {
    let carried = BUILTIN_SCALAR_TYPES
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "nothing with this name is in scope, so this cast names no target type. Two \
         different mistakes read alike here, and the note names the set that tells them \
         apart: a MISSPELLED target used to pass the value through unchanged, which is \
         how a wrong type reaches the rest of the program; or a target the pinned \
         specification declares and this release does not carry yet, which is ordinary \
         — the pin runs ahead of this implementation by design. The built-in type names \
         this release carries are {carried}, and the set is closed; a lower-case name \
         outside it that this module does not declare is one of those two things"
    )
}

/// The span of a cast target that names nothing at all, or `None` when this
/// rung cannot say (issue #17 ask 1).
///
/// The judgement is deliberately narrow, because "never guess" is this pass's
/// whole discipline. It fires only on a **single, unqualified, lower-case**
/// path with no generic arguments that is neither a built-in scalar nor a name
/// this module declares. Everything else declines:
///
/// - An upper-case initial is a nominal type — a struct, an enum, a `distinct`
///   alias, a generic parameter (`x as T`), or a prelude name this rung has no
///   registry for. `typecheck/cast_set.lu`'s `2 as Meters` lives here, and so
///   does every adapter cast.
/// - A qualified path (`media.Song`) resolves through another module's items,
///   which sema-lite does not walk for types.
/// - Generic arguments (`wrapping[u32]`, `List[int]`) name a constructor, not a
///   scalar.
///
/// What is left is exactly the issue's `s as nonsense` and `s as bytes` shape:
/// a lower-case name that resolves nowhere. The counterparty answers E0301 at
/// `resolve` spanning the **type name** (observed at pin `613c3dc`:
/// `s as nonsense` → `E0301` `[55,63]`, the eight bytes of `nonsense`), so
/// that is the code and the span this returns.
fn unknown_cast_target(ty: &Type, declared: &BTreeSet<String>) -> Option<Span> {
    let TypeKind::Path { path, args } = &*ty.kind else {
        return None;
    };
    if !args.is_empty() || !path.is_single() {
        return None;
    }
    let segment = &path.segments[0];
    let name = segment.name.as_str();
    if !name.starts_with(|c: char| c.is_lowercase()) {
        return None;
    }
    if BUILTIN_SCALAR_TYPES.contains(&name) || declared.contains(name) {
        return None;
    }
    Some(segment.span)
}

impl TierWalk<'_> {
    /// [`tier_late_check`]'s entry: a fn's parameters classed, its body
    /// walked, and the body's tail judged when the fn's result is `()`.
    fn late_fn_body(&mut self, decl: &FnDecl) -> Option<Diag> {
        let body = decl.body.as_ref()?;
        self.scopes.push(Vec::new());
        for param in &decl.params {
            if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
                let class = self.class_of(ty);
                self.declare(&name.name, class);
            }
        }
        let out = self.block_tail(body, fn_returns_unit(decl)).0;
        self.scopes.pop();
        out
    }

    /// [`TierWalk::block`], also answering whether the tail is a value this
    /// rung can type — and, when `unit` (the block is a unit context) on the
    /// late walk, refusing it there. The tail is judged with the block's own
    /// locals still in scope.
    fn block_tail(&mut self, block: &Block, unit: bool) -> (Option<Diag>, bool) {
        self.scopes.push(Vec::new());
        for stmt in &block.stmts {
            if let Some(diag) = self.stmt(stmt) {
                self.scopes.pop();
                return (Some(diag), false);
            }
        }
        let tail = block.tail.as_deref();
        // A header's normative block is transparent to its surrounding
        // value context. Judge its tail while its own binding is in scope.
        if self.late.is_some()
            && let Some(tail) = tail
            && tail.anchor == "gram.expr.if.head"
            && let ExprKind::Block(inner) = &*tail.kind
        {
            let out = self.block_tail(inner, unit);
            self.scopes.pop();
            return out;
        }
        let mut out = tail.and_then(|tail| self.expr(tail));
        let typed = tail.is_some_and(|tail| self.typed_value(tail));
        if out.is_none()
            && unit
            && typed
            && let Some(tail) = tail
        {
            out = Some(unit_tail_diag(tail.span));
        }
        self.scopes.pop();
        (out, typed)
    }

    /// Preserve the original while body's unit context inside the
    /// normative iteration block, with the header local still in scope.
    fn header_loop_tail(&mut self, body: &Block) -> Option<Diag> {
        self.scopes.push(Vec::new());
        let mut out = None;
        for stmt in &body.stmts {
            out = match &stmt.kind {
                StmtKind::Expr(original) if original.anchor == "gram.expr.block" => {
                    match &*original.kind {
                        ExprKind::Block(block) => self.block_tail(block, true).0,
                        _ => self.stmt(stmt),
                    }
                }
                _ => self.stmt(stmt),
            };
            if out.is_some() {
                break;
            }
        }
        self.scopes.pop();
        out
    }

    /// Whether `expr` is a non-`()` value whose type this rung can see from
    /// syntax and the classes it tracks — the late walk's whole notion of a
    /// typed tail. `false` means "say nothing", and always does off the late
    /// walk.
    fn typed_value(&self, expr: &Expr) -> bool {
        let Some(rets) = self.late else {
            return false;
        };
        let known = |class: LitClass| {
            matches!(
                class,
                LitClass::Str | LitClass::Int | LitClass::Float | LitClass::Bool
            )
        };
        match &*expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::List(_)
            | ExprKind::StructLit { .. } => true,
            ExprKind::Tuple(items) => !items.is_empty(),
            ExprKind::Group(inner) => self.typed_value(inner),
            ExprKind::Path(path) if path.is_single() => known(self.lookup(&path.segments[0].name)),
            ExprKind::Unary { .. } => known(self.classify(expr)),
            ExprKind::Binary { op, lhs, rhs } => {
                use crate::ast::BinOp;
                match op {
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                        known(self.classify(lhs)) && known(self.classify(rhs))
                    }
                    BinOp::Add
                        if self.classify(lhs) == LitClass::Str
                            && self.classify(rhs) == LitClass::Str =>
                    {
                        true
                    }
                    _ => known(self.classify(expr)),
                }
            }
            ExprKind::Call { callee, .. } => {
                if let ExprKind::Path(path) = &*callee.kind
                    && path.is_single()
                {
                    let name = &path.segments[0].name;
                    rets.contains(name) && !self.is_local(name)
                } else {
                    false
                }
            }
            ExprKind::If {
                then,
                otherwise: Some(_),
                ..
            } => then
                .tail
                .as_deref()
                .is_some_and(|tail| self.typed_value(tail)),
            _ => false,
        }
    }

    /// `[mem.str.ws]`'s family (and `lines`) called on a receiver this walk
    /// classes `str`: a `str` local or parameter (`s.trim(…)`, which
    /// `[gram.item.use]`'s path production delivers as two segments) or a
    /// literal receiver (`"x".trim(…)`, a member over the literal). A
    /// receiver it cannot class names nothing here; the builtin declines
    /// that call by name at run time.
    fn ws_family_call(&self, callee: &Expr) -> Option<&'static str> {
        let (receiver, method) = match &*callee.kind {
            ExprKind::Path(path) if path.segments.len() == 2 => (
                self.lookup(&path.segments[0].name),
                path.segments[1].name.as_str(),
            ),
            ExprKind::Member {
                base,
                member: crate::ast::Member::Named(name),
            } => (self.classify(base), name.name.as_str()),
            _ => return None,
        };
        if receiver != LitClass::Str {
            return None;
        }
        ["trim", "trim_start", "trim_end", "words", "lines"]
            .into_iter()
            .find(|family| *family == method)
    }

    fn block(&mut self, block: &Block) -> Option<Diag> {
        self.scopes.push(Vec::new());
        for stmt in &block.stmts {
            if let Some(diag) = self.stmt(stmt) {
                self.scopes.pop();
                return Some(diag);
            }
        }
        let out = block.tail.as_deref().and_then(|tail| self.expr(tail));
        self.scopes.pop();
        out
    }

    fn stmt(&mut self, stmt: &Stmt) -> Option<Diag> {
        match &stmt.kind {
            StmtKind::Binding(binding) => {
                if let Some(diag) = self.expr(&binding.value) {
                    return Some(diag);
                }
                if let PatKind::Binding(ident) = &*binding.pattern.kind {
                    let class = binding
                        .ty
                        .as_ref()
                        .map(|ty| self.class_of(ty))
                        .filter(|c| *c != LitClass::Unknown)
                        .unwrap_or_else(|| self.classify(&binding.value));
                    self.declare(&ident.name, class);
                }
                None
            }
            StmtKind::Assign { place, value, .. } => {
                // A write through a raw local — `p[0] = 1` — is the ring's
                // op; the span is the place, the counterparty's shape
                // (observed `[452,456]` on `unsafe_raw_outside.lu`).
                if let ExprKind::BracketApply { base, .. } = &*place.kind
                    && let ExprKind::Path(path) = &*base.kind
                    && path.is_single()
                    && self.lookup(&path.segments[0].name) == LitClass::Raw
                    && !self.in_unsafe()
                {
                    return Some(ring_diag("a raw pointer write", place.span));
                }
                // `*p = v` and `*p op= v` are `p[0]` as a place, under the
                // same ring (`[mem.prov.expose]`; wolf-interp#184).
                if let ExprKind::Unary {
                    op: crate::ast::UnOp::Deref,
                    operand,
                } = &*place.kind
                    && self.raw_local(operand)
                    && !self.in_unsafe()
                {
                    return Some(ring_diag("a raw pointer write", place.span));
                }
                self.expr(place).or_else(|| self.expr(value))
            }
            StmtKind::AssumeNoalias(operands) => {
                if !self.in_unsafe() {
                    return Some(ring_diag("`assume noalias`", stmt.span));
                }
                operands.iter().find_map(|operand| self.expr(operand))
            }
            StmtKind::Defer { expr, .. } => self.expr(expr),
            StmtKind::Expr(expr) => self.expr(expr),
            StmtKind::Item(item) => match &item.kind {
                ItemKind::Binding(binding) => self.expr(&binding.value),
                ItemKind::Fn(decl) if self.late.is_some() => self.late_fn_body(decl),
                ItemKind::Fn(decl) => decl.body.as_ref().and_then(|body| self.block(body)),
                _ => None,
            },
        }
    }

    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr) -> Option<Diag> {
        match &*expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Wildcard => None,
            // `[mem.static.2]` (K11 = A; wolf-interp#190): a module `var` is
            // shared by every task, so a read or a write of it — plain,
            // compound, or a `mut` argument — is the ring's, at the name.
            // #212 (`[mem.static.4]`, wolf-lang#579): `m.V`, another
            // module's `var` read through its name, is the same op — at
            // the qualified name, as the compiler reports it.
            ExprKind::Path(path)
                if !self.in_unsafe()
                    && path.segments.len() >= 2
                    && self.module_vars.contains(&format!(
                        "{}.{}",
                        path.segments[0].name, path.segments[1].name
                    ))
                    && !self.is_local(&path.segments[0].name) =>
            {
                let name = format!("{}.{}", path.segments[0].name, path.segments[1].name);
                Some(Diag::new(
                    "E1301",
                    path.segments[0].span.join(path.segments[1].span),
                    "mem.unsafe.scope",
                    format!(
                        "the module `var` `{name}` is read or written only in an `unsafe` block: \
                         it is shared by every task, and the safe tier's data-race freedom \
                         does not reach it ([mem.static.2], [mem.static.4]). State what keeps it \
                         race-free in a `# Safety:` comment; a module `let` or `const` reads freely"
                    ),
                ))
            }
            ExprKind::Path(path)
                if !self.in_unsafe()
                    && self.module_vars.contains(&path.segments[0].name)
                    && !self.is_local(&path.segments[0].name) =>
            {
                Some(Diag::new(
                    "E1301",
                    path.segments[0].span,
                    "mem.unsafe.scope",
                    format!(
                        "the module `var` `{}` is read or written only in an `unsafe` block: \
                         it is shared by every task, and the safe tier's data-race freedom \
                         does not reach it ([mem.static.2]). State what keeps it race-free in \
                         a `# Safety:` comment; a module `let` or `const` reads freely",
                        path.segments[0].name
                    ),
                ))
            }
            ExprKind::Path(_) => None,
            // The late walk's unit contexts (#172, [`tier_late_check`]).
            ExprKind::If {
                cond,
                then,
                otherwise,
            } if self.late.is_some() => {
                if let Some(diag) = self.expr(cond) {
                    return Some(diag);
                }
                let (diag, typed) = self.block_tail(then, otherwise.is_none());
                if diag.is_some() {
                    return diag;
                }
                let other = otherwise.as_ref()?;
                // `if c { v } else if d { … }` with no final `else`: the
                // trailing else-less `if` is `()` against a typed then-tail,
                // and the compiler reports there first.
                if typed
                    && matches!(
                        &*other.if_chain_branch().kind,
                        ExprKind::If {
                            otherwise: None,
                            ..
                        }
                    )
                {
                    return Some(unit_tail_diag(other.span));
                }
                self.expr(other)
            }
            ExprKind::Loop { body } if self.late.is_some() => {
                if expr.anchor == "gram.expr.if.head" {
                    self.header_loop_tail(body)
                } else {
                    self.block_tail(body, true).0
                }
            }
            ExprKind::While { cond, body } if self.late.is_some() => {
                self.expr(cond).or_else(|| self.block_tail(body, true).0)
            }
            ExprKind::Str(lit) => self.str_lit(lit),
            ExprKind::Group(inner)
            | ExprKind::Try(inner)
            | ExprKind::FromEnd(inner)
            | ExprKind::Freeze(inner) => self.expr(inner),
            // Prefix `*p` is `p[0]` (`[mem.prov.expose]`, wolf-lang#565): a read
            // through a raw local outside the ring, at the `*p` itself —
            // the compiler's span on all three lanes (wolf-interp#184).
            ExprKind::Unary {
                op: crate::ast::UnOp::Deref,
                operand,
            } if self.raw_local(operand) && !self.in_unsafe() => {
                Some(ring_diag("a raw pointer read", expr.span))
            }
            // `[type.int.not]` (#212, wolf-lang#575): `!` reads
            // `bool` and the integer types; on an operand this walk knows is
            // a float or a `str` it is E0409 at the operand, the compiler's
            // code and span.
            ExprKind::Unary {
                op: crate::ast::UnOp::Not,
                operand,
            } if matches!(self.classify(operand), LitClass::Float | LitClass::Str) => {
                let what = if self.classify(operand) == LitClass::Float {
                    "a float"
                } else {
                    "a `str`"
                };
                Some(Diag::new(
                    "E0409",
                    operand.span,
                    "type.int.not",
                    format!(
                        "`!` cannot be applied to {what}: `!` works on `bool` (logical not) and \
                         on the integer types (the bitwise complement, `[type.int.not]`)"
                    ),
                ))
            }
            ExprKind::Unary { operand, .. } => self.expr(operand),
            ExprKind::Binary { lhs, rhs, .. } => self.expr(lhs).or_else(|| self.expr(rhs)),
            ExprKind::Cast { expr: operand, ty } => {
                if let Some(diag) = self.expr(operand) {
                    return Some(diag);
                }
                // Issue #17 ask 1: the target type is RESOLVED. A lower-case
                // name that is neither a built-in scalar nor a name this
                // module declares names nothing, and a cast to nothing was
                // silently a no-op through 0.1.9 — the reported bug. E0301
                // at the type name is the counterparty's answer, span for
                // span.
                if let Some(span) = unknown_cast_target(ty, self.declared) {
                    return Some(Diag::new(
                        "E0301",
                        span,
                        "mod.scope",
                        unknown_cast_target_note(),
                    ));
                }
                // Issue #17 ask 2: `str` is not a cast SOURCE either. The
                // matrix bridges numbers to numbers; `s as int` has no rule,
                // and passing the string through unchanged (0.1.9's
                // behavior) means the caller computes with a `str` where a
                // number was meant and nothing ever fails. The counterparty
                // answers E0805 at typecheck spanning the whole cast
                // expression (observed at pin `613c3dc`: `[50,58]` for
                // `s as int`); `[proto.cmp.rung]` makes our resolve-rung
                // emission of the same code agreement.
                if self.classify(operand) == LitClass::Str
                    && matches!(
                        class_of_type(ty),
                        LitClass::Int | LitClass::Float | LitClass::Bool
                    )
                {
                    return Some(Diag::new(
                        "E0805",
                        expr.span,
                        "ty.cast.closed-set",
                        "`str` does not cast to a numeric or `bool` type — `as` is outside \
                         the cast set here, and it is not a parser: parse the text instead \
                         of retyping it",
                    ));
                }
                // The cast matrix's `bool` column (issue #18 item 2): `as`
                // is not a truthiness bridge, and the counterparty rejects
                // in unsafe code too (observed at pin `f0da6e6`: E0805 at
                // the whole cast expression, `ty.cast.closed-set`).
                //
                // #276 (wolf-interp#274): save from an adapter of `bool`,
                // which casts to its base (`ready not ready` on every
                // compiling machine) — an operand this walk classes as one,
                // or one it cannot class where the program declares one.
                let operand_class = self.classify(operand);
                let from_adapter = |adapter: LitClass, base: &str| {
                    operand_class == adapter
                        || (operand_class == LitClass::Unknown && self.adapts(base))
                };
                if is_bool_type(ty) && !from_adapter(LitClass::AdapterBool, "bool") {
                    return Some(Diag::new(
                        "E0805",
                        expr.span,
                        "ty.cast.closed-set",
                        "this does not cast to `bool` — `as` is outside the cast set here; \
                         there is no truthiness bridge. Compare instead: `x != 0` is the \
                         `bool` you meant",
                    ));
                }
                // The other side of the bridge (`corpus/typecheck/cast_bad.lu`,
                // the row this rung can see): a `bool` casts to nothing — but
                // its adapter (#276, #274: `true as Ready`).
                if operand_class == LitClass::Bool && self.class_of(ty) != LitClass::AdapterBool {
                    return Some(Diag::new(
                        "E0805",
                        expr.span,
                        "ty.cast.closed-set",
                        "`bool` does not cast — `as` is outside the cast set here; write the \
                         value out instead, e.g. `if b { 1 } else { 0 }`",
                    ));
                }
                // And `as` is not a stringifier: nothing casts to `str` —
                // but an adapter of `str`, to its base (#276, #274).
                if is_str_type(ty) && !from_adapter(LitClass::AdapterStr, "str") {
                    return Some(Diag::new(
                        "E0805",
                        expr.span,
                        "ty.cast.closed-set",
                        "nothing casts to `str` — `as` is outside the cast set here; build \
                         strings with interpolation: \"{value}\" formats any primitive",
                    ));
                }
                // The int→pointer door outside the ring: `42 as *u8` forges
                // provenance. Retyping a value that is ALREADY raw (a c
                // allocator call, a raw local, a laundering unsafe block) is
                // inert — the counterparty flags the call, never the cast
                // (observed: `c.malloc(8) as *u8` carries one E1301, on the
                // call), so this fires only on non-raw operands.
                if type_contains_raw(ty)
                    && !self.in_unsafe()
                    && self.classify(operand) != LitClass::Raw
                {
                    return Some(ring_diag("an integer-to-pointer cast", expr.span));
                }
                None
            }
            ExprKind::Call { callee, args } if self.late.is_some() && !args.is_empty() => {
                if let Some(diag) = self.not_callable(callee) {
                    return Some(diag);
                }
                if let Some(method) = self.ws_family_call(callee) {
                    return Some(ws_arity_diag(method, args.len(), expr.span));
                }
                self.expr(callee)
                    .or_else(|| args.iter().find_map(|arg| self.expr(&arg.expr)))
            }
            ExprKind::Call { callee, args } => {
                if let Some(diag) = self.not_callable(callee) {
                    return Some(diag);
                }
                // The C call itself is the ring's op; its span is the whole
                // call (observed `[384,395]`, `c.malloc(8)`).
                if let Some(name) = self.c_member_name(callee) {
                    if !self.in_unsafe() {
                        return Some(ring_diag(&format!("the C call `c.{name}`"), expr.span));
                    }
                } else if let ExprKind::Path(path) = &*callee.kind
                    && path.is_single()
                    && self.externs.contains(&path.segments[0].name)
                    && self.lookup(&path.segments[0].name) == LitClass::Unknown
                    && !self.in_unsafe()
                {
                    // A call through a hand-declared `extern "c" fn` is a C
                    // call: the ring's op, at the whole call — the
                    // compiler's span on all three lanes (wolf-interp#181,
                    // `memory/extern_c_outside_unsafe.lu`).
                    return Some(ring_diag(
                        &format!("the C call `{}`", path.segments[0].name),
                        expr.span,
                    ));
                } else if let ExprKind::Path(path) = &*callee.kind
                    && path.segments.len() == 2
                    && self.lookup(&path.segments[0].name) == LitClass::Raw
                    && matches!(
                        path.segments[1].name.as_str(),
                        "addr" | "with_addr" | "expose" | "with_exposed"
                    )
                    && !self.in_unsafe()
                {
                    // The provenance surface of `*T` (spec/02 §6) is
                    // ring-gated with the operation named.
                    return Some(ring_diag(
                        &format!("the provenance operation `{}`", path.segments[1].name),
                        expr.span,
                    ));
                } else if let Some(method) = self.raw_method_call(callee)
                    && !self.in_unsafe()
                {
                    // #201: a volatile access and an atomic operation are
                    // accesses through the pointer — the ring's op at the
                    // whole call, as `p[0]` is (`[mem.unsafe.volatile]`,
                    // `[conc.mm.atomic.raw]`; the compiler's span on all
                    // three lanes, `volatile_outside_unsafe.lu`,
                    // `atomic_outside_unsafe.lu`).
                    let what = if method.starts_with("atomic_") {
                        "the atomic operation"
                    } else {
                        "the volatile access"
                    };
                    return Some(ring_diag(&format!("{what} `{method}`"), expr.span));
                } else if let ExprKind::Path(path) = &*callee.kind
                    && path.is_single()
                    && path.segments[0].name == "fence"
                    && !self.binds("fence")
                    && !self.declared.contains("fence")
                    && let [arg] = args.as_slice()
                    && crate::eval::rawop::mark_of(&arg.expr) != Some("seq_cst")
                    && !self.in_unsafe()
                {
                    // #201: every fence weaker than `seq_cst` is reasoned
                    // about only beside raw accesses and needs the ring
                    // (`[conc.mm.fence]`), at the whole call.
                    return Some(ring_diag("a fence weaker than `seq_cst`", expr.span));
                }
                if let Some(diag) = self.expr(callee) {
                    return Some(diag);
                }
                args.iter().find_map(|arg| self.expr(&arg.expr))
            }
            ExprKind::BracketApply { base, args, .. } => {
                if let ExprKind::Path(path) = &*base.kind
                    && path.is_single()
                {
                    let class = self.lookup(&path.segments[0].name);
                    // A read through a raw local outside the ring.
                    if class == LitClass::Raw && !self.in_unsafe() {
                        return Some(ring_diag("a raw pointer read", expr.span));
                    }
                    // E0411 — no `s[i]` character indexing exists: a
                    // single index cannot honestly name "a character".
                    if class == LitClass::Str
                        && let [crate::ast::IndexArg::Value(arg)] = args.as_slice()
                        && !matches!(&*arg.expr.kind, ExprKind::Range { .. })
                        && !else_falls_back_to_a_range(&arg.expr)
                    {
                        return Some(Diag::new(
                            "E0411",
                            expr.span,
                            "str.slice",
                            "there is no `s[i]` character indexing in wolf (D25): a single \
                             index cannot honestly name \"a character\". Slice bytes with \
                             `s[a..b]`, take the byte view with `s.bytes()`, or find offsets \
                             with `s.find(…)`",
                        ));
                    }
                }
                if let Some(diag) = self.expr(base) {
                    return Some(diag);
                }
                args.iter().find_map(|arg| match arg {
                    crate::ast::IndexArg::Value(arg) => self.expr(&arg.expr),
                    crate::ast::IndexArg::Type(_) => None,
                })
            }
            ExprKind::Member { base, .. } | ExprKind::ModedReceiver { place: base, .. } => {
                self.expr(base)
            }
            ExprKind::StructLit { fields, .. } => {
                fields.iter().find_map(|field| self.expr(&field.value))
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                items.iter().find_map(|item| self.expr(item))
            }
            ExprKind::Block(block) | ExprKind::Loop { body: block } => self.block(block),
            ExprKind::Range { start, end, .. } => start
                .as_ref()
                .and_then(|s| self.expr(s))
                .or_else(|| end.as_ref().and_then(|e| self.expr(e))),
            ExprKind::ElseDefault {
                expr: inner,
                handler,
            } => {
                if let Some(diag) = self.expr(inner) {
                    return Some(diag);
                }
                if let Some(diag) = self.else_cover(inner, handler) {
                    return Some(diag);
                }
                self.else_handler(handler)
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => self
                .expr(cond)
                .or_else(|| self.block(then))
                .or_else(|| otherwise.as_ref().and_then(|e| self.expr(e))),
            ExprKind::Match { scrutinee, arms } => {
                if let Some(diag) = self.expr(scrutinee) {
                    return Some(diag);
                }
                arms.iter().find_map(|arm| {
                    self.scopes.push(Vec::new());
                    declare_pattern_classes(&arm.pattern, self);
                    let out = arm
                        .guard
                        .as_ref()
                        .and_then(|guard| self.expr(guard))
                        .or_else(|| self.expr(&arm.body));
                    self.scopes.pop();
                    out
                })
            }
            ExprKind::For {
                pattern,
                iter,
                body,
            } => {
                if let Some(diag) = self.expr(iter) {
                    return Some(diag);
                }
                self.scopes.push(Vec::new());
                declare_pattern_classes(pattern, self);
                let out = if self.late.is_some() {
                    self.block_tail(body, true).0
                } else {
                    self.block(body)
                };
                self.scopes.pop();
                out
            }
            ExprKind::While { cond, body } => self.expr(cond).or_else(|| self.block(body)),
            ExprKind::Return(value) | ExprKind::Break(value) => {
                value.as_ref().and_then(|v| self.expr(v))
            }
            ExprKind::Continue => None,
            ExprKind::Closure { params, body, .. } => {
                self.scopes.push(Vec::new());
                for param in params {
                    let class = param
                        .ty
                        .as_ref()
                        .map(class_of_type)
                        .unwrap_or(LitClass::Unknown);
                    self.declare(&param.name.name, class);
                }
                let out = self.expr(body);
                self.scopes.pop();
                out
            }
            ExprKind::RegionSugar { body, .. } | ExprKind::Scope { body, .. } => self.block(body),
            ExprKind::In { region, body } => self.expr(region).or_else(|| self.block(body)),
            ExprKind::RegionValue { .. } => None,
            ExprKind::SpawnProc { args, .. } => args.iter().find_map(|arg| self.expr(&arg.expr)),
            ExprKind::Select { arms } => arms.iter().find_map(|arm| {
                let opening = match &arm.kind {
                    crate::ast::SelectArmKind::Recv { channel, .. } => self.expr(channel),
                    crate::ast::SelectArmKind::Timeout(expr) => self.expr(expr),
                };
                opening.or_else(|| self.expr(&arm.body))
            }),
            ExprKind::When { operands, body } => operands
                .iter()
                .find_map(|operand| self.expr(operand))
                .or_else(|| self.block(body)),
            ExprKind::Unsafe { body } => {
                self.unsafe_depth += 1;
                let out = self.block(body);
                self.unsafe_depth -= 1;
                out
            }
            ExprKind::UnsafeC { .. } => None,
            ExprKind::Asm { operands, .. } => operands
                .iter()
                .find_map(|operand| self.expr(&operand.value)),
            ExprKind::Borrow { place, from } => {
                if !self.in_unsafe() {
                    return Some(ring_diag("`borrow … from`", expr.span));
                }
                self.expr(place).or_else(|| self.expr(from))
            }
        }
    }

    /// E0809 (wolf-lang `3d5cee6`, wolf-lang#43): an `else` handler runs for **every** error
    /// its operand can carry, so a pattern in handler position must cover the
    /// operand's whole row. Judged only where this rung can see the row — a
    /// direct, unshadowed call to a same-module function item with a
    /// declared closed row — the E1007 discipline: the walk never guesses.
    fn else_cover(&self, inner: &Expr, handler: &crate::ast::ElseHandler) -> Option<Diag> {
        let crate::ast::ElseHandler::Handler { pattern, .. } = handler else {
            return None;
        };
        let ExprKind::Call { callee, .. } = &*inner.kind else {
            return None;
        };
        let ExprKind::Path(path) = &*callee.kind else {
            return None;
        };
        if !path.is_single() || self.is_local(&path.segments[0].name) {
            return None;
        }
        let row = self.rows.get(&path.segments[0].name)?;
        let Cover::Tags(covered) = handler_cover(pattern, &row.tags) else {
            return None;
        };
        let missing: Vec<&str> = row
            .tags
            .iter()
            .map(String::as_str)
            .filter(|tag| !covered.contains(*tag))
            .collect();
        if missing.is_empty() {
            return None;
        }
        let missing = missing
            .iter()
            .map(|tag| format!("`{tag}`"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(Diag::new(
            "E0809",
            pattern.span,
            "err.else",
            format!(
                "this `else` handler pattern leaves {missing} unhandled: the operand's error \
                 row is `{}`, and an `else` handler runs for every error its operand can carry \
                 — cover the whole row here, or `match` over the row to handle its cases \
                 separately",
                row.render
            ),
        ))
    }

    /// Whether `name` is bound in any lexical scope of this walk — every
    /// `let`/`var`/parameter/pattern binding is declared here, so a hit means
    /// a call through `name` does not reach the module item of that name.
    fn is_local(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.iter().any(|(n, _)| n == name))
    }

    fn else_handler(&mut self, handler: &crate::ast::ElseHandler) -> Option<Diag> {
        use crate::ast::ElseHandler;
        match handler {
            ElseHandler::Block(block) => self.block(block),
            ElseHandler::Expr(expr) => self.expr(expr),
            ElseHandler::Handler { pattern, body } => {
                self.scopes.push(Vec::new());
                declare_pattern_classes(pattern, self);
                let out = self.expr(body);
                self.scopes.pop();
                out
            }
        }
    }

    /// E0412/E0413 — every *literal* format spec is comptime-known (wolf-lang `5be3dd2`), so
    /// a malformed one, or a well-formed one that cannot fit the hole's
    /// class, rejects at the literal. A spec with interpolated parts
    /// (`{x:>{w}}`) or a hole whose class this rung cannot see is left to
    /// run time — the walk never guesses.
    fn str_lit(&mut self, lit: &StrLit) -> Option<Diag> {
        for part in &lit.parts {
            let StrPart::Interp(interp) = part else {
                continue;
            };
            if let Some(diag) = self.expr(&interp.expr) {
                return Some(diag);
            }
            let Some(parts) = &interp.format else {
                continue;
            };
            let mut text = String::new();
            let mut literal_only = true;
            for fmt_part in parts {
                match fmt_part {
                    crate::ast::FmtPart::Text(t) => text.push_str(t),
                    crate::ast::FmtPart::Interp(inner) => {
                        literal_only = false;
                        if let Some(diag) = self.expr(inner) {
                            return Some(diag);
                        }
                    }
                }
            }
            if !literal_only {
                continue;
            }
            // The diagnostic spans the `:spec` — from the colon after the
            // hole's expression through the spec's last byte, `}` excluded
            // (observed at pin 13b811f: `[530,534]` = `:>08` on
            // `format_spec_malformed.lu`, `[414,417]` = `:.2` on
            // `format_spec_mismatch.lu`). 0.1.5 spanned the whole hole;
            // realigned for span parity at the re-pin.
            let spec_span = Span::new(
                interp.expr.span.end,
                interp.span.end.saturating_sub(1).max(interp.expr.span.end),
            );
            let spec = match crate::fmtspec::parse(&text) {
                Ok(spec) => spec,
                Err(error) => {
                    return Some(Diag::new(
                        "E0412",
                        spec_span,
                        "type.interp.value",
                        format!("malformed format spec `{text}`: {}", error.message()),
                    ));
                }
            };
            let class = match self.classify(&interp.expr) {
                LitClass::Str => Some(crate::fmtspec::HoleClass::Str),
                LitClass::Bool => Some(crate::fmtspec::HoleClass::Bool),
                LitClass::Int => Some(crate::fmtspec::HoleClass::Int),
                LitClass::Float => Some(crate::fmtspec::HoleClass::Float),
                // An adapter's hole renders as its base would, but this walk
                // does not judge a spec against it (#276).
                LitClass::AdapterBool
                | LitClass::AdapterStr
                | LitClass::Raw
                | LitClass::Unknown => None,
            };
            if let Some(class) = class
                && let Err(mismatch) = crate::fmtspec::validate(&spec, class)
            {
                return Some(Diag::new(
                    "E0413",
                    spec_span,
                    "type.interp.value",
                    format!(
                        "format spec `{text}` does not fit this hole: {}",
                        mismatch.message()
                    ),
                ));
            }
        }
        None
    }
}

/// E1301's one shape: the operation named, the ring stated, no moralizing —
/// the raw tier is simpler, not scarier.
/// `x else 0 + 2..` — an `else` whose fallback is a range VALUE
/// (`[gram.amb.else]`: the fallback takes a complete expression, so the
/// range is the fallback's, wolf-lang#949 and wolf-lang#954, wolf-lang#932). Indexing a `str` with one
/// is not a single index this rung can call E0411: the compiler declines
/// the slice by name ("an open-ended or end-relative range as an `else`
/// fallback"), and so does this machine, at run
/// (`rows/else_fallback_range_refused.lu`).
pub(crate) fn else_falls_back_to_a_range(expr: &Expr) -> bool {
    let mut syntax = expr;
    while let ExprKind::Group(inner) = &*syntax.kind {
        syntax = inner;
    }
    matches!(
        &*syntax.kind,
        ExprKind::ElseDefault { handler, .. }
            if matches!(&**handler, crate::ast::ElseHandler::Expr(fallback)
                if matches!(&*fallback.kind, ExprKind::Range { .. }))
    )
}

fn ring_diag(what: &str, span: Span) -> Diag {
    Diag::new(
        "E1301",
        span,
        "mem.unsafe.scope",
        format!(
            "{what} needs an `unsafe` block: raw pointers are inert data anywhere — only the \
             tier's operations need the ring. Wrap this in `unsafe {{ }}` and state the \
             invariant in a `# Safety:` comment"
        ),
    )
}

/// Is this type literally `bool`?
fn is_bool_type(ty: &Type) -> bool {
    matches!(&*ty.kind, TypeKind::Path { path, args }
        if args.is_empty() && path.is_single() && path.segments[0].name == "bool")
}

/// Is this type literally `str`?
fn is_str_type(ty: &Type) -> bool {
    matches!(&*ty.kind, TypeKind::Path { path, args }
        if args.is_empty() && path.is_single() && path.segments[0].name == "str")
}

/// Pattern bindings enter the scope as `Unknown` — honest ignorance beats a
/// wrong class.
/// What an `else` handler pattern covers, for E0809.
enum Cover {
    /// A binder or wildcard: the whole row, whatever it is.
    All,
    /// Exactly these tags.
    Tags(std::collections::BTreeSet<String>),
    /// A shape this rung declines to judge (qualified paths, literals,
    /// tuples, capitalized names outside the row). Never diagnosed.
    Opaque,
}

/// The tag set an `else` handler pattern covers, against a known row.
fn handler_cover(pattern: &Pattern, row: &[String]) -> Cover {
    match &*pattern.kind {
        PatKind::Wildcard => Cover::All,
        PatKind::Binding(ident) => {
            let name = &ident.name;
            if row.iter().any(|tag| tag == name) {
                // A bare name that IS a row tag is a row-tag pattern — the
                // machine's own pattern resolution rule, statically.
                Cover::Tags(std::iter::once(name.clone()).collect())
            } else if name.starts_with(char::is_lowercase) {
                // `else |err| …`: a binder covers the row entire.
                Cover::All
            } else {
                Cover::Opaque
            }
        }
        PatKind::Variant { path, .. } => match path.segments.as_slice() {
            [segment] => Cover::Tags(std::iter::once(segment.name.clone()).collect()),
            _ => Cover::Opaque,
        },
        // A bare dotted path (`[gram.pat.nullary]`) is always two or more
        // segments, which the payload form above already calls opaque.
        PatKind::Path(_) => Cover::Opaque,
        PatKind::At { pattern, .. } => handler_cover(pattern, row),
        PatKind::Or(alternatives) => {
            let mut tags = std::collections::BTreeSet::new();
            for alternative in alternatives {
                match handler_cover(alternative, row) {
                    Cover::All => return Cover::All,
                    Cover::Opaque => return Cover::Opaque,
                    Cover::Tags(sub) => tags.extend(sub),
                }
            }
            Cover::Tags(tags)
        }
        PatKind::Literal(_)
        | PatKind::Range { .. }
        | PatKind::Tuple(_)
        | PatKind::Struct { .. } => Cover::Opaque,
    }
}

fn declare_pattern_classes(pattern: &Pattern, walk: &mut TierWalk<'_>) {
    match &*pattern.kind {
        PatKind::Binding(ident) => walk.declare(&ident.name, LitClass::Unknown),
        PatKind::Variant { fields, .. } => {
            for field in fields {
                declare_pattern_classes(field, walk);
            }
        }
        PatKind::Tuple(items) => {
            for item in items {
                declare_pattern_classes(item, walk);
            }
        }
        PatKind::Struct { fields, .. } => {
            for field in fields {
                match &field.pattern {
                    Some(sub) => declare_pattern_classes(sub, walk),
                    None => walk.declare(&field.name.name, LitClass::Unknown),
                }
            }
        }
        PatKind::At { name, pattern } => {
            walk.declare(&name.name, LitClass::Unknown);
            declare_pattern_classes(pattern, walk);
        }
        _ => {}
    }
}

/// The eager raise check (issue #12(c), the correction to a wolf-std
/// claim): row-tag resolution used to be lazy — a `return none` on a branch
/// the input never took produced no diagnostic at all, so a verification that
/// only exercised the hit path certified a raise site that did not work. A
/// bare lowercase `return` name now resolves at the resolve rung: as a
/// binding in scope, a module-level name, or a tag of the enclosing
/// function's declared row — and an unresolvable one is a diagnostic about
/// the *program*, not a property of the input. The refusal is `unsupported`
/// (name resolution beyond the module laws is the checker's), never a guess.
pub fn raise_check(program: &Program) -> Option<String> {
    body_walk(program, true, false, false, false).1
}

/// What the root `main` may return, checked as a **declaration** fact
/// (wolf-lang#106) before anything runs.
///
/// This machine used to discover the answer from the returned VALUE, in
/// `eval::Interp::finish`, which meant `typecheck/main_returns_str.lu`
/// executed its whole body and printed `hi` before the decline fired —
/// `conform-run` is an observation and that one had a side effect its record
/// did not report. wolf-interp#57. The rung that owns declarations owns it
/// now, so the record and the process agree: nothing ran, nothing printed.
///
/// The legal spellings are the ones this machine can turn into an exit
/// status: no return type at all, `int`, `()`, and either under `!` (the
/// error union's ok side; a `main` that returns an error exits 1 by the
/// convention `finish` documents). The check declines nothing else it cannot
/// NAME: an unresolved path — a user alias, a struct, an enum — is left to
/// the dynamic backstop in `finish`, because declining a spelling this
/// implementation has not resolved would be a guess, and a wrong guess here
/// stops a program from running at all. Only the primitives this machine
/// knows are not statuses are refused.
///
/// The refusal is `unsupported` rather than a diagnostic: the code wolfc
/// spends on it (E0414) belongs to a typecheck rung this implementation
/// never performs, and `[proto.record.unsupported]` is where an
/// accept-set boundary belongs.
pub fn main_return_check(program: &Program) -> Option<String> {
    let Some((Def::Fn(main), _)) = program.modules.get("").and_then(|m| m.items.get("main")) else {
        return None;
    };
    let ret = main.ret.as_ref()?;
    // `-> T ! {row}` and `-> !T` both carry their ok type inside; the row
    // itself is never the status.
    let mut ty = &ret.ty;
    while let crate::ast::TypeKind::ErrorUnion(inner)
    | crate::ast::TypeKind::Fallible { ty: inner, .. } = &*ty.kind
    {
        ty = inner;
    }
    let crate::ast::TypeKind::Path { path, args } = &*ty.kind else {
        // `()`, a tuple, a function type — the unit spelling is the only one
        // of these `finish` accepts, and it is not a path.
        return None;
    };
    if !args.is_empty() || !path.is_single() {
        return None;
    }
    let name = &path.segments[0].name;
    // Not a whitelist of the legal, but a list of the KNOWN-illegal: the
    // scalars and containers this machine can spell and cannot exit with.
    const NOT_A_STATUS: &[&str] = &[
        "str", "bool", "float", "char", "byte", "List", "Map", "Set", "Option",
    ];
    if NOT_A_STATUS.contains(&name.as_str()) {
        return Some(format!(
            "`main` is declared to return `{name}`; the exit status comes from an `int` \
             (wolf-lang#106 — what `main` may return is a declaration fact)"
        ));
    }
    None
}

fn body_walk(
    program: &Program,
    raises: bool,
    modes: bool,
    moves: bool,
    copies: bool,
) -> (Option<Diag>, Option<String>) {
    // The signature map of the mode pass: every function item of every
    // module, keyed `(module, name)`, valued by its parameters' declared
    // modes. Visibility is E0304's business and ran earlier in the chain.
    let sigs = modes.then(|| {
        let mut sigs = SigMap::new();
        for (module_name, module) in &program.modules {
            for (item_name, (def, _)) in &module.items {
                if let Def::Fn(decl) = def {
                    let params = decl
                        .params
                        .iter()
                        .map(|param| {
                            let name = match &param.kind {
                                crate::ast::ParamKind::Named { name, .. } => name.name.clone(),
                                crate::ast::ParamKind::SelfParam { .. } => "self".to_owned(),
                            };
                            (param.mode, name)
                        })
                        .collect();
                    sigs.insert((module_name.clone(), item_name.clone()), params);
                }
            }
        }
        sigs
    });
    for module in program.modules.values() {
        // Module-level bindings are in scope in every function of the module.
        let mut globals: Vec<Scoped> = Vec::new();
        for name in &module.bindings {
            if let Some((Def::Binding(binding), _)) = module.items.get(name) {
                let bound = if binding.kind == crate::ast::BindingKind::Var {
                    Bound::Var
                } else {
                    Bound::Let
                };
                globals.push(Scoped {
                    name: name.clone(),
                    bound,
                    known: None,
                    ty: binding.ty.clone(),
                    ctor_elem: None,
                    header_declaration: None,
                });
            }
        }
        let tests = Tests { program, module };
        let known = raises.then(|| {
            let mut known: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            known.extend(module.items.keys().cloned());
            known.extend(program.modules.keys().cloned());
            known.extend(module.uses.iter().cloned());
            known.extend(module.variants.keys().cloned());
            for ambient in crate::eval::builtin::AMBIENT_NAMES {
                known.insert((*ambient).to_owned());
            }
            if !module.c_headers.is_empty() {
                known.insert("c".to_owned());
            }
            known
        });
        let decls = module
            .items
            .values()
            .filter_map(|(def, _)| match def {
                Def::Fn(decl) => Some((&**decl, [].as_slice())),
                _ => None,
            })
            .chain(module.methods.values().flat_map(|methods| {
                methods
                    .values()
                    .flatten()
                    .map(|method| (&*method.decl, method.impl_generics.as_slice()))
            }));
        for (decl, impl_generics) in decls {
            let mut env = Env {
                scopes: vec![globals.clone()],
                raise: known.clone().map(|known| RaiseCtx {
                    row: Vec::new(),
                    known,
                    refusal: None,
                }),
                modes: sigs.clone().map(|sigs| ModeCtx {
                    file: module.function_scope(decl).map(|scope| scope.file.clone()),
                    module: module.name.clone(),
                    sigs,
                    nested: Vec::new(),
                }),
                moves: moves.then(MoveCtx::default),
                copies,
                tests,
                tested: Vec::new(),
                header_names: BTreeSet::new(),
                header_tags: Vec::new(),
                header_generics: impl_generics.to_vec(),
                header_items: Vec::new(),
            };
            let diag = walk_fn_assigns(decl, &mut env);
            if let Some(ctx) = env.raise
                && let Some(refusal) = ctx.refusal
            {
                return (None, Some(refusal));
            }
            if diag.is_some() {
                return (diag, None);
            }
        }
        for (def, _) in module.items.values() {
            if let Def::Binding(binding) = def {
                let mut env = Env {
                    scopes: vec![globals.clone()],
                    raise: None,
                    modes: sigs.clone().map(|sigs| ModeCtx {
                        file: None,
                        module: module.name.clone(),
                        sigs,
                        nested: Vec::new(),
                    }),
                    moves: moves.then(MoveCtx::default),
                    copies,
                    tests,
                    tested: Vec::new(),
                    header_names: BTreeSet::new(),
                    header_tags: Vec::new(),
                    header_generics: Vec::new(),
                    header_items: Vec::new(),
                };
                let diag = walk_expr_assigns(&binding.value, &mut env);
                if diag.is_some() {
                    return (diag, None);
                }
            }
        }
    }
    (None, None)
}

/// How a name the reassignment walk sees was bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bound {
    /// `let` (and `const`): immutable for its scope, fields included.
    Let,
    /// `var`.
    Var,
    /// A name a pattern binds outside `let` and `var` — a `match` arm, a
    /// `for` header, an `else |…|` handler, a `select` receive, either side
    /// of `@` — which binds as `let` does (`[gram.pat.let]`, #356).
    Pattern,
    /// A parameter, whose mutability is the mode system's business; a
    /// closure's parameter (wolf-lang#1076 is open); a `when` operand, which
    /// the body addresses unlocked (`[conc.when.body]`).
    Param,
}

impl Bound {
    fn assignable(self) -> bool {
        matches!(self, Bound::Var | Bound::Param)
    }
}

/// One name in scope: how it was bound, and what `rowmatch`'s reader knows
/// it holds (a row match's scrutinee is read through it).
#[derive(Debug, Clone)]
struct Scoped {
    name: String,
    bound: Bound,
    known: Option<crate::rowmatch::Known>,
    /// The type the binding declared, when it declared one: a parameter's,
    /// an annotation's.
    ty: Option<Type>,
    /// For a binding that declared no type and is initialized by a `List[E]()`
    /// constructor call, `E` read back as a type ([`copy_within_check`]).
    ctor_elem: Option<Type>,
    header_declaration: Option<Span>,
}

/// What the walk asks of the module a body lives in: which bare arm names
/// test a case rather than bind (#356, `[gram.pat.nullary.scope]`).
#[derive(Clone, Copy)]
struct Tests<'p> {
    program: &'p Program,
    module: &'p Module,
}

/// The lexical environment of the reassignment walk: name → how it is bound.
struct Env<'p> {
    scopes: Vec<Vec<Scoped>>,
    /// Names introduced by source-backed header declarations already visited.
    /// Outside their lexical scope, an otherwise unresolved use is E0301.
    /// This deliberately does not become a general unresolved-name checker.
    header_names: BTreeSet<String>,
    header_tags: Vec<String>,
    /// Declared type parameters remain available when a header's value
    /// binding of the same spelling leaves scope. This is name lookup,
    /// not inference of a generic call's argument types.
    header_generics: Vec<String>,
    header_items: Vec<String>,
    /// The module's case names and its callees' rows, for a bare arm name.
    tests: Tests<'p>,
    /// The bare names the enclosing arms test, innermost last: such an arm
    /// binds nothing, so its body's name is the one outside the `match`, and
    /// an E0410 there says so.
    tested: Vec<String>,
    /// Present when the walk is also the eager raise check ([`raise_check`]):
    /// a `return <bare lowercase name>` must resolve *somewhere* — binding,
    /// item, or the enclosing function's declared row — at resolve time.
    raise: Option<RaiseCtx>,
    /// Present when the walk is the call-site mode check ([`mode_check`]):
    /// the module the walked body lives in, and every function item's
    /// declared parameter modes.
    modes: Option<ModeCtx>,
    /// Present when the walk is the take-mode reuse check ([`move_check`]):
    /// the locals whose whole binding a call-site `take` marker consumed,
    /// by name, valued by the move site (the `take` argument's span).
    moves: Option<MoveCtx>,
    /// Whether the walk is the `copy_within` element check
    /// ([`copy_within_check`], E1017).
    copies: bool,
}

/// The take-mode reuse check's state: which names are moved-from, and where
/// each moved. Straight-line only — the walk snapshots and restores this map
/// around every construct whose body is not certainly on the path
/// (branches, loop bodies, handlers, `select`/`when` arms), and hands
/// latent bodies (closures, `defer`, nested `fn` items) a fresh map: their
/// straight line is their own.
#[derive(Default)]
struct MoveCtx {
    moved: BTreeMap<String, Span>,
}

/// One declared parameter of a visible signature: its mode and its name.
type SigParam = (Option<ParamMode>, String);

/// A fn's declared parameter row, for the mode pass.
fn sig_params(decl: &FnDecl) -> Vec<SigParam> {
    decl.params
        .iter()
        .map(|param| {
            let name = match &param.kind {
                crate::ast::ParamKind::Named { name, .. } => name.name.clone(),
                crate::ast::ParamKind::SelfParam { .. } => "self".to_owned(),
            };
            (param.mode, name)
        })
        .collect()
}

/// The signature map of the mode pass: `(module, fn)` → the declared
/// parameter row.
type SigMap = BTreeMap<(String, String), Vec<SigParam>>;

/// What the mode check resolves a callee against: `(module, fn)` → the
/// declared `(mode, parameter name)` row of the signature.
#[derive(Clone)]
struct ModeCtx {
    file: Option<String>,
    module: String,
    sigs: SigMap,
    /// The nested fns declared so far on the walked line (wolf-interp#169):
    /// name, the scope depth of the block that declares it, and its
    /// parameter row. A call to one is held to its modes exactly as a call
    /// to a module fn is (wolf-lang#485, wolf-lang#466); the entries leave with the
    /// block that declared them.
    nested: Vec<(String, usize, Vec<SigParam>)>,
}

/// What the eager raise check resolves a bare lowercase `return` name
/// against, beyond the lexical scopes the walk already tracks.
struct RaiseCtx {
    /// The enclosing function's declared return-row tags.
    row: Vec<String>,
    /// Module-level names: items, sibling modules, `use` bindings, enum
    /// variants, the ambient builtins.
    known: std::collections::BTreeSet<String>,
    /// The first unresolvable raise site, as the `unsupported` reason.
    refusal: Option<String>,
}

impl Env<'_> {
    fn declare(&mut self, name: &str, bound: Bound) {
        self.declare_known(name, bound, None);
    }

    fn declare_known(&mut self, name: &str, bound: Bound, known: Option<crate::rowmatch::Known>) {
        self.declare_typed(name, bound, known, None);
    }

    fn declare_typed(
        &mut self,
        name: &str,
        bound: Bound,
        known: Option<crate::rowmatch::Known>,
        ty: Option<Type>,
    ) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(Scoped {
                name: name.to_owned(),
                bound,
                known,
                ty,
                ctor_elem: None,
                header_declaration: None,
            });
        }
        // A fresh binding is a fresh thing: shadowing (or any pattern
        // rebinding the name) ends the moved-from story the old binding
        // carried ([`move_check`]).
        if let Some(ctx) = &mut self.moves {
            ctx.moved.remove(name);
        }
    }

    /// The moved-map as it stands, for restore after a body the straight
    /// line does not certainly reach ([`move_check`]); `None` outside the
    /// move pass.
    fn moved_snapshot(&self) -> Option<BTreeMap<String, Span>> {
        self.moves.as_ref().map(|ctx| ctx.moved.clone())
    }

    fn moved_restore(&mut self, snapshot: Option<BTreeMap<String, Span>>) {
        if let (Some(ctx), Some(moved)) = (&mut self.moves, snapshot) {
            ctx.moved = moved;
        }
    }

    /// Re-initialization by assignment makes the place live again
    /// (`[mem.tier0.move.4]`); any projected write clears the head — the
    /// conservative direction for a check that only ever refuses.
    fn moved_clear(&mut self, name: &str) {
        if let Some(ctx) = &mut self.moves {
            ctx.moved.remove(name);
        }
    }

    /// The depth (1-based) of the innermost scope that binds `name`.
    fn binding_depth(&self, name: &str) -> Option<usize> {
        self.scopes
            .iter()
            .rposition(|scope| scope.iter().any(|local| local.name == name))
            .map(|index| index + 1)
    }

    /// The latest binding of `name`, innermost scope first — shadowing means
    /// the most recent entry wins even within one scope.
    fn local(&self, name: &str) -> Option<&Scoped> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.iter().rev().find(|local| local.name == name))
    }

    fn assignable(&self, name: &str) -> Option<bool> {
        self.local(name).map(|local| local.bound.assignable())
    }

    /// The row a `match` scrutinee is statically known to carry, read as
    /// `rowmatch`'s body walk reads it: a call to a declared fn (unless a
    /// local shadows it), a local bound by one, a `Map` index.
    /// The type a local's binding declared, for a path naming one.
    fn declared(&self, expr: &Expr) -> Option<Type> {
        match &*expr.kind {
            ExprKind::Group(inner) => self.declared(inner),
            ExprKind::Path(path) if path.is_single() => self
                .local(&path.segments[0].name)
                .and_then(|local| local.ty.clone()),
            _ => None,
        }
    }

    fn scrutinee_row(&self, scrutinee: &Expr) -> Option<crate::rowmatch::RowTy> {
        let locals = |name: &str| self.local(name).and_then(|local| local.known.clone());
        let callee = |path: &crate::ast::Path| {
            if path.is_single() && self.local(&path.segments[0].name).is_some() {
                return None;
            }
            crate::rowmatch::callee_row(self.tests.program, &self.tests.module.name, path)
        };
        crate::rowmatch::fallible_of_expr(scrutinee, &locals, &callee)
    }

    /// What a `let`/`var` binding records for its one name.
    fn known_of_binding(&self, binding: &crate::ast::Binding) -> Option<crate::rowmatch::Known> {
        let locals = |name: &str| self.local(name).and_then(|local| local.known.clone());
        let callee = |path: &crate::ast::Path| {
            if path.is_single() && self.local(&path.segments[0].name).is_some() {
                return None;
            }
            crate::rowmatch::callee_row(self.tests.program, &self.tests.module.name, path)
        };
        crate::rowmatch::known_of_binding(binding, &locals, &callee)
    }
}

/// Declares every name a binder pattern binds, as `bound`: a `let` or `var`
/// binder's kind, or [`Bound::Pattern`] for a `for` header, an `else |…|`
/// handler and a `select` receive, whose names bind as `let` does
/// (`[gram.pat.let]`, #356). Every bare name in a binder position binds
/// (`[gram.pat.binder]`).
fn declare_pattern(pattern: &Pattern, bound: Bound, env: &mut Env) {
    declare_names(pattern, bound, None, env);
}

/// Declares what a `match` arm's pattern binds (#356), each bare name as
/// `rowmatch::arm_names` reads it. A name that tests a case binds nothing
/// (`[gram.pat.nullary.scope]`): it is recorded as tested, so the arm's body
/// sees the binding outside the `match`. A name that binds, binds as `let`
/// does. A name this reader cannot sort is declared assignable, so it hides
/// the outer binding and no write to it is refused: the permissive direction.
fn declare_arm_pattern(
    pattern: &Pattern,
    names: &BTreeMap<(usize, usize), crate::rowmatch::ArmName>,
    env: &mut Env,
) {
    declare_names(pattern, Bound::Pattern, Some(names), env);
}

/// [`declare_pattern`] and [`declare_arm_pattern`]'s walk: `arm` holds how an
/// arm's bare names read, and is `None` in a binder position, where every
/// name binds.
fn declare_names(
    pattern: &Pattern,
    bound: Bound,
    arm: Option<&BTreeMap<(usize, usize), crate::rowmatch::ArmName>>,
    env: &mut Env,
) {
    match &*pattern.kind {
        // A range binds nothing — it is a test, exactly as a literal is
        // (`[gram.pat.range]`).
        PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } | PatKind::Path(_) => {}
        PatKind::Binding(ident) => {
            match arm.and_then(|names| names.get(&(ident.span.start, ident.span.end))) {
                Some(crate::rowmatch::ArmName::Tests) => env.tested.push(ident.name.clone()),
                Some(crate::rowmatch::ArmName::Unsure) => env.declare(&ident.name, Bound::Param),
                Some(crate::rowmatch::ArmName::Binds) | None => env.declare(&ident.name, bound),
            }
        }
        PatKind::Variant { fields, .. } => {
            for field in fields {
                declare_names(field, bound, arm, env);
            }
        }
        PatKind::Tuple(items) => {
            for item in items {
                declare_names(item, bound, arm, env);
            }
        }
        PatKind::Struct { fields, .. } => {
            // `[gram.pat.struct]`: shorthand declares the field's own name;
            // an explicit sub-pattern declares what it binds.
            for field in fields {
                match &field.pattern {
                    Some(sub) => declare_names(sub, bound, arm, env),
                    None => env.declare(&field.name.name, bound),
                }
            }
        }
        PatKind::At { name, pattern } => {
            env.declare(&name.name, bound);
            declare_names(pattern, bound, arm, env);
        }
        PatKind::Or(alternatives) => {
            for alternative in alternatives {
                declare_names(alternative, bound, arm, env);
            }
        }
    }
}

/// E0410 at an assignment to `name` (the place is `span`): a `let`, or since
/// #356 a name a pattern binds (`[gram.pat.let]`), the whole binding or a
/// field of it. `tested` says an enclosing arm tests the name, so it binds
/// nothing there (`[gram.pat.nullary.scope]`). The pinned spec has neither
/// clause yet, so both cite `[gram.item.let]` and name theirs in the words.
fn e0410(name: &str, span: Span, bound: Bound, whole: bool, tested: bool) -> Diag {
    let mut message = match (bound, whole) {
        (Bound::Pattern, true) => format!(
            "`{name}` is bound by a pattern, so it cannot be assigned: a name a pattern binds \
             outside `let` and `var` (in a `match` arm, a `for` header, an `else |…|` handler, a \
             `select` receive, or either side of `@`) binds as `let` does ([gram.pat.let]), \
             holding its own value, never a place in what was matched. To update it, shadow it \
             with a `var` at the start of the body: `var {name} = {name}`"
        ),
        (Bound::Pattern, false) => format!(
            "`{name}` is bound by a pattern, so its fields cannot be assigned either: a name a \
             pattern binds outside `let` and `var` binds as `let` does ([gram.pat.let]), fields \
             included, holding its own value, never a place in what was matched. To update it, \
             shadow it with a `var` at the start of the body: `var {name} = {name}`"
        ),
        (_, true) => format!(
            "`{name}` is bound with `let`, so it cannot be assigned again; declare the binding \
             with `var` to update it in place (machine-applicable), or shadow it with a second \
             `let` if the next value is really a new thing"
        ),
        (_, false) => format!(
            "`{name}` is bound with `let`, so its fields cannot be assigned either — `let` names \
             a value once, and the value includes its fields ([gram.item.let]); declare the \
             binding with `var` to update a field in place (machine-applicable), or build the \
             value complete in the `let`"
        ),
    };
    if tested {
        message.push_str(&format!(
            ". An arm here tests `{name}`: this pattern tests `{name}` and binds nothing, so \
             inside its arm every name resolves as it does outside the `match` \
             ([gram.pat.nullary.scope])"
        ));
    }
    Diag::new("E0410", span, "gram.item.let", message)
}

fn walk_fn_assigns(decl: &FnDecl, env: &mut Env) -> Option<Diag> {
    let body = decl.body.as_ref()?;
    let header_tags = std::mem::replace(&mut env.header_tags, declared_raise_tags(decl));
    let generics = env.header_generics.len();
    env.header_generics.extend(
        decl.generics
            .iter()
            .map(|generic| generic.name.name.clone()),
    );
    env.scopes.push(Vec::new());
    let outer_row = match &mut env.raise {
        Some(ctx) => Some(std::mem::replace(&mut ctx.row, declared_raise_tags(decl))),
        None => None,
    };
    for param in &decl.params {
        match &param.kind {
            crate::ast::ParamKind::Named { name, ty } => {
                env.declare_typed(
                    &name.name,
                    Bound::Param,
                    crate::rowmatch::known_of_type(ty),
                    Some(ty.clone()),
                );
            }
            crate::ast::ParamKind::SelfParam { .. } => env.declare("self", Bound::Param),
        }
    }
    let diag = walk_block_assigns(body, env);
    if let (Some(ctx), Some(row)) = (&mut env.raise, outer_row) {
        ctx.row = row;
    }
    env.scopes.pop();
    env.header_tags = header_tags;
    env.header_generics.truncate(generics);
    diag
}

fn walk_block_assigns(block: &Block, env: &mut Env) -> Option<Diag> {
    let item_count = env.header_items.len();
    env.header_items
        .extend(block.stmts.iter().filter_map(|stmt| {
            let StmtKind::Item(item) = &stmt.kind else {
                return None;
            };
            let name = match &item.kind {
                ItemKind::Fn(decl) => Some(&decl.name),
                ItemKind::TypeAlias(alias) => Some(&alias.name),
                ItemKind::Struct(def) => def.name.as_ref(),
                ItemKind::Enum(def) => def.name.as_ref(),
                ItemKind::Trait(def) => Some(&def.name),
                ItemKind::ErrorAlias(alias) => Some(&alias.name),
                ItemKind::ExternLet(decl) => Some(&decl.name),
                _ => None,
            };
            name.map(|name| name.name.clone())
        }));
    env.scopes.push(Vec::new());
    let mut diag = None;
    for stmt in &block.stmts {
        diag = walk_stmt_assigns(stmt, env);
        if diag.is_some() {
            break;
        }
    }
    if diag.is_none()
        && let Some(tail) = &block.tail
    {
        diag = walk_expr_assigns(tail, env);
    }
    env.scopes.pop();
    env.header_items.truncate(item_count);
    // A nested fn's signature leaves with the block that declared it.
    let depth = env.scopes.len();
    if let Some(ctx) = &mut env.modes {
        ctx.nested
            .retain(|(_, declared_at, _)| *declared_at <= depth);
    }
    diag
}

fn walk_stmt_assigns(stmt: &Stmt, env: &mut Env) -> Option<Diag> {
    match &stmt.kind {
        StmtKind::Binding(binding) => {
            if stmt.anchor == "gram.expr.if.head" {
                if !header_binder(&binding.pattern) {
                    return Some(Diag::new(
                        "E0806",
                        binding.pattern.span,
                        "gram.pat",
                        "a binding header requires an irrefutable pattern, not a pattern test; \
                         use `match` to test variants, literals, ranges or alternatives",
                    ));
                }
                let mut names = Vec::new();
                crate::binder::names(&binding.pattern, &mut names);
                env.header_names
                    .extend(names.into_iter().map(|name| name.name.clone()));
            }
            let diag = walk_expr_assigns(&binding.value, env);
            if diag.is_some() {
                return diag;
            }
            let bound = if binding.kind == crate::ast::BindingKind::Var {
                Bound::Var
            } else {
                Bound::Let
            };
            match &*binding.pattern.kind {
                PatKind::Binding(ident) => {
                    let known = env.known_of_binding(binding);
                    env.declare_typed(&ident.name, bound, known, binding.ty.clone());
                    if binding.ty.is_none()
                        && let Some(elem) = list_ctor_elem(&binding.value)
                        && let Some(local) =
                            env.scopes.last_mut().and_then(|scope| scope.last_mut())
                    {
                        local.ctor_elem = Some(elem);
                    }
                }
                _ => declare_pattern(&binding.pattern, bound, env),
            }
            if stmt.anchor == "gram.expr.if.head" {
                let mut names = Vec::new();
                crate::binder::names(&binding.pattern, &mut names);
                if let Some(scope) = env.scopes.last_mut() {
                    for ident in names {
                        if let Some(local) = scope
                            .iter_mut()
                            .rev()
                            .find(|local| local.name == ident.name)
                        {
                            local.header_declaration =
                                Some(Span::new(binding.span.start, binding.pattern.span.end));
                        }
                    }
                }
            }
            None
        }
        StmtKind::Assign { place, value, .. } => {
            let diag = walk_expr_assigns(value, env).or_else(|| walk_expr_assigns(place, env));
            if diag.is_some() {
                return diag;
            }
            // `[gram.item.let]` (wolf-lang#338, #331; wolf-interp#99): **a
            // `let` binding's FIELDS are as immutable as the binding** —
            // `let r = Row { … }` then `r.cents = 5` is E0410 at the field
            // write exactly as `r = …` is; `let` names a value once, and
            // the value includes its fields. The path production swallows
            // the dots, so `r.cents` and `r.inner.n` are one dotted path
            // peeled to its base binding. An INDEX is not part of this
            // (`xs[0] = 1` on a `let` stays in exclusivity/freeze
            // territory), and a bracket is not a `Path`, so the peel stops
            // there by construction. #356: a name a pattern binds outside
            // `let` and `var` binds as `let` does (`[gram.pat.let]`), fields
            // included, and an arm that tests a name binds nothing
            // (`[gram.pat.nullary.scope]`), so the name is the one outside.
            if let ExprKind::Path(path) = &*place.kind
                && let Some(head) = path.segments.first()
                && let Some(local) = env.local(&head.name)
                && !local.bound.assignable()
            {
                let tested = env.tested.contains(&head.name);
                let mut diag = e0410(
                    &head.name,
                    place.span,
                    local.bound,
                    path.is_single(),
                    tested,
                );
                if let Some(declaration) = local.header_declaration {
                    diag.message
                        .push_str(&format!(" (header declaration at {declaration})"));
                    diag = diag.with_help(crate::diag::Help::insert(
                        declaration.start,
                        "this header declaration is immutable; use `var` to update it",
                    ));
                }
                return Some(diag);
            }
            if let ExprKind::Path(path) = &*place.kind
                && let Some(head) = path.segments.first()
            {
                env.moved_clear(&head.name);
            }
            None
        }
        StmtKind::Defer { expr, .. } => {
            // A defer body is latent (it runs at scope exit): its straight
            // line is its own — fresh moved-map in, outer map untouched.
            let outer = env.moves.take();
            if outer.is_some() {
                env.moves = Some(MoveCtx::default());
            }
            let diag = walk_expr_assigns(expr, env);
            env.moves = outer;
            diag
        }
        StmtKind::AssumeNoalias(operands) => {
            operands.iter().find_map(|op| walk_expr_assigns(op, env))
        }
        StmtKind::Expr(expr) => walk_expr_assigns(expr, env),
        StmtKind::Item(item) => match &item.kind {
            ItemKind::Fn(decl) => {
                // Inside the nested body the enclosing fn's nested fns are
                // not callees this pass resolves (a nested fn is
                // capture-free, #38): their row is set aside for the walk.
                let outer_nested = env
                    .modes
                    .as_mut()
                    .map(|ctx| std::mem::take(&mut ctx.nested));
                let mut nested = Env {
                    tests: env.tests,
                    tested: Vec::new(),
                    header_names: BTreeSet::new(),
                    header_tags: Vec::new(),
                    header_generics: env.header_generics.clone(),
                    header_items: env.header_items.clone(),
                    scopes: vec![env.scopes.first().cloned().unwrap_or_default()],
                    raise: env.raise.take(),
                    modes: env.modes.take(),
                    // A nested fn's body is latent: the enclosing straight
                    // line's moves do not apply inside it, and its own moves
                    // never leak out — a fresh map either way.
                    moves: env.moves.is_some().then(MoveCtx::default),
                    copies: env.copies,
                };
                let diag = walk_fn_assigns(decl, &mut nested);
                env.raise = nested.raise;
                env.modes = nested.modes;
                // wolf-interp#169: from here on the block can call it, and
                // the call spells the declared modes (X1).
                let depth = env.scopes.len();
                if let (Some(ctx), Some(outer)) = (&mut env.modes, outer_nested) {
                    ctx.nested = outer;
                    ctx.nested
                        .push((decl.name.name.clone(), depth, sig_params(decl)));
                }
                diag
            }
            _ => None,
        },
    }
}

/// Binder forms, independent of the value: header declarations are never
/// tests. In particular an or-pattern is not a sequence of declarations.
fn header_binder(pattern: &Pattern) -> bool {
    match &*pattern.kind {
        PatKind::Wildcard | PatKind::Binding(_) => true,
        PatKind::At { pattern, .. } => header_binder(pattern),
        PatKind::Tuple(parts) => parts.iter().all(header_binder),
        PatKind::Struct { fields, .. } => fields
            .iter()
            .all(|field| field.pattern.as_ref().is_none_or(header_binder)),
        _ => false,
    }
}

#[allow(clippy::too_many_lines)]
fn walk_expr_assigns(expr: &Expr, env: &mut Env) -> Option<Diag> {
    match &*expr.kind {
        ExprKind::Path(path) => {
            let head = path.segments.first()?;
            let name = &head.name;
            let module = env.tests.module;
            if env.header_names.contains(name)
                && env.local(name).is_none()
                && !module.items.contains_key(name)
                && !module.uses.contains(name)
                && !env.tests.program.modules.contains_key(name)
                && !env.header_tags.contains(name)
                && !env.header_generics.contains(name)
                && !env.header_items.contains(name)
                && !BUILTIN_SCALAR_TYPES.contains(&name.as_str())
                && !PRELUDE_TYPE_NAMES.contains(&name.as_str())
                && !crate::eval::builtin::AMBIENT_NAMES.contains(&name.as_str())
            {
                return Some(Diag::new(
                    "E0301",
                    head.span,
                    "gram.expr.if.head",
                    format!(
                        "`{name}` is not declared in this scope: a binding header's names \
                             are visible only in its if-chain or while test and body"
                    ),
                ));
            }
            None
        }
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Wildcard
        | ExprKind::Continue
        | ExprKind::RegionValue { .. }
        | ExprKind::UnsafeC { .. } => None,
        ExprKind::Str(literal) => literal.parts.iter().find_map(|part| match part {
            StrPart::Interp(interp) => walk_expr_assigns(&interp.expr, env),
            StrPart::Text(_) => None,
        }),
        ExprKind::StructLit { fields, .. } => fields
            .iter()
            .find_map(|field| walk_expr_assigns(&field.value, env)),
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            items.iter().find_map(|item| walk_expr_assigns(item, env))
        }
        ExprKind::Group(inner)
        | ExprKind::Try(inner)
        | ExprKind::FromEnd(inner)
        | ExprKind::Freeze(inner)
        | ExprKind::Unary { operand: inner, .. }
        | ExprKind::Cast { expr: inner, .. } => walk_expr_assigns(inner, env),
        ExprKind::Block(block)
        | ExprKind::RegionSugar { body: block, .. }
        | ExprKind::Scope { body: block, .. }
        | ExprKind::Unsafe { body: block } => walk_block_assigns(block, env),
        ExprKind::Loop { body } => {
            // A loop body re-runs: its moves are not straight-line facts for
            // the code after (or before, next iteration) — see `MoveCtx`.
            let snapshot = env.moved_snapshot();
            let diag = walk_block_assigns(body, env);
            env.moved_restore(snapshot);
            diag
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            walk_expr_assigns(lhs, env).or_else(|| walk_expr_assigns(rhs, env))
        }
        ExprKind::Call { callee, args } => walk_expr_assigns(callee, env)
            .or_else(|| {
                args.iter()
                    .find_map(|arg| walk_expr_assigns(&arg.expr, env))
            })
            .or_else(|| check_copy_within(expr.span, callee, env))
            .or_else(|| check_call_lends(args, env))
            .or_else(|| check_call_modes(callee, args, env))
            .or_else(|| check_call_moves(args, env)),
        ExprKind::BracketApply { base, args, .. } => walk_expr_assigns(base, env).or_else(|| {
            args.iter().find_map(|arg| match arg {
                crate::ast::IndexArg::Value(arg) => walk_expr_assigns(&arg.expr, env),
                crate::ast::IndexArg::Type(_) => None,
            })
        }),
        ExprKind::Member { base, .. } => walk_expr_assigns(base, env),
        ExprKind::ModedReceiver { place, mode } => {
            walk_expr_assigns(place, env).or_else(|| check_marked_place(place, *mode, env))
        }
        ExprKind::Range { start, end, .. } => start
            .as_ref()
            .and_then(|s| walk_expr_assigns(s, env))
            .or_else(|| end.as_ref().and_then(|e| walk_expr_assigns(e, env))),
        ExprKind::ElseDefault {
            expr: inner,
            handler,
        } => walk_expr_assigns(inner, env).or_else(|| {
            // The handler runs only on the error path: not straight-line.
            let snapshot = env.moved_snapshot();
            let diag = match &**handler {
                crate::ast::ElseHandler::Block(block) => walk_block_assigns(block, env),
                crate::ast::ElseHandler::Expr(expr) => walk_expr_assigns(expr, env),
                crate::ast::ElseHandler::Handler { pattern, body } => {
                    // #356: `|e|` holds the error value, whose row is the
                    // handled expression's, so a `match e` reads its tags.
                    let row = env.scrutinee_row(inner);
                    env.scopes.push(Vec::new());
                    match &*pattern.kind {
                        PatKind::Binding(ident) => env.declare_known(
                            &ident.name,
                            Bound::Pattern,
                            row.map(crate::rowmatch::Known::Fallible),
                        ),
                        _ => declare_pattern(pattern, Bound::Pattern, env),
                    }
                    let diag = walk_expr_assigns(body, env);
                    env.scopes.pop();
                    diag
                }
            };
            env.moved_restore(snapshot);
            diag
        }),
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => walk_expr_assigns(cond, env)
            .or_else(|| {
                let snapshot = env.moved_snapshot();
                let diag = walk_block_assigns(then, env);
                env.moved_restore(snapshot);
                diag
            })
            .or_else(|| {
                let snapshot = env.moved_snapshot();
                let diag = otherwise.as_ref().and_then(|e| walk_expr_assigns(e, env));
                env.moved_restore(snapshot);
                diag
            }),
        ExprKind::Match { scrutinee, arms } => walk_expr_assigns(scrutinee, env).or_else(|| {
            arms.iter().find_map(|arm| {
                let names = crate::rowmatch::arm_names(
                    &arm.pattern,
                    scrutinee,
                    &crate::rowmatch::ArmReader {
                        row_of: &|expr| env.scrutinee_row(expr),
                        declared: &|expr| env.declared(expr),
                        is_variant: &|name| env.tests.module.variants.contains_key(name),
                        is_value_type: &|name| crate::rowmatch::value_type(env.tests.module, name),
                    },
                );
                env.scopes.push(Vec::new());
                let tested = env.tested.len();
                let snapshot = env.moved_snapshot();
                declare_arm_pattern(&arm.pattern, &names, env);
                let diag = arm
                    .guard
                    .as_ref()
                    .and_then(|guard| walk_expr_assigns(guard, env))
                    .or_else(|| walk_expr_assigns(&arm.body, env));
                env.moved_restore(snapshot);
                env.tested.truncate(tested);
                env.scopes.pop();
                diag
            })
        }),
        ExprKind::For {
            pattern,
            iter,
            body,
        } => walk_expr_assigns(iter, env).or_else(|| {
            env.scopes.push(Vec::new());
            let snapshot = env.moved_snapshot();
            declare_pattern(pattern, Bound::Pattern, env);
            let diag = walk_block_assigns(body, env);
            env.moved_restore(snapshot);
            env.scopes.pop();
            diag
        }),
        ExprKind::While { cond, body } => {
            // Condition and body both re-run; neither leaves straight-line
            // facts behind — see `MoveCtx`.
            let snapshot = env.moved_snapshot();
            let diag = walk_expr_assigns(cond, env).or_else(|| walk_block_assigns(body, env));
            env.moved_restore(snapshot);
            diag
        }
        ExprKind::Return(value) => {
            // The eager raise check (issue #12(c)): a bare lowercase `return`
            // name must resolve now — binding, module-level name, or a tag of
            // the enclosing function's declared row. Uppercase names are the error-row rule
            // structural tags and need no declaration (`[err.rows]`).
            if let Some(value) = value
                && let ExprKind::Path(path) = &*value.kind
                && let [segment] = path.segments.as_slice()
                && segment.name.starts_with(char::is_lowercase)
                && env.assignable(&segment.name).is_none()
                && let Some(ctx) = &mut env.raise
                && ctx.refusal.is_none()
                && !ctx.known.contains(&segment.name)
                && !ctx.row.contains(&segment.name)
            {
                ctx.refusal = Some(format!(
                    "`{}` does not resolve at this raise site: it is not a binding, not a \
                     module-level name, and not a tag of the enclosing function's declared row",
                    segment.name
                ));
            }
            value.as_ref().and_then(|v| walk_expr_assigns(v, env))
        }
        ExprKind::Break(value) => value.as_ref().and_then(|v| walk_expr_assigns(v, env)),
        ExprKind::Closure { params, body, .. } => {
            env.scopes.push(Vec::new());
            // A closure body is latent — fresh moved-map in, outer map
            // untouched (see `MoveCtx`).
            let outer = env.moves.take();
            if outer.is_some() {
                env.moves = Some(MoveCtx::default());
            }
            for param in params {
                let known = param.ty.as_ref().and_then(crate::rowmatch::known_of_type);
                env.declare_typed(&param.name.name, Bound::Param, known, param.ty.clone());
            }
            let diag = walk_expr_assigns(body, env);
            env.moves = outer;
            env.scopes.pop();
            diag
        }
        ExprKind::In { region, body } => {
            walk_expr_assigns(region, env).or_else(|| walk_block_assigns(body, env))
        }
        ExprKind::SpawnProc { args, .. } => args
            .iter()
            .find_map(|arg| walk_expr_assigns(&arg.expr, env)),
        ExprKind::Select { arms } => arms.iter().find_map(|arm| {
            env.scopes.push(Vec::new());
            let snapshot = env.moved_snapshot();
            let diag = match &arm.kind {
                crate::ast::SelectArmKind::Recv { pattern, channel } => {
                    let diag = walk_expr_assigns(channel, env);
                    declare_pattern(pattern, Bound::Pattern, env);
                    diag
                }
                crate::ast::SelectArmKind::Timeout(expr) => walk_expr_assigns(expr, env),
            }
            .or_else(|| walk_expr_assigns(&arm.body, env));
            env.moved_restore(snapshot);
            env.scopes.pop();
            diag
        }),
        ExprKind::When { operands, body } => {
            operands
                .iter()
                .find_map(|op| walk_expr_assigns(op, env))
                .or_else(|| {
                    // A `when` body addresses its operands *unlocked*
                    // (`[conc.when.body]`): `when (a, b) { a += 10 }` assigns
                    // through the acquired cell, not to the binding, so the
                    // operand names are assignable inside the body whatever
                    // introduced them (`corpus/conc/when_multi.lu` pins this).
                    // The body runs when the locks land, not on this line:
                    // its moves are not straight-line facts (see `MoveCtx`).
                    let snapshot = env.moved_snapshot();
                    env.scopes.push(Vec::new());
                    for op in operands {
                        // A single operand arrives grouped (`when (a) { … }`
                        // parses the parens as a group); unwrap to the place.
                        let mut place = op;
                        while let ExprKind::Group(inner) = &*place.kind {
                            place = inner;
                        }
                        if let ExprKind::Path(path) = &*place.kind
                            && path.is_single()
                            && let Some(head) = path.segments.first()
                        {
                            env.declare(&head.name, Bound::Param);
                        }
                    }
                    let diag = walk_block_assigns(body, env);
                    env.moved_restore(snapshot);
                    env.scopes.pop();
                    diag
                })
        }
        ExprKind::Asm { template, operands } => template
            .parts
            .iter()
            .find_map(|part| match part {
                StrPart::Interp(interp) => walk_expr_assigns(&interp.expr, env),
                StrPart::Text(_) => None,
            })
            .or_else(|| {
                operands
                    .iter()
                    .find_map(|op| walk_expr_assigns(&op.value, env))
            }),
        ExprKind::Borrow { place, from } => {
            walk_expr_assigns(place, env).or_else(|| walk_expr_assigns(from, env))
        }
    }
}

/// One call site against one visible signature — [`mode_check`]'s working
/// half. `None` is "nothing to say": an invisible signature is *skipped*,
/// never guessed at, so every emission here is a disagreement between an
/// argument's spelling and a declaration the resolve rung actually resolved.
fn check_call_modes(callee: &Expr, args: &[Arg], env: &Env) -> Option<Diag> {
    let ctx = env.modes.as_ref()?;
    // `f[T](…)` — generic application is one postfix form; the callee under
    // the brackets is still the named function.
    let mut base = callee;
    if let ExprKind::BracketApply { base: b, .. } = &*base.kind {
        base = b;
    }
    let ExprKind::Path(path) = &*base.kind else {
        return None;
    };
    // wolf-interp#169: a nested fn declared on this line, unless a binding
    // in a deeper scope shadows it, is held to its own parameter row — the
    // module fn's law (wolf-lang#485, wolf-lang#466).
    if let [single] = path.segments.as_slice()
        && let Some((declared_at, sig)) = ctx
            .nested
            .iter()
            .rev()
            .find(|(name, _, _)| *name == single.name)
            .map(|(_, declared_at, sig)| (*declared_at, sig))
        && env
            .binding_depth(&single.name)
            .is_none_or(|bound_at| bound_at <= declared_at)
    {
        return mode_disagreement(&single.name, args, sig);
    }
    // A local binding shadowing the head makes the callee a value; its
    // signature is not this rung's to see.
    if let Some(head) = path.segments.first()
        && env.assignable(&head.name).is_some()
    {
        return None;
    }
    let module = env.tests.module;
    let program = env.tests.program;
    let scope = ctx
        .file
        .as_ref()
        .and_then(|file| module.scopes.iter().find(|s| &s.file == file));
    let selected = |name: &str| {
        scope?
            .uses
            .iter()
            .find(|u| u.name == name)?
            .function
            .as_ref()
    };
    if let [head, method] = path.segments.as_slice() {
        let imported = selected(&head.name);
        let (owner, item) = if let Some(binding) = imported {
            (&binding.0, &binding.1)
        } else {
            (&module.name, &head.name)
        };
        // Only a certain named function is ours. A same-named method on a
        // blanket implementation needs real type dispatch; leave it alone.
        if let Some(Def::Fn(decl)) = program.lookup(owner, item, imported.is_some())
            && !program.modules.values().any(|m| {
                m.methods.values().any(|methods| {
                    methods
                        .get(&method.name)
                        .is_some_and(|defs| defs.iter().any(|d| !d.impl_generics.is_empty()))
                })
            })
        {
            let home = program.modules.get(owner)?;
            let file = home.item_files.get(item)?;
            let source = &home.units.iter().find(|unit| &unit.file == file)?.source;
            let location = decl.name.span.position(source);
            let bound = &head.name;
            let note = if imported.is_some() {
                let leaf = owner.rsplit('.').next()?;
                format!(
                    "`{bound}` is a function of `{owner}`, not a module. Call `{bound}(…)` directly, or write `use {owner}` and call `{leaf}.{item}(…)`."
                )
            } else {
                format!("`{bound}` is a function, not a module. Call `{bound}(…)` directly.")
            };
            let mut diagnostic = Diag::new(
                "E0403",
                method.span,
                "type.method.resolve",
                format!("{note} `{item}` is declared at {file}:{location}."),
            );
            if let Some(scope) = scope {
                diagnostic = diagnostic.in_file(scope.file.clone());
            }
            return Some(diagnostic);
        }
    }
    let (fn_name, key) = match path.segments.as_slice() {
        [single] => (
            single.name.as_str(),
            selected(&single.name)
                .cloned()
                .unwrap_or_else(|| (ctx.module.clone(), single.name.clone())),
        ),
        // `module.fn` — the head must actually be a module for the lookup to
        // land; a trait-qualified call (`Speak.speak(d)`) or an enum path
        // simply finds no signature and is skipped.
        [head, member] => (
            member.name.as_str(),
            (head.name.clone(), member.name.clone()),
        ),
        _ => return None,
    };
    let sig = ctx.sigs.get(&key)?;
    mode_disagreement(fn_name, args, sig)
}

/// The first argument whose spelled mode disagrees with `sig`'s, as E1007 —
/// [`check_call_modes`]'s comparison, for a module fn and a nested one alike.
fn mode_disagreement(fn_name: &str, args: &[Arg], sig: &[SigParam]) -> Option<Diag> {
    for (arg, (declared, param)) in args.iter().zip(sig) {
        if arg.mode == *declared {
            continue;
        }
        // Message and span shapes match the counterparty's E1007, observed
        // at pin ad6cef7: the primary span is the argument's expression.
        let (anchor, message) = match (declared, arg.mode) {
            (Some(mode), None) => (
                mode_anchor(*mode),
                format!(
                    "`{fn_name}` declares `{param}` as `{}`, but the call site does not say so",
                    mode_word(*mode)
                ),
            ),
            (None, Some(_)) => (
                "mem.tier0.mode.read",
                format!("`{fn_name}` takes `{param}` as plain `read` — no mode is written for it"),
            ),
            (Some(mode), Some(given)) => (
                mode_anchor(*mode),
                format!(
                    "`{fn_name}` declares `{param}` as `{}`, but the call site says `{}`",
                    mode_word(*mode),
                    mode_word(given)
                ),
            ),
            (None, None) => unreachable!("equal modes were skipped above"),
        };
        return Some(Diag::new("E1007", arg.expr.span, anchor, message));
    }
    None
}

/// `[mem.list.copy-within]` (wolf-lang#1377, #435): `copy_within` copies a
/// block of a list's elements as their bytes, which is a whole copy only for
/// an element whose type reaches no storage (`[mem.region.scalar]`). A list of
/// any other element type, a type parameter included, is E1017 at the call.
///
/// The compiler reports it at its memory rung, after every typecheck refusal,
/// so this runs as its own pass of [`body_walk`], last in the resolve chain.
///
/// Scope discipline, `move_check`'s and `lend`'s: a guess never becomes a
/// verdict. Judged only where the element type is certain:
///
/// - the call is spelled `(mut name).copy_within(…)` with `name` a single
///   name, resolved through the walk's own scopes (the innermost binding);
/// - that binding declared `List[E]` (a parameter, a `let`/`var` annotation)
///   or, declaring nothing, is initialized by a `List[E]()` call;
/// - `E` certainly reaches storage: `str`; a `List`, `Map` or `Pool`; a type
///   parameter of the enclosing function or impl; a tuple holding one; a
///   non-generic struct or enum this module declares with a field or payload
///   that does. An alias, another module's type, a generic struct, a type a
///   block declares and every scalar are not judged here; the run reads what
///   is left off the values it meets, and refuses by name.
///
/// The span is the call expression.
fn copy_within_check(program: &Program) -> Option<Diag> {
    body_walk(program, false, false, false, true).0
}

/// [`copy_within_check`] at one call: E1017 when the receiver's element type
/// certainly reaches storage.
fn check_copy_within(span: Span, callee: &Expr, env: &Env) -> Option<Diag> {
    if !env.copies {
        return None;
    }
    let ExprKind::Member {
        base,
        member: crate::ast::Member::Named(method),
    } = &*callee.kind
    else {
        return None;
    };
    if method.name != "copy_within" {
        return None;
    }
    let ExprKind::ModedReceiver {
        mode: ParamMode::Mut,
        place,
    } = &*base.kind
    else {
        return None;
    };
    let ExprKind::Path(path) = &*place.kind else {
        return None;
    };
    if !path.is_single() {
        return None;
    }
    let local = env.local(&path.segments[0].name)?;
    let declared = local.ty.as_ref().and_then(list_elem_of_type);
    let elem = declared.or(local.ctor_elem.as_ref())?;
    let why = copy_reaches(elem, env, &mut BTreeSet::new())?;
    Some(Diag::new(
        "E1017",
        span,
        "mem.list.copy-within",
        format!(
            "`copy_within` copies only elements that reach no storage \
             ([mem.list.copy-within], [mem.region.scalar]), and {why}: copying such an element as \
             its bytes would leave two slots holding one storage, and a whole copy of each is an \
             allocation per element. Write the loop `xs[to + k] = copy xs[src.start + k]`, in the \
             order that reads each element before it is overwritten, or keep the elements plain"
        ),
    ))
}

/// `E` of a declared `List[E]`.
fn list_elem_of_type(ty: &Type) -> Option<&Type> {
    let TypeKind::Path { path, args } = &*ty.kind else {
        return None;
    };
    let [only] = path.segments.as_slice() else {
        return None;
    };
    match (only.name.as_str(), args.as_slice()) {
        ("List", [TypeArg::Type(elem)]) => Some(elem),
        _ => None,
    }
}

/// `E` of an initializer spelled `List[E]()`, read back as a type.
fn list_ctor_elem(value: &Expr) -> Option<Type> {
    let ExprKind::Call { callee, args } = &*value.kind else {
        return None;
    };
    if !args.is_empty() {
        return None;
    }
    let ExprKind::BracketApply {
        base, args: targs, ..
    } = &*callee.kind
    else {
        return None;
    };
    let ExprKind::Path(path) = &*base.kind else {
        return None;
    };
    if !path.is_single() || path.segments[0].name != "List" {
        return None;
    }
    let [arg] = targs.as_slice() else {
        return None;
    };
    type_of_index_arg(arg)
}

/// A bracket argument in value position read back as the type it spells:
/// `[gram.amb.brackets]` makes `List[str]()` one production, so `str`, `List[int]`
/// and `(int, str)` arrive here as expressions. `None` for anything else.
fn type_of_index_arg(arg: &IndexArg) -> Option<Type> {
    match arg {
        IndexArg::Type(ty) => Some(ty.clone()),
        IndexArg::Value(arg) if arg.mode.is_none() => type_of_expr(&arg.expr),
        IndexArg::Value(_) => None,
    }
}

fn type_of_expr(expr: &Expr) -> Option<Type> {
    let kind = match &*expr.kind {
        ExprKind::Path(path) => TypeKind::Path {
            path: path.clone(),
            args: Vec::new(),
        },
        ExprKind::BracketApply { base, args, .. } => {
            let ExprKind::Path(path) = &*base.kind else {
                return None;
            };
            let args = args
                .iter()
                .map(|arg| type_of_index_arg(arg).map(TypeArg::Type))
                .collect::<Option<Vec<_>>>()?;
            TypeKind::Path {
                path: path.clone(),
                args,
            }
        }
        ExprKind::Tuple(items) => {
            TypeKind::Tuple(items.iter().map(type_of_expr).collect::<Option<Vec<_>>>()?)
        }
        _ => return None,
    };
    Some(Type {
        kind: Box::new(kind),
        span: expr.span,
        anchor: "mem.list.copy-within",
    })
}

/// Why a value of `ty` certainly reaches storage (`[mem.region.scalar]`), as
/// the diagnostic says it; `None` when it reaches none or this rung cannot
/// tell.
fn copy_reaches(ty: &Type, env: &Env, seen: &mut BTreeSet<String>) -> Option<String> {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            let [only] = path.segments.as_slice() else {
                return None;
            };
            let name = only.name.as_str();
            if env.header_generics.iter().any(|g| g == name) {
                return args.is_empty().then(|| {
                    format!(
                        "`{name}` may reach storage: a generic body is checked once, for every \
                         element type a caller may give it"
                    )
                });
            }
            match name {
                "str" => {
                    return Some(
                        "`str` reaches storage: its bytes live where the string was built"
                            .to_owned(),
                    );
                }
                "List" | "Map" | "Pool" => {
                    return Some(format!("a `{name}` reaches storage: it owns a buffer"));
                }
                _ => {}
            }
            // A type a block declares is not the module's item of that name.
            if !args.is_empty() || env.header_items.iter().any(|item| item == name) {
                return None;
            }
            if !seen.insert(name.to_owned()) {
                return None;
            }
            let module = env.tests.module;
            let inner = match module.items.get(name) {
                Some((Def::Struct(def), _)) if def.generics.is_empty() => def
                    .fields
                    .iter()
                    .find_map(|field| copy_reaches(&field.ty, env, seen)),
                Some((Def::Opaque("enum"), _)) => {
                    let def = module_enum(module, name)?;
                    if !def.generics.is_empty() {
                        return None;
                    }
                    def.variants
                        .iter()
                        .flat_map(|variant| &variant.payload)
                        .find_map(|payload| copy_reaches(payload, env, seen))
                }
                _ => None,
            }?;
            Some(format!("`{name}` reaches storage, because {inner}"))
        }
        TypeKind::Tuple(items) => items.iter().find_map(|item| copy_reaches(item, env, seen)),
        _ => None,
    }
}

/// The one enum named `name` among the module's top-level items.
fn module_enum<'m>(module: &'m Module, name: &str) -> Option<&'m crate::ast::EnumDef> {
    let mut found = module
        .units
        .iter()
        .flat_map(|unit| &unit.unit.items)
        .filter_map(|item| match &item.kind {
            ItemKind::Enum(def) if def.name.as_ref().is_some_and(|n| n.name == name) => {
                Some(&**def)
            }
            _ => None,
        });
    let def = found.next()?;
    found.next().is_none().then_some(def)
}

/// wolf-interp#381 (wolf-lang#1173): a `mut` argument lends its place to the
/// callee to write (`[mem.tier0.mode.mut]`), and `let` names a value once,
/// fields included (`[gram.item.let]`), so a `let` binding, or a field of
/// one, lent `mut` is E0410 at the argument, as the store is. The place is a
/// dotted `Path` peeled to its base binding, as the store's is; an index is
/// not a `Path`, so elements stay open. Only `let` bindings and only
/// arguments: a name a pattern binds and a `(mut x)` receiver are not this
/// rule's (the ruling's reach, which the counterparty shares).
fn check_call_lends(args: &[Arg], env: &Env) -> Option<Diag> {
    for arg in args {
        if arg.mode != Some(ParamMode::Mut) {
            continue;
        }
        if let ExprKind::Path(path) = &*arg.expr.kind
            && let Some(head) = path.segments.first()
            && let Some(local) = env.local(&head.name)
            && local.bound == Bound::Let
        {
            let name = &head.name;
            let message = if path.is_single() {
                format!(
                    "`{name}` is bound with `let`, so it cannot be lent `mut`: a `mut` argument \
                     lends its place to the callee to write ([mem.tier0.mode.mut]), and `let` \
                     names a value once; declare the binding with `var` to lend it \
                     (machine-applicable)"
                )
            } else {
                format!(
                    "`{name}` is bound with `let`, so its fields cannot be lent `mut` either: a \
                     `mut` argument lends its place to the callee to write \
                     ([mem.tier0.mode.mut]), and `let` names a value once, fields included \
                     ([gram.item.let]); declare the binding with `var` to lend a field \
                     (machine-applicable)"
                )
            };
            return Some(Diag::new("E0410", arg.expr.span, "gram.item.let", message));
        }
    }
    None
}

/// [`move_check`]'s call-argument half: every explicitly moded argument is a
/// USE of its place, and a `take`-moded one is also a MOVE of it. A bare
/// (read-moded) argument is neither — reads stay the dynamic trap's business
/// (`[mem.tier0.move.2]`'s interpreter meaning), which is what keeps
/// `memory/move_use_after.lu` and the faults tier on their pinned verdicts.
fn check_call_moves(args: &[Arg], env: &mut Env) -> Option<Diag> {
    for arg in args {
        let Some(mode) = arg.mode else { continue };
        if let Some(diag) = check_marked_place(&arg.expr, mode, env) {
            return Some(diag);
        }
    }
    None
}

/// One explicitly moded place — a marked call argument or a moded receiver —
/// against the moved-map: a marker over a moved-from whole binding is E1001
/// at the place expression (the counterparty's span, observed at `addcd7f`);
/// a `take` marker over a live one records the move. Only a bare
/// single-segment path naming a binding the walk has seen participates —
/// field paths, projections and unseen names are skipped, never guessed at.
fn check_marked_place(place: &Expr, mode: ParamMode, env: &mut Env) -> Option<Diag> {
    env.moves.as_ref()?;
    let ExprKind::Path(path) = &*place.kind else {
        return None;
    };
    if !path.is_single() {
        return None;
    }
    let head = &path.segments[0].name;
    env.assignable(head)?;
    let ctx = env.moves.as_mut()?;
    if ctx.moved.contains_key(head) {
        return Some(Diag::new(
            "E1001",
            place.span,
            "mem.tier0.move.2",
            format!(
                "`{head}` is used here after its value moved away — a `take` argument consumed \
                 it; re-initializing the place (assigning to it) makes it usable again, and \
                 `take copy {head}` at the move keeps the original"
            ),
        ));
    }
    if mode == ParamMode::Take {
        ctx.moved.insert(head.clone(), place.span);
    }
    None
}

const fn mode_word(mode: ParamMode) -> &'static str {
    match mode {
        ParamMode::Mut => "mut",
        ParamMode::Take => "take",
    }
}

const fn mode_anchor(mode: ParamMode) -> &'static str {
    match mode {
        ParamMode::Mut => "mem.tier0.mode.mut",
        ParamMode::Take => "mem.tier0.mode.take",
    }
}

// -- the reference walker ---------------------------------------------------

fn collect_item_refs(item: &Item, scope: &mut FileScope) {
    match &item.kind {
        ItemKind::Fn(decl) => collect_fn_refs(decl, scope),
        // An alias's entries are tags and other aliases. The LOCAL aliases
        // are expanded by `expand_error_aliases` before collection; a foreign
        // one (`error All = {IoErrors, gone}` after `use disk.IoErrors`)
        // survives and is a use of its import, as it is in any other row.
        ItemKind::ErrorAlias(alias) => collect_row_refs(&alias.row, scope),
        ItemKind::ExternLet(def) => {
            if let Some(ty) = &def.ty {
                collect_type_refs(ty, scope);
            }
            if let Some(value) = &def.value {
                collect_expr_refs(value, scope);
            }
        }
        ItemKind::Binding(binding) => {
            if let Some(ty) = &binding.ty {
                collect_type_refs(ty, scope);
            }
            collect_expr_refs(&binding.value, scope);
        }
        ItemKind::TypeAlias(alias) => {
            if let crate::ast::TypeDef::Alias(ty) = &alias.def {
                collect_type_refs(ty, scope);
            }
        }
        ItemKind::Struct(def) => {
            for field in &def.fields {
                collect_type_refs(&field.ty, scope);
            }
        }
        ItemKind::Enum(def) => {
            for variant in &def.variants {
                for ty in &variant.payload {
                    collect_type_refs(ty, scope);
                }
            }
        }
        ItemKind::Trait(def) => {
            collect_generic_refs(&def.generics, scope);
            // #363: its members' bodies name these generics too.
            let outer = scope.tag_ctx.outer_generics.clone();
            scope
                .tag_ctx
                .outer_generics
                .extend(def.generics.iter().map(|g| g.name.name.clone()));
            if let Some(crate::ast::Bound::Paths(paths)) = &def.alias {
                for path in paths {
                    if let Some(head) = path.segments.first() {
                        scope.refs.push(PathRef {
                            head: head.name.clone(),
                            tail: None,
                        });
                    }
                }
            }
            for member in &def.members {
                collect_item_refs(member, scope);
            }
            scope.tag_ctx.outer_generics = outer;
        }
        ItemKind::Impl(def) => {
            collect_generic_refs(&def.generics, scope);
            // #363: its members' bodies name these generics too.
            let outer = scope.tag_ctx.outer_generics.clone();
            scope
                .tag_ctx
                .outer_generics
                .extend(def.generics.iter().map(|g| g.name.name.clone()));
            collect_type_refs(&def.trait_or_subject, scope);
            if let Some(subject) = &def.subject {
                collect_type_refs(subject, scope);
            }
            for member in &def.members {
                collect_item_refs(member, scope);
            }
            scope.tag_ctx.outer_generics = outer;
        }
        ItemKind::Use(_) | ItemKind::ImportC(_) => {}
    }
}

/// A generic parameter's bound names its traits by path, and a qualified
/// trait there (`fn f[T: ops.Add]`) is a USE of the import `ops` exactly as
/// a qualified call is (wolf-interp#97): the walk used to skip the bound
/// list, so a file whose only mention of an import sat in a bound was E0305
/// "never used" — with a machine-applicable fix-it that would have made the
/// bound unresolvable. The head is marked used and is not an E0304
/// candidate: trait visibility is the checker's half.
fn collect_generic_refs(generics: &[crate::ast::GenericParam], scope: &mut FileScope) {
    for generic in generics {
        if let Some(crate::ast::Bound::Paths(paths)) = &generic.bound {
            for path in paths {
                if let Some(head) = path.segments.first() {
                    scope.refs.push(PathRef {
                        head: head.name.clone(),
                        tail: None,
                    });
                }
            }
        }
    }
}

/// `[type.trait.op]` (wolf-lang#352; wolf-interp#118's third clause) — an
/// operator IS a use of its trait's import.
///
/// An import binding an operator trait by name (`use cmp.Eq`) is used, for
/// `[mod.use.unused]`, by any operator of that trait the file spells. This is
/// `collect_generic_refs`'s situation exactly (wolf-interp#97): the walk used
/// to skip a position that mentions an import, so a file whose only mention
/// sat there heard "never used" with a machine-applicable fix-it that would
/// have broken the file.
///
/// **The SPELLING is what counts, not the trait the checker would choose.**
/// Unused imports are reported before any operator's trait is resolved, so
/// the token `-` counts for both `Sub` and `Neg` — the clause says so, and
/// over-counting is the safe direction for a rule whose fix-it deletes a
/// line. What it must NOT do is exempt operator traits wholesale: a file that
/// spells no operator still hears E0305 for `use cmp.Eq`.
fn operator_import_names(
    binary: Option<BinOp>,
    unary: Option<crate::ast::UnOp>,
) -> &'static [&'static str] {
    use crate::ast::UnOp;
    match (binary, unary) {
        // `-` is the one token two traits answer to, and the check runs
        // before either is chosen.
        (Some(BinOp::Sub), _) | (_, Some(UnOp::Neg)) => &["Sub", "Neg"],
        (Some(BinOp::Add), _) => &["Add"],
        (Some(BinOp::Mul), _) => &["Mul"],
        (Some(BinOp::Div), _) => &["Div"],
        (Some(BinOp::Rem), _) => &["Rem"],
        (Some(BinOp::Eq | BinOp::Ne), _) => &["Eq"],
        (Some(BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Cmp), _) => &["Ord"],
        _ => &[],
    }
}

fn collect_operator_refs(traits: &'static [&'static str], scope: &mut FileScope) {
    for name in traits {
        scope.refs.push(PathRef {
            head: (*name).to_owned(),
            tail: None,
        });
    }
}

fn collect_fn_refs(decl: &FnDecl, scope: &mut FileScope) {
    // #363: the function's own frame for the tag sites its body holds.
    let mut row_tags = BTreeSet::new();
    collect_signature_tags(decl, &mut row_tags);
    scope.tag_fns.push(TagFn {
        name: decl.name.name.clone(),
        fallible: crate::rowmatch::can_fail(decl),
        row_tags,
        generics: decl
            .generics
            .iter()
            .map(|g| g.name.name.clone())
            .chain(scope.tag_ctx.outer_generics.iter().cloned())
            .collect(),
    });
    let saved = std::mem::replace(
        &mut scope.tag_ctx,
        TagCtx {
            outer_generics: BTreeSet::new(),
            func: Some(scope.tag_fns.len() - 1),
            raise: None,
            lenient: 0,
        },
    );
    collect_fn_refs_inner(decl, scope);
    scope.tag_ctx = saved;
}

fn collect_fn_refs_inner(decl: &FnDecl, scope: &mut FileScope) {
    collect_generic_refs(&decl.generics, scope);
    for param in &decl.params {
        if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
            scope.binders.insert(name.name.clone());
            collect_type_refs(ty, scope);
        }
    }
    if let Some(ret) = &decl.ret {
        collect_type_refs(&ret.ty, scope);
        if let Some(row) = &ret.row {
            collect_row_refs(row, scope);
        }
    }
    if let Some(body) = &decl.body {
        collect_raise_block_refs(body, scope);
    }
}

/// A block whose tail the function's result row takes (#363): its own body,
/// or a block at such a tail.
fn collect_raise_block_refs(block: &Block, scope: &mut FileScope) {
    for stmt in &block.stmts {
        collect_stmt_refs(stmt, scope);
    }
    if let Some(tail) = &block.tail {
        let saved = scope.tag_ctx.raise.replace(tail.span);
        collect_expr_refs(tail, scope);
        scope.tag_ctx.raise = saved;
    }
}

/// Walk `expr` with the tag context's leniency raised (#363): a position
/// where a row this machine cannot see may take a tag.
fn collect_lenient_refs(expr: &Expr, scope: &mut FileScope) {
    scope.tag_ctx.lenient += 1;
    collect_expr_refs(expr, scope);
    scope.tag_ctx.lenient -= 1;
}

/// `[type.err.alias.qualified]` (wolf-lang#434; wolf-interp#134) — a ROW is a
/// use of every name it spells.
///
/// `use disk.IoErrors` binds an error-set alias, and the ruling is that the
/// `use`-bound spelling IS the alias: `-> int ! IoErrors` names it, so the
/// import is used. The walk used to visit a signature's success type and skip
/// its row, so a file whose only mention of the import sat in a row heard
/// E0305 "never used" — with a machine-applicable fix-it that would have left
/// the row naming nothing. Local aliases are already expanded to their tags by
/// [`expand_error_aliases`] before this walk runs; what survives here is tags
/// and foreign aliases, and a tag pushed as a reference names no import, so
/// over-counting is harmless in the direction this rule's fix-it cares about.
/// The head is marked used and is not an E0304 candidate (`tail: None`): a
/// row entry's visibility is the checker's half.
fn collect_row_refs(row: &crate::ast::ErrorRow, scope: &mut FileScope) {
    for entry in &row.entries {
        if let Some(head) = entry.path.segments.first() {
            scope.refs.push(PathRef {
                head: head.name.clone(),
                tail: None,
            });
        }
        for ty in &entry.payload {
            collect_type_refs(ty, scope);
        }
    }
}

fn collect_block_refs(block: &Block, scope: &mut FileScope) {
    for stmt in &block.stmts {
        collect_stmt_refs(stmt, scope);
    }
    if let Some(tail) = &block.tail {
        collect_expr_refs(tail, scope);
    }
}

fn collect_stmt_refs(stmt: &Stmt, scope: &mut FileScope) {
    match &stmt.kind {
        StmtKind::Binding(binding) => {
            collect_pattern_refs(&binding.pattern, scope);
            if let Some(ty) = &binding.ty {
                collect_type_refs(ty, scope);
                // #363: an annotation's row is the function's too, and its
                // initializer is a position a row may take.
                let mut tags = Vec::new();
                type_row_tags(ty, &mut tags);
                if let Some(f) = scope.tag_ctx.func {
                    scope.tag_fns[f].row_tags.extend(tags);
                }
                collect_lenient_refs(&binding.value, scope);
            } else {
                collect_expr_refs(&binding.value, scope);
            }
        }
        StmtKind::Assign { place, value, .. } => {
            collect_expr_refs(place, scope);
            collect_expr_refs(value, scope);
        }
        StmtKind::Defer { expr, .. } => collect_expr_refs(expr, scope),
        StmtKind::AssumeNoalias(operands) => {
            for operand in operands {
                collect_expr_refs(operand, scope);
            }
        }
        StmtKind::Expr(expr) => collect_expr_refs(expr, scope),
        StmtKind::Item(item) => collect_item_refs(item, scope),
    }
}

fn collect_path_ref(path: &crate::ast::Path, scope: &mut FileScope) {
    let Some(head) = path.segments.first() else {
        return;
    };
    if path.segments.len() >= 2 {
        scope.dotted_heads.push((head.name.clone(), head.span));
    }
    scope.refs.push(PathRef {
        head: head.name.clone(),
        tail: path
            .segments
            .get(1)
            .map(|segment| (segment.name.clone(), segment.span)),
    });
}

fn collect_strlit_refs(literal: &StrLit, scope: &mut FileScope) {
    for part in &literal.parts {
        if let StrPart::Interp(interp) = part {
            collect_expr_refs(&interp.expr, scope);
            if let Some(parts) = &interp.format {
                for fmt in parts {
                    if let crate::ast::FmtPart::Interp(expr) = fmt {
                        collect_expr_refs(expr, scope);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn collect_expr_refs(expr: &Expr, scope: &mut FileScope) {
    match &*expr.kind {
        ExprKind::Path(path) => {
            // The ONLY place a bare capitalized name is collected as a
            // candidate: an expression path. A type position reaches
            // `collect_type_refs` and a pattern `collect_pattern_refs`, and
            // neither may feed this list.
            if let [only] = path.segments.as_slice()
                && only.name.starts_with(char::is_uppercase)
            {
                scope.bare_caps.push((only.name.clone(), only.span));
            }
            // #363: and every name an error row might take, with its position.
            if let [only] = path.segments.as_slice() {
                let spelled = scope
                    .tag_ctx
                    .func
                    .is_some_and(|f| scope.tag_fns[f].row_tags.contains(&only.name));
                if only.name.starts_with(char::is_uppercase) || spelled {
                    scope.tag_sites.push(TagSite {
                        name: only.name.clone(),
                        span: only.span,
                        raise: scope.tag_ctx.raise == Some(expr.span),
                        lenient: scope.tag_ctx.lenient > 0,
                        func: scope.tag_ctx.func,
                    });
                }
            }
            collect_path_ref(path, scope);
        }
        ExprKind::StructLit { path, fields } => {
            collect_path_ref(path, scope);
            for field in fields {
                collect_expr_refs(&field.value, scope);
            }
        }
        ExprKind::Str(literal) => collect_strlit_refs(literal, scope),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Wildcard => {}
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            for item in items {
                collect_expr_refs(item, scope);
            }
        }
        ExprKind::Group(inner)
        | ExprKind::Try(inner)
        | ExprKind::FromEnd(inner)
        | ExprKind::Freeze(inner) => collect_expr_refs(inner, scope),
        ExprKind::Block(block) if scope.tag_ctx.raise == Some(expr.span) => {
            collect_raise_block_refs(block, scope);
        }
        ExprKind::Block(block) | ExprKind::Loop { body: block } => {
            collect_block_refs(block, scope);
        }
        ExprKind::Unary { op, operand } => {
            collect_operator_refs(operator_import_names(None, Some(*op)), scope);
            collect_expr_refs(operand, scope);
        }
        ExprKind::Binary { op, lhs, rhs } => {
            collect_operator_refs(operator_import_names(Some(*op), None), scope);
            collect_expr_refs(lhs, scope);
            collect_expr_refs(rhs, scope);
        }
        ExprKind::Cast { expr: inner, ty } => {
            collect_expr_refs(inner, scope);
            collect_type_refs(ty, scope);
        }
        ExprKind::Call { callee, args } => {
            // #363: `Bad(3)` where a raise would go is a raise of `Bad`.
            let raise = scope.tag_ctx.raise == Some(expr.span);
            let saved = scope.tag_ctx.raise;
            if raise {
                scope.tag_ctx.raise = Some(callee.span);
            }
            collect_expr_refs(callee, scope);
            scope.tag_ctx.raise = saved;
            for arg in args {
                collect_lenient_refs(&arg.expr, scope);
            }
        }
        ExprKind::BracketApply { base, args, .. } => {
            collect_expr_refs(base, scope);
            for arg in args {
                match arg {
                    // #363: a bracket's argument may be a type (`List[T]()`),
                    // never a tag this check can judge.
                    crate::ast::IndexArg::Value(arg) => collect_lenient_refs(&arg.expr, scope),
                    crate::ast::IndexArg::Type(ty) => collect_type_refs(ty, scope),
                }
            }
        }
        ExprKind::Member { base, .. } => collect_expr_refs(base, scope),
        ExprKind::ModedReceiver { place, .. } => collect_expr_refs(place, scope),
        ExprKind::Range { start, end, .. } => {
            if let Some(start) = start {
                collect_expr_refs(start, scope);
            }
            if let Some(end) = end {
                collect_expr_refs(end, scope);
            }
        }
        ExprKind::ElseDefault {
            expr: inner,
            handler,
        } => {
            collect_expr_refs(inner, scope);
            match &**handler {
                crate::ast::ElseHandler::Block(block) => collect_block_refs(block, scope),
                crate::ast::ElseHandler::Expr(expr) => collect_expr_refs(expr, scope),
                crate::ast::ElseHandler::Handler { pattern, body } => {
                    collect_pattern_refs(pattern, scope);
                    collect_expr_refs(body, scope);
                }
            }
        }
        ExprKind::If {
            cond,
            then,
            otherwise,
        } => {
            // #363: an `if` where a raise would go hands that to its arms.
            let raise = scope.tag_ctx.raise == Some(expr.span);
            collect_expr_refs(cond, scope);
            if raise {
                collect_raise_block_refs(then, scope);
            } else {
                collect_block_refs(then, scope);
            }
            if let Some(otherwise) = otherwise {
                let saved = scope.tag_ctx.raise;
                if raise {
                    scope.tag_ctx.raise = Some(otherwise.span);
                }
                collect_expr_refs(otherwise, scope);
                scope.tag_ctx.raise = saved;
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            let raise = scope.tag_ctx.raise == Some(expr.span);
            collect_expr_refs(scrutinee, scope);
            for arm in arms {
                collect_pattern_refs(&arm.pattern, scope);
                if let Some(guard) = &arm.guard {
                    collect_expr_refs(guard, scope);
                }
                let saved = scope.tag_ctx.raise;
                if raise {
                    scope.tag_ctx.raise = Some(arm.body.span);
                }
                collect_expr_refs(&arm.body, scope);
                scope.tag_ctx.raise = saved;
            }
        }
        ExprKind::For {
            pattern,
            iter,
            body,
        } => {
            collect_pattern_refs(pattern, scope);
            collect_expr_refs(iter, scope);
            collect_block_refs(body, scope);
        }
        ExprKind::While { cond, body } => {
            collect_expr_refs(cond, scope);
            collect_block_refs(body, scope);
        }
        ExprKind::Return(value) => {
            // #363: the operand of `return` is where a raise goes.
            if let Some(value) = value {
                let saved = scope.tag_ctx.raise.replace(value.span);
                collect_expr_refs(value, scope);
                scope.tag_ctx.raise = saved;
            }
        }
        ExprKind::Break(value) => {
            if let Some(value) = value {
                collect_expr_refs(value, scope);
            }
        }
        ExprKind::Continue => {}
        ExprKind::Closure { params, body, .. } => {
            for param in params {
                scope.binders.insert(param.name.name.clone());
                if let Some(ty) = &param.ty {
                    collect_type_refs(ty, scope);
                }
            }
            // #363: a closure's result row is its own, unseen here.
            let saved = scope.tag_ctx.raise.take();
            collect_lenient_refs(body, scope);
            scope.tag_ctx.raise = saved;
        }
        ExprKind::RegionSugar { body, .. } => collect_block_refs(body, scope),
        ExprKind::RegionValue { .. } => {}
        ExprKind::In { region, body } => {
            collect_expr_refs(region, scope);
            collect_block_refs(body, scope);
        }
        ExprKind::Scope { body, .. } => collect_block_refs(body, scope),
        ExprKind::SpawnProc { path, args } => {
            collect_path_ref(path, scope);
            for arg in args {
                collect_lenient_refs(&arg.expr, scope);
            }
        }
        ExprKind::Select { arms } => {
            for arm in arms {
                match &arm.kind {
                    crate::ast::SelectArmKind::Recv { pattern, channel } => {
                        collect_pattern_refs(pattern, scope);
                        collect_expr_refs(channel, scope);
                    }
                    crate::ast::SelectArmKind::Timeout(expr) => collect_expr_refs(expr, scope),
                }
                collect_expr_refs(&arm.body, scope);
            }
        }
        ExprKind::When { operands, body } => {
            for operand in operands {
                collect_expr_refs(operand, scope);
            }
            collect_block_refs(body, scope);
        }
        ExprKind::Unsafe { body } => collect_block_refs(body, scope),
        ExprKind::UnsafeC { .. } => {}
        ExprKind::Asm { template, operands } => {
            collect_strlit_refs(template, scope);
            for operand in operands {
                collect_expr_refs(&operand.value, scope);
            }
        }
        ExprKind::Borrow { place, from } => {
            collect_expr_refs(place, scope);
            collect_expr_refs(from, scope);
        }
    }
}

fn collect_pattern_refs(pattern: &Pattern, scope: &mut FileScope) {
    match &*pattern.kind {
        PatKind::Wildcard => {}
        // A binding, or a nullary variant pattern — the two are one shape
        // here (`[gram.pat.nullary]`), and recording both is what makes the
        // value-position check above shadow-safe.
        PatKind::Binding(ident) => {
            scope.binders.insert(ident.name.clone());
        }
        PatKind::Literal(expr) => collect_expr_refs(expr, scope),
        // Both endpoints are literals (`[gram.pat.range]`), so this is
        // the literal arm twice over.
        PatKind::Range { lo, hi, .. } => {
            collect_expr_refs(lo, scope);
            collect_expr_refs(hi, scope);
        }
        // Pattern paths mark their head *used* (E0305) but are not E0304
        // candidates: a dotted error tag (`io.Error`) is structural and
        // never a module member access.
        PatKind::Variant { path, fields } => {
            if let Some(head) = path.segments.first() {
                scope.refs.push(PathRef {
                    head: head.name.clone(),
                    tail: None,
                });
            }
            for field in fields {
                collect_pattern_refs(field, scope);
            }
        }
        // `[gram.pat.nullary]`: the payload-less spelling marks its head used
        // exactly as the payload form does.
        PatKind::Path(path) => {
            if let Some(head) = path.segments.first() {
                scope.refs.push(PathRef {
                    head: head.name.clone(),
                    tail: None,
                });
            }
        }
        PatKind::Tuple(items) => {
            for item in items {
                collect_pattern_refs(item, scope);
            }
        }
        PatKind::Struct { path, fields, .. } => {
            // A struct pattern's path marks its head used, exactly as a
            // variant pattern's does; the shorthand references nothing.
            if let Some(head) = path.segments.first() {
                scope.refs.push(PathRef {
                    head: head.name.clone(),
                    tail: None,
                });
            }
            for field in fields {
                if let Some(sub) = &field.pattern {
                    collect_pattern_refs(sub, scope);
                }
            }
        }
        PatKind::At { pattern, .. } => collect_pattern_refs(pattern, scope),
        PatKind::Or(alternatives) => {
            for alternative in alternatives {
                collect_pattern_refs(alternative, scope);
            }
        }
    }
}

fn collect_type_refs(ty: &Type, scope: &mut FileScope) {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            // A type reference marks its head used, and its member is an
            // E0304 candidate as a value path's is (wolf-interp#399): a
            // private type named from another module is refused at the
            // member in every position a type is spelled.
            if let Some(head) = path.segments.first() {
                if path.segments.len() >= 2 {
                    scope.dotted_heads.push((head.name.clone(), head.span));
                }
                scope.refs.push(PathRef {
                    head: head.name.clone(),
                    tail: path
                        .segments
                        .get(1)
                        .map(|segment| (segment.name.clone(), segment.span)),
                });
            }
            for arg in args {
                match arg {
                    TypeArg::Type(inner) => collect_type_refs(inner, scope),
                    TypeArg::Expr(expr) => collect_expr_refs(expr, scope),
                }
            }
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => collect_type_refs(inner, scope),
        TypeKind::Fallible { ty: inner, row } => {
            collect_type_refs(inner, scope);
            collect_row_refs(row, scope);
        }
        TypeKind::Dyn(path) => {
            if let Some(head) = path.segments.first() {
                scope.refs.push(PathRef {
                    head: head.name.clone(),
                    tail: None,
                });
            }
        }
        TypeKind::Tuple(items) => {
            for item in items {
                collect_type_refs(item, scope);
            }
        }
        TypeKind::Fn { params, ret } => {
            for param in params {
                collect_type_refs(param, scope);
            }
            if let Some(ret) = ret {
                collect_type_refs(&ret.ty, scope);
                if let Some(row) = &ret.row {
                    collect_row_refs(row, scope);
                }
            }
        }
        TypeKind::TypeOfTypes | TypeKind::Region => {}
    }
}

// ---------------------------------------------------------------------------
// The declared-scalar domain: a `byte` is `0..=255` and a `char` is one
// Unicode scalar value, both BY CONSTRUCTION (lupin 0.1.26 wolf-interp#62, #108 #61)
// ---------------------------------------------------------------------------

/// What the declared-scalar pass can say about an expression, and nothing more.
///
/// [`ScalarTy::Unknown`] is the answer to everything the walk cannot see, and it
/// is the answer by default: **no rule below fires unless BOTH sides are
/// known**. That is the sema boundary restated for one type. A type checker is
/// not growing here — `[type.byte]` gives this machine a value whose domain is
/// `0..=255` *by construction* (`Value::Byte` is a `u8`), so the only two
/// outcomes for an `int` reaching a byte slot are a refusal and a lie. lupin 0.1.25
/// shipped the type and left the domain to the compilers; wolf-interp#62 is
/// what that cost — `List[byte].push(256)` stored 256 here and the compilers
/// answered E0401, eight wolf-std rows divergent.
///
/// #108 (wolf-interp#61) adds `char` rather than a third sibling guard.
/// `[type.char]` and `[type.byte]` state ONE rule in two documents — a
/// width-bearing scalar "adopts no numeric literal, in every position" — and
/// lupin 0.1.26 built a `byte`-only lattice deliberately, saying nothing it could not
/// measure. The positions were the cost: `fn widen(c: char)` handed `65`,
/// `fn givec() -> char { 65 }` and `var c = 'a'; c = 65` all ran here and are
/// E0401 on wolfc, and the third SILENTLY RETYPED a live variable, so every
/// later `{c}` printed an int. One lattice, two scalars, and `int` is the
/// thing neither of them is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScalarTy {
    /// `[type.byte]`'s octet.
    Byte,
    /// `[type.char]`'s Unicode scalar value.
    Char,
    /// Any integer type, an unsuffixed `{integer}` literal included. The pass
    /// never distinguishes widths: `byte` versus `int` is the only question
    /// it asks, and `i32` versus `u64` belongs to a checker this is not.
    Int,
    /// A `List` whose element is a `byte`.
    ListByte,
    /// A `List` whose element is a `char`.
    ListChar,
    /// A `List` whose element is an integer type.
    ListInt,
    /// `str` — read only by [`scalar_wide_check`] (#172, wolf-interp#138).
    Str,
    /// `bool` — read only by [`scalar_wide_check`] (#172, wolf-interp#138).
    Bool,
    /// Say nothing.
    Unknown,
}

impl ScalarTy {
    /// The element type a load out of this container yields.
    fn elem(self) -> ScalarTy {
        match self {
            ScalarTy::ListByte => ScalarTy::Byte,
            ScalarTy::ListChar => ScalarTy::Char,
            ScalarTy::ListInt => ScalarTy::Int,
            _ => ScalarTy::Unknown,
        }
    }

    fn is_list(self) -> bool {
        matches!(
            self,
            ScalarTy::ListByte | ScalarTy::ListChar | ScalarTy::ListInt
        )
    }

    /// A WIDTH-BEARING scalar: a type whose values are a fixed domain the
    /// language never enters from a numeric literal (`[type.byte]`,
    /// `[type.char]`). The whole rule below is a question about this
    /// predicate and `Int`.
    fn is_width_bearing(self) -> bool {
        matches!(self, ScalarTy::Byte | ScalarTy::Char)
    }
}

/// The pass's single rule: a width-bearing slot takes no `int`, an `int` slot
/// takes no width-bearing value, and the two width-bearing scalars are not
/// each other. `[type.byte]` and `[type.char]` each say why — the value
/// "adopts no numeric literal in any position" and is not an integer type, so
/// no direction is a conversion the language performs for you. Every bridge is
/// spelled (`[type.byte.cast]`, `[type.char.cast]`).
///
/// `Unknown` on either side answers `false`, which is the sema boundary in one
/// line: no rule fires unless BOTH sides are known.
fn scalar_clash(slot: ScalarTy, found: ScalarTy) -> bool {
    match (slot, found) {
        (ScalarTy::Unknown, _) | (_, ScalarTy::Unknown) => false,
        (a, b) if a.is_width_bearing() && b.is_width_bearing() => a != b,
        (a, ScalarTy::Int) | (ScalarTy::Int, a) => a.is_width_bearing(),
        _ => false,
    }
}

/// [`scalar_wide_check`]'s rule (#172, wolf-interp#138): a `str` or a `bool`
/// is no other scalar, so either one against a KNOWN different type is a
/// clash; [`scalar_clash`]'s width-bearing rule is kept beside it. `Unknown`
/// on either side still says nothing.
fn scalar_clash_wide(slot: ScalarTy, found: ScalarTy) -> bool {
    if scalar_clash(slot, found) {
        return true;
    }
    match (slot, found) {
        (ScalarTy::Unknown, _) | (_, ScalarTy::Unknown) => false,
        (ScalarTy::Str | ScalarTy::Bool, _) | (_, ScalarTy::Str | ScalarTy::Bool) => slot != found,
        _ => false,
    }
}

/// How a type reads in [`wide_clash_diag`]'s sentence.
fn scalar_ty_name(ty: ScalarTy) -> &'static str {
    match ty {
        ScalarTy::Byte => "byte",
        ScalarTy::Char => "char",
        ScalarTy::Int => "int",
        ScalarTy::ListByte => "List[byte]",
        ScalarTy::ListChar => "List[char]",
        ScalarTy::ListInt => "List[int]",
        ScalarTy::Str => "str",
        ScalarTy::Bool => "bool",
        ScalarTy::Unknown => "a type this rung does not name",
    }
}

/// The E0401 a `str`/`bool` clash earns, at the offending operand — the
/// counterparty's span on every `rulings_is68/s138_*` witness (wolf 0.2.20).
fn wide_clash_diag(slot: ScalarTy, found: ScalarTy, span: Span, position: &str) -> Diag {
    let (want, have) = (scalar_ty_name(slot), scalar_ty_name(found));
    let anchor = if matches!(slot, ScalarTy::Str) || matches!(found, ScalarTy::Str) {
        "type.str"
    } else {
        "type.numlit.kind"
    };
    Diag::new(
        "E0401",
        span,
        anchor,
        format!(
            "{position} is `{want}` and this is `{have}`: no conversion between the two \
             happens implicitly — build the text with interpolation (\"{{value}}\"), compare \
             to make a `bool`, or parse a `str` with `to_int()`"
        ),
    )
}

/// The E0401 a clash earns, at the offending expression's own span — which is
/// the counterparty's span, observed at pin `982f857` on both witnesses:
/// `typecheck/byte_narrow_fail.lu` `[588,590]` (the `65` of
/// `let b: byte = 65`) and `typecheck/byte_elem_arith_fail.lu` `[849,850]`
/// (the `b` of `table[b]`). The wrong-typed OPERAND is spanned, never the
/// annotation and never the whole statement.
fn scalar_clash_diag(slot: ScalarTy, span: Span, position: &str) -> Diag {
    match slot {
        ScalarTy::Byte => Diag::new(
            "E0401",
            span,
            "type.byte.cast",
            format!(
                "{position} is a `byte` and this is an `int`: a `byte` adopts no numeric \
                 literal in any position and never narrows implicitly (`[type.byte]`) — \
                 spell it `… as byte`, which keeps the low eight bits and never traps \
                 (`[type.byte.cast]`)"
            ),
        ),
        // `[type.char.cast]`, the two halves: `c as int` is total (every
        // scalar names its code point) and `n as char` TRAPS on a value no
        // scalar spells, which is why the narrowing direction is the one the
        // message spells out rather than waving at.
        ScalarTy::Char => Diag::new(
            "E0401",
            span,
            "type.char.cast",
            format!(
                "{position} is a `char` and this is not: a `char` is one Unicode scalar \
                 value and adopts no numeric literal in any position (`[type.char]`) — \
                 spell it `… as char`, which traps on a value no scalar spells \
                 (`[type.char.cast]`)"
            ),
        ),
        _ => Diag::new(
            "E0401",
            span,
            "type.byte.cast",
            format!(
                "{position} is an `int` and this is not: a width-bearing scalar is not an \
                 integer type (`[type.byte]`, `[type.char]`) — widen it with `… as int`, \
                 which zero-extends a `byte` and names a `char`'s code point"
            ),
        ),
    }
}

/// The `ScalarTy` a declared type names. Bare names only: a qualified path, a
/// generic parameter and an alias all resolve somewhere this pass does not
/// walk, so they are `Unknown`.
fn scalar_ty_of_type(ty: &Type) -> ScalarTy {
    let TypeKind::Path { path, args } = &*ty.kind else {
        return ScalarTy::Unknown;
    };
    if !path.is_single() {
        return ScalarTy::Unknown;
    }
    let name = path.segments[0].name.as_str();
    if args.is_empty() {
        return scalar_ty_of_name(name);
    }
    if name != "List" {
        return ScalarTy::Unknown;
    }
    let [TypeArg::Type(elem)] = &args[..] else {
        return ScalarTy::Unknown;
    };
    match scalar_ty_of_type(elem) {
        ScalarTy::Byte => ScalarTy::ListByte,
        ScalarTy::Char => ScalarTy::ListChar,
        ScalarTy::Int => ScalarTy::ListInt,
        _ => ScalarTy::Unknown,
    }
}

/// The scalar a bare type NAME denotes. `byte` and `char` are each their own
/// thing; every integer width — and `u8`, deliberately, because the `byte` ruling declined
/// the alias — is `Int`.
fn scalar_ty_of_name(name: &str) -> ScalarTy {
    match name {
        "byte" => ScalarTy::Byte,
        "char" => ScalarTy::Char,
        "int" | "uint" | "i8" | "i16" | "i32" | "i64" | "i128" | "u8" | "u16" | "u32" | "u64"
        | "u128" => ScalarTy::Int,
        _ => ScalarTy::Unknown,
    }
}

/// The `List[T]` element a **value-position** type spelling names.
/// `[gram.amb.brackets]` makes `List[byte]()` one production, so the element
/// arrives as an ordinary expression argument and this is where it is read
/// back (`eval::list_elem_of`'s static twin).
fn scalar_ty_of_index_arg(arg: &crate::ast::IndexArg) -> ScalarTy {
    match arg {
        crate::ast::IndexArg::Type(ty) => scalar_ty_of_type(ty),
        crate::ast::IndexArg::Value(arg) => match &*arg.expr.kind {
            ExprKind::Path(path) if path.is_single() => {
                scalar_ty_of_name(path.segments[0].name.as_str())
            }
            _ => ScalarTy::Unknown,
        },
    }
}

/// A function's byte-relevant signature: the positional parameter types and
/// the declared return type. Collected per module, for the two boundaries a
/// call crosses.
struct ScalarSig {
    params: Vec<ScalarTy>,
    ret: ScalarTy,
}

/// The byte walk's lexical state: one pass per function body, source order,
/// first finding wins (`[proto.cmp.phase]` compares the first diagnostic).
struct ScalarWalk<'a> {
    scopes: Vec<Vec<(String, ScalarTy)>>,
    /// This module's plain function items, by name.
    sigs: &'a BTreeMap<String, ScalarSig>,
    /// This module's struct fields, by struct name then field name.
    fields: &'a BTreeMap<String, BTreeMap<String, ScalarTy>>,
    /// The enclosing function's declared return type.
    ret: ScalarTy,
    /// [`scalar_wide_check`]'s walk (#172): `str` and `bool` are types here.
    /// `false` is the original byte/char walk, unchanged.
    wide: bool,
    /// Block nesting below the fn body (1 is the body itself): the wide walk
    /// judges a block's tail against the declared result only at the body.
    depth: usize,
}

impl ScalarWalk<'_> {
    /// The scalar a type spelling names on this walk.
    fn ty_of(&self, ty: &Type) -> ScalarTy {
        if self.wide
            && let TypeKind::Path { path, args } = &*ty.kind
            && args.is_empty()
            && path.is_single()
        {
            match path.segments[0].name.as_str() {
                "str" => return ScalarTy::Str,
                "bool" => return ScalarTy::Bool,
                _ => {}
            }
        }
        scalar_ty_of_type(ty)
    }

    fn clash(&self, slot: ScalarTy, found: ScalarTy) -> bool {
        if self.wide {
            scalar_clash_wide(slot, found)
        } else {
            scalar_clash(slot, found)
        }
    }

    fn clash_diag(&self, slot: ScalarTy, found: ScalarTy, span: Span, position: &str) -> Diag {
        if scalar_clash(slot, found) {
            scalar_clash_diag(slot, span, position)
        } else {
            wide_clash_diag(slot, found, span, position)
        }
    }

    fn lookup(&self, name: &str) -> ScalarTy {
        for scope in self.scopes.iter().rev() {
            for (n, ty) in scope.iter().rev() {
                if n == name {
                    return *ty;
                }
            }
        }
        ScalarTy::Unknown
    }

    fn declare(&mut self, name: &str, ty: ScalarTy) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.to_owned(), ty));
        }
    }

    fn lookup_is_local(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.iter().any(|(n, _)| n == name))
    }

    /// Every name a pattern binds, declared `Unknown`. A `for` element, a
    /// match arm's payload and a closure parameter all bind names this pass
    /// does not model; declaring them keeps an outer `b: byte` from being
    /// read through a shadow that is not one.
    fn declare_pat_kind(&mut self, pattern: &PatKind) {
        match pattern {
            PatKind::Binding(ident) => self.declare(&ident.name, ScalarTy::Unknown),
            PatKind::At { name, pattern } => {
                self.declare(&name.name, ScalarTy::Unknown);
                self.declare_pat_kind(&pattern.kind);
            }
            PatKind::Variant { fields, .. } | PatKind::Tuple(fields) | PatKind::Or(fields) => {
                for field in fields {
                    self.declare_pat_kind(&field.kind);
                }
            }
            PatKind::Struct { fields, .. } => {
                for field in fields {
                    match &field.pattern {
                        Some(pattern) => self.declare_pat_kind(&pattern.kind),
                        None => self.declare(&field.name.name, ScalarTy::Unknown),
                    }
                }
            }
            PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } | PatKind::Path(_) => {}
        }
    }

    /// The type of an expression, conservatively.
    fn classify(&self, expr: &Expr) -> ScalarTy {
        match &*expr.kind {
            ExprKind::Int(_) => ScalarTy::Int,
            // `'a'` is a `char` the way `65` is an `int` — the literal
            // classifier wolf-interp#61 names, and the half without which
            // `var c = 'a'` declares nothing and the later `c = 65` is
            // measured against `Unknown`.
            ExprKind::Char(_) => ScalarTy::Char,
            // #172: a `str` literal (an interpolation included) and a `bool`
            // literal, on the wide walk only.
            ExprKind::Str(_) if self.wide => ScalarTy::Str,
            ExprKind::Bool(_) if self.wide => ScalarTy::Bool,
            ExprKind::Group(inner) => self.classify(inner),
            ExprKind::Path(path) if path.is_single() => self.lookup(&path.segments[0].name),
            ExprKind::Cast { ty, .. } => self.ty_of(ty),
            // `-n` is an `int`; `!n`, a borrow or a deref is not, and the wide
            // walk says nothing about them.
            ExprKind::Unary { op, .. } if self.wide && !matches!(op, crate::ast::UnOp::Neg) => {
                ScalarTy::Unknown
            }
            // `[type.byte.op]`: every arithmetic and bitwise operator widens
            // its byte operand to `int` FIRST and yields `int`, which is why
            // `b + 1` is not a finding and `b += 1` is (the compound half is
            // the assignment rule below). Measured at pin `982f857`: wolfc
            // accepts `let s = b + 1` on a `byte` `b`.
            ExprKind::Unary { operand, .. } => match self.classify(operand) {
                ScalarTy::Int => ScalarTy::Int,
                _ => ScalarTy::Unknown,
            },
            ExprKind::Binary { op, lhs, rhs } => {
                if !is_widening_op(*op) {
                    return ScalarTy::Unknown;
                }
                match (self.classify(lhs), self.classify(rhs)) {
                    (ScalarTy::Int | ScalarTy::Byte, ScalarTy::Int | ScalarTy::Byte) => {
                        ScalarTy::Int
                    }
                    _ => ScalarTy::Unknown,
                }
            }
            ExprKind::BracketApply { base, args, .. } => {
                let base_ty = self.classify(base);
                if base_ty.is_list() && args.len() == 1 {
                    base_ty.elem()
                } else {
                    ScalarTy::Unknown
                }
            }
            ExprKind::Call { callee, args } => self.classify_call(callee, args),
            _ => ScalarTy::Unknown,
        }
    }

    /// `List[byte]()`, `s.bytes()`, and a call to a function of this module
    /// whose return type is a bare scalar. Everything else says nothing.
    fn classify_call(&self, callee: &Expr, args: &[Arg]) -> ScalarTy {
        if let ExprKind::BracketApply {
            base, args: targs, ..
        } = &*callee.kind
            && let ExprKind::Path(path) = &*base.kind
            && path.segments.last().is_some_and(|s| s.name == "List")
            && let [arg] = &targs[..]
        {
            return match scalar_ty_of_index_arg(arg) {
                ScalarTy::Byte => ScalarTy::ListByte,
                ScalarTy::Char => ScalarTy::ListChar,
                ScalarTy::Int => ScalarTy::ListInt,
                _ => ScalarTy::Unknown,
            };
        }
        // `[mem.str.view]`'s producer: `s.bytes()` is a `List[byte]` (wolf-lang#236,
        // wolf-lang#231 — "a `.bytes()` element is a `byte`"). Read
        // syntactically, receiver-shaped only, so a module-level `bytes()`
        // of someone's own is never mistaken for it.
        if args.is_empty()
            && let Some((_, name)) = self.method_of(callee)
            && name == "bytes"
        {
            return ScalarTy::ListByte;
        }
        if let ExprKind::Path(path) = &*callee.kind
            && path.is_single()
            && let Some(sig) = self.sigs.get(&path.segments[0].name)
            && !(self.wide && self.lookup_is_local(&path.segments[0].name))
        {
            return sig.ret;
        }
        ScalarTy::Unknown
    }

    /// A method call's receiver type and method name, for the two receiver
    /// shapes `[gram.item.use]`'s path production leaves behind:
    /// `(mut xs).push(…)` arrives as a `Member` over a moded receiver, and
    /// `xs.push(…)` as a two-segment path.
    fn method_of(&self, callee: &Expr) -> Option<(ScalarTy, String)> {
        match &*callee.kind {
            ExprKind::Member {
                base,
                member: crate::ast::Member::Named(name),
            } => {
                let receiver = match &*base.kind {
                    ExprKind::ModedReceiver { place, .. } => place,
                    _ => base,
                };
                Some((self.classify(receiver), name.name.clone()))
            }
            ExprKind::Path(path) if path.segments.len() == 2 => Some((
                self.lookup(&path.segments[0].name),
                path.segments[1].name.clone(),
            )),
            _ => None,
        }
    }
}

/// The operators `[type.byte.op]` widens through: every arithmetic and bitwise
/// one. Comparisons are deliberately absent — they compare two values of one
/// type (octet order for two bytes) and never widen, which is why `b == 119`
/// is the mismatch it looks like.
fn is_widening_op(op: crate::ast::BinOp) -> bool {
    use crate::ast::BinOp;
    matches!(
        op,
        BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::BitAnd
            | BinOp::BitXor
            | BinOp::BitOr
    )
}

/// A comparison operator — the family that takes two operands of ONE type.
fn is_comparison_op(op: crate::ast::BinOp) -> bool {
    use crate::ast::BinOp;
    matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge | BinOp::Cmp
    )
}

impl ScalarWalk<'_> {
    fn block(&mut self, block: &Block) -> Option<Diag> {
        self.scopes.push(Vec::new());
        self.depth += 1;
        let out = self.block_inner(block);
        self.depth -= 1;
        self.scopes.pop();
        out
    }

    fn block_inner(&mut self, block: &Block) -> Option<Diag> {
        for stmt in &block.stmts {
            if let Some(diag) = self.stmt(stmt) {
                return Some(diag);
            }
        }
        block
            .tail
            .as_deref()
            .and_then(|tail| self.expr(tail).or_else(|| self.returned(tail)))
    }

    /// The declared return type is a slot like any other: a function that says
    /// `-> byte` and hands back an `int` is the E0401 a binding would be.
    fn returned(&self, value: &Expr) -> Option<Diag> {
        let found = self.classify(value);
        // The wide walk judges a `str`/`bool` pair only at the body's own
        // tail (and at a `return`, below): a nested block's tail is not the
        // function's result.
        if self.wide && !scalar_clash(self.ret, found) && self.depth > 1 {
            return None;
        }
        self.clash(self.ret, found)
            .then(|| self.clash_diag(self.ret, found, value.span, "this function's return type"))
    }

    /// A `return` operand: the declared result whatever the depth.
    fn returned_operand(&self, value: &Expr) -> Option<Diag> {
        let found = self.classify(value);
        self.clash(self.ret, found)
            .then(|| self.clash_diag(self.ret, found, value.span, "this function's return type"))
    }

    fn stmt(&mut self, stmt: &Stmt) -> Option<Diag> {
        match &stmt.kind {
            StmtKind::Binding(binding) => self.binding(binding),
            StmtKind::Assign {
                place, op, value, ..
            } => {
                if let Some(diag) = self.expr(place).or_else(|| self.expr(value)) {
                    return Some(diag);
                }
                let slot = self.classify(place);
                // `[type.byte.op]`'s named consequence, the compound half:
                // every arithmetic and bitwise operator widens its byte
                // operand first, so `b += 1` assigns an `int` to a `byte`.
                // The machine refuses it dynamically since lupin 0.1.25; this is the
                // same refusal one phase earlier, where the compilers answer.
                // (A `str`'s `+=` is concatenation, `[type.str.concat]`, and
                // the wide walk says nothing about a compound `bool`.)
                let found = if matches!(op, crate::ast::AssignOp::Assign) {
                    self.classify(value)
                } else if matches!(slot, ScalarTy::Str | ScalarTy::Bool) {
                    ScalarTy::Unknown
                } else {
                    ScalarTy::Int
                };
                self.clash(slot, found)
                    .then(|| self.clash_diag(slot, found, value.span, "this place's type"))
            }
            StmtKind::AssumeNoalias(operands) => {
                operands.iter().find_map(|operand| self.expr(operand))
            }
            StmtKind::Defer { expr, .. } => self.expr(expr),
            StmtKind::Expr(expr) => self.expr(expr),
            StmtKind::Item(item) => match &item.kind {
                ItemKind::Binding(binding) => self.binding(binding),
                // The wide walk reads a nested fn against its OWN signature.
                ItemKind::Fn(decl) if self.wide => {
                    let body = decl.body.as_ref()?;
                    let ret = decl
                        .ret
                        .as_ref()
                        .map_or(ScalarTy::Unknown, |ret| self.ty_of(&ret.ty));
                    let (outer_ret, outer_depth) = (self.ret, self.depth);
                    self.ret = ret;
                    self.depth = 0;
                    self.scopes.push(Vec::new());
                    for param in &decl.params {
                        if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
                            let ty = self.ty_of(ty);
                            self.declare(&name.name, ty);
                        }
                    }
                    let out = self.block(body);
                    self.scopes.pop();
                    self.ret = outer_ret;
                    self.depth = outer_depth;
                    out
                }
                ItemKind::Fn(decl) => decl.body.as_ref().and_then(|body| self.block(body)),
                _ => None,
            },
        }
    }

    fn binding(&mut self, binding: &crate::ast::Binding) -> Option<Diag> {
        if let Some(diag) = self.expr(&binding.value) {
            return Some(diag);
        }
        let annotated = binding
            .ty
            .as_ref()
            .map_or(ScalarTy::Unknown, |ty| self.ty_of(ty));
        let found = self.classify(&binding.value);
        if self.clash(annotated, found) {
            return Some(self.clash_diag(
                annotated,
                found,
                binding.value.span,
                "this binding's declared type",
            ));
        }
        if let PatKind::Binding(ident) = &*binding.pattern.kind {
            let ty = if annotated == ScalarTy::Unknown {
                found
            } else {
                annotated
            };
            self.declare(&ident.name, ty);
        } else {
            self.declare_pat_kind(&binding.pattern.kind);
        }
        None
    }

    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr) -> Option<Diag> {
        match &*expr.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Path(_)
            | ExprKind::Wildcard
            | ExprKind::Continue
            | ExprKind::RegionValue { .. }
            | ExprKind::UnsafeC { .. }
            | ExprKind::Asm { .. } => None,
            // An interpolation hole is an ordinary expression position
            // (`[gram.lex.str]`), and `print("{f(65)}")` is where most of
            // this machine's programs make their calls.
            ExprKind::Str(lit) => self.str_lit(lit),
            ExprKind::Group(inner)
            | ExprKind::Try(inner)
            | ExprKind::FromEnd(inner)
            | ExprKind::Freeze(inner)
            | ExprKind::Unary { operand: inner, .. }
            | ExprKind::ModedReceiver { place: inner, .. }
            | ExprKind::Member { base: inner, .. }
            | ExprKind::Cast { expr: inner, .. } => self.expr(inner),
            ExprKind::Binary { op, lhs, rhs } => {
                if let Some(diag) = self.expr(lhs).or_else(|| self.expr(rhs)) {
                    return Some(diag);
                }
                // A comparison takes two operands of ONE type: two `byte`s
                // compare in octet order, and a `byte` against an `int` is
                // the mismatch it looks like. The counterparty spans the INT
                // side — `byte_elem_arith_fail.lu` `[883,886]`, the `119` of
                // `b == 119` — which is the operand that has to change.
                if !is_comparison_op(*op) {
                    return None;
                }
                // The span is the side that has to change — the counterparty
                // spans the INT operand (`byte_elem_arith_fail.lu`
                // `[883,886]`, the `119` of `b == 119`), and the slot named
                // is the width-bearing one the comparison is about.
                match (self.classify(lhs), self.classify(rhs)) {
                    (slot, ScalarTy::Int) if slot.is_width_bearing() => Some(scalar_clash_diag(
                        slot,
                        rhs.span,
                        "the other side of this comparison",
                    )),
                    (ScalarTy::Int, slot) if slot.is_width_bearing() => Some(scalar_clash_diag(
                        slot,
                        lhs.span,
                        "the other side of this comparison",
                    )),
                    _ => None,
                }
            }
            ExprKind::BracketApply { base, args, .. } => {
                if let Some(diag) = self.expr(base) {
                    return Some(diag);
                }
                for arg in args {
                    if let crate::ast::IndexArg::Value(arg) = arg
                        && let Some(diag) = self.expr(&arg.expr)
                    {
                        return Some(diag);
                    }
                }
                // `[type.byte]` gives a `byte` "no indexing with one", and
                // the counterparty says so at the subscript's own span
                // (`byte_elem_arith_fail.lu` `[849,850]`). Only a container
                // this pass KNOWS is a `List` is judged: a `Map[byte, …]`
                // subscript is a byte by design.
                if !self.classify(base).is_list() {
                    return None;
                }
                args.iter().find_map(|arg| {
                    let crate::ast::IndexArg::Value(arg) = arg else {
                        return None;
                    };
                    self.classify(&arg.expr).is_width_bearing().then(|| {
                        scalar_clash_diag(ScalarTy::Int, arg.expr.span, "a `List` subscript")
                    })
                })
            }
            ExprKind::Call { callee, args } => self.call(callee, args),
            ExprKind::StructLit { path, fields } => {
                for field in fields {
                    if let Some(diag) = self.expr(&field.value) {
                        return Some(diag);
                    }
                }
                let declared = path
                    .segments
                    .last()
                    .and_then(|segment| self.fields.get(&segment.name))?;
                fields.iter().find_map(|field| {
                    let value = &field.value;
                    let slot = *declared.get(&field.name.name)?;
                    let found = self.classify(value);
                    self.clash(slot, found).then(|| {
                        self.clash_diag(slot, found, value.span, "this field's declared type")
                    })
                })
            }
            ExprKind::Tuple(items) | ExprKind::List(items) => {
                items.iter().find_map(|item| self.expr(item))
            }
            ExprKind::Block(block) | ExprKind::Unsafe { body: block } => self.block(block),
            ExprKind::Scope { body, .. } => self.block(body),
            ExprKind::Range { start, end, .. } => start
                .as_ref()
                .and_then(|start| self.expr(start))
                .or_else(|| end.as_ref().and_then(|end| self.expr(end))),
            ExprKind::ElseDefault { expr, handler } => {
                self.expr(expr).or_else(|| self.else_handler(handler))
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => self
                .expr(cond)
                .or_else(|| self.block(then))
                .or_else(|| otherwise.as_ref().and_then(|tail| self.expr(tail))),
            ExprKind::Match { scrutinee, arms } => {
                if let Some(diag) = self.expr(scrutinee) {
                    return Some(diag);
                }
                arms.iter().find_map(|arm| {
                    self.scopes.push(Vec::new());
                    self.declare_pat_kind(&arm.pattern.kind);
                    let out = arm
                        .guard
                        .as_ref()
                        .and_then(|guard| self.expr(guard))
                        .or_else(|| self.expr(&arm.body));
                    self.scopes.pop();
                    out
                })
            }
            ExprKind::For {
                pattern,
                iter,
                body,
            } => {
                if let Some(diag) = self.expr(iter) {
                    return Some(diag);
                }
                self.scopes.push(Vec::new());
                self.declare_pat_kind(&pattern.kind);
                let out = self.block(body);
                self.scopes.pop();
                out
            }
            ExprKind::While { cond, body } => self.expr(cond).or_else(|| self.block(body)),
            ExprKind::Loop { body } => self.block(body),
            ExprKind::Return(value) => {
                let value = value.as_ref()?;
                self.expr(value).or_else(|| {
                    if self.wide {
                        self.returned_operand(value)
                    } else {
                        self.returned(value)
                    }
                })
            }
            ExprKind::Break(value) => value.as_ref().and_then(|value| self.expr(value)),
            ExprKind::Closure { params, body, .. } => {
                self.scopes.push(Vec::new());
                for param in params {
                    let ty = param
                        .ty
                        .as_ref()
                        .map_or(ScalarTy::Unknown, |ty| self.ty_of(ty));
                    self.declare(&param.name.name, ty);
                }
                // A `return` in a closure returns from the closure, whose
                // result this walk does not read: the wide walk says nothing
                // about it.
                let outer_ret = self.ret;
                if self.wide {
                    self.ret = ScalarTy::Unknown;
                }
                let out = self.expr(body);
                self.ret = outer_ret;
                self.scopes.pop();
                out
            }
            ExprKind::RegionSugar { cap, body, .. } => cap
                .as_ref()
                .and_then(|cap| self.expr(cap))
                .or_else(|| self.block(body)),
            ExprKind::In { region, body } => self.expr(region).or_else(|| self.block(body)),
            ExprKind::SpawnProc { args, .. } => args.iter().find_map(|arg| self.expr(&arg.expr)),
            ExprKind::Select { arms } => arms.iter().find_map(|arm| self.select_arm(arm)),
            ExprKind::When { operands, body } => operands
                .iter()
                .find_map(|operand| self.expr(operand))
                .or_else(|| self.block(body)),
            ExprKind::Borrow { place, from } => self.expr(place).or_else(|| self.expr(from)),
        }
    }

    /// Every interpolation hole of a string literal, format specs included
    /// (`"{x:>{w}}"` interpolates twice).
    fn str_lit(&mut self, lit: &StrLit) -> Option<Diag> {
        lit.parts.iter().find_map(|part| {
            let StrPart::Interp(interp) = part else {
                return None;
            };
            self.expr(&interp.expr).or_else(|| {
                interp.format.as_ref().and_then(|parts| {
                    parts.iter().find_map(|part| match part {
                        crate::ast::FmtPart::Interp(expr) => self.expr(expr),
                        crate::ast::FmtPart::Text(_) => None,
                    })
                })
            })
        })
    }

    /// A call, and the two byte boundaries one crosses: `List[byte].push(…)`,
    /// and a parameter of a function this module declares. wolf-interp#61 left
    /// both conservative dynamically; here they are static, which is where the
    /// counterparty answers them (measured at pin `982f857`: `f(65)` against
    /// `fn f(b: byte)` is E0401 at the `65`).
    fn call(&mut self, callee: &Expr, args: &[Arg]) -> Option<Diag> {
        if let Some(diag) = self.expr(callee) {
            return Some(diag);
        }
        for arg in args {
            if let Some(diag) = self.expr(&arg.expr) {
                return Some(diag);
            }
        }
        if let Some((receiver, name)) = self.method_of(callee)
            && receiver.is_list()
            && name == "push"
        {
            let slot = receiver.elem();
            if let Some(diag) = args.iter().find_map(|arg| {
                scalar_clash(slot, self.classify(&arg.expr))
                    .then(|| scalar_clash_diag(slot, arg.expr.span, "this `List`'s element type"))
            }) {
                return Some(diag);
            }
        }
        if let ExprKind::Path(path) = &*callee.kind
            && path.is_single()
            && let Some(sig) = self.sigs.get(&path.segments[0].name)
            && sig.params.len() == args.len()
        {
            // A local of the callee's name makes the call a call through a
            // value; the wide walk does not read the module fn's signature
            // there (the byte walk never asked).
            if self.wide && self.lookup_is_local(&path.segments[0].name) {
                return None;
            }
            return sig.params.iter().zip(args).find_map(|(slot, arg)| {
                let found = self.classify(&arg.expr);
                self.clash(*slot, found).then(|| {
                    self.clash_diag(
                        *slot,
                        found,
                        arg.expr.span,
                        "this parameter's declared type",
                    )
                })
            });
        }
        None
    }

    fn else_handler(&mut self, handler: &crate::ast::ElseHandler) -> Option<Diag> {
        match handler {
            crate::ast::ElseHandler::Block(block) => self.block(block),
            crate::ast::ElseHandler::Expr(expr) => self.expr(expr),
            crate::ast::ElseHandler::Handler { pattern, body } => {
                self.scopes.push(Vec::new());
                self.declare_pat_kind(&pattern.kind);
                let out = self.expr(body);
                self.scopes.pop();
                out
            }
        }
    }

    fn select_arm(&mut self, arm: &crate::ast::SelectArm) -> Option<Diag> {
        self.scopes.push(Vec::new());
        let head = match &arm.kind {
            crate::ast::SelectArmKind::Recv { pattern, channel } => {
                let out = self.expr(channel);
                self.declare_pat_kind(&pattern.kind);
                out
            }
            crate::ast::SelectArmKind::Timeout(expr) => self.expr(expr),
        };
        let out = head.or_else(|| self.expr(&arm.body));
        self.scopes.pop();
        out
    }
}

/// `[type.byte]`'s domain, statically: an `int` never reaches a `byte` slot and
/// a `byte` never reaches an `int` one without the `as` that says so.
///
/// E0401 at the offending operand's span, which is the counterparty's — both
/// witnesses measured at pin `982f857`, `typecheck/byte_narrow_fail.lu`
/// `[588,590]` and `typecheck/byte_elem_arith_fail.lu` `[849,850]`. One
/// deterministic pass per function body; the first finding wins, because
/// `[proto.cmp.phase]` compares the first diagnostic and a record carries one.
fn scalar_check(program: &Program) -> Option<Diag> {
    scalar_check_with(program, false)
}

/// wolf-interp#138 (#172): `str` and `bool` join the lattice. wolf-lang#454's program
/// — `let s: str = side` with `side: int`, in a sibling module — ran here
/// (`exit(0)`) where every compiler tier answers E0401 at `side`, and so did
/// the same body in the root module: the declared-scalar pass knew `byte`,
/// `char` and the integers and nothing else, so a `str` or `bool` slot
/// against any other known scalar was never a clash. The wide walk is the
/// same pass with two more types, in every position it already reads — a
/// `let` annotation, an assignment, a return, an argument, a struct field —
/// run LAST in the resolve chain so the byte/char rows keep their first
/// diagnostics. A diagnostic in a sibling file names that file
/// ([`Module::item_files`], `[proto.record.diag]`).
fn scalar_wide_check(program: &Program) -> Option<Diag> {
    scalar_check_with(program, true)
}

fn scalar_check_with(program: &Program, wide: bool) -> Option<Diag> {
    let ty_of = |ty: &Type| -> ScalarTy {
        if wide
            && let TypeKind::Path { path, args } = &*ty.kind
            && args.is_empty()
            && path.is_single()
        {
            match path.segments[0].name.as_str() {
                "str" => return ScalarTy::Str,
                "bool" => return ScalarTy::Bool,
                _ => {}
            }
        }
        scalar_ty_of_type(ty)
    };
    for module in program.modules.values() {
        let mut sigs: BTreeMap<String, ScalarSig> = BTreeMap::new();
        let mut fields: BTreeMap<String, BTreeMap<String, ScalarTy>> = BTreeMap::new();
        for (name, (def, _)) in &module.items {
            match def {
                Def::Fn(decl) => {
                    let params = decl
                        .params
                        .iter()
                        .map(|param| match &param.kind {
                            crate::ast::ParamKind::Named { ty, .. } => ty_of(ty),
                            crate::ast::ParamKind::SelfParam { .. } => ScalarTy::Unknown,
                        })
                        .collect();
                    // A fallible result (`-> str ! {…}`) is a `Fallible`
                    // type, which neither walk names.
                    let ret = decl
                        .ret
                        .as_ref()
                        .filter(|ret| !wide || ret.row.is_none())
                        .map_or(ScalarTy::Unknown, |ret| ty_of(&ret.ty));
                    sigs.insert(name.clone(), ScalarSig { params, ret });
                }
                Def::Struct(def) => {
                    let declared = def
                        .fields
                        .iter()
                        .map(|field| (field.name.name.clone(), ty_of(&field.ty)))
                        .collect();
                    fields.insert(name.clone(), declared);
                }
                _ => {}
            }
        }
        // The fn items by name (for the file a wide diagnostic names), then
        // the methods — [`each_fn`]'s order.
        let named = module
            .items
            .iter()
            .filter_map(|(name, (def, _))| match def {
                Def::Fn(decl) => Some((Some(name), &**decl)),
                _ => None,
            });
        let methods = module
            .methods
            .values()
            .flat_map(|methods| methods.values().flatten().map(|m| (None, &*m.decl)));
        for (name, decl) in named.chain(methods) {
            let mut walk = ScalarWalk {
                scopes: vec![Vec::new()],
                sigs: &sigs,
                fields: &fields,
                ret: decl
                    .ret
                    .as_ref()
                    .filter(|ret| !wide || ret.row.is_none())
                    .map_or(ScalarTy::Unknown, |ret| ty_of(&ret.ty)),
                wide,
                depth: 0,
            };
            for param in &decl.params {
                if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
                    walk.declare(&name.name, ty_of(ty));
                }
            }
            if let Some(body) = &decl.body
                && let Some(diag) = walk.block(body)
            {
                return Some(match name.and_then(|name| module.item_files.get(name)) {
                    Some(file) if wide => diag.in_file(file.clone()),
                    _ => diag,
                });
            }
        }
        for (def, _) in module.items.values() {
            if let Def::Binding(binding) = def {
                let mut walk = ScalarWalk {
                    scopes: vec![Vec::new()],
                    sigs: &sigs,
                    fields: &fields,
                    ret: ScalarTy::Unknown,
                    wide,
                    depth: 0,
                };
                if let Some(diag) = walk.binding(binding) {
                    return Some(diag);
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// The declared type, read at last: the body's tail (wolf-interp#73) and the
// bare row in operator position (wolf-interp#81).
// ---------------------------------------------------------------------------

/// The two soundness rows this machine owed the pairing table, and they are
/// one leniency wearing two hats: an annotation the frontend parsed and no
/// rung ever read.
///
/// #73 is a body whose tail is `()` under a declared `-> str` / `-> !int`;
/// #81 is a `!T` value used bare as an operand. wolf 0.2.9 refuses both
/// before running — E0401 at the tail, E0409 at an arithmetic operator and,
/// at #82, E0401 at a comparison (since ruled E0409 on either side by
/// `[type.row.operand]`, see `RowWalk::binary_operands`) — and lupin 0.1.30
/// ran both to completion, which
/// made a `-> !int` `main` ending in `print(…)` exit 0 by a path the program
/// never wrote and made 56 of an outside corpus's 2,153 verified programs pass here and
/// fail there.
///
/// # Why these are refusals and not `unsupported`
///
/// The README's sema boundary declines to guess at properties the static tier
/// owns, and that posture is unchanged: what moves here is not a type
/// checker. Both rows are decided from **declarations alone** — a signature's
/// return type against the shape of its body's tail slot, an annotation's `!`
/// against the syntactic operand — with no inference, no unification and no
/// literal tier. The walk names only what it can spell, and every shape it
/// cannot spell is left running, exactly as [`main_return_check`] leaves an
/// unresolved return spelling to the dynamic backstop.
///
/// # `[proto.cmp.triage]`: why the compiler's numbers
///
/// The spec document is the defendant first, so both rows were read against
/// it before a code was chosen.
///
/// - **The tail.** `[gram.expr.block]` makes a block's value its optional
///   trailing expression (`block ::= '{' stmt* expr? '}'`), so a block with
///   none is `()`; `[gram.expr.tagident]` then names "the operand of `return`
///   (and a fallible function's tail) against the declared return row" a
///   **checked position**. The clause is not silent and not ambiguous: the
///   tail is checked against the declaration. That makes the implementation
///   the defendant, and the number is not this machine's to invent —
///   `spec/10-types.md` spends E0401 on a type mismatch in five places
///   (`[type.numlit.adopt]`, `[type.numlit.ambig]`, `[type.byte]`,
///   `[type.byte.op]`) and the pinned corpus pins `fail(E0401)` at phase
///   `resolve` on six files. E0401 it is, and it stays out of
///   [`crate::diag::UNPINNED_CODES`] for the same reason
///   [`scalar_clash_diag`]'s does.
/// - **The operand.** `[type.interp.union]` rules that a `!T` renders as its
///   ok payload in an interpolation hole and says so as a carve-out — "this
///   is a reading rule, not a handling rule: `?` and `else` still decide what
///   the program does with the row". A hole is therefore the one place a
///   `!T` is read without being handled, which leaves an operator no reading
///   at all. `[type.str.concat.mix]` fixes the number for the shape "this
///   operator is not defined on these operand types" — "Mixed operands stay
///   **E0409**" — so arithmetic and the bitwise/shift family answer E0409.
///   A comparison answered E0401 at #82, naming what the other operand
///   made of the term (wolf 0.2.9, measured: `` this is `!int`, but the
///   other side of `<=` makes it `{integer}` ``); wolf-lang#296 wrote the rule down
///   as `[type.row.operand]` and ruled ONE code on either side, E0409, so
///   the comparison moved at pin `662b14c` (wolf-interp#85).
fn tail_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let unit_fns = unit_returning(module);
        for decl in each_fn(module) {
            let Some(body) = &decl.body else { continue };
            let Some(ret) = &decl.ret else { continue };
            let Some(want) = declared_scalar_result(ret) else {
                continue;
            };
            let Some(span) = unit_tail(body, &unit_fns) else {
                continue;
            };
            let name = &decl.name.name;
            return Some(Diag::new(
                "E0401",
                span,
                "gram.expr.block",
                format!(
                    "this is `()`, but `{name}` must return `{want}` — a block's value is \
                     its trailing expression (`[gram.expr.block]`: `block ::= '{{' stmt* \
                     expr? '}}'`) and a body's tail is a checked position against the \
                     declared return type (`[gram.expr.tagident]`); end the body with a \
                     value of that type, or `return` one"
                ),
            ));
        }
    }
    None
}

/// `[type.fn.never]` (#212, wolf-lang#572): a fn declared
/// `-> never` never returns. Its body holds no `return` — the first one is
/// E0401 at the `return` — and its tail is not `()`: a tail [`unit_tail`]
/// swears is unit is E0401 at the tail, the compiler's code and spans on its
/// three lanes (`tests/rulings_s213/`). Every other tail is left to run: a
/// call to a `never` fn, `assert(false)` and a `loop` with no `break` are
/// bottom, and a shape this walk cannot spell is not refused on a guess.
/// A call to a `never` fn needs nothing at run time: it does not come back.
fn never_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let unit_fns = unit_returning(module);
        for decl in each_fn(module) {
            let Some(body) = &decl.body else { continue };
            let Some(ret) = &decl.ret else { continue };
            if !declares_never(ret) {
                continue;
            }
            let name = &decl.name.name;
            if let Some(span) = first_return_in_block(body) {
                return Some(never_diag(span, name, "a `return`"));
            }
            if let Some(span) = unit_tail(body, &unit_fns) {
                return Some(never_diag(span, name, "`()`"));
            }
        }
    }
    None
}

/// Whether a signature's result is the bottom type's name, `never`.
fn declares_never(ret: &crate::ast::RetType) -> bool {
    ret.row.is_none()
        && matches!(&*ret.ty.kind, TypeKind::Path { path, args }
            if args.is_empty() && path.is_single() && path.segments[0].name == "never")
}

fn never_diag(span: Span, name: &str, what: &str) -> Diag {
    Diag::new(
        "E0401",
        span,
        "type.fn.never",
        format!(
            "this is {what}, but `{name}` must return `never` — a fn declared `-> never` \
             never returns ([type.fn.never]): its body must not reach its end and holds no \
             `return`. End it in a call to another `never` fn, in `assert(false)`, or in a \
             `loop` with no `break`"
        ),
    )
}

/// The first `return` lexically in `block`, a closure's body not counted.
fn first_return_in_block(block: &Block) -> Option<Span> {
    for stmt in &block.stmts {
        let found = match &stmt.kind {
            StmtKind::Binding(binding) => first_return(&binding.value),
            StmtKind::Assign { place, value, .. } => {
                first_return(place).or_else(|| first_return(value))
            }
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => first_return(expr),
            StmtKind::AssumeNoalias(operands) => operands.iter().find_map(first_return),
            StmtKind::Item(_) => None,
        };
        if found.is_some() {
            return found;
        }
    }
    block.tail.as_deref().and_then(first_return)
}

fn first_return(expr: &Expr) -> Option<Span> {
    match &*expr.kind {
        ExprKind::Return(_) => return Some(expr.span),
        ExprKind::Closure { .. } => return None,
        _ => {}
    }
    let mut found = None;
    crate::rowmatch::each_child_with_blocks(expr, &mut |child| {
        if found.is_none() {
            found = match child {
                crate::rowmatch::Child::Expr(child) => first_return(child),
                crate::rowmatch::Child::Block(block) => first_return_in_block(block),
            };
        }
    });
    found
}

/// The functions of `module` whose value is `()` by declaration — no return
/// type at all, or `-> ()` — plus the ambient writers, which are the only
/// prelude names with a pinned unit result. A module item of the same name
/// shadows the ambient (`eval::builtin::ambient` is consulted last
/// everywhere else too), so the ambients are added only where nothing
/// declared claims the spelling.
fn unit_returning(module: &Module) -> BTreeSet<String> {
    /// The ambient names whose result `[proto.record.stdout]` fixes as `()`.
    /// `assert` is deliberately absent: it is a refusal surface, not a
    /// writer, and no clause spells its value.
    const UNIT_AMBIENTS: &[&str] = &["print", "print_raw", "eprint", "eprint_raw"];
    let mut unit: BTreeSet<String> = BTreeSet::new();
    for (name, (def, _)) in &module.items {
        if let Def::Fn(decl) = def
            && decl.ret.as_ref().is_none_or(|ret| {
                ret.row.is_none()
                    && matches!(&*ret.ty.kind, TypeKind::Tuple(parts) if parts.is_empty())
            })
        {
            unit.insert(name.clone());
        }
    }
    for ambient in UNIT_AMBIENTS {
        if !module.items.contains_key(*ambient) {
            unit.insert((*ambient).to_owned());
        }
    }
    unit
}

/// The scalar or `str` a signature promises, once the error union around it
/// is peeled — `-> !int` promises `int`, `-> str` promises `str`.
///
/// Bare names from [`BUILTIN_SCALAR_TYPES`] only, and never `()`: a struct, an
/// alias, an enum, a generic parameter and a container all resolve somewhere
/// this pass does not walk, and refusing a spelling this machine has not
/// resolved would stop a program from running on a guess.
fn declared_scalar_result(ret: &crate::ast::RetType) -> Option<&str> {
    let mut ty = &ret.ty;
    while let TypeKind::ErrorUnion(inner) | TypeKind::Fallible { ty: inner, .. } = &*ty.kind {
        ty = inner;
    }
    let TypeKind::Path { path, args } = &*ty.kind else {
        return None;
    };
    if !args.is_empty() || !path.is_single() {
        return None;
    }
    let name = path.segments[0].name.as_str();
    BUILTIN_SCALAR_TYPES.contains(&name).then_some(name)
}

/// The span of a block's tail slot when that slot is `()` **by shape**, and
/// `None` for every shape this pass will not swear to.
///
/// The closed set of unit shapes: an empty body; a body whose last statement
/// is a binding or an assignment with no trailing expression; a `while` or
/// `for` (a loop's value is `()`); a call to a function declared to return
/// `()`; and a nested block, recursively. Everything else — a `return`, a
/// `break`, a `loop` (which may diverge), a `match`, an `if`, a bare path, a
/// literal, a `defer`, a nested item — is left alone. A `while true` is
/// excluded by name: an unconditional loop is the shape that diverges, and
/// diverging is not `()`.
fn unit_tail(block: &Block, unit_fns: &BTreeSet<String>) -> Option<Span> {
    match &block.tail {
        Some(tail) => unit_expr(tail, unit_fns),
        None => match block.stmts.last() {
            None => Some(block.span),
            Some(stmt) => match &stmt.kind {
                StmtKind::Binding(_) | StmtKind::Assign { .. } => Some(stmt.span),
                StmtKind::Expr(expr) => unit_expr(expr, unit_fns),
                _ => None,
            },
        },
    }
}

fn unit_expr(expr: &Expr, unit_fns: &BTreeSet<String>) -> Option<Span> {
    match &*expr.kind {
        ExprKind::While { cond, .. } => {
            (!matches!(&*cond.kind, ExprKind::Bool(true))).then_some(expr.span)
        }
        ExprKind::For { .. } => Some(expr.span),
        ExprKind::Loop { .. } if expr.anchor == "gram.expr.if.head" => expr
            .while_header_condition()
            .filter(|cond| !matches!(&*cond.kind, ExprKind::Bool(true)))
            .map(|_| expr.span),
        ExprKind::Block(inner) => unit_tail(inner, unit_fns),
        ExprKind::Group(inner) => unit_expr(inner, unit_fns),
        ExprKind::Call { callee, .. } => match &*callee.kind {
            ExprKind::Path(path) if path.is_single() => unit_fns
                .contains(&path.segments[0].name)
                .then_some(expr.span),
            _ => None,
        },
        _ => None,
    }
}

/// wolf-interp#81: a `!T` value used bare where an operator wants its ok
/// side. See [`tail_check`] for the triage that picked the two codes.
fn row_operand_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let mut fallible: BTreeMap<String, String> = BTreeMap::new();
        let mut generic_sigs: BTreeMap<String, GenericSig> = BTreeMap::new();
        let mut structs: BTreeSet<String> = BTreeSet::new();
        let mut struct_fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, (def, _)) in &module.items {
            match def {
                Def::Fn(decl) => {
                    if let Some(ret) = &decl.ret
                        && let Some(render) = render_row_type(ret)
                    {
                        fallible.insert(name.clone(), render);
                    }
                    if !decl.generics.is_empty() {
                        generic_sigs.insert(name.clone(), generic_sig_of(decl));
                    }
                }
                Def::Struct(def) => {
                    structs.insert(name.clone());
                    struct_fields.insert(
                        name.clone(),
                        def.fields.iter().map(|f| f.name.name.clone()).collect(),
                    );
                }
                _ => {}
            }
        }
        let known = known_type_names(program, module);
        let unit_calls = unit_returning(module);
        // Top-level `fn` items, then impl-block methods with their block's
        // generics — the scope the annotation check reads (#79's method half).
        let methods = module
            .methods
            .values()
            .flat_map(|by_name| by_name.values().flatten())
            .map(|method| (&*method.decl, method.impl_generics.as_slice()));
        let items = module.items.values().filter_map(|(def, _)| match def {
            Def::Fn(decl) => Some((&**decl, [].as_slice())),
            _ => None,
        });
        // `[type.map.key]` in a signature position: `fn f(m: Map[Point,
        // int])` is E0418 at `Point`, the same words as the constructor's
        // (wolf-interp#91). The counterparty reports the FIRST spelling in
        // the file, signature or constructor, so the signatures are read
        // before any body is walked and the earliest refusal wins below.
        let signature_key: Option<Diag> = items
            .clone()
            .chain(methods.clone())
            .flat_map(|(decl, impl_generics)| {
                let mut generics: BTreeSet<String> = impl_generics.iter().cloned().collect();
                generics.extend(decl.generics.iter().map(|g| g.name.name.clone()));
                let mut scope = known.clone();
                scope.extend(generics.iter().cloned());
                decl.params
                    .iter()
                    .filter_map(|param| match &param.kind {
                        crate::ast::ParamKind::Named { ty, .. } => Some(ty),
                        crate::ast::ParamKind::SelfParam { .. } => None,
                    })
                    .chain(decl.ret.as_ref().map(|ret| &ret.ty))
                    .filter(|ty| unresolved_type_name(ty, &scope).is_none())
                    .filter_map(|ty| {
                        map_key_refusal(ty, &generics).or_else(|| range_type_refusal(ty, &generics))
                    })
                    .collect::<Vec<_>>()
            })
            .min_by_key(|diag| diag.span.start);
        let earliest = |diag: Diag, signature_key: &Option<Diag>| match signature_key {
            Some(sig) if diag.code == "E0418" && sig.span.start < diag.span.start => sig.clone(),
            _ => diag,
        };
        for (decl, impl_generics) in items.chain(methods) {
            let mut generics: BTreeSet<String> = impl_generics.iter().cloned().collect();
            generics.extend(decl.generics.iter().map(|g| g.name.name.clone()));
            let mut types = known.clone();
            types.extend(generics.iter().cloned());
            let bounds: BTreeMap<String, Vec<String>> = decl
                .generics
                .iter()
                .map(|g| {
                    let list = match &g.bound {
                        Some(crate::ast::Bound::Paths(paths)) => {
                            expand_bound(paths, &module.trait_aliases, program)
                        }
                        _ => Vec::new(),
                    };
                    (g.name.name.clone(), list)
                })
                .collect();
            let mut walk = RowWalk {
                scopes: vec![Vec::new()],
                fallible: &fallible,
                unit_calls: &unit_calls,
                module,
                generic_sigs: &generic_sigs,
                structs: &structs,
                types: &types,
                generics: &generics,
                bounds: &bounds,
                traits: &module.trait_members,
                trait_impls: &module.trait_impls,
                uses: &module.uses,
                struct_fields: &struct_fields,
                program,
            };
            for param in &decl.params {
                if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
                    let row = render_row_type_of(ty);
                    // A parameter typed as a bare generic name carries that
                    // name as its nominal: `[type.trait.op]` reads the
                    // bound off it (a rigid `T` is never a struct, so the
                    // struct-only readers stay unaffected).
                    let nominal = nominal_of_type(ty, &structs)
                        .or_else(|| generic_name_of(ty).filter(|g| generics.contains(g)));
                    walk.declare_typed(&name.name, row, nominal);
                    walk.set_call_result(&name.name, function_type_bad_result(ty));
                }
            }
            if let Some(body) = &decl.body
                && let Some(diag) = walk.block(body)
            {
                return Some(earliest(diag, &signature_key));
            }
        }
        if let Some(diag) = signature_key {
            return Some(diag);
        }
        for (def, _) in module.items.values() {
            if let Def::Binding(binding) = def {
                let no_generics = BTreeSet::new();
                let no_bounds = BTreeMap::new();
                let mut walk = RowWalk {
                    scopes: vec![Vec::new()],
                    fallible: &fallible,
                    unit_calls: &unit_calls,
                    module,
                    generic_sigs: &generic_sigs,
                    structs: &structs,
                    types: &known,
                    generics: &no_generics,
                    bounds: &no_bounds,
                    traits: &module.trait_members,
                    trait_impls: &module.trait_impls,
                    uses: &module.uses,
                    struct_fields: &struct_fields,
                    program,
                };
                if let Some(diag) = walk.expr(&binding.value) {
                    return Some(diag);
                }
            }
        }
    }
    None
}

/// `fn f[T: Area, U](a: T, b: T, n: int)` → generics `["T", "U"]`, params
/// `[Some("T"), Some("T"), None]`: a parameter counts only when its type is
/// exactly a bare generic name, so `List[T]` and `*T` leave the slot `None`.
fn generic_sig_of(decl: &FnDecl) -> GenericSig {
    let generics: Vec<String> = decl.generics.iter().map(|g| g.name.name.clone()).collect();
    let params = decl
        .params
        .iter()
        .map(|param| match &param.kind {
            crate::ast::ParamKind::Named { ty, .. } => match &*ty.kind {
                TypeKind::Path { path, args }
                    if path.is_single()
                        && args.is_empty()
                        && generics.contains(&path.segments[0].name) =>
                {
                    Some(path.segments[0].name.clone())
                }
                _ => None,
            },
            crate::ast::ParamKind::SelfParam { .. } => None,
        })
        .collect();
    GenericSig { generics, params }
}

/// The struct a type annotation names, when it is exactly one this module
/// declares — `Rect`, and nothing applied, prefixed or qualified — or the
/// built-in `str`.
fn nominal_of_type(ty: &Type, structs: &BTreeSet<String>) -> Option<String> {
    match &*ty.kind {
        TypeKind::Path { path, args }
            if path.is_single()
                && args.is_empty()
                && (path.segments[0].name == "str" || structs.contains(&path.segments[0].name)) =>
        {
            Some(path.segments[0].name.clone())
        }
        // `Map[K, V]` names the prelude `Map` whatever its arguments: what
        // `[mem.map.absent]`'s E0417 asks of a binding is only that it IS a
        // map (wolf-interp#91).
        TypeKind::Path { path, args }
            if path.is_single() && !args.is_empty() && path.segments[0].name == "Map" =>
        {
            Some("Map".to_owned())
        }
        _ => None,
    }
}

/// `[type.map.key]` (wolf-lang#324): `Map[K, V]` admits `str`, `int`, `char` and
/// `bool` keys — the four whose equality the language itself defines — and
/// every other key type is **E0418 where the key is spelled**, in
/// `Map[K, V]()` and in a signature position alike, with the same words. A
/// rigid `K` (a generic parameter in scope) elaborates unchecked, the golden
/// rule; each instantiation is checked where it spells its key. Walks the
/// type recursively, so `List[Map[Point, int]]` is refused at `Point`.
fn map_key_refusal(ty: &Type, generics: &BTreeSet<String>) -> Option<Diag> {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            if path.is_single()
                && path.segments[0].name == "Map"
                && let Some(TypeArg::Type(key)) = args.first()
            {
                let (name, span) = match &*key.kind {
                    TypeKind::Path { path, args } if path.is_single() && args.is_empty() => {
                        (path.segments[0].name.as_str(), path.segments[0].span)
                    }
                    _ => ("this type", key.span),
                };
                if let Some(diag) = map_key_diag(name, span, generics) {
                    return Some(diag);
                }
            }
            args.iter().find_map(|arg| match arg {
                TypeArg::Type(inner) => map_key_refusal(inner, generics),
                TypeArg::Expr(_) => None,
            })
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Fallible { ty: inner, .. }
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => map_key_refusal(inner, generics),
        TypeKind::Tuple(parts) => parts
            .iter()
            .find_map(|part| map_key_refusal(part, generics)),
        TypeKind::Fn { params, ret } => params
            .iter()
            .find_map(|param| map_key_refusal(param, generics))
            .or_else(|| {
                ret.as_ref()
                    .and_then(|ret| map_key_refusal(&ret.ty, generics))
            }),
        TypeKind::Dyn(_) | TypeKind::TypeOfTypes | TypeKind::Region => None,
    }
}

/// `[type.range.name]` (wolf-lang#357): `range[int]` and `range[char]` are the whole
/// family. `range` with no argument is E0405 — the element type is not
/// inferable from the name alone — and `range[T]` for any other `T` is
/// E0401 at the argument, the family being closed at the two types `..`
/// iterates. Signature positions, the width `map_key_refusal` reads; a
/// `range[…]` nested in another type application is found the same way.
///
/// A RIGID generic parameter is admitted, exactly as `[type.map.key]`'s rigid
/// `K` is (`map_key_diag`): inside a generic body the element is not spelled
/// yet, and each instantiation is checked where it spells one. wolf-lang#409's
/// `[type.comb.set]` makes this reachable — `collect[T](r: range[T])` is one
/// generic function because wolf has no overloading (wolf-lang `33ec635e`) —
/// and without it every home module carrying `collect` was E0401 at its own
/// signature (#120; `corpus/methods/home_range_str_map.lu`).
fn range_type_refusal(ty: &Type, generics: &BTreeSet<String>) -> Option<Diag> {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            if path.is_single() && path.segments[0].name == "range" {
                let head = path.segments[0].span;
                match args.as_slice() {
                    [] => {
                        return Some(Diag::new(
                            "E0405",
                            head,
                            "type.range.name",
                            "`range` names a family, not a type: the element type is not \
                             inferable from the name alone — spell `range[int]` or \
                             `range[char]` (`[type.range.name]`)"
                                .to_owned(),
                        ));
                    }
                    [TypeArg::Type(elem)] => {
                        let admitted = matches!(&*elem.kind,
                            TypeKind::Path { path, args } if path.is_single() && args.is_empty()
                                && (matches!(path.segments[0].name.as_str(), "int" | "char")
                                    || generics.contains(&path.segments[0].name)));
                        if !admitted {
                            return Some(Diag::new(
                                "E0401",
                                elem.span,
                                "type.range.name",
                                "the range family is closed at `range[int]` and `range[char]` — \
                                 the two element types `..` steps by one (`[mem.iter.range]`) — \
                                 and this is neither (`[type.range.name]`)"
                                    .to_owned(),
                            ));
                        }
                    }
                    [first, ..] => {
                        let span = match first {
                            TypeArg::Type(t) => t.span,
                            TypeArg::Expr(e) => e.span,
                        };
                        return Some(Diag::new(
                            "E0401",
                            span,
                            "type.range.name",
                            "`range` takes exactly one element type, `int` or `char` \
                             (`[type.range.name]`)"
                                .to_owned(),
                        ));
                    }
                }
            }
            args.iter().find_map(|arg| match arg {
                TypeArg::Type(inner) => range_type_refusal(inner, generics),
                TypeArg::Expr(_) => None,
            })
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Fallible { ty: inner, .. }
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => range_type_refusal(inner, generics),
        TypeKind::Tuple(parts) => parts
            .iter()
            .find_map(|part| range_type_refusal(part, generics)),
        TypeKind::Fn { params, ret } => params
            .iter()
            .find_map(|param| range_type_refusal(param, generics))
            .or_else(|| {
                ret.as_ref()
                    .and_then(|ret| range_type_refusal(&ret.ty, generics))
            }),
        TypeKind::Dyn(_) | TypeKind::TypeOfTypes | TypeKind::Region => None,
    }
}

/// The four admitted `Map` key types, by spelling (`[type.map.key]`).
const MAP_KEY_TYPES: [&str; 4] = ["str", "int", "char", "bool"];

/// E0418 at a spelled `Map` key that is not one of the four and not a rigid
/// generic parameter — the counterparty's span is the key type alone
/// (measured at pin c9237c1: `Point` in `Map[Point, bool]`, both positions).
fn map_key_diag(name: &str, span: Span, generics: &BTreeSet<String>) -> Option<Diag> {
    if MAP_KEY_TYPES.contains(&name) || generics.contains(name) {
        return None;
    }
    let spelled = if name == "this type" {
        name.to_owned()
    } else {
        format!("`{name}`")
    };
    Some(Diag::new(
        "E0418",
        span,
        "type.map.key",
        format!(
            "{spelled} cannot be a `Map` key — a `Map` key is `str`, `int`, `char` or `bool` \
             ([type.map.key]): the four whose equality the language itself defines; a struct \
             key waits on derived equality, and a float or a container has no key equality at \
             all. Key the map by one of the four — an `int` id, a `str` name — or build a `str` \
             from the value's fields"
        ),
    ))
}

/// The bare name a type spells, when it is one (`T`, never `List[T]`).
fn generic_name_of(ty: &Type) -> Option<String> {
    match &*ty.kind {
        TypeKind::Path { path, args } if path.is_single() && args.is_empty() => {
            Some(path.segments[0].name.clone())
        }
        _ => None,
    }
}

/// `1st`, `2nd`, `3rd`, `4th`, … `11th`, `12th`, `13th`, `21st`.
fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (1, 11) | (2, 12) | (3, 13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// How a `!T` spells itself in a diagnostic. `-> !int` renders `!int`; the
/// postfix row renders `int ! {none}`, the tags as the program wrote them.
fn render_row_type(ret: &crate::ast::RetType) -> Option<String> {
    if let Some(row) = &ret.row {
        return Some(format!(
            "{} ! {{{}}}",
            render_ok_type(&ret.ty),
            render_row_tags(row)
        ));
    }
    render_row_type_of(&ret.ty)
}

fn render_row_type_of(ty: &Type) -> Option<String> {
    match &*ty.kind {
        TypeKind::ErrorUnion(inner) => Some(format!("!{}", render_ok_type(inner))),
        TypeKind::Fallible { ty, row } => Some(format!(
            "{} ! {{{}}}",
            render_ok_type(ty),
            render_row_tags(row)
        )),
        _ => None,
    }
}

fn render_ok_type(ty: &Type) -> String {
    match &*ty.kind {
        TypeKind::Path { path, args } if path.is_single() && args.is_empty() => {
            path.segments[0].name.clone()
        }
        TypeKind::Tuple(parts) if parts.is_empty() => "()".to_owned(),
        _ => "…".to_owned(),
    }
}

fn render_row_tags(row: &crate::ast::ErrorRow) -> String {
    let mut parts: Vec<String> = row
        .entries
        .iter()
        .map(|entry| {
            entry
                .path
                .segments
                .iter()
                .map(|segment| segment.name.clone())
                .collect::<Vec<_>>()
                .join(".")
        })
        .collect();
    if row.open {
        parts.push("..".to_owned());
    }
    parts.join(", ")
}

/// A top-level `fn`'s generic parameters, and which of its parameters are
/// typed as a bare one: `fn sum_areas[T: Area](a: T, b: T)` records
/// `generics = ["T"]`, `params = [Some("T"), Some("T")]`.
struct GenericSig {
    generics: Vec<String>,
    params: Vec<Option<String>>,
}

/// The prelude containers whose bracket arguments are types
/// (`[gram.amb.brackets]`: `e[…]` is one postfix form, and on these it is
/// generic application — wolf-interp#89).
const PRELUDE_CONTAINERS: &[&str] = &["List", "Map", "Option", "Set"];

/// One scope entry of the declarations-read-back walk: the name, the `!T`
/// it was declared with (when it was declared with one), and the struct it
/// was declared as (when a literal, an annotation or a parameter said so).
type Local = (String, Option<String>, Option<String>, Option<String>);

/// The lexical environment of the declarations-read-back walk, a stack of
/// [`Local`] scopes.
struct RowWalk<'a> {
    scopes: Vec<Vec<Local>>,
    fallible: &'a BTreeMap<String, String>,
    unit_calls: &'a BTreeSet<String>,
    module: &'a Module,
    /// wolf-interp#84: the generic signatures of this module's `fn` items.
    generic_sigs: &'a BTreeMap<String, GenericSig>,
    /// The structs this module declares — the only nominal types this walk
    /// will name an argument as.
    structs: &'a BTreeSet<String>,
    /// wolf-interp#89: every name a type position may resolve to at this
    /// declaration — [`known_type_names`] plus the generics in scope.
    types: &'a BTreeSet<String>,
    /// The generic parameters in scope at this declaration alone — a rigid
    /// `K` is a legal `Map` key (`[type.map.key]`'s golden rule) where a
    /// struct name is not, and `types` cannot tell the two apart.
    generics: &'a BTreeSet<String>,
    /// `[type.trait.op]`'s inputs (wolf-lang#328; wolf-interp#92): each
    /// generic parameter's bound, alias-expanded to trait names; the
    /// module's trait members by trait; which traits each subject
    /// implements; and the names `use` binds in the module (a trait reached
    /// by a bare `use` counts as in scope by name).
    bounds: &'a BTreeMap<String, Vec<String>>,
    traits: &'a BTreeMap<String, BTreeMap<String, Box<FnDecl>>>,
    trait_impls: &'a BTreeMap<String, Vec<String>>,
    uses: &'a [String],
    /// wolf-interp#94: the declared fields of each struct this module
    /// declares, in declaration order — what a literal is checked against.
    struct_fields: &'a BTreeMap<String, Vec<String>>,
    /// #276 (wolf-interp#275): the whole program, so a literal of an
    /// IMPORTED struct (`net.Addr { … }`) is checked against the fields its
    /// own module declares.
    program: &'a Program,
}

/// The operator table of `[type.trait.op]`: the trait and the method an
/// operator dispatches through, and the shape the method must have —
/// `(other: Self)` or none, and the result: `Self`, `bool` or the `Ordering`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpResult {
    SelfTy,
    Bool,
    Ordering,
}

fn operator_trait(op: BinOp) -> Option<(&'static str, &'static str, &'static str, OpResult)> {
    Some(match op {
        BinOp::Add => ("+", "Add", "add", OpResult::SelfTy),
        BinOp::Sub => ("-", "Sub", "sub", OpResult::SelfTy),
        BinOp::Mul => ("*", "Mul", "mul", OpResult::SelfTy),
        BinOp::Div => ("/", "Div", "div", OpResult::SelfTy),
        BinOp::Rem => ("%", "Rem", "rem", OpResult::SelfTy),
        BinOp::Eq => ("==", "Eq", "eq", OpResult::Bool),
        BinOp::Ne => ("!=", "Eq", "eq", OpResult::Bool),
        BinOp::Lt => ("<", "Ord", "cmp", OpResult::Ordering),
        BinOp::Le => ("<=", "Ord", "cmp", OpResult::Ordering),
        BinOp::Gt => (">", "Ord", "cmp", OpResult::Ordering),
        BinOp::Ge => (">=", "Ord", "cmp", OpResult::Ordering),
        BinOp::Cmp => ("<=>", "Ord", "cmp", OpResult::Ordering),
        _ => return None,
    })
}

/// Is `decl` the shape the table gives the operator's method — `fn
/// add(self, other: Self) -> Self`, `fn neg(self) -> Self`, `fn eq(self,
/// other: Self) -> bool`, `fn cmp(self, other: Self) -> Ordering`?
/// Homogeneous this edition: the receiver, the other operand and (for the
/// arithmetic family) the result are all `Self`.
fn operator_shape(decl: &FnDecl, unary: bool, result: OpResult) -> bool {
    let self_ty = |ty: &Type| {
        matches!(&*ty.kind, TypeKind::Path { path, args }
            if args.is_empty() && path.is_single() && path.segments[0].name == "Self")
    };
    let named = |ty: &Type, name: &str| {
        matches!(&*ty.kind, TypeKind::Path { path, args }
            if args.is_empty() && path.is_single() && path.segments[0].name == name)
    };
    let mut params = decl.params.iter();
    if !matches!(
        params.next().map(|p| &p.kind),
        Some(crate::ast::ParamKind::SelfParam { .. })
    ) {
        return false;
    }
    if !unary {
        match params.next().map(|p| &p.kind) {
            Some(crate::ast::ParamKind::Named { ty, .. }) if self_ty(ty) => {}
            _ => return false,
        }
    }
    if params.next().is_some() {
        return false;
    }
    let Some(ret) = &decl.ret else {
        return false;
    };
    if ret.row.is_some() {
        return false;
    }
    match result {
        OpResult::SelfTy => self_ty(&ret.ty),
        OpResult::Bool => named(&ret.ty, "bool"),
        OpResult::Ordering => named(&ret.ty, "Ordering"),
    }
}

/// A generic parameter's bound, expanded through alias bounds
/// (`[type.trait.op.alias]`: a bound naming `Num` means every trait in its
/// list, an alias may name an alias; a cycle is cut, not chased).
///
/// A QUALIFIED bound (`tiny.Num`) expands through the alias table of the
/// module its head names, not the declaring module's (wolf-interp#102): wolf
/// binds whole modules and has no item imports, so `ops.Num` is the only
/// spelling a caller of a library alias has, and an alias that expanded only
/// when re-declared in the caller's own module is one no library could
/// publish. The names an alias lists are read in the alias's own module.
fn expand_bound(
    paths: &[crate::ast::Path],
    aliases: &BTreeMap<String, Vec<String>>,
    program: &Program,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut queue: Vec<(String, &BTreeMap<String, Vec<String>>)> = paths
        .iter()
        .filter_map(|path| {
            let last = path.segments.last()?.name.clone();
            let table = match path.segments.as_slice() {
                [head, _, ..] => program
                    .modules
                    .get(&head.name)
                    .map_or(aliases, |module| &module.trait_aliases),
                _ => aliases,
            };
            Some((last, table))
        })
        .collect();
    while let Some((name, table)) = queue.pop() {
        if out.contains(&name) {
            continue;
        }
        if let Some(list) = table.get(&name) {
            queue.extend(list.iter().map(|entry| (entry.clone(), table)));
        }
        out.push(name);
    }
    out
}

/// Only the two selected logical-refusal families, read from a signature.
/// Other results, aliases and inferred function values remain unknown.
fn declared_call_bad_result(ret: Option<&crate::ast::RetType>) -> Option<String> {
    if ret.is_none_or(|ret| {
        ret.row.is_none() && matches!(&*ret.ty.kind, TypeKind::Tuple(parts) if parts.is_empty())
    }) {
        Some("()".to_owned())
    } else {
        ret.and_then(render_row_type)
    }
}

fn function_type_bad_result(ty: &Type) -> Option<String> {
    match &*ty.kind {
        TypeKind::Fn { ret, .. } => declared_call_bad_result(ret.as_ref()),
        _ => None,
    }
}

impl RowWalk<'_> {
    fn declare(&mut self, name: &str, row: Option<String>) {
        self.declare_typed(name, row, None);
    }

    fn declare_typed(&mut self, name: &str, row: Option<String>, nominal: Option<String>) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.push((name.to_owned(), row, nominal, None));
        }
    }

    fn set_call_result(&mut self, name: &str, result: Option<String>) {
        if let Some(local) = self
            .scopes
            .last_mut()
            .and_then(|scope| scope.iter_mut().rev().find(|local| local.0 == name))
        {
            local.3 = result;
        }
    }

    fn call_result(&self, name: &str) -> Option<&str> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.iter().rev())
            .find(|local| local.0 == name)
            .and_then(|local| local.3.as_deref())
    }

    fn lookup(&self, name: &str) -> Option<&str> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.iter().rev())
            .find(|(bound, _, _, _)| bound == name)
            .and_then(|(_, row, _, _)| row.as_deref())
    }

    fn nominal_of(&self, name: &str) -> Option<&str> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.iter().rev())
            .find(|(bound, _, _, _)| bound == name)
            .and_then(|(_, _, nominal, _)| nominal.as_deref())
    }

    /// The struct an argument *is*, spelled, or `None` for everything this
    /// walk will not swear to: a struct literal of a struct this module
    /// declares, a string literal (`str`), a name bound to either (by
    /// literal, by annotation, or as a parameter), and parentheses around
    /// any of those. A call's result, a field, an enum, a value from another
    /// module: none of these is named here.
    fn nominal_of_expr(&self, expr: &Expr) -> Option<String> {
        match &*expr.kind {
            ExprKind::StructLit { path, .. }
                if path.is_single() && self.structs.contains(&path.segments[0].name) =>
            {
                Some(path.segments[0].name.clone())
            }
            // A string literal is a `str`, interpolated or not
            // (`[mem.str.imm]`'s witness binds `var s = "00000000"`).
            ExprKind::Str(_) => Some("str".to_owned()),
            ExprKind::Path(path) if path.is_single() => self
                .nominal_of(&path.segments[0].name)
                .map(ToOwned::to_owned),
            ExprKind::Group(inner) => self.nominal_of_expr(inner),
            // `Map[K, V]()` constructs a map (`[type.map.key]`'s surface);
            // the binding it lands in is a `Map` for E0417's purposes.
            ExprKind::Call { callee, .. } => match &*callee.kind {
                ExprKind::BracketApply { base, .. } => match &*base.kind {
                    ExprKind::Path(path)
                        if path.is_single()
                            && path.segments[0].name == "Map"
                            && !self.shadows("Map") =>
                    {
                        Some("Map".to_owned())
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// wolf-interp#94: a struct literal names every field
    /// (`[type.struct.literal]`'s shape — "every field is written explicitly,
    /// wolf has no defaults yet"). `Row { kind: "drink" }` for a two-field
    /// `Row` ran here and printed, with a `cents` that was never written;
    /// the compiler is E0408 over the whole literal (measured at pin
    /// c9237c1: `this Row literal is missing the field cents`). Decided for
    /// structs this module declares, by name; a literal of an imported or
    /// shadowed name is left to the dynamic tier.
    ///
    /// #276 (wolf-interp#275, wolf-std#81): and for a struct a `use`d
    /// module declares, by its qualified name — `net.Addr { versio: 4, … }`
    /// is E0408 over the literal for the `version` it leaves out, the
    /// compiler's first diagnostic there (wolf 0.2.34: E0408 over the
    /// literal, then E0403 at the misspelling). The declared fields are read
    /// off that module's own definition.
    fn struct_literal(
        &self,
        path: &crate::ast::Path,
        fields: &[crate::ast::FieldInit],
        span: Span,
    ) -> Option<Diag> {
        let imported: Vec<String>;
        let (name, declared): (String, &Vec<String>) = match &path.segments[..] {
            [only] => {
                if self.shadows(&only.name) {
                    return None;
                }
                (only.name.clone(), self.struct_fields.get(&only.name)?)
            }
            [module, item] => {
                if self.shadows(&module.name) || !self.uses.contains(&module.name) {
                    return None;
                }
                let Some((Def::Struct(def), _)) = self
                    .program
                    .modules
                    .get(&module.name)?
                    .items
                    .get(&item.name)
                else {
                    return None;
                };
                imported = def.fields.iter().map(|f| f.name.name.clone()).collect();
                (format!("{}.{}", module.name, item.name), &imported)
            }
            _ => return None,
        };
        let name = &name;
        let missing: Vec<&str> = declared
            .iter()
            .filter(|field| !fields.iter().any(|init| init.name.name == **field))
            .map(String::as_str)
            .collect();
        if missing.is_empty() {
            return None;
        }
        let listed = missing
            .iter()
            .map(|field| format!("`{field}`"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(Diag::new(
            "E0408",
            span,
            "type.struct.literal",
            format!(
                "this `{name}` literal is missing the field{} {listed} — every field is \
                 written explicitly; wolf has no defaults yet",
                if missing.len() == 1 { "" } else { "s" }
            ),
        ))
    }

    /// wolf-interp#98 (an outside witness): `[mem.tier0]`'s cast-a-binding rule
    /// — **a temporary has no home, bind it first**. The `dyn` pair's data
    /// half points AT the operand, so the operand of `as dyn T` must be a
    /// place: a binding, a field, an index. `Dot { x: 3 } as dyn Draw` is
    /// E0810 over the whole cast (measured at pin c9237c1); `let home = Dot
    /// { x: 3 }` then `home as dyn Draw` is the spelling.
    fn dyn_cast(&self, inner: &Expr, ty: &Type, span: Span) -> Option<Diag> {
        if !matches!(&*ty.kind, TypeKind::Dyn(_)) {
            return None;
        }
        let mut operand = inner;
        while let ExprKind::Group(within) = &*operand.kind {
            operand = within;
        }
        if matches!(
            &*operand.kind,
            ExprKind::Path(_)
                | ExprKind::BracketApply { .. }
                | ExprKind::Member { .. }
                | ExprKind::ModedReceiver { .. }
        ) {
            return None;
        }
        Some(Diag::new(
            "E0810",
            span,
            "mem.tier0",
            "a temporary has no home — bind it first: the `dyn` pair's data half points AT the \
             operand, so the operand must be a place (a binding, a field, or an index); write \
             `let home = …` and cast the binding, `home as dyn Trait`"
                .to_owned(),
        ))
    }

    /// The golden rule's call shape (`[generics.golden.def-site]`,
    /// `corpus/traits/golden_missing_bound.lu`): `Show.show(v)` with `v: T`
    /// and no bound naming `Show` is E0501 at the argument — the same
    /// question `operator_dispatch` asks of `a + b`, one syntactic form
    /// over, and the compiler's span (pin c9237c1: `v`, [371,372]). Only a
    /// trait this module declares or a `use` binds is a trait-qualified
    /// head here; a local shadowing the name is a method call on a value.
    fn qualified_call_bound(&self, callee: &Expr, args: &[crate::ast::Arg]) -> Option<Diag> {
        let ExprKind::Path(path) = &*callee.kind else {
            return None;
        };
        if path.segments.len() != 2 {
            return None;
        }
        let trait_name = path.segments[0].name.as_str();
        if self.shadows(trait_name)
            || !(self.traits.contains_key(trait_name) || self.uses.iter().any(|u| u == trait_name))
        {
            return None;
        }
        let first = args.first()?;
        let nominal = self.nominal_of_expr(&first.expr)?;
        let bound = self.bounds.get(&nominal)?;
        if bound.iter().any(|t| t == trait_name) {
            return None;
        }
        Some(Diag::new(
            "E0501",
            first.expr.span,
            "generics.golden.def-site",
            format!(
                "the bounds on `{nominal}` do not provide `{trait_name}` (needed to call \
                 `{trait_name}.{}`) — `{nominal}` could be any type here; add `{nominal}: \
                 {trait_name}` to the bound",
                path.segments[1].name
            ),
        ))
    }

    /// `[type.trait.op]` (wolf-lang#328, #5; wolf-interp#92), the static
    /// half: an operator whose LEFT operand this walk can name as a struct
    /// or a type parameter dispatches through the table's trait, and the
    /// three refusals are decided from declarations. On a type parameter
    /// the bound must name the trait (alias-expanded) — **E0501** at the
    /// operand, "the bounds on `T` say nothing about `+`". On a struct:
    /// nothing named `Add` in scope (an item, or a name a `use` binds) is
    /// **E0301**; the trait in scope and no `impl Add for Money` is
    /// **E0502**; the trait's method not `fn add(self, other: Self) -> Self`
    /// is **E0514**. Every span is the left operand's (measured at pin
    /// c9237c1 on the four wolf-lang#328 refusals). Never two primitives: a `str`
    /// or an operand this walk cannot name stays on the builtin path.
    fn operator_dispatch(&self, op: BinOp, lhs: &Expr) -> Option<Diag> {
        let (spelling, trait_name, method, result) = operator_trait(op)?;
        let nominal = self.nominal_of_expr(lhs)?;
        self.operator_refusal(
            &nominal, spelling, trait_name, method, false, result, lhs.span,
        )
    }

    /// Prefix `-` is `Neg.neg` (`[type.trait.op]`), the unary row of the
    /// same table.
    fn operator_neg(&self, operand: &Expr) -> Option<Diag> {
        let nominal = self.nominal_of_expr(operand)?;
        self.operator_refusal(
            &nominal,
            "-",
            "Neg",
            "neg",
            true,
            OpResult::SelfTy,
            operand.span,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn operator_refusal(
        &self,
        nominal: &str,
        spelling: &str,
        trait_name: &str,
        method: &str,
        unary: bool,
        result: OpResult,
        span: Span,
    ) -> Option<Diag> {
        if let Some(bound) = self.bounds.get(nominal) {
            // A type parameter: the bound decides.
            if bound.iter().any(|t| t == trait_name) {
                return None;
            }
            return Some(Diag::new(
                "E0501",
                span,
                "type.trait.op",
                format!(
                    "the bounds on `{nominal}` say nothing about `{spelling}` — `{nominal}` \
                     could be any type here; add `{nominal}: {trait_name}` to the bound: \
                     `{spelling}` on a type parameter dispatches through `{trait_name}.{method}` \
                     ([type.trait.op])"
                ),
            ));
        }
        if !self.structs.contains(nominal) {
            return None;
        }
        let Some(members) = self.traits.get(trait_name) else {
            if self.uses.iter().any(|u| u == trait_name) {
                // Bound by a `use`: in scope by name, declared elsewhere —
                // its shape and impls are not this module's to read.
                return None;
            }
            return Some(Diag::new(
                "E0301",
                span,
                "type.trait.op",
                format!(
                    "`{spelling}` on `{nominal}` needs the trait `{trait_name}`, and nothing \
                     named `{trait_name}` is in scope — this is `{nominal}`, not a primitive: \
                     an operator on a user type dispatches through its trait \
                     ([type.trait.op]): `{spelling}` is `{trait_name}.{method}`. Bring \
                     `{trait_name}` into scope (std.ops and std.cmp declare the operator \
                     traits) and write `impl {trait_name} for {nominal}`"
                ),
            ));
        };
        let implemented = self
            .trait_impls
            .get(nominal)
            .is_some_and(|traits| traits.iter().any(|t| t == trait_name));
        if !implemented {
            return Some(Diag::new(
                "E0502",
                span,
                "type.trait.op",
                format!(
                    "`{nominal}` does not implement `{trait_name}`, so `{spelling}` cannot \
                     take it — an operator on a user type dispatches through its trait \
                     ([type.trait.op]): write `impl {trait_name} for {nominal}` and \
                     `{spelling}` runs it"
                ),
            ));
        }
        if let Some(decl) = members.get(method)
            && !operator_shape(decl, unary, result)
        {
            let shape = match (unary, result) {
                (true, _) => format!("fn {method}(self) -> Self"),
                (false, OpResult::SelfTy) => format!("fn {method}(self, other: Self) -> Self"),
                (false, OpResult::Bool) => format!("fn {method}(self, other: Self) -> bool"),
                (false, OpResult::Ordering) => {
                    format!("fn {method}(self, other: Self) -> Ordering")
                }
            };
            return Some(Diag::new(
                "E0514",
                span,
                "type.trait.op",
                format!(
                    "`{trait_name}.{method}` is not `{shape}`, so `{spelling}` cannot dispatch \
                     through it — the operator traits are homogeneous this edition \
                     ([type.trait.op]): the receiver, the other operand and the result are \
                     `Self`"
                ),
            ));
        }
        None
    }

    /// `[mem.map.absent]` (wolf-lang#324; wolf-interp#91): `m[k] op= v` is
    /// E0417 — `m[k]` is `V ! {none}`, the entry may not exist, and a
    /// compound assignment has nothing to read-modify-write. E0416's
    /// sibling, decided the same way: from the declaration that made `m` a
    /// `Map` (a `Map[K, V]()` initializer, an annotation, a parameter). The
    /// counterparty's span is the whole indexed place (measured at pin
    /// c9237c1: `totals["drink"]`). A map this walk cannot name stays on
    /// the dynamic path, which refuses it in the same voice.
    fn map_compound(&self, place: &Expr, op: crate::ast::AssignOp) -> Option<Diag> {
        if matches!(op, crate::ast::AssignOp::Assign) {
            return None;
        }
        let ExprKind::BracketApply { base, .. } = &*place.kind else {
            return None;
        };
        let ExprKind::Path(path) = &*base.kind else {
            return None;
        };
        if !path.is_single() || self.nominal_of(&path.segments[0].name) != Some("Map") {
            return None;
        }
        let name = &path.segments[0].name;
        Some(Diag::new(
            "E0417",
            place.span,
            "mem.map.absent",
            format!(
                "cannot update `{name}[…]` in place: the key may be absent — `m[k]` is `V ! \
                 {{none}}` (`[mem.map.absent]`): reading it asks whether the key is bound, and \
                 an absent key has no value to update; `m[k] = v` alone inserts or replaces. \
                 Spell the two halves — `{name}[k] = ({name}[k] else 0) + …` — or count with \
                 std's named operation, `map.tally(mut {name}, k)` (`use std.map`), which is \
                 that statement for an `int`-valued map"
            ),
        ))
    }

    /// wolf-interp#84: one type parameter is instantiated once per call.
    /// `fn sum_areas[T: Area](a: T, b: T)` called with a `Rect` and a
    /// `Square` ran here and answered the sum; wolf 0.2.9 refuses it at the
    /// second argument, because the first bound `T`. Decided from
    /// declarations alone — a parameter typed as a bare generic name, and an
    /// argument whose struct [`RowWalk::nominal_of_expr`] can spell; an
    /// argument it cannot name leaves the parameter unbound, a wrong arity is
    /// E0402's, and a method call is not walked. The number is E0401, the
    /// mismatch the counterparty answers (measured on an outside witness at pin
    /// 4c60946: `` this is `Square`, but `sum_areas` needs its 2nd argument
    /// to be `Rect` ``); `[gram.item.fn]` declares one `T` per
    /// `generic_param` and no clause says more — the gap is filed upstream
    /// with this walk's witness.
    fn generic_bind(&self, callee: &Expr, args: &[crate::ast::Arg]) -> Option<Diag> {
        let ExprKind::Path(path) = &*callee.kind else {
            return None;
        };
        if !path.is_single() || self.shadows(&path.segments[0].name) {
            return None;
        }
        let name = &path.segments[0].name;
        let sig = self.generic_sigs.get(name)?;
        if sig.params.len() != args.len() {
            return None;
        }
        for generic in &sig.generics {
            let mut bound: Option<(usize, String)> = None;
            for (index, (slot, arg)) in sig.params.iter().zip(args).enumerate() {
                if slot.as_deref() != Some(generic.as_str()) {
                    continue;
                }
                let Some(found) = self.nominal_of_expr(&arg.expr) else {
                    continue;
                };
                match &bound {
                    None => bound = Some((index, found)),
                    Some((first, expected)) if *expected != found => {
                        return Some(Diag::new(
                            "E0401",
                            arg.expr.span,
                            "gram.item.fn",
                            format!(
                                "this is `{found}`, but `{name}` needs its {} argument to be \
                                 `{expected}` — a type parameter is instantiated once per \
                                 call (`[gram.item.fn]`: `generic_param ::= IDENT (':' \
                                 bound)?` declares ONE `{generic}`), and the {} argument \
                                 bound `{generic}` to `{expected}`; declare a second \
                                 parameter, `[{generic}: …, U: …](a: {generic}, b: U)`, or \
                                 pass two values of one type",
                                ordinal(index + 1),
                                ordinal(first + 1)
                            ),
                        ));
                    }
                    Some(_) => {}
                }
            }
        }
        None
    }

    /// `[mem.str.imm]` (wolf-lang#296, #293; wolf-interp#85's second half):
    /// a `str` never changes after it is built and `s[a..b]` / `s[i]` is a
    /// view of its bytes, not a place — `s[l - 1..l] = "{t}"` is E0416 at
    /// the place, the compiler's span (measured at pin 662b14c: the whole
    /// `s[l - 1..l]`). This machine answered `unsupported: a slice
    /// expression denotes a value, not a place` at run time, which the
    /// ledger filed as out of scope; the clause makes it a refusal, decided
    /// from the declaration that made `s` a `str` (a literal, an annotation,
    /// a parameter). A `str` this walk cannot name stays on the dynamic path,
    /// and `s[i] = v` never reaches here: a single index on a `str` is E0411
    /// first (`strings/char_index_fail.lu`), read or written.
    fn str_place(&self, place: &Expr) -> Option<Diag> {
        let ExprKind::BracketApply { base, .. } = &*place.kind else {
            return None;
        };
        let ExprKind::Path(path) = &*base.kind else {
            return None;
        };
        if !path.is_single() || self.nominal_of(&path.segments[0].name) != Some("str") {
            return None;
        }
        let name = &path.segments[0].name;
        Some(Diag::new(
            "E0416",
            place.span,
            "mem.str.imm",
            format!(
                "cannot assign through a `str` slice: `{name}` is immutable — a `str` never \
                 changes after it is built (`[mem.str.imm]`), and an index or slice of one is \
                 a view of its bytes, not a place (`[mem.str.view]`); build the new text and \
                 assign it to `{name}`: `{name} = \"{{head}}{{bit}}{{tail}}\"`, \
                 `{name} = head + bit + tail`, or `std.strbuf` for a hot loop"
            ),
        ))
    }

    /// wolf-interp#89: a type ARGUMENT in expression position resolves.
    /// `List[Nonesuch]()` constructed a list here, because bracket arguments
    /// are erased at evaluation and #79's annotation check stopped at
    /// signatures. On a prelude container the brackets are generic
    /// application (`[gram.amb.brackets]`), so each argument is a type name
    /// checked against the same scope an annotation is — E0301 at the name,
    /// as `fn f(xs: List[Nonesuch])` already answers. A name a local binding
    /// shadows is left alone: that bracket may be an index. The earlier of a
    /// single-name refusal and a qualified one ([`RowWalk::qualified_args`])
    /// is the one reported, as the compiler reports the first.
    fn container_args(&self, base: &Expr, args: &[crate::ast::IndexArg]) -> Option<Diag> {
        match (
            self.single_args(base, args),
            self.qualified_args(base, args),
        ) {
            (Some(single), Some(qualified)) => Some(if qualified.span.start < single.span.start {
                qualified
            } else {
                single
            }),
            (single, qualified) => single.or(qualified),
        }
    }

    /// wolf-interp#399: a QUALIFIED bracket argument, `m.T`, names `m`'s `T`
    /// when `m` is a module this one uses and the program loaded — as the
    /// same spelling in a signature does ([`qualified_head`]). When `m`
    /// declares no `T` it is E0301 at `T` (`List[geometry.Nope]()`); when it is
    /// the key of `Map[…]()` and `m` declares `T` as a struct, it is
    /// `[type.map.key]`'s E0418 at the whole key, the signature position's
    /// span (`Map[geometry.Point, int]()`). lupin 0.1.63 read only a single
    /// name as a type here, so both ran. A head a local binding shadows is
    /// left alone (that bracket may be an index); visibility is not judged.
    fn qualified_args(&self, base: &Expr, args: &[crate::ast::IndexArg]) -> Option<Diag> {
        let ExprKind::Path(path) = &*base.kind else {
            return None;
        };
        if !path.is_single() {
            return None;
        }
        let container = path.segments[0].name.as_str();
        if !PRELUDE_CONTAINERS.contains(&container) || self.shadows(container) {
            return None;
        }
        for (position, arg) in args.iter().enumerate() {
            let (path, whole) = match arg {
                crate::ast::IndexArg::Value(arg) => match &*arg.expr.kind {
                    ExprKind::Path(path) => (path, arg.expr.span),
                    _ => continue,
                },
                crate::ast::IndexArg::Type(ty) => match &*ty.kind {
                    TypeKind::Path { path, args } if args.is_empty() => (path, ty.span),
                    _ => continue,
                },
            };
            let [head, member] = path.segments.as_slice() else {
                continue;
            };
            if self.shadows(&head.name) || !self.uses.contains(&head.name) {
                continue;
            }
            let Some(target) = self.program.modules.get(&head.name) else {
                continue;
            };
            if !module_declares(target, &member.name) {
                return Some(Diag::new(
                    "E0301",
                    member.span,
                    "gram.amb.brackets",
                    format!(
                        "nothing named `{}` is in `{}` — `{container}[…]` is generic application \
                         (`[gram.amb.brackets]`), so its arguments name types; the module is \
                         loaded and declares no such type, and resolution is the rung that \
                         answers whether a name exists ([mod])",
                        member.name, head.name
                    ),
                ));
            }
            if container == "Map"
                && position == 0
                && matches!(target.items.get(&member.name), Some((Def::Struct(_), _)))
            {
                return map_key_diag(&member.name, whole, &BTreeSet::new());
            }
        }
        None
    }

    /// [`RowWalk::container_args`] for the arguments spelled as one name.
    fn single_args(&self, base: &Expr, args: &[crate::ast::IndexArg]) -> Option<Diag> {
        let ExprKind::Path(path) = &*base.kind else {
            return None;
        };
        if !path.is_single() {
            return None;
        }
        let container = path.segments[0].name.as_str();
        if !PRELUDE_CONTAINERS.contains(&container) || self.shadows(container) {
            return None;
        }
        // `[type.map.key]`: `Map[Point, bool]()` is E0418 at `Point`, the
        // constructor being one of the two positions the key is spelled.
        // (The parser reads a bare `Point` there as the path EXPRESSION
        // `Point`, `[gram.amb.brackets]`; a `Map[List[int], V]` arrives as
        // a type.)
        if container == "Map" {
            let key = match args.first() {
                Some(crate::ast::IndexArg::Type(ty)) => match &*ty.kind {
                    TypeKind::Path { path, args } if path.is_single() && args.is_empty() => {
                        Some((path.segments[0].name.as_str(), path.segments[0].span))
                    }
                    _ if unresolved_type_name(ty, self.types).is_none() => {
                        Some(("this type", ty.span))
                    }
                    _ => None,
                },
                Some(crate::ast::IndexArg::Value(arg)) => match &*arg.expr.kind {
                    ExprKind::Path(path) if path.is_single() => {
                        Some((path.segments[0].name.as_str(), path.segments[0].span))
                    }
                    _ => None,
                },
                None => None,
            };
            if let Some((name, span)) = key
                && self.types.contains(name)
                && let Some(diag) = map_key_diag(name, span, self.generics)
            {
                return Some(diag);
            }
        }
        let (name, span) = args.iter().find_map(|arg| match arg {
            crate::ast::IndexArg::Type(ty) => unresolved_type_name(ty, self.types),
            crate::ast::IndexArg::Value(arg) => unresolved_expr_type_name(&arg.expr, self.types),
        })?;
        if self.shadows(name) {
            return None;
        }
        Some(Diag::new(
            "E0301",
            span,
            "gram.amb.brackets",
            format!(
                "nothing named `{name}` is in scope — `{container}[…]` is generic application \
                 (`[gram.amb.brackets]`: `e[…]` is one postfix form, resolved in sema), so \
                 its arguments name types, and resolution is the rung that answers whether \
                 a name exists ([mod]); it is neither a built-in scalar, an item this module \
                 declares, nor a generic parameter in scope"
            ),
        ))
    }

    /// The `!T` an operand *is*, spelled, or `None` for every expression this
    /// pass will not swear to. Only two shapes qualify, and both are
    /// declarations read back: a bare name annotated `!T`, and a direct call
    /// to a function declared `-> !T`. A `?`, an `else`, a `match` arm and a
    /// method call all wrap the value in something this walk does not follow,
    /// so they are never operands here.
    fn row_of(&self, expr: &Expr) -> Option<String> {
        match &*expr.kind {
            ExprKind::Path(path) if path.is_single() => {
                let name = &path.segments[0].name;
                if self.shadows(name) {
                    self.lookup(name).map(ToOwned::to_owned)
                } else {
                    match self.module.items.get(name) {
                        Some((Def::Binding(binding), _)) => {
                            binding.ty.as_ref().and_then(render_row_type_of)
                        }
                        _ => None,
                    }
                }
            }
            ExprKind::Group(inner) => self.row_of(inner),
            ExprKind::Call { callee, .. } => self.logical_call_type(callee).filter(|ty| ty != "()"),
            _ => None,
        }
    }

    fn signature_callee(callee: &Expr) -> &Expr {
        let callee = callee.ungrouped();
        match &*callee.kind {
            ExprKind::BracketApply { base, .. } => Self::signature_callee(base),
            _ => callee,
        }
    }

    fn logical_call_type(&self, callee: &Expr) -> Option<String> {
        let ExprKind::Path(path) = &*Self::signature_callee(callee).kind else {
            return None;
        };
        match path.segments.as_slice() {
            [name] => {
                if self.shadows(&name.name) {
                    return self.call_result(&name.name).map(ToOwned::to_owned);
                }
                self.fallible
                    .get(&name.name)
                    .cloned()
                    .or_else(|| {
                        self.unit_calls
                            .contains(&name.name)
                            .then(|| "()".to_owned())
                    })
                    .or_else(|| match self.module.items.get(&name.name) {
                        Some((Def::Binding(binding), _)) => {
                            binding.ty.as_ref().and_then(function_type_bad_result)
                        }
                        _ => None,
                    })
            }
            [module, name]
                if !self.shadows(&module.name) && self.module.uses.contains(&module.name) =>
            {
                match &self
                    .program
                    .modules
                    .get(&module.name)?
                    .items
                    .get(&name.name)?
                    .0
                {
                    Def::Fn(decl) => declared_call_bad_result(decl.ret.as_ref()),
                    Def::Binding(binding) => binding.ty.as_ref().and_then(function_type_bad_result),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn logical_operand_type(&self, expr: &Expr) -> Option<String> {
        if let ExprKind::Group(inner) = &*expr.kind {
            return self.logical_operand_type(inner);
        }
        self.row_of(expr)
            .or_else(|| match &*expr.kind {
                ExprKind::Call { callee, .. } => self.logical_call_type(callee),
                _ => None,
            })
            .or_else(|| self.known_unit_operand(expr).then(|| "()".to_owned()))
    }

    fn known_unit_operand(&self, expr: &Expr) -> bool {
        match &*expr.kind {
            ExprKind::Group(inner) => self.known_unit_operand(inner),
            ExprKind::Tuple(parts) => parts.is_empty(),
            ExprKind::Block(block) => block.stmts.is_empty() && block.tail.is_none(),
            _ => false,
        }
    }

    fn shadows(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.iter().any(|(bound, _, _, _)| bound == name))
    }

    fn block(&mut self, block: &Block) -> Option<Diag> {
        self.scopes.push(Vec::new());
        let diag = self.block_inner(block);
        self.scopes.pop();
        diag
    }

    fn block_inner(&mut self, block: &Block) -> Option<Diag> {
        for stmt in &block.stmts {
            match &stmt.kind {
                StmtKind::Binding(binding) => {
                    if let Some(diag) = self.expr(&binding.value) {
                        return Some(diag);
                    }
                    let declared = binding.ty.as_ref().and_then(render_row_type_of);
                    let row = declared.or_else(|| self.row_of(&binding.value));
                    let nominal = binding
                        .ty
                        .as_ref()
                        .and_then(|ty| nominal_of_type(ty, self.structs))
                        .or_else(|| self.nominal_of_expr(&binding.value));
                    if let PatKind::Binding(name) = &*binding.pattern.kind {
                        self.declare_typed(&name.name, row, nominal);
                        self.set_call_result(
                            &name.name,
                            binding.ty.as_ref().and_then(function_type_bad_result),
                        );
                    } else {
                        declare_pattern_names(&binding.pattern, self);
                    }
                }
                StmtKind::Assign {
                    place, op, value, ..
                } => {
                    if let Some(diag) = self
                        .str_place(place)
                        .or_else(|| self.map_compound(place, *op))
                        .or_else(|| self.expr(place))
                        .or_else(|| self.expr(value))
                    {
                        return Some(diag);
                    }
                    // A name assigned something this walk cannot type is no
                    // longer known to hold a row, or a struct.
                    if let ExprKind::Path(path) = &*place.kind
                        && path.is_single()
                    {
                        let row = self.row_of(value);
                        let nominal = self.nominal_of_expr(value);
                        if row.is_none() || nominal.is_none() {
                            let call = self
                                .call_result(&path.segments[0].name)
                                .map(ToOwned::to_owned);
                            self.declare_typed(&path.segments[0].name, row, nominal);
                            self.set_call_result(&path.segments[0].name, call);
                        }
                    }
                }
                StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => {
                    if let Some(diag) = self.expr(expr) {
                        return Some(diag);
                    }
                }
                StmtKind::AssumeNoalias(exprs) => {
                    for expr in exprs {
                        if let Some(diag) = self.expr(expr) {
                            return Some(diag);
                        }
                    }
                }
                StmtKind::Item(item) => {
                    if let ItemKind::Fn(decl) = &item.kind {
                        self.declare(&decl.name.name, None);
                        self.set_call_result(
                            &decl.name.name,
                            declared_call_bad_result(decl.ret.as_ref()),
                        );
                        self.scopes.push(Vec::new());
                        for param in &decl.params {
                            if let crate::ast::ParamKind::Named { name, ty } = &param.kind {
                                self.declare_typed(
                                    &name.name,
                                    render_row_type_of(ty),
                                    nominal_of_type(ty, self.structs),
                                );
                                self.set_call_result(&name.name, function_type_bad_result(ty));
                            }
                        }
                        let diag = decl.body.as_ref().and_then(|body| self.block(body));
                        self.scopes.pop();
                        if diag.is_some() {
                            return diag;
                        }
                    }
                }
            }
        }
        block.tail.as_ref().and_then(|tail| self.expr(tail))
    }

    #[allow(clippy::too_many_lines)]
    fn expr(&mut self, expr: &Expr) -> Option<Diag> {
        match &*expr.kind {
            ExprKind::Binary { op, lhs, rhs } => {
                if let Some(diag) = self
                    .binary_operands(*op, lhs, rhs)
                    .or_else(|| self.operator_dispatch(*op, lhs))
                {
                    return Some(diag);
                }
                self.expr(lhs).or_else(|| self.expr(rhs))
            }
            ExprKind::Str(literal) => self.strlit(literal),
            ExprKind::Unary {
                op: crate::ast::UnOp::Neg,
                operand,
            } => self.operator_neg(operand).or_else(|| self.expr(operand)),
            ExprKind::Cast { expr: inner, ty } => self
                .dyn_cast(inner, ty, expr.span)
                .or_else(|| self.expr(inner)),
            ExprKind::Unary { operand, .. }
            | ExprKind::Group(operand)
            | ExprKind::Try(operand)
            | ExprKind::FromEnd(operand)
            | ExprKind::Freeze(operand)
            | ExprKind::ModedReceiver { place: operand, .. } => self.expr(operand),
            ExprKind::Member { base, .. } => self.member_operand(base).or_else(|| self.expr(base)),
            ExprKind::Path(path) if path.segments.len() > 1 => {
                let head = &path.segments[0];
                self.lookup(&head.name)
                    .map(|row| Self::member_diag(head.span, row))
            }
            ExprKind::Block(block) | ExprKind::Scope { body: block, .. } => self.block(block),
            ExprKind::Unsafe { body } | ExprKind::When { body, .. } => self.block(body),
            ExprKind::Tuple(parts) => parts.iter().find_map(|part| self.expr(part)),
            ExprKind::Call { callee, args } => self
                .qualified_call_bound(callee, args)
                .or_else(|| self.generic_bind(callee, args))
                .or_else(|| self.expr(callee))
                .or_else(|| args.iter().find_map(|arg| self.expr(&arg.expr))),
            ExprKind::SpawnProc { args, .. } => args.iter().find_map(|arg| self.expr(&arg.expr)),
            ExprKind::BracketApply { base, args, .. } => self
                .container_args(base, args)
                .or_else(|| self.expr(base))
                .or_else(|| {
                    args.iter().find_map(|arg| match arg {
                        crate::ast::IndexArg::Value(arg) => self.expr(&arg.expr),
                        crate::ast::IndexArg::Type(_) => None,
                    })
                }),
            ExprKind::StructLit { path, fields } => self
                .struct_literal(path, fields, expr.span)
                .or_else(|| fields.iter().find_map(|field| self.expr(&field.value))),
            ExprKind::Range { start, end, .. } => start
                .as_ref()
                .and_then(|expr| self.expr(expr))
                .or_else(|| end.as_ref().and_then(|expr| self.expr(expr))),
            ExprKind::ElseDefault { expr, handler } => {
                self.expr(expr).or_else(|| self.else_handler(handler))
            }
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => self
                .expr(cond)
                .or_else(|| self.block(then))
                .or_else(|| otherwise.as_ref().and_then(|expr| self.expr(expr))),
            ExprKind::Match { scrutinee, arms } => self.expr(scrutinee).or_else(|| {
                arms.iter().find_map(|arm| {
                    self.scopes.push(Vec::new());
                    declare_pattern_names(&arm.pattern, self);
                    let diag = arm
                        .guard
                        .as_ref()
                        .and_then(|guard| self.expr(guard))
                        .or_else(|| self.expr(&arm.body));
                    self.scopes.pop();
                    diag
                })
            }),
            ExprKind::For {
                pattern,
                iter,
                body,
            } => {
                if let Some(diag) = self.expr(iter) {
                    return Some(diag);
                }
                self.scopes.push(Vec::new());
                declare_pattern_names(pattern, self);
                let diag = self.block_inner(body);
                self.scopes.pop();
                diag
            }
            ExprKind::While { cond, body } => self.expr(cond).or_else(|| self.block(body)),
            ExprKind::Loop { body } => self.block(body),
            ExprKind::Return(inner) | ExprKind::Break(inner) => {
                inner.as_ref().and_then(|expr| self.expr(expr))
            }
            ExprKind::Closure { params, body, .. } => {
                self.scopes.push(Vec::new());
                for param in params {
                    let row = param.ty.as_ref().and_then(render_row_type_of);
                    self.declare(&param.name.name, row);
                }
                let diag = self.expr(body);
                self.scopes.pop();
                diag
            }
            ExprKind::RegionSugar { body, cap, .. } => cap
                .as_ref()
                .and_then(|expr| self.expr(expr))
                .or_else(|| self.block(body)),
            ExprKind::In { region, body } => self.expr(region).or_else(|| self.block(body)),
            ExprKind::Borrow { place, from } => self.expr(place).or_else(|| self.expr(from)),
            _ => None,
        }
    }

    fn else_handler(&mut self, handler: &crate::ast::ElseHandler) -> Option<Diag> {
        use crate::ast::ElseHandler;
        match handler {
            ElseHandler::Block(block) => self.block(block),
            ElseHandler::Expr(expr) => self.expr(expr),
            ElseHandler::Handler { pattern, body } => {
                self.scopes.push(Vec::new());
                declare_pattern_names(pattern, self);
                let diag = self.expr(body);
                self.scopes.pop();
                diag
            }
        }
    }

    fn strlit(&mut self, literal: &StrLit) -> Option<Diag> {
        for part in &literal.parts {
            if let StrPart::Interp(interp) = part {
                if let Some(diag) = self.expr(&interp.expr) {
                    return Some(diag);
                }
                if let Some(parts) = &interp.format {
                    for fmt in parts {
                        if let crate::ast::FmtPart::Interp(expr) = fmt
                            && let Some(diag) = self.expr(expr)
                        {
                            return Some(diag);
                        }
                    }
                    if let Some(diag) = self.spec_on_a_union(interp) {
                        return Some(diag);
                    }
                }
            }
        }
        None
    }

    /// `[type.interp.union]`, the half wolf-lang#350 added (wolf-lang#323): **a format
    /// spec does not apply to a `!T` hole** — `{m[k]:>5}` is E0413 at the
    /// spec, because the value is two values and a spec describes one. Fill
    /// and width would pad a number on one path and a tag's name on the
    /// other, and the type-directed fields (`x`, `.3`, `+`) have no payload
    /// to be checked against until the row is handled.
    ///
    /// The BARE hole is untouched — it prints whichever half is there, which
    /// is this clause's own rule and the only unhandled read the language
    /// has. So is every HANDLED hole: `{m[k] else 0:>5}` and `{x?:>5}` are
    /// an `ElseDefault` and a `Try`, neither of which this judgement names.
    ///
    /// It lives on the row walk because the clause puts it there —
    /// "`[type.row.operand]`'s posture, applied to specs" — and because this
    /// is the walk that knows what a `!T` is: a declared row-typed name or a
    /// call to a fallible item ([`RowWalk::row_of`]), plus a `Map` subscript,
    /// which `[mem.map.absent]` makes `V ! {none}` and which is the clause's
    /// own example. Anything this walk cannot name a row for is left alone,
    /// which is the sema boundary and not a concession: wolf-lang#350's note says both
    /// compiler tiers refused this shape at RUN time before sema learned it,
    /// so the permissive direction here is the one that was already lived in.
    ///
    /// The span is the compiler's — the colon through the spec's last byte,
    /// `}` excluded, `[782,785]` and `[795,798]` on
    /// `typecheck/interp_spec_on_union.lu` measured with the v0.2.12 release
    /// archive, which is the same convention E0412 and the class-mismatch
    /// E0413 already use one walk over.
    fn spec_on_a_union(&self, interp: &crate::ast::Interpolation) -> Option<Diag> {
        let row = self.hole_row(&interp.expr)?;
        let span = Span::new(
            interp.expr.span.end,
            interp.span.end.saturating_sub(1).max(interp.expr.span.end),
        );
        Some(Diag::new(
            "E0413",
            span,
            "type.interp.union",
            format!(
                "a format spec does not apply to a `!T` hole: this one is `{row}`, which is \
                 two values, and a spec describes one (`[type.interp.union]`) — the bare \
                 `{{…}}` prints whichever half is there, and a spec needs the row handled \
                 first (`… else 0`, `…?`, or a `match`)"
            ),
        ))
    }

    /// The row an interpolation hole carries, spelled, when this walk can
    /// name one.
    fn hole_row(&self, expr: &Expr) -> Option<String> {
        if let Some(row) = self.row_of(expr) {
            return Some(row);
        }
        // `m[k]` on a name this walk knows is a `Map` — `[mem.map.absent]`'s
        // own shape, and the clause's own example.
        let ExprKind::BracketApply { base, args, .. } = &*expr.kind else {
            return None;
        };
        if args.len() != 1 {
            return None;
        }
        let ExprKind::Path(path) = &*base.kind else {
            return None;
        };
        (path.is_single() && self.nominal_of(&path.segments[0].name) == Some("Map"))
            .then(|| "V ! {none}".to_owned())
    }

    // `[type.row.operand]`: a member read and a method call both read
    // their base. Dotted local paths and postfix members are distinct AST
    // forms; neither is a handling of the row.
    fn member_operand(&self, base: &Expr) -> Option<Diag> {
        self.row_of(base)
            .map(|row| Self::member_diag(base.span, &row))
    }

    fn member_diag(span: Span, row: &str) -> Diag {
        Diag::new(
            "E0409",
            span,
            "type.row.operand",
            format!(
                "a member read or method call cannot read `{row}`: an error union is two \
                 values, never one. Handle the row first with `?`, `else` or `match` \
                 (`rest?.len`, `(rest else \"\").len`; [type.row.operand])"
            ),
        )
    }

    /// The refusal itself: E0409 on either side, for arithmetic, the
    /// comparisons, the bitwise family and the shifts alike
    /// (`[type.row.operand]`, wolf-lang#296 — "no operator has a `!T` in its
    /// family", and the code is the one `[type.str.concat.mix]` spends on
    /// "this operator is not defined on these operands"). Until pin
    /// `662b14c` a comparison answered E0401 naming what the other side made
    /// of the term — wolf 0.2.9's sentence for the row on the RIGHT; the
    /// clause weighed that reading and rejected it as a rule about position,
    /// and `rows/negative/row_operand_compare.lu` pins E0409 with the row on
    /// the left (wolf-interp#85). `&&` and `||` are deliberately absent: the
    /// clause lists "logic" but no witness and no measurement fixes the
    /// shape here, and a wrong guess is the failure the sema boundary exists
    /// to prevent.
    fn binary_operands(&self, op: crate::ast::BinOp, lhs: &Expr, rhs: &Expr) -> Option<Diag> {
        use crate::ast::BinOp;
        if matches!(op, BinOp::And | BinOp::Or) {
            let spelling = if op == BinOp::And { "&&" } else { "||" };
            for operand in [lhs, rhs] {
                let ty = self.logical_operand_type(operand);
                if let Some(ty) = ty {
                    return Some(Diag::new(
                        "E0409",
                        operand.span,
                        "gram.expr.prec",
                        format!(
                            "`{spelling}` cannot be applied to `{ty}`: logical operands \
                                 must both be bool, including a skipped operand. Handle a row \
                                 explicitly; for a unit action write `if ready then action()`"
                        ),
                    ));
                }
            }
            return None;
        }
        let (span, row) = match (self.row_of(lhs), self.row_of(rhs)) {
            (Some(row), _) => (lhs.span, row),
            (None, Some(row)) => (rhs.span, row),
            (None, None) => return None,
        };
        let spelling = binop_spelling(op)?;
        match op {
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::Rem
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::BitAnd
            | BinOp::BitXor
            | BinOp::BitOr
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Gt
            | BinOp::Le
            | BinOp::Ge
            | BinOp::Cmp => Some(Diag::new(
                "E0409",
                span,
                "type.row.operand",
                format!(
                    "`{spelling}` cannot be applied to `{row}` — an error union is two \
                     values, never one (`[type.row.operand]`, `[gram.type.row]`), and no \
                     operator reads it: `?`, `else` and a `match` are the whole of how a \
                     row is handled, and `[type.interp.union]`'s hole rendering is a \
                     reading, not a handling. Handle the row first — `n? {spelling} …`, \
                     `(n else 0) {spelling} …` — and operate on what it yields"
                ),
            )),
            BinOp::And | BinOp::Or => None,
        }
    }
}

fn binop_spelling(op: crate::ast::BinOp) -> Option<&'static str> {
    use crate::ast::BinOp;
    Some(match op {
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::BitAnd => "&",
        BinOp::BitXor => "^",
        BinOp::BitOr => "|",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Gt => ">",
        BinOp::Le => "<=",
        BinOp::Ge => ">=",
        BinOp::Cmp => "<=>",
        BinOp::And | BinOp::Or => return None,
    })
}

/// Every name a pattern binds, declared as holding no row this pass knows.
fn declare_pattern_names(pattern: &Pattern, walk: &mut RowWalk<'_>) {
    match &*pattern.kind {
        PatKind::Binding(name) => walk.declare(&name.name, None),
        PatKind::At { name, pattern } => {
            walk.declare(&name.name, None);
            declare_pattern_names(pattern, walk);
        }
        PatKind::Variant { fields, .. } => {
            for field in fields {
                declare_pattern_names(field, walk);
            }
        }
        PatKind::Tuple(parts) | PatKind::Or(parts) => {
            for part in parts {
                declare_pattern_names(part, walk);
            }
        }
        PatKind::Struct { fields, .. } => {
            for field in fields {
                match &field.pattern {
                    Some(pattern) => declare_pattern_names(pattern, walk),
                    None => walk.declare(&field.name.name, None),
                }
            }
        }
        PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } | PatKind::Path(_) => {}
    }
}

/// wolf-interp#79: a type annotation's name is resolved at last.
///
/// `fn f(x: Bogus) -> int { 1 }` ran here and answered `1`; the compiler
/// answers `E0301: nothing named `Bogus` is in scope` at the name. Seven book
/// samples rested on the hole — `saturating[i32]` (chapter 3), `Scope`
/// (chapter 11, four), `Proc` (chapter 14, two) — each carrying a
/// `lupin-run(…)` fence that could never graduate by a compiler move, because
/// the programs are not wolf. E0301 is shared vocabulary everywhere else
/// (`[mod]`; chapter 10 prints ``nothing named `readers` is in scope`` from
/// lupin at a VALUE position); the annotation was the one position where a
/// bare unknown name was silently accepted, and it was accepted because the
/// annotations are parsed and then not read.
///
/// # The width of the pass, and why it is this width
///
/// Signatures only — a top-level `fn` item's parameter types and its return
/// type — and inside those, only a **single-segment** path's head name. That
/// is exactly the shape #79 reduces to, and every step wider costs more than
/// it is worth at this rung:
///
/// - **Methods are excluded.** `sema::MethodDef` records the decl and the
///   trait, not the impl block's generic parameters, so `impl Stack[T]`'s
///   `fn push(self, v: T)` has no scope this pass could read `T` from.
///   Refusing it would be the wrong-guess failure the README's sema boundary
///   exists to prevent, and reconstructing impl generics is a collector
///   change, not an annotation check.
/// - **A qualified path is skipped.** `io.Error`, `media.Song`, a std name
///   behind `use std.x` — the segments resolve through machinery this pass
///   does not walk.
/// - **`extern` signatures are skipped**: their types are c10's, not wolf's.
/// - **`dyn T`, `region`, `type`, tuples and fn types** name no path head.
///
/// What it does cover, recursively: the prefixed types (`shared`, `handle`,
/// `weak`, `distinct`), raw pointers, tuples, error unions and postfix rows,
/// fn-type parameter and return positions, and every generic ARGUMENT — which
/// is where `saturating[i32]`'s head sits and where `List[Bogus]` hides.
///
/// # `[proto.cmp.triage]`
///
/// The spec is not the defendant: `[gram.item.fn]`'s parameter list carries a
/// type per parameter, and resolution is the rung that answers whether a name
/// exists. E0301 is the corpus's own number for it — `resolve/*` pins it and
/// `unknown_cast_target` already spends it on a cast target that resolves
/// nowhere, which is the same question one syntactic position over.
fn annotation_check(program: &Program) -> Option<Diag> {
    let single = single_annotation_check(program);
    let heads = type_head_check(program);
    match (single, heads) {
        (Some(a), Some(b)) => Some(if b.span.start < a.span.start { b } else { a }),
        (a, b) => a.or(b),
    }
}

/// [`annotation_check`]'s single-segment half (#79).
fn single_annotation_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let known = known_type_names(program, module);
        // Top-level `fn` items, then impl-block methods. A method's extra
        // scope is its impl block's generic parameters, which `MethodDef`
        // carries since #79's method half: `impl[T] Stack[T]`'s
        // `fn push(self, v: T)` reads `T` from the block, and `Self` is
        // already a prelude name. (Trait DEFAULT bodies stay out: a trait's
        // own parameters are not collected, so the same wrong-guess hazard
        // that kept methods out until now still applies there.)
        let methods = module
            .methods
            .values()
            .flat_map(|by_name| by_name.values().flatten())
            .map(|method| (&*method.decl, method.impl_generics.as_slice()));
        let items = module.items.values().filter_map(|(def, _)| match def {
            Def::Fn(decl) => Some((&**decl, [].as_slice())),
            _ => None,
        });
        for (decl, impl_generics) in items.chain(methods) {
            if decl
                .quals
                .iter()
                .any(|qual| matches!(qual, crate::ast::FnQual::Extern { .. }))
            {
                continue;
            }
            let mut generics: BTreeSet<String> = impl_generics.iter().cloned().collect();
            generics.extend(decl.generics.iter().map(|g| g.name.name.clone()));
            let mut scope = known.clone();
            scope.extend(generics.iter().cloned());
            let annotated = decl
                .params
                .iter()
                .filter_map(|param| match &param.kind {
                    crate::ast::ParamKind::Named { ty, .. } => Some(ty),
                    crate::ast::ParamKind::SelfParam { .. } => None,
                })
                .chain(decl.ret.as_ref().map(|ret| &ret.ty));
            for ty in annotated {
                if let Some(diag) = handle_arity(ty) {
                    return Some(diag);
                }
                if let Some((name, span)) = unresolved_type_name(ty, &scope) {
                    return Some(Diag::new(
                        "E0301",
                        span,
                        "gram.item.fn",
                        format!(
                            "nothing named `{name}` is in scope — a type annotation names a \
                             type, and resolution is the rung that answers whether a name \
                             exists ([mod]); it is neither a built-in scalar, an item this \
                             module declares, nor a generic parameter of `{}`",
                            decl.name.name
                        ),
                    ));
                }
            }
        }
    }
    None
}

/// #276 (wolf-interp#275; wolf-std#81, wolf-std#81): the qualified and
/// literal-head half of #79 and #94 — every name that must be a TYPE
/// resolves where it is written:
///
/// - a **qualified annotation** `m.T` in a signature (a parameter or a
///   return type, and every generic argument inside one) where `m` is a
///   module this one `use`s and has loaded, and `m` declares nothing named
///   `T`: `fn show(a: net.NoSuchType)` is E0301 at `NoSuchType` (wolf
///   0.2.34, every compiling machine: 28..38 in wolf-std#81's `param_type.lu`);
/// - a **struct literal's head**: a single name nothing in scope declares
///   (`Fake { y: 2 }` — the compiled tiers answer `unsupported`, "this
///   struct-literal head", at 0.2.34, where the clause's answer is E0301,
///   resolution's), or `m.T { … }` with `m` a loaded module that declares no
///   `T` (`net.NoSuchType { … }`: E0301 at the name, 49..59 in
///   `no_such_type.lu`).
///
/// A qualified head whose first segment is not a `use`d module (an enum's
/// variant, `Mode.Busy { … }`) and a module this program did not load are
/// left alone, as are names a body declares itself (a nested item). The
/// earliest site in the first module that has one is the answer, the
/// compiler's order.
fn type_head_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let mut found: Vec<Diag> = Vec::new();
        let known = known_type_names(program, module);
        let methods = module
            .methods
            .values()
            .flat_map(|by_name| by_name.values().flatten())
            .map(|method| (&*method.decl, method.impl_generics.as_slice()));
        let items = module.items.values().filter_map(|(def, _)| match def {
            Def::Fn(decl) => Some((&**decl, [].as_slice())),
            _ => None,
        });
        for (decl, impl_generics) in items.chain(methods) {
            if decl
                .quals
                .iter()
                .any(|qual| matches!(qual, crate::ast::FnQual::Extern { .. }))
            {
                continue;
            }
            let annotated = decl
                .params
                .iter()
                .filter_map(|param| match &param.kind {
                    crate::ast::ParamKind::Named { ty, .. } => Some(ty),
                    crate::ast::ParamKind::SelfParam { .. } => None,
                })
                .chain(decl.ret.as_ref().map(|ret| &ret.ty));
            for ty in annotated {
                qualified_type_heads(ty, program, module, &mut found);
            }
            if let Some(body) = &decl.body {
                let mut scope = known.clone();
                scope.extend(impl_generics.iter().cloned());
                scope.extend(decl.generics.iter().map(|g| g.name.name.clone()));
                nested_item_names(body, &mut scope);
                let mut heads = Vec::new();
                block_literal_heads(body, &mut heads);
                for path in heads {
                    if let Some(diag) = literal_head(path, &scope, program, module) {
                        found.push(diag);
                    }
                }
            }
        }
        for (def, _) in module.items.values() {
            if let Def::Binding(binding) = def {
                let mut heads = Vec::new();
                expr_literal_heads(&binding.value, &mut heads);
                for path in heads {
                    if let Some(diag) = literal_head(path, &known, program, module) {
                        found.push(diag);
                    }
                }
            }
        }
        if let Some(diag) = found.into_iter().min_by_key(|d| (d.span.start, d.span.end)) {
            return Some(diag);
        }
    }
    None
}

/// Whether module `m` declares `name` at all — an item of any kind, a
/// distinct, a variant, a trait or a sibling's name: anything that makes
/// `m.name` something other than nothing.
fn module_declares(m: &Module, name: &str) -> bool {
    m.items.contains_key(name)
        || m.distincts.contains_key(name)
        || m.variants.contains_key(name)
        || m.methods.contains_key(name)
        || m.trait_defaults.contains_key(name)
        || m.trait_members.contains_key(name)
        || m.trait_aliases.contains_key(name)
        || m.standalone
            .iter()
            .any(|s| s.names.iter().any(|n| n == name))
}

/// `m.T` where `m` is a module `module` uses and the program loaded, and
/// `m` declares no `T`: E0301 at `T`.
fn qualified_head(
    path: &crate::ast::Path,
    program: &Program,
    module: &Module,
    rule: &'static str,
) -> Option<Diag> {
    let [m, t] = &path.segments[..] else {
        return None;
    };
    if !module.uses.contains(&m.name) {
        return None;
    }
    let target = program.modules.get(&m.name)?;
    if module_declares(target, &t.name) {
        return None;
    }
    Some(Diag::new(
        "E0301",
        t.span,
        rule,
        format!(
            "nothing named `{}` is in `{}` — the module is loaded and declares no such type, \
             and resolution is the rung that answers whether a name exists ([mod])",
            t.name, m.name
        ),
    ))
}

/// Every qualified type name in `ty` (recursively, generic arguments
/// included) that [`qualified_head`] refuses.
fn qualified_type_heads(ty: &Type, program: &Program, module: &Module, out: &mut Vec<Diag>) {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            if let Some(diag) = qualified_head(path, program, module, "gram.item.fn") {
                out.push(diag);
            }
            for arg in args {
                if let TypeArg::Type(inner) = arg {
                    qualified_type_heads(inner, program, module, out);
                }
            }
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Fallible { ty: inner, .. }
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => qualified_type_heads(inner, program, module, out),
        TypeKind::Tuple(parts) => {
            for part in parts {
                qualified_type_heads(part, program, module, out);
            }
        }
        TypeKind::Fn { params, ret } => {
            for param in params {
                qualified_type_heads(param, program, module, out);
            }
            if let Some(ret) = ret {
                qualified_type_heads(&ret.ty, program, module, out);
            }
        }
        TypeKind::Dyn(_) | TypeKind::TypeOfTypes | TypeKind::Region => {}
    }
}

/// A struct literal's head that names nothing: a single name outside
/// `scope`, or a qualified one [`qualified_head`] refuses.
fn literal_head(
    path: &crate::ast::Path,
    scope: &BTreeSet<String>,
    program: &Program,
    module: &Module,
) -> Option<Diag> {
    if let [only] = &path.segments[..] {
        if scope.contains(&only.name) {
            return None;
        }
        return Some(Diag::new(
            "E0301",
            only.span,
            "type.struct.literal",
            format!(
                "nothing named `{}` is in scope — a struct literal's head names a struct, and \
                 resolution is the rung that answers whether a name exists ([mod]); it is \
                 neither an item this module declares, a name a `use` binds, nor a generic \
                 parameter in scope",
                only.name
            ),
        ));
    }
    qualified_head(path, program, module, "type.struct.literal")
}

/// The names the items nested in `block` declare, at any depth.
fn nested_item_names(block: &Block, scope: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        if let StmtKind::Item(item) = &stmt.kind {
            match &item.kind {
                crate::ast::ItemKind::Fn(decl) => {
                    scope.insert(decl.name.name.clone());
                    if let Some(body) = &decl.body {
                        nested_item_names(body, scope);
                    }
                }
                crate::ast::ItemKind::Struct(def) => {
                    scope.extend(def.name.iter().map(|n| n.name.clone()));
                }
                crate::ast::ItemKind::Enum(def) => {
                    scope.extend(def.name.iter().map(|n| n.name.clone()));
                }
                crate::ast::ItemKind::TypeAlias(alias) => {
                    scope.insert(alias.name.name.clone());
                }
                crate::ast::ItemKind::Trait(def) => {
                    scope.insert(def.name.name.clone());
                }
                _ => {}
            }
        }
    }
}

/// Every struct literal's head in `block`, nested bodies included.
fn block_literal_heads<'a>(block: &'a Block, out: &mut Vec<&'a crate::ast::Path>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            StmtKind::Binding(binding) => expr_literal_heads(&binding.value, out),
            StmtKind::Assign { place, value, .. } => {
                expr_literal_heads(place, out);
                expr_literal_heads(value, out);
            }
            StmtKind::Defer { expr, .. } | StmtKind::Expr(expr) => expr_literal_heads(expr, out),
            StmtKind::AssumeNoalias(es) => es.iter().for_each(|e| expr_literal_heads(e, out)),
            StmtKind::Item(item) => {
                if let crate::ast::ItemKind::Fn(decl) = &item.kind
                    && let Some(body) = &decl.body
                {
                    block_literal_heads(body, out);
                }
            }
        }
    }
    if let Some(tail) = &block.tail {
        expr_literal_heads(tail, out);
    }
}

fn expr_literal_heads<'a>(expr: &'a Expr, out: &mut Vec<&'a crate::ast::Path>) {
    if let ExprKind::StructLit { path, .. } = &*expr.kind {
        out.push(path);
    }
    crate::rowmatch::each_child_with_blocks(expr, &mut |child| match child {
        crate::rowmatch::Child::Expr(child) => expr_literal_heads(child, out),
        crate::rowmatch::Child::Block(block) => block_literal_heads(block, out),
    });
}

/// wolf-interp#95: a bound NAME resolves. `fn total[T: Num]` with nothing
/// named `Num` in scope ran here and printed; the compiler is E0301 at the
/// bound (measured at pin c9237c1: `nothing named Num is in scope`, the
/// name's own span). A bound names a trait: an item this module declares
/// as one (an alias bound included), or a name a `use` binds. A qualified
/// bound (`ops.Add`) resolves through the import and is not read here;
/// `type` (a comptime type parameter) is not a name. Runs before the
/// operator bridge reads bounds, so an unresolvable bound is E0301 and not
/// a later E0501 about what it fails to say.
fn bound_check(program: &Program) -> Option<Diag> {
    for module in program.modules.values() {
        let methods = module
            .methods
            .values()
            .flat_map(|by_name| by_name.values().flatten())
            .map(|method| &*method.decl);
        let items = module.items.values().filter_map(|(def, _)| match def {
            Def::Fn(decl) => Some(&**decl),
            _ => None,
        });
        for decl in items.chain(methods) {
            for generic in impl_generics_bounds(decl) {
                if let crate::ast::Bound::Paths(paths) = generic {
                    for path in paths {
                        if !path.is_single() {
                            continue;
                        }
                        let segment = &path.segments[0];
                        let is_trait = matches!(
                            module.items.get(&segment.name),
                            Some((Def::Opaque("trait"), _))
                        ) || module.uses.contains(&segment.name);
                        if !is_trait {
                            return Some(Diag::new(
                                "E0301",
                                segment.span,
                                "gram.item.fn",
                                format!(
                                    "nothing named `{}` is in scope — a bound names a trait \
                                     (`generic_param ::= IDENT (':' bound)?`, \
                                     `bound ::= path ('+' path)*`), and resolution is the rung \
                                     that answers whether a name exists ([mod]); declare the \
                                     trait, or bring it into scope with `use`",
                                    segment.name
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    None
}

/// The bounds a declaration's own generic parameters carry.
fn impl_generics_bounds(decl: &FnDecl) -> impl Iterator<Item = &crate::ast::Bound> {
    decl.generics.iter().filter_map(|g| g.bound.as_ref())
}

/// Every name a type position may resolve to at module level: the built-in
/// scalars, the prelude's type names, the ambient prelude, every item the
/// module declares (forward references included — the directory-module rule makes the directory
/// the module), its variants, its `use`d names, its distincts, traits, the
/// subjects of its impls, the program's modules, its standalone siblings'
/// names, and `c` when a header was imported. A declaration adds its own
/// generics (and its impl block's) on top.
fn known_type_names(program: &Program, module: &Module) -> BTreeSet<String> {
    let mut known: BTreeSet<String> = BTreeSet::new();
    known.extend(BUILTIN_SCALAR_TYPES.iter().map(|s| (*s).to_owned()));
    known.extend(PRELUDE_TYPE_NAMES.iter().map(|s| (*s).to_owned()));
    known.extend(
        crate::eval::builtin::AMBIENT_NAMES
            .iter()
            .map(|s| (*s).to_owned()),
    );
    known.extend(module.items.keys().cloned());
    known.extend(module.variants.keys().cloned());
    known.extend(module.uses.iter().cloned());
    known.extend(module.distincts.keys().cloned());
    known.extend(module.trait_impls.keys().cloned());
    known.extend(module.trait_defaults.keys().cloned());
    known.extend(module.methods.keys().cloned());
    known.extend(program.modules.keys().cloned());
    for sibling in &module.standalone {
        known.extend(sibling.names.iter().cloned());
    }
    if !module.c_headers.is_empty() {
        known.insert("c".to_owned());
    }
    known
}

/// The first head name an expression in TYPE-ARGUMENT position spells that
/// `scope` does not contain — `List[Nonesuch]` parses its argument as the
/// path expression `Nonesuch`, and `List[List[Nonesuch]]` nests the same
/// shape (wolf-interp#89).
fn unresolved_expr_type_name<'a>(
    expr: &'a Expr,
    scope: &BTreeSet<String>,
) -> Option<(&'a str, Span)> {
    match &*expr.kind {
        ExprKind::Path(path) if path.is_single() => {
            let segment = &path.segments[0];
            (!scope.contains(&segment.name)).then_some((segment.name.as_str(), segment.span))
        }
        ExprKind::BracketApply { base, args, .. } => unresolved_expr_type_name(base, scope)
            .or_else(|| {
                args.iter().find_map(|arg| match arg {
                    crate::ast::IndexArg::Type(ty) => unresolved_type_name(ty, scope),
                    crate::ast::IndexArg::Value(arg) => unresolved_expr_type_name(&arg.expr, scope),
                })
            }),
        _ => None,
    }
}

/// The type names the ambient prelude spells that are not functions, so
/// `eval::builtin::AMBIENT_NAMES` does not carry them: the containers `main`'s
/// own refusal already names as spellable types, `wrapping[T]`'s constructor
/// (`[type.numlit.cast.wrap]` — and note that `saturating[T]` is deliberately
/// NOT here: no clause rules it, which is wolf-interp#79's chapter-3 case),
/// and `Self` inside an item that has one.
/// `range` (wolf-lang#357, `[type.range.name]`): a prelude name **in type position
/// only** — there is no `range(…)` constructor, a range value being spelled
/// `a..b` — so it lives here and NOT in `builtin::AMBIENT_NAMES`, which is
/// what keeps `var range = true` off W0304's list of shadowed prelude names.
///
/// `Scope` and `Proc` (wolf-lang#430, `[conc.proc.handle]` — the ruling on
/// wolf-lang#316, wolf-interp#130): the two concurrency handles' TYPE NAMES,
/// prelude names rather than keywords in type position. A scope handle is
/// `Scope` and takes no argument; a proc handle is `Proc[T]`, `T` the value
/// its join collects. Their arity is [`handle_arity_check`]'s.
const PRELUDE_TYPE_NAMES: &[&str] = &[
    "List", "Map", "Option", "Proc", "Scope", "Self", "Set", "VaList", "never", "range", "wrapping",
];

/// `[conc.proc.handle]`'s arity, which is the ruling's substance: `Scope`
/// takes NO type argument and `Proc` takes exactly one — "a handle you cannot
/// join is not a handle". E0401 at the whole written type, the counterparty's
/// code and span (wolf 0.2.16 `conform-run --json --checked`: `Scope[int]`,
/// `Proc` and `Proc[int, int]` each E0401 spanning the type as written).
/// Checked where [`annotation_check`] reads types — parameter and return
/// annotations — and recursively inside them.
fn handle_arity(ty: &Type) -> Option<Diag> {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            if path.is_single() {
                match (path.segments[0].name.as_str(), args.len()) {
                    ("Scope", n) if n != 0 => {
                        return Some(Diag::new(
                            "E0401",
                            ty.span,
                            "conc.proc.handle",
                            "`Scope` does not take type arguments: a scope handle names the \
                             block it spawns into, and its tasks' values come back through the \
                             scope's own join, not through the handle's type \
                             (`[conc.proc.handle]`)"
                                .to_owned(),
                        ));
                    }
                    ("Proc", n) if n != 1 => {
                        return Some(Diag::new(
                            "E0401",
                            ty.span,
                            "conc.proc.handle",
                            format!(
                                "`Proc` needs the type its `join` collects, exactly one \
                                 argument — `Proc[T]` — and {n} {} written here: a proc \
                                 handle you cannot join for a value is not a handle \
                                 (`[conc.proc.handle]`, `[conc.proc.join]`)",
                                if n == 1 { "is" } else { "are" }
                            ),
                        ));
                    }
                    _ => {}
                }
            }
            args.iter().find_map(|arg| match arg {
                TypeArg::Type(inner) => handle_arity(inner),
                TypeArg::Expr(_) => None,
            })
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Fallible { ty: inner, .. }
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => handle_arity(inner),
        TypeKind::Tuple(parts) => parts.iter().find_map(handle_arity),
        TypeKind::Fn { params, ret } => params
            .iter()
            .find_map(handle_arity)
            .or_else(|| ret.as_ref().and_then(|ret| handle_arity(&ret.ty))),
        TypeKind::Dyn(_) | TypeKind::TypeOfTypes | TypeKind::Region => None,
    }
}

/// The first head name in `ty` that `scope` does not contain, with the span of
/// the name token — the counterparty's span for E0301 at a type position.
fn unresolved_type_name<'a>(ty: &'a Type, scope: &BTreeSet<String>) -> Option<(&'a str, Span)> {
    match &*ty.kind {
        TypeKind::Path { path, args } => {
            if path.is_single() {
                let segment = &path.segments[0];
                if !scope.contains(&segment.name) {
                    return Some((segment.name.as_str(), segment.span));
                }
            }
            args.iter().find_map(|arg| match arg {
                TypeArg::Type(ty) => unresolved_type_name(ty, scope),
                TypeArg::Expr(_) => None,
            })
        }
        TypeKind::ErrorUnion(inner)
        | TypeKind::Fallible { ty: inner, .. }
        | TypeKind::Prefixed { ty: inner, .. }
        | TypeKind::RawPointer(inner) => unresolved_type_name(inner, scope),
        TypeKind::Tuple(parts) => parts
            .iter()
            .find_map(|part| unresolved_type_name(part, scope)),
        TypeKind::Fn { params, ret } => params
            .iter()
            .find_map(|param| unresolved_type_name(param, scope))
            .or_else(|| {
                ret.as_ref()
                    .and_then(|ret| unresolved_type_name(&ret.ty, scope))
            }),
        TypeKind::Dyn(_) | TypeKind::TypeOfTypes | TypeKind::Region => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_file_program_has_a_root_module() {
        let program = load_source("t.lu", "fn main() -> int { 0 }\n").expect("loads");
        assert!(matches!(
            program.root().items.get("main"),
            Some((Def::Fn(_), _))
        ));
    }

    #[test]
    fn a_duplicate_definition_becomes_ambiguous_rather_than_an_error() {
        let program = load_source(
            "t.lu",
            "fn helper() -> int { 1 }\nfn helper() -> int { 2 }\nfn main() -> int { 0 }\n",
        )
        .expect("loads");
        assert!(matches!(
            program.root().items.get("helper"),
            Some((Def::Ambiguous, _))
        ));
    }

    #[test]
    fn visibility_gates_cross_module_lookup_only() {
        let program = load_source(
            "t.lu",
            "fn secret() -> int { 1 }\npub fn open() -> int { 2 }\n",
        )
        .expect("loads");
        assert!(program.lookup("", "secret", false).is_some());
        assert!(program.lookup("", "secret", true).is_none());
        assert!(program.lookup("", "open", true).is_some());
    }

    #[test]
    fn item_level_bindings_are_recorded_in_declaration_order() {
        let program =
            load_source("t.lu", "let A = 1\nlet B = 2\nfn main() -> int { 0 }\n").expect("loads");
        assert_eq!(
            program.root().bindings,
            vec!["A".to_owned(), "B".to_owned()]
        );
    }

    #[test]
    fn a_syntax_error_is_a_load_error_that_names_the_file() {
        let err = load_source(
            "t.lu",
            "fn main() -> int {\n    let a = 1\n        + 2\n    0\n}\n",
        )
        .expect_err("rejects");
        let LoadError::Syntax { file, diag } = err else {
            panic!("expected a syntax error")
        };
        assert_eq!(file, "t.lu");
        assert_eq!(diag.code, crate::diag::E_LEADING_OPERATOR);
    }

    // -- `[conf.directive.standalone]`: the standalone set ------------

    #[test]
    fn the_standalone_set_is_the_four_d59_spellings() {
        let p = Path::new("dir/prog.lu");
        assert_eq!(
            standalone_mark(
                p,
                None,
                "//! member: false\nfn main() -> int { 0 }\n",
                false
            ),
            Some("`//! member: false`")
        );
        assert_eq!(
            standalone_mark(p, None, "//! check: pass\n//! phase: parse\n", false),
            Some("the `//! check:` + `//! phase:` entry pair")
        );
        assert_eq!(
            standalone_mark(
                p,
                None,
                "#!/usr/bin/env lupin\nfn main() -> int { 0 }\n",
                false
            ),
            Some("a `#!` script line")
        );
        assert_eq!(
            standalone_mark(
                p,
                None,
                "pkg { name: \"o/p\" }\nfn main() -> int { 0 }\n",
                false
            ),
            Some("a `pkg { … }` frontmatter block")
        );
        assert_eq!(
            standalone_mark(
                p,
                None,
                "// a comment above\n\npkg {\n}\nfn main() -> int { 0 }\n",
                false
            ),
            Some("a `pkg { … }` frontmatter block")
        );
        assert_eq!(
            standalone_mark(
                Path::new("dir/foo_test.lu"),
                None,
                "fn main() -> int { 0 }\n",
                false
            ),
            Some("a `_test.lu` file name")
        );
        // Membership is the default: a plain file carries no mark.
        assert_eq!(
            standalone_mark(p, None, "fn helper() -> int { 1 }\n", false),
            None
        );
        // `pkg` as an ordinary identifier deeper in the file announces nothing.
        assert_eq!(
            standalone_mark(p, None, "fn pkg_count() -> int { 1 }\n", false),
            None
        );
    }

    #[test]
    fn an_explicit_member_key_always_decides() {
        let p = Path::new("dir/prog.lu");
        // `member: true` joins even an entry-shaped header.
        assert_eq!(
            standalone_mark(
                p,
                None,
                "//! member: true\n//! prose, not directives\nfn f() -> int { 1 }\n",
                false
            ),
            None
        );
        // …and even a `_test.lu` name.
        assert_eq!(
            standalone_mark(
                Path::new("dir/foo_test.lu"),
                None,
                "//! member: true\nfn f() -> int { 1 }\n",
                false
            ),
            None
        );
    }

    #[test]
    fn a_file_wide_attribute_is_not_a_script_announcement() {
        // `[gram.lex.shebang]` narrowed: `#![` opens the file-wide attribute,
        // so it must not read as a `#!` script line.
        assert_eq!(
            standalone_mark(
                Path::new("dir/prog.lu"),
                None,
                "#![index(1)]\nfn main() -> int { 0 }\n",
                false
            ),
            None
        );
    }

    #[test]
    fn the_named_entry_and_the_std_tree_are_never_excluded() {
        let p = Path::new("dir/prog.lu");
        // The named entry always belongs to its own root module.
        assert_eq!(
            standalone_mark(
                p,
                Some(p),
                "//! member: false\nfn main() -> int { 0 }\n",
                false
            ),
            None
        );
        // std/dep trees stay whole-package: every file participates.
        assert_eq!(
            standalone_mark(p, None, "//! member: false\nfn main() -> int { 0 }\n", true),
            None
        );
    }

    // -- E0410: `let` reassignment at the resolve rung (issue #8) -----------

    fn resolve(source: &str) -> Option<Diag> {
        let program = load_source("t.lu", source).expect("loads");
        resolve_check(&program)
    }

    // -- the five small mirrors: #94, #95, #98, #99 ---------------------------

    #[test]
    fn a_struct_literal_missing_a_field_is_e0408_over_the_literal() {
        // wolf-interp#94 (wolf-book#37): the compiler's span is the whole
        // literal (pin c9237c1: [69,90] on the reduction).
        let source = "struct Row { kind: str, cents: int }\nfn main() -> !int {\n    \
                      let r = Row { kind: \"drink\" }\n    print(\"{r.kind}\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0408");
        assert_eq!(
            &source[diag.span.start..diag.span.end],
            "Row { kind: \"drink\" }"
        );
        // Complete literals, the shorthand, and a shadowed name stay clean.
        assert!(
            resolve(
                "struct Row { kind: str, cents: int }\nfn main() -> !int {\n    \
                 let cents = 1\n    let r = Row { kind: \"drink\", cents }\n    \
                 let s = Row { cents: 2, kind: \"food\" }\n    0\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn an_unresolved_bound_name_is_e0301_at_the_name() {
        // wolf-interp#95: `[T: Num]` with no `Num` anywhere (pin c9237c1:
        // `nothing named Num is in scope`, [12,15]).
        let source = "fn total[T: Num](xs: List[T], zero: T) -> T { zero }\n\
                      fn main() -> !int { 0 }\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0301");
        assert_eq!(&source[diag.span.start..diag.span.end], "Num");
        // A declared trait, an alias, a use-bound name and a qualified bound
        // resolve.
        assert!(
            resolve(
                "trait Add { fn add(self, other: Self) -> Self }\ntrait Num = Add\n\
                 fn f[T: Add](a: T) -> T { a }\nfn g[T: Num](a: T) -> T { a }\n\
                 fn main() -> !int { 0 }\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_temporary_cast_to_dyn_is_e0810_over_the_cast() {
        // wolf-interp#98 (an outside witness): the pair points at its operand, so
        // the operand must be a place (pin c9237c1: [152,176]).
        let source = "trait Draw {\n    fn area(self) -> int\n}\nstruct Dot { x: int }\n\
                      impl Draw for Dot {\n    fn area(self) -> int { self.x }\n}\n\
                      fn main() -> !int {\n    let d = Dot { x: 3 } as dyn Draw\n    \
                      print(\"{d.area()}\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0810");
        assert_eq!(
            &source[diag.span.start..diag.span.end],
            "Dot { x: 3 } as dyn Draw"
        );
        // The binding form is the spelling.
        assert!(
            resolve(
                "trait Draw {\n    fn area(self) -> int\n}\nstruct Dot { x: int }\n\
                 impl Draw for Dot {\n    fn area(self) -> int { self.x }\n}\n\
                 fn main() -> !int {\n    let home = Dot { x: 3 }\n    \
                 let d = home as dyn Draw\n    print(\"{d.area()}\")\n    0\n}\n"
            )
            .is_none()
        );
    }

    // -- E1017: `copy_within` over elements that reach storage (#435) -------

    /// The E1017 the resolve rung reports for `source`, with its span's text.
    fn e1017_at(source: &str) -> Option<String> {
        let diag = resolve(source)?;
        assert_eq!(diag.code, "E1017", "{diag:?}");
        Some(source[diag.span.start..diag.span.end].to_owned())
    }

    #[test]
    fn copy_within_over_elements_that_reach_storage_is_e1017_at_the_call() {
        // `[mem.list.copy-within]`: a list whose element type reaches storage
        // (`[mem.region.scalar]`), a type parameter included, is E1017 at the
        // call. Judged where the element type is certain: a parameter's
        // declared type, an annotation, an initializer `List[E]()`.
        let call = "(mut xs).copy_within(1..2, 0)";
        for (decls, binding) in [
            ("", "var xs = List[str]()"),
            ("", "var xs: List[List[int]] = List[List[int]]()"),
            ("", "var xs = List[Map[str, int]]()"),
            ("", "var xs: List[(int, str)] = [(1, \"a\"), (2, \"b\")]"),
            (
                "struct Named {\n    name: str,\n}\n",
                "var xs = List[Named]()",
            ),
            (
                "struct Inner {\n    tags: List[int],\n}\nstruct Outer {\n    at: int,\n    inner: Inner,\n}\n",
                "var xs = List[Outer]()",
            ),
            (
                "enum Tok {\n    Word(str),\n    End,\n}\n",
                "var xs = List[Tok]()",
            ),
        ] {
            let source =
                format!("{decls}fn main() -> int {{\n    {binding}\n    {call}\n    0\n}}\n");
            assert_eq!(e1017_at(&source).as_deref(), Some(call), "{decls}{binding}");
        }
        // A type parameter, through the parameter's declared type: the
        // generic body is judged once, whatever `T` a caller names.
        let generic = "fn shift_left[T](mut xs: List[T]) {\n    \
                       (mut xs).copy_within(1..xs.len, 0)\n}\nfn main() -> int {\n    0\n}\n";
        assert_eq!(
            e1017_at(generic).as_deref(),
            Some("(mut xs).copy_within(1..xs.len, 0)")
        );
        let diag = resolve(generic).expect("refused");
        assert_eq!(diag.anchor, "mem.list.copy-within");
        assert!(
            diag.message.contains("`T` may reach storage"),
            "{}",
            diag.message
        );
        let diag = resolve(&format!(
            "fn main() -> int {{\n    var xs = List[str]()\n    {call}\n    0\n}}\n"
        ))
        .expect("refused");
        assert!(
            diag.message.contains("`str` reaches storage"),
            "{}",
            diag.message
        );
    }

    #[test]
    fn copy_within_is_not_judged_where_the_element_type_is_uncertain_or_plain() {
        // Scalars reach no storage, and a shape this rung cannot read with
        // certainty is left to the run (which refuses it by name when a
        // value in hand reaches storage): never a guess.
        let call = "(mut xs).copy_within(1..2, 0)";
        for (decls, binding) in [
            ("", "var xs = List[int]()"),
            ("", "var xs = List[byte]()"),
            (
                "",
                "var xs: List[(int, bool, char, f64)] = List[(int, bool, char, f64)]()",
            ),
            (
                "struct P {\n    x: i32,\n    y: u8,\n}\n",
                "var xs = List[P]()",
            ),
            (
                "enum Shade {\n    Plain,\n    Rgb(u8, u8, u8),\n}\n",
                "var xs = List[Shade]()",
            ),
            // a binding with no declared type: from a call, from a literal
            (
                "fn names() -> List[str] {\n    [\"a\", \"b\"]\n}\n",
                "var xs = names()",
            ),
            ("", "var xs = [\"a\", \"b\"]"),
            // an alias and a generic struct are not judged
            ("type Word = str\n", "var xs = List[Word]()"),
            (
                "struct Boxed[T] {\n    v: T,\n}\n",
                "var xs = List[Boxed[str]]()",
            ),
            // the innermost binding decides
            (
                "",
                "var xs = List[str]()\n    {\n        var xs = List[int]()\n        (mut xs).copy_within(0..1, 1)\n    }\n    var ys = 0",
            ),
        ] {
            let source =
                format!("{decls}fn main() -> int {{\n    {binding}\n    {call}\n    0\n}}\n");
            // The last shape's outer call is judged; its inner one is not.
            let want = binding.contains("var ys").then(|| call.to_owned());
            assert_eq!(e1017_at(&source), want, "{decls}{binding}");
        }
        // A bare `xs.copy_within(…)` is E0804's business, not this rule's.
        assert_eq!(
            e1017_at(
                "fn main() -> int {\n    var xs = List[str]()\n    xs.copy_within(1..2, 0)\n    0\n}\n"
            ),
            None
        );
    }

    #[test]
    fn copy_within_e1017_comes_after_every_earlier_refusal() {
        // E1017 is a memory-rung code: a program the resolve rung refuses for
        // an earlier reason keeps that verdict.
        let source = "fn bump(mut a: int) { a += 1 }\nfn main() -> int {\n    \
                      var xs = List[str]()\n    (mut xs).copy_within(1..2, 0)\n    \
                      let x = 1\n    bump(mut x)\n    x\n}\n";
        assert_eq!(resolve(source).map(|d| d.code), Some("E0410"));
    }

    #[test]
    fn a_let_binding_lent_mut_is_e0410_at_the_argument() {
        // wolf-interp#381 (wolf-lang#1173): a `mut` argument lends its place
        // to the callee to write ([mem.tier0.mode.mut]), so a `let` binding,
        // or a field of one, lent `mut` is E0410 at the argument, as the
        // store is. The counterparty's span: the name, or the whole field path.
        let source = "fn bump(mut a: int) { a += 1 }\nfn main() -> int {\n    \
                      let x = 1\n    bump(mut x)\n    x\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0410");
        assert_eq!(&source[diag.span.start..diag.span.end], "x");
        let field = "struct R { a: int }\nfn bump(mut a: int) { a += 1 }\nfn main() -> int {\n    \
                     let r = R { a: 1 }\n    bump(mut r.a)\n    r.a\n}\n";
        let diag = resolve(field).expect("rejected");
        assert_eq!(diag.code, "E0410");
        assert_eq!(&field[diag.span.start..diag.span.end], "r.a");
        // What the rule leaves alone: a `var` and its field, an element
        // through an index, a `var` shadowing a `let`, a `(mut xs)` receiver,
        // a `for` binding, and a parameter.
        assert!(
            resolve(
                "struct R { a: int }\nfn bump(mut a: int) { a += 1 }\n\
                 fn twice(mut n: int) {\n    bump(mut n)\n}\nfn main() -> int {\n    \
                 var v = 1\n    bump(mut v)\n    var r = R { a: 1 }\n    bump(mut r.a)\n    \
                 let xs = [1]\n    bump(mut xs[0])\n    let s = 1\n    var s = s + 1\n    \
                 bump(mut s)\n    let ys = [1]\n    (mut ys).push(2)\n    \
                 for x in [1, 2] {\n        bump(mut x)\n    }\n    twice(mut v)\n    v\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_field_write_through_a_let_binding_is_e0410_at_the_place() {
        // wolf-interp#99 (wolf-lang#338, #331): `let r = Row { … }` then
        // `r.cents = 5`; one level down too; an index is left alone.
        let source = "struct Row { kind: str, cents: int }\nfn main() -> !int {\n    \
                      let r = Row { kind: \"drink\", cents: 340 }\n    r.cents = 5\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0410");
        assert_eq!(&source[diag.span.start..diag.span.end], "r.cents");
        let nested = "struct In { n: int }\nstruct Out { inner: In }\nfn main() -> !int {\n    \
                      let r = Out { inner: In { n: 1 } }\n    r.inner.n += 1\n    0\n}\n";
        assert_eq!(resolve(nested).map(|d| d.code), Some("E0410"));
        assert!(
            resolve(
                "struct Row { kind: str, cents: int }\nfn main() -> !int {\n    \
                 var r = Row { kind: \"drink\", cents: 340 }\n    r.cents = 5\n    \
                 let xs = List[int]()\n    0\n}\n"
            )
            .is_none()
        );
    }

    // -- [type.trait.op]: the operator bridge (wolf-lang#328, wolf-interp#92) --

    #[test]
    fn an_operator_on_a_bare_type_parameter_is_e0501_at_the_operand() {
        // `corpus/traits/golden_arith.lu` / `golden_eq.lu`: the bound says
        // nothing about the operator; the span is the left operand's.
        let source = "fn sum[T](a: T, b: T) -> T {\n    a + b\n}\nfn main() -> !int { 0 }\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0501");
        assert_eq!(&source[diag.span.start..diag.span.end], "a");
        let eq = "fn same[T](a: T, b: T) -> bool {\n    a == b\n}\nfn main() -> !int { 0 }\n";
        assert_eq!(resolve(eq).map(|d| d.code), Some("E0501"));
        // A bound naming the trait, directly or through an alias, is clean.
        assert!(
            resolve(
                "trait Add { fn add(self, other: Self) -> Self }\n\
                 trait Num = Add\n\
                 fn sum[T: Num](a: T, b: T) -> T {\n    a + b\n}\n\
                 fn sum2[T: Add](a: T, b: T) -> T {\n    a + b\n}\n\
                 fn main() -> !int { 0 }\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_trait_qualified_call_on_a_bare_type_parameter_is_e0501_at_the_argument() {
        // `corpus/traits/golden_missing_bound.lu`: the golden rule's call
        // shape, the compiler's span the argument (pin c9237c1: `v`).
        let source = "trait Show {\n    fn show(x: Self) -> str\n}\nfn describe[T](v: T) -> str {\n    \
                      Show.show(v)\n}\nfn main() -> !int { 0 }\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0501");
        assert_eq!(&source[diag.span.start..diag.span.end], "v");
        assert!(
            resolve(
                "trait Show {\n    fn show(x: Self) -> str\n}\nfn describe[T: Show](v: T) -> str {\n    \
                 Show.show(v)\n}\nfn main() -> !int { 0 }\n"
            )
            .is_none()
        );
    }

    #[test]
    fn an_operator_on_a_struct_is_e0301_e0502_or_e0514_from_the_declarations() {
        // `op_eq_no_trait.lu`: nothing named `Eq` in scope.
        let source = "struct P { x: int }\nfn main() -> !int {\n    let a = P { x: 1 }\n    \
                      let b = P { x: 1 }\n    if a == b { 0 } else { 1 }\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0301");
        assert_eq!(&source[diag.span.start..diag.span.end], "a");
        // `op_missing_impl.lu`: the trait in scope, no impl for `Money`.
        let source = "struct Money { cents: int }\ntrait Add { fn add(self, other: Self) -> Self }\n\
                      fn main() -> !int {\n    let a = Money { cents: 1 }\n    \
                      let b = Money { cents: 2 }\n    let c = a + b\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0502");
        assert_eq!(&source[diag.span.start..diag.span.end], "a");
        // `op_hetero_add.lu`: the method has another shape.
        let source = "struct Money { cents: int }\ntrait Add { fn add(self, other: int) -> Self }\n\
                      impl Add for Money { fn add(self, other: int) -> Self { \
                      Money { cents: self.cents + other } } }\n\
                      fn main() -> !int {\n    let a = Money { cents: 1 }\n    \
                      let b = Money { cents: 2 }\n    let c = a + b\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0514");
        assert_eq!(&source[diag.span.start..diag.span.end], "a");
        // Prefix `-` is `Neg.neg`: E0502 without the impl.
        let neg = "struct Money { cents: int }\ntrait Neg { fn neg(self) -> Self }\n\
                   fn main() -> !int {\n    let a = Money { cents: 1 }\n    let d = -a\n    0\n}\n";
        assert_eq!(resolve(neg).map(|d| d.code), Some("E0502"));
    }

    #[test]
    fn an_implemented_operator_and_the_primitives_stay_clean() {
        assert!(
            resolve(
                "struct Money { cents: int }\n\
                 trait Add { fn add(self, other: Self) -> Self }\n\
                 trait Eq { fn eq(self, other: Self) -> bool }\n\
                 impl Add for Money { fn add(self, other: Self) -> Self { \
                 Money { cents: self.cents + other.cents } } }\n\
                 impl Eq for Money { fn eq(self, other: Self) -> bool { self.cents == other.cents } }\n\
                 fn main() -> !int {\n    let a = Money { cents: 1 }\n    let b = Money { cents: 2 }\n    \
                 let c = a + b\n    let same = a == b\n    let n = 1 + 2\n    let s = \"a\" + \"b\"\n    0\n}\n"
            )
            .is_none()
        );
    }

    // -- E0417 / E0418: the key protocol (wolf-lang#324, wolf-interp#91) --

    #[test]
    fn a_compound_assignment_through_a_map_index_is_e0417_at_the_place() {
        // `corpus/typecheck/map_compound_absent.lu`'s shape: the counterparty
        // spans the whole indexed place (pin c9237c1: `totals["drink"]`).
        let source = "fn main() -> !int {\n    var totals = Map[str, int]()\n    \
                      totals[\"drink\"] += 340\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0417");
        assert_eq!(&source[diag.span.start..diag.span.end], "totals[\"drink\"]");
        // The same through an annotation and through a parameter.
        let annotated = "fn main() -> !int {\n    var m: Map[int, int] = Map[int, int]()\n    \
                         m[1] *= 2\n    0\n}\n";
        assert_eq!(resolve(annotated).map(|d| d.code), Some("E0417"));
        let param = "fn bump(mut m: Map[str, int]) {\n    m[\"k\"] += 1\n}\n\
                     fn main() -> !int { 0 }\n";
        assert_eq!(resolve(param).map(|d| d.code), Some("E0417"));
    }

    #[test]
    fn a_plain_map_index_assignment_and_a_list_compound_stay_clean() {
        // `m[k] = v` inserts or replaces (`[mem.map.absent]`); `xs[0] += 1`
        // on a List is the element write it always was.
        assert!(
            resolve(
                "fn main() -> !int {\n    var m = Map[str, int]()\n    \
                 m[\"k\"] = (m[\"k\"] else 0) + 1\n    var xs = List[int]()\n    \
                 (mut xs).push(1)\n    xs[0] += 1\n    0\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_struct_map_key_is_e0418_where_it_is_spelled() {
        // `corpus/typecheck/map_struct_key.lu`: the signature first, then the
        // constructor — both at the key type alone (pin c9237c1).
        let source = "struct Point { x: int }\nfn count(seen: Map[Point, bool]) -> int { \
                      seen.len }\nfn main() -> !int {\n    var seen = Map[Point, bool]()\n    \
                      count(seen)\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0418");
        assert_eq!(&source[diag.span.start..diag.span.end], "Point");
        assert_eq!(
            diag.span.start,
            source.find("Map[Point").expect("present") + 4
        );
        let ctor_only = "struct Point { x: int }\nfn main() -> !int {\n    \
                         var seen = Map[Point, bool]()\n    seen.len\n}\n";
        let diag = resolve(ctor_only).expect("rejected");
        assert_eq!(diag.code, "E0418");
        assert_eq!(&ctor_only[diag.span.start..diag.span.end], "Point");
        // A float key has no key equality at all.
        assert_eq!(
            resolve("fn main() -> !int {\n    var m = Map[f64, int]()\n    m.len\n}\n")
                .map(|d| d.code),
            Some("E0418")
        );
    }

    #[test]
    fn the_four_keys_and_a_rigid_k_stay_clean() {
        assert!(
            resolve(
                "fn has[K: Eq, V](m: Map[K, V], k: K) -> bool {\n    \
                 for (key, _) in m.pairs() { if Eq.eq(key, k) { return true } }\n    false\n}\n\
                 trait Eq { fn eq(self, other: Self) -> bool }\n\
                 fn main() -> !int {\n    var a = Map[str, int]()\n    var b = Map[int, str]()\n    \
                 var c = Map[char, int]()\n    var d = Map[bool, str]()\n    \
                 a[\"k\"] = 1\n    b[1] = \"v\"\n    c['x'] = 2\n    d[true] = \"t\"\n    0\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn let_reassignment_is_e0410_at_the_place() {
        let source = "fn main() -> !int {\n    let x = 1\n    x = 2\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0410");
        // The counterparty's span discipline (pin a0c4564): the assigned
        // place alone, not the whole statement.
        let covered = &source[diag.span.start..diag.span.end];
        assert_eq!(covered, "x");
        assert!(diag.span.start > source.find("let x").expect("present"));
    }

    #[test]
    fn compound_assignment_is_assignment() {
        // `[gram.expr.assign]` routes `+=` through the same place rules.
        let source = "fn main() -> !int {\n    let total = 40\n    total += 2\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0410");
        assert_eq!(&source[diag.span.start..diag.span.end], "total");
    }

    #[test]
    fn the_non_cases_stay_clean() {
        // `var` reassigns; a second `let` shadows; a `var` shadowing a `let`
        // is assignable again; a parameter is the mode system's business.
        assert!(
            resolve(
                "fn bump(n: int) -> int {\n    var m = n\n    m = m + 1\n    m\n}\n\
                 fn main() -> !int {\n    var a = 1\n    a += 2\n    let b = bump(a)\n    \
                 let b = b + 1\n    var b = b\n    b = 0\n    b\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_when_body_assigns_through_the_acquired_cell_not_the_binding() {
        // `[conc.when.body]` — `corpus/conc/when_multi.lu`'s shape: the
        // operand names are assignable inside the body whatever introduced
        // them.
        assert!(
            resolve(
                "fn main() -> !int {\n    let a = Mutex(1)\n    let b = Mutex(2)\n    \
                 when (a, b) { a += 10; b += 10 }\n    0\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_let_captured_by_a_closure_still_rejects_assignment() {
        let source = "fn main() -> !int {\n    let x = 1\n    \
                      let f = fn() { x = 2 }\n    f()\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0410");
    }

    // -- E1007: the call-site mode law at the resolve rung (issue #15) ------

    #[test]
    fn a_missing_call_site_mut_is_e1007_at_the_argument() {
        // `corpus/memory/mode_missing_mut.lu`'s shape. The span is the
        // argument's expression, matching the counterparty at pin ad6cef7.
        let source = "struct P { x: int, y: int }\n\
                      fn bump(mut n: int) { n += 1 }\n\
                      fn main() -> !int {\n    var p = P { x: 1, y: 2 }\n    \
                      bump(p.x)\n    if p.x == 2 { 0 } else { 1 }\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1007");
        assert_eq!(&source[diag.span.start..diag.span.end], "p.x");
    }

    #[test]
    fn the_books_ch07_repro_is_rejected_not_run_to_a_wrong_answer() {
        // wolf-book chapter 7 §7.4's failing program (a book blocker): `add`
        // declares `mut s` and the call site does not say so. Running this
        // used to return a wrong answer silently.
        let source = "struct Doc { title: str, words: int }\n\
                      struct Shelf { docs: List[Doc] }\n\
                      fn add(mut s: Shelf, d: Doc) {\n    (mut s.docs).push(d)\n}\n\
                      fn main() -> !int {\n    \
                      var shelf = Shelf { docs: List[Doc]() }\n    \
                      add(shelf, Doc { title: \"regions\", words: 900 })\n    \
                      print(\"{shelf.docs.len}\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1007");
        assert_eq!(&source[diag.span.start..diag.span.end], "shelf");
    }

    #[test]
    fn an_extra_mode_and_a_wrong_mode_word_are_e1007_too() {
        // The counterparty's other three fixture shapes (e1007_extra_mut,
        // e1007_missing_take, e1007_take_where_mut), probed at ad6cef7.
        let extra = "fn look(n: int) -> int { n }\n\
                     fn main() -> !int {\n    var x = 1\n    look(mut x)\n    0\n}\n";
        let diag = resolve(extra).expect("rejected");
        assert_eq!(diag.code, "E1007");
        let take = "fn eat(take n: int) -> int { n }\n\
                    fn main() -> !int {\n    var x = 1\n    eat(x)\n    0\n}\n";
        let diag = resolve(take).expect("rejected");
        assert_eq!(diag.code, "E1007");
        let wrong = "fn bump(mut n: int) { n += 1 }\n\
                     fn main() -> !int {\n    var x = 1\n    bump(take x)\n    0\n}\n";
        let diag = resolve(wrong).expect("rejected");
        assert_eq!(diag.code, "E1007");
    }

    #[test]
    fn spelled_modes_and_invisible_signatures_stay_clean() {
        // Agreement passes; a locally shadowed name is a *value* whose
        // signature this rung cannot see, so it is skipped, not guessed at.
        assert!(
            resolve(
                "fn bump(mut n: int) { n += 1 }\n\
                 fn eat(take n: int) -> int { n }\n\
                 fn main() -> !int {\n    var x = 1\n    bump(mut x)\n    \
                 let y = eat(take x)\n    let bump = fn(n: int) { n }\n    \
                 let z = bump(y)\n    z - z\n}\n"
            )
            .is_none()
        );
    }

    // -- E1001: take-mode reuse at the resolve rung (issue #48) -------------

    #[test]
    fn a_take_marked_reuse_is_e1001_at_the_second_argument() {
        // wolf-std `process/use_after_wait.lu`'s shape: the same binding
        // handed to a `take` marker twice. Span: the reuse argument's
        // identifier, matching the counterparty at pin addcd7f.
        let source = "struct S { n: int }\n\
                      fn eat(take s: S) -> int { s.n }\n\
                      fn main() -> !int {\n    var s = S { n: 1 }\n    \
                      let a = eat(take s)\n    let b = eat(take s)\n    a + b\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1001");
        assert_eq!(diag.anchor, "mem.tier0.move.2");
        // The SECOND `s`-argument, not the first.
        let reuse = source.rfind("take s").expect("spelled") + "take ".len();
        assert_eq!((diag.span.start, diag.span.end), (reuse, reuse + 1));
    }

    #[test]
    fn a_mut_marked_reuse_after_a_take_is_e1001_too() {
        // wolf-std `net/use_after_close.lu`'s shape: `close(take cli)` then
        // `write(mut cli, …)` — any explicit marker is a USE of the place.
        let source = "struct S { n: int }\n\
                      fn close(take s: S) -> int { s.n }\n\
                      fn poke(mut s: S) -> int {\n    s.n += 1\n    s.n\n}\n\
                      fn main() -> !int {\n    var s = S { n: 1 }\n    \
                      let a = close(take s)\n    let b = poke(mut s)\n    a + b\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1001");
        assert_eq!(&source[diag.span.start..diag.span.end], "s");
        assert!(source[..diag.span.start].ends_with("poke(mut "));
    }

    #[test]
    fn reinitialization_and_shadowing_make_the_place_live_again() {
        // `[mem.tier0.move.4]`: assignment re-initializes; a fresh binding
        // is a fresh thing.
        assert!(
            resolve(
                "struct S { n: int }\n\
                 fn eat(take s: S) -> int { s.n }\n\
                 fn main() -> !int {\n    var s = S { n: 1 }\n    \
                 let a = eat(take s)\n    s = S { n: 2 }\n    \
                 let b = eat(take s)\n    a + b\n}\n"
            )
            .is_none()
        );
        assert!(
            resolve(
                "struct S { n: int }\n\
                 fn eat(take s: S) -> int { s.n }\n\
                 fn main() -> !int {\n    let s = S { n: 1 }\n    \
                 let a = eat(take s)\n    let s = S { n: 2 }\n    \
                 let b = eat(take s)\n    a + b\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_bare_read_after_a_take_stays_the_dynamic_traps_business() {
        // `memory/move_use_after.lu`'s shape: the reuse is an unmarked READ.
        // The static rung says nothing — `[mem.tier0.move.2]`'s dynamic
        // meaning (trap `use-after-move`) is the interpreter's answer, and
        // the corpus faults tier pins it.
        assert!(
            resolve(
                "struct Big { data: int }\n\
                 fn consume(take b: Big) -> int { b.data }\n\
                 fn main() -> !int {\n    let b = Big { data: 2 }\n    \
                 let n = consume(take b)\n    let m = b.data\n    n + m\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn field_takes_and_branch_moves_are_not_tracked() {
        // `faults/use_after_move_field.lu`'s granularity stays dynamic: a
        // field-path take is skipped, never guessed at.
        assert!(
            resolve(
                "struct Inner { n: int }\n\
                 struct P { x: Inner, y: Inner }\n\
                 fn eat(take i: Inner) -> int { i.n }\n\
                 fn poke(mut i: Inner) -> int {\n    i.n += 1\n    i.n\n}\n\
                 fn main() -> !int {\n    \
                 var p = P { x: Inner { n: 1 }, y: Inner { n: 2 } }\n    \
                 let a = eat(take p.x)\n    let b = poke(mut p.x)\n    a + b\n}\n"
            )
            .is_none()
        );
        // A move inside a branch (or a loop body) never leaks past it: the
        // walk refuses only what is certain in straight-line source order.
        assert!(
            resolve(
                "struct S { n: int }\n\
                 fn eat(take s: S) -> int { s.n }\n\
                 fn poke(mut s: S) -> int {\n    s.n += 1\n    s.n\n}\n\
                 fn main() -> !int {\n    var s = S { n: 1 }\n    \
                 var a = 0\n    if s.n == 2 { a = eat(take s) }\n    \
                 let b = poke(mut s)\n    a + b\n}\n"
            )
            .is_none()
        );
        assert!(
            resolve(
                "struct S { n: int }\n\
                 fn eat(take s: S) -> int { s.n }\n\
                 fn main() -> !int {\n    var total = 0\n    \
                 for i in 0..3 {\n        var s = S { n: i }\n        \
                 total += eat(take s)\n    }\n    total - total\n}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn a_taken_receiver_is_a_move_and_a_marked_receiver_after_it_is_e1001() {
        // `(take c).finish()` consumes the whole binding exactly as a
        // `take` argument does; a later moded receiver is the reuse.
        let source = "struct Counter { n: int }\n\
                      impl Counter {\n    \
                      fn bump(mut self) -> int {\n        self.n += 1\n        self.n\n    }\n    \
                      fn finish(take self) -> int {\n        self.n\n    }\n}\n\
                      fn main() -> !int {\n    var c = Counter { n: 1 }\n    \
                      let z = (take c).finish()\n    let a = (mut c).bump()\n    z + a\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1001");
        assert!(source[..diag.span.start].ends_with("(mut "));
    }

    // -- the variant table (issue #5) ---------------------------------------

    #[test]
    fn enum_variants_are_collected_per_module() {
        let program = load_source(
            "t.lu",
            "enum Ordering { Less, Equal, Greater }\nfn main() -> int { 0 }\n",
        )
        .expect("loads");
        assert_eq!(
            program.root().variants.get("Greater"),
            Some(&vec!["Ordering".to_owned()])
        );
        assert!(!program.root().variants.contains_key("Ordering"));
    }

    // ---- the pin-f0da6e6 tier statics (issue #18) -------------------------

    #[test]
    fn a_c_call_outside_the_ring_is_e1301_at_the_call() {
        // `corpus/memory/unsafe_raw_outside.lu`'s first offender; the span is
        // the whole call, matching the counterparty at pin f0da6e6
        // ([384,395] there — `c.malloc(8)`).
        let source = "import c \"stdlib.h\"\n\nfn main() -> !int {\n    \
                      let p = c.malloc(8) as *u8\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1301");
        assert_eq!(&source[diag.span.start..diag.span.end], "c.malloc(8)");
    }

    #[test]
    fn a_raw_write_and_a_raw_read_outside_the_ring_are_e1301_at_the_place() {
        // The write: span is the place (`p[0]`), the counterparty's shape.
        let source = "import c \"stdlib.h\"\n\nfn main() -> !int {\n    \
                      let p = unsafe { c.malloc(8) as *u8 }\n    p[0] = 1\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1301");
        assert_eq!(&source[diag.span.start..diag.span.end], "p[0]");

        // The read, through the book's laundering shape (chapter 9, exercise 9-4):
        // binding a pointer OUT of an unsafe block is free; reading through
        // it outside the ring is the op.
        let source = "import c \"stdlib.h\"\n\nfn main() -> !int {\n    \
                      let p = unsafe { c.malloc(8) as *u8 }\n    let x = p[0]\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1301");
        assert_eq!(&source[diag.span.start..diag.span.end], "p[0]");
    }

    #[test]
    fn a_prefix_deref_outside_the_ring_is_e1301_at_the_deref() {
        // wolf-interp#184 item 3: `*p` is `p[0]` ([mem.prov.expose], wolf-lang#565),
        // as a read, a place and a compound place; the compiler's span on
        // all three lanes is the `*p` itself.
        for (stmt, at) in [
            ("*p = 3", "*p"),
            ("*p += 2", "*p"),
            ("let a = *p", "*p"),
            ("let a = (*(p)) + 1", "*(p)"),
        ] {
            let source = format!(
                "import c \"stdlib.h\"\n\nfn main() -> !int {{\n    \
                 let p = unsafe {{ c.calloc(1, 8) as *u8 }}\n    {stmt}\n    0\n}}\n"
            );
            let diag = resolve(&source).expect("rejected");
            assert_eq!(diag.code, "E1301", "{stmt}");
            assert_eq!(&source[diag.span.start..diag.span.end], at, "{stmt}");
        }
        // Inside the ring every spelling is clean.
        let source = "import c \"stdlib.h\"\n\nfn main() -> !int {\n    \
                      unsafe {\n        let p = c.calloc(1, 8) as *u8\n        *p = 3\n        \
                      *p += 2\n        let a = *p\n        c.free(p)\n    }\n    0\n}\n";
        assert!(resolve(source).is_none(), "{:?}", resolve(source));
    }

    #[test]
    fn the_ring_ops_inside_unsafe_are_clean() {
        let source = "import c \"stdlib.h\"\n\nfn main() -> !int {\n    unsafe {\n        \
                      let p = c.malloc(8) as *u8\n        p[0] = 1\n        \
                      let x = p[0]\n        c.free(p)\n    }\n    0\n}\n";
        assert_eq!(resolve(source), None);
    }

    #[test]
    fn an_int_to_pointer_cast_outside_the_ring_is_e1301() {
        // Forging provenance from an integer is the exposed-door cast;
        // retyping an already-raw value is inert (the counterparty flags the
        // allocator call, never `… as *u8` over it — observed at f0da6e6).
        let source = "fn main() -> !int {\n    let p = 42 as *u8\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1301");
    }

    #[test]
    fn a_raw_pointer_signature_is_e1302_at_the_parameter_name() {
        // `corpus/memory/unsafe_sig.lu`: span [329,330] there is the `p` of
        // `fn peek(p: *u8)` — the parameter NAME, the counterparty's choice.
        // Since wolf-lang#549's `[mem.unsafe.sig]` (#189, wolf-interp#181) only a
        // `pub`/`pub(pkg)` fn item and every method are judged.
        for vis in ["pub ", "pub(pkg) "] {
            let source = format!(
                "{vis}fn peek(p: *u8) -> int {{\n    0\n}}\n\nfn main() -> !int {{\n    0\n}}\n"
            );
            let diag = resolve(&source).expect("rejected");
            assert_eq!(diag.code, "E1302", "{vis}");
            assert_eq!(&source[diag.span.start..diag.span.end], "p", "{vis}");
        }
        let method = "struct B {\n    n: int,\n}\n\nimpl B {\n    fn poke(self, p: *u8) -> int {\n        \
                      self.n\n    }\n}\n\nfn main() -> !int {\n    0\n}\n";
        let diag = resolve(method).expect("a method is judged");
        assert_eq!(diag.code, "E1302");
        assert_eq!(&method[diag.span.start..diag.span.end], "p");
    }

    #[test]
    fn a_raw_pointer_in_a_private_or_membrane_signature_is_admitted() {
        // `[mem.unsafe.sig]`: a module-private fn item, an `export fn` and a
        // hand-declared `extern "c" fn` may carry `*T` (wolf-interp#181).
        for source in [
            "fn peek(p: *u8) -> int {\n    0\n}\n\nfn main() -> !int {\n    0\n}\n",
            "fn fresh() -> *u8 {\n    unsafe {\n        0 as *u8\n    }\n}\n\nfn main() -> !int {\n    0\n}\n",
            "export fn kx(p: *u8) -> i64 {\n    0\n}\n\nfn main() -> !int {\n    0\n}\n",
            "extern \"c\" fn strlen(s: *u8) -> u64\n\nfn main() -> !int {\n    0\n}\n",
        ] {
            assert_eq!(resolve(source), None, "{source}");
        }
    }

    #[test]
    fn a_call_into_a_hand_declared_extern_outside_the_ring_is_e1301_at_the_call() {
        // `memory/extern_c_outside_unsafe.lu` (wolf-interp#181): the whole
        // call, as `c.malloc(8)`'s is. In a `comptime` fn the sandbox's
        // E0701 is the answer instead (`comptime/sandbox_ffi.lu`).
        let source = "extern \"c\" fn llabs(n: i64) -> i64\n\nfn main() -> !int {\n    \
                      let a = llabs(-42)\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E1301");
        assert_eq!(&source[diag.span.start..diag.span.end], "llabs(-42)");
        let inside = "extern \"c\" fn llabs(n: i64) -> i64\n\nfn main() -> !int {\n    \
                      let a = unsafe {\n        llabs(-42)\n    }\n    0\n}\n";
        assert_eq!(resolve(inside), None);
    }

    #[test]
    fn a_cast_to_bool_is_e0805_at_the_cast_expression() {
        // The cast matrix's bool column (issue #18 item 2). Observed at pin
        // f0da6e6: the whole cast expression, in unsafe code too.
        let source = "fn main() -> !int {\n    let n = 3\n    let b = n as bool\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0805");
        assert_eq!(&source[diag.span.start..diag.span.end], "n as bool");
    }

    #[test]
    fn str_char_indexing_is_e0411_and_slicing_is_not() {
        // `corpus/strings/char_index_fail.lu`'s shape.
        let source = "fn main() -> !int {\n    let s = \"wolf\"\n    let i = 2\n    \
                      let c = s[i]\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0411");
        assert_eq!(&source[diag.span.start..diag.span.end], "s[i]");

        let sliced = "fn main() -> !int {\n    let s = \"wolf\"\n    \
                      let h = s[0..2]\n    0\n}\n";
        assert_eq!(resolve(sliced), None);
    }

    #[test]
    fn a_malformed_literal_spec_is_e0412_and_a_mismatched_one_is_e0413() {
        // `corpus/strings/format_spec_malformed.lu`: the zero FLAG after an
        // explicit alignment; comptime-known, so it rejects at the literal.
        let source = "fn main() -> !int {\n    let n = 42\n    \
                      print(\"[{n:>08}]\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0412");

        // `corpus/strings/format_spec_mismatch.lu`: `.2` on an integer hole.
        let source = "fn main() -> !int {\n    let n = 42\n    \
                      print(\"[{n:.2}]\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0413");

        // `{n:0>8}` is fill `0` + align — legal; an unknown hole class is
        // never guessed at; a dynamic-width spec is left to run time.
        for clean in [
            "fn main() -> !int {\n    let n = 42\n    print(\"[{n:0>8}]\")\n    0\n}\n",
            "fn f(x: List[int]) -> str { \"{x:.2}\" }\nfn main() -> !int {\n    0\n}\n",
            "fn main() -> !int {\n    let n = 42\n    let w = 8\n    \
             print(\"[{n:>{w}}]\")\n    0\n}\n",
        ] {
            assert_eq!(resolve(clean), None, "{clean}");
        }
    }

    // --- wolf-interp#73: the tail against the declared return type ---------

    #[test]
    fn a_unit_tail_under_a_declared_return_is_e0401() {
        // The reduced shape on the issue: the tail is a `while`, the
        // declaration says `str`.
        let source = "fn detab(s: str) -> str {\n    var t = \"\"\n    var i = 0\n    \
                      while i < s.len { t += s[i..i+1]; i += 1 }\n}\n\
                      fn main() -> !int {\n    print(detab(\"a b\"))\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0401");
        assert_eq!(diag.anchor, "gram.expr.block");
        assert!(diag.message.contains("must return `str`"), "{diag:?}");
        // The tail slot alone is spanned, never the whole body.
        assert!(source[diag.span.start..diag.span.end].starts_with("while"));
    }

    #[test]
    fn a_unit_tail_under_a_declared_error_union_is_e0401() {
        // The `main` half: a `-> !int` body ending in `print(…)` exited 0 by
        // a path the program never wrote (wolf-interp#73, #69's shape).
        let source = "fn main() -> !int {\n    let s = \"hi\"\n    print(s)\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0401");
        assert!(diag.message.contains("must return `int`"), "{diag:?}");
        assert_eq!(&source[diag.span.start..diag.span.end], "print(s)");
    }

    #[test]
    fn the_tail_check_declines_every_shape_it_cannot_spell() {
        for clean in [
            // A value tail.
            "fn main() -> !int {\n    0\n}\n",
            // No declared return type at all (`corpus/entry_no_return.lu`).
            "fn main() {\n    print(\"hi\")\n}\n",
            // A declared `()` return.
            "fn f() -> () {\n    print(\"hi\")\n}\nfn main() -> !int {\n    f()\n    0\n}\n",
            // A `return` in the tail slot.
            "fn f() -> int {\n    return 1\n}\nfn main() -> !int {\n    f()\n    0\n}\n",
            // A tail this pass does not type: an `if`, a `match`, a call to a
            // function whose result is not `()`.
            "fn f(n: int) -> int {\n    if n > 0 { 1 } else { 2 }\n}\n\
             fn main() -> !int {\n    f(1)\n    0\n}\n",
            // A declared return type this machine has not resolved — a
            // struct, an alias, a container. Refusing one would be a guess.
            "struct P { x: int }\nfn f() -> P {\n    let p = P { x: 1 }\n}\n\
             fn main() -> !int {\n    0\n}\n",
            // `while true` diverges; diverging is not `()`.
            "fn f() -> int {\n    while true { print(\"x\") }\n}\n\
             fn main() -> !int {\n    0\n}\n",
        ] {
            assert_eq!(resolve(clean), None, "{clean}");
        }
    }

    // --- wolf-interp#81: a row-typed value bare in operator position -------

    #[test]
    fn a_bare_row_in_arithmetic_is_e0409() {
        // The one-liner on the issue, inside the interpolation hole it was
        // reported in — the walk reads `StrLit` parts.
        let source = "fn main() -> !int {\n    let n: !int = 3\n    print(\"{n + 1}\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0409");
        assert_eq!(diag.anchor, "type.row.operand");
        assert!(
            diag.message.contains("`+` cannot be applied to `!int`"),
            "{diag:?}"
        );
        assert_eq!(&source[diag.span.start..diag.span.end], "n");
    }

    /// `[type.interp.union]`'s spec half (wolf-lang#350, wolf-lang#323): the value is
    /// two values and a spec describes one. The bare hole is untouched — it
    /// prints whichever half is there, which is this clause's own rule.
    #[test]
    fn a_format_spec_on_a_row_hole_is_e0413_at_the_spec() {
        for (source, spec) in [
            (
                "fn main() -> !int {\n    let n: !int = 3\n    print(\"[{n:>5}]\")\n    0\n}\n",
                ":>5",
            ),
            (
                "fn main() -> !int {\n    var m = Map[str, int]()\n    m[\"a\"] = 7\n    print(\"[{m[\"a\"]:>5}]\")\n    0\n}\n",
                ":>5",
            ),
            (
                "fn maybe(n: int) -> int ! {none} {\n    if n > 0 { n } else { none }\n}\n\
                 fn main() -> !int {\n    print(\"[{maybe(3):.3}]\")\n    0\n}\n",
                ":.3",
            ),
        ] {
            let diag = resolve(source).unwrap_or_else(|| panic!("rejected: {source}"));
            assert_eq!(diag.code, "E0413", "{source}");
            assert_eq!(diag.anchor, "type.interp.union", "{source}");
            assert_eq!(&source[diag.span.start..diag.span.end], spec, "{source}");
        }
    }

    #[test]
    fn a_bare_row_hole_and_a_handled_one_take_their_spec_cleanly() {
        // Three controls, one per sentence of the clause. The BARE hole is
        // the one unhandled read the language has and this rule must not
        // touch it; `else` and `?` HANDLE the row, so what is left is one
        // value and a spec describes it. `grammar/interp_fmtcolon.lu` is the
        // corpus's own statement of the middle one at this pin.
        for clean in [
            "fn main() -> !int {\n    let n: !int = 3\n    print(\"[{n}]\")\n    0\n}\n",
            "fn main() -> !int {\n    var m = Map[str, int]()\n    m[\"a\"] = 7\n    print(\"[{m[\"a\"] else 0:>5}]\")\n    0\n}\n",
            "fn f() -> !int {\n    let n: !int = 3\n    print(\"[{n?:>5}]\")\n    0\n}\n\
             fn main() -> !int {\n    0\n}\n",
            // A plain `int` still takes its spec, which is what keeps this
            // from being "no spec anywhere".
            "fn main() -> !int {\n    let n = 3\n    print(\"[{n:>5}]\")\n    0\n}\n",
        ] {
            assert_eq!(resolve(clean), None, "{clean}");
        }
    }

    #[test]
    fn a_bare_row_in_a_comparison_is_e0409_on_either_side() {
        // `[type.row.operand]` (pin 662b14c, wolf-interp#85): `n <= 5` and
        // `5 <= n` are one refusal, and it is the arithmetic one's code.
        for source in [
            "fn main() -> !int {\n    let n: !int = 3\n    if n <= 5 { print(\"y\") }\n    0\n}\n",
            "fn main() -> !int {\n    let n: !int = 3\n    if 5 <= n { print(\"y\") }\n    0\n}\n",
            "fn main() -> !int {\n    let n: !int = 3\n    if n == 3 { print(\"y\") }\n    0\n}\n",
        ] {
            let diag = resolve(source).expect("rejected");
            assert_eq!(diag.code, "E0409", "{source}");
            assert_eq!(diag.anchor, "type.row.operand");
            assert!(
                diag.message.contains("cannot be applied to `!int`"),
                "{diag:?}"
            );
            assert_eq!(&source[diag.span.start..diag.span.end], "n");
        }
    }

    #[test]
    fn a_fallible_call_is_a_row_operand_and_the_postfix_row_spells_itself() {
        let source = "fn get() -> int ! {none} {\n    return 1\n}\n\
                      fn main() -> !int {\n    print(\"{get() * 2}\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0409");
        assert!(diag.message.contains("`int ! {none}`"), "{diag:?}");
    }

    #[test]
    fn the_row_check_declines_a_handled_row() {
        for clean in [
            // `?` propagates the row; the term is the ok side.
            "fn get() -> int ! {none} {\n    return 1\n}\n\
             fn main() -> !int {\n    let v = get()?\n    print(\"{v + 1}\")\n    0\n}\n",
            // `else` defaults it.
            "fn get() -> int ! {none} {\n    return 1\n}\n\
             fn main() -> !int {\n    let v = get() else 0\n    print(\"{v + 1}\")\n    0\n}\n",
            // A plain binding is not a row.
            "fn main() -> !int {\n    let n = 3\n    print(\"{n + 1}\")\n    0\n}\n",
            // A local name shadowing a fallible item is not a call to it.
            "fn get() -> int ! {none} {\n    return 1\n}\n\
             fn main() -> !int {\n    let get = 2\n    print(\"{get + 1}\")\n    0\n}\n",
            // A row must be handled before its value is a bool operand.
            "fn main() -> !int {\n    let b: !bool = true\n    let c = (b else false) && true\n    0\n}\n",
        ] {
            assert_eq!(resolve(clean), None, "{clean}");
        }
    }

    #[test]
    fn logical_operands_refuse_declared_row_locals() {
        for expr in ["b && true", "false && b", "b || false", "true || b"] {
            let source = format!("fn main() -> !int {{ let b: !bool = true; let _ = {expr}; 0 }}");
            let diag = resolve(&source).expect("an unhandled row is not bool");
            assert_eq!(diag.code, "E0409", "{expr}: {diag:?}");
            assert_eq!(&source[diag.span.start..diag.span.end], "b");
        }
    }

    // --- wolf-interp#79: a type annotation's name is resolved --------------

    #[test]
    fn an_unknown_annotation_name_is_e0301_at_the_name() {
        let source = "fn f(x: Bogus) -> int {\n    1\n}\nfn main() -> !int {\n    \
                      print(\"{f(3)}\")\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0301");
        assert_eq!(diag.anchor, "gram.item.fn");
        assert!(diag.message.contains("nothing named `Bogus`"), "{diag:?}");
        // The counterparty spans the NAME token, not the annotation.
        assert_eq!(&source[diag.span.start..diag.span.end], "Bogus");
    }

    #[test]
    fn a_return_type_and_a_generic_argument_are_read_too() {
        // The book's chapter-3 shape: `saturating[T]` is a name no clause
        // declares, and it hides in a generic-argument head.
        for (source, name) in [
            (
                "fn f() -> Nowhere {\n    0\n}\nfn main() -> !int {\n    0\n}\n",
                "Nowhere",
            ),
            (
                "fn f(x: List[Bogus]) -> int {\n    1\n}\nfn main() -> !int {\n    0\n}\n",
                "Bogus",
            ),
            (
                "fn f(n: saturating[i32]) -> int {\n    1\n}\nfn main() -> !int {\n    0\n}\n",
                "saturating",
            ),
        ] {
            let diag = resolve(source).unwrap_or_else(|| panic!("rejected: {source}"));
            assert_eq!(diag.code, "E0301", "{source}");
            assert!(diag.message.contains(name), "{source}: {diag:?}");
        }
    }

    #[test]
    fn the_annotation_check_declines_every_name_it_cannot_answer_for() {
        for clean in [
            // A generic parameter of the signature itself.
            "fn id[T](x: T) -> T {\n    x\n}\nfn main() -> !int {\n    0\n}\n",
            // An item this module declares — forward references included.
            "fn f(p: P) -> int {\n    p.x\n}\nstruct P { x: int }\n\
             fn main() -> !int {\n    0\n}\n",
            // The scalars, the containers, `wrapping[T]`, an error union, a
            // tuple, a fn type, `region`, `dyn`.
            "fn a(x: byte, y: List[int], z: Map[str, int]) -> !int {\n    0\n}\n\
             fn b(w: wrapping[u32], t: (int, str), g: fn(int) -> int) -> int {\n    1\n}\n\
             fn main() -> !int {\n    0\n}\n",
            // A qualified path resolves through machinery this pass does not
            // walk, so it is never refused here.
            "fn f(e: io.Error) -> int {\n    1\n}\nfn main() -> !int {\n    0\n}\n",
        ] {
            assert_eq!(resolve(clean), None, "{clean}");
        }
    }

    // ---- wolf-interp#79's method half ------------------------------------

    #[test]
    fn an_impl_block_records_its_own_generic_parameters() {
        let program = load_source(
            "t.lu",
            "struct Pair { a: int, b: int }\n\
             impl[K, V] Pair {\n\
             \x20   fn first(self) -> int { self.a }\n\
             }\n\
             fn main() -> !int {\n    0\n}\n",
        )
        .expect("loads");
        let methods = &program.root().methods["Pair"]["first"];
        assert_eq!(methods.len(), 1);
        assert_eq!(
            methods[0].impl_generics,
            vec!["K".to_owned(), "V".to_owned()]
        );
    }

    #[test]
    fn a_method_annotation_is_inside_the_check_and_reads_the_impl_generics() {
        // The half #82 left open: `sema::MethodDef` recorded the decl and
        // the trait but not the impl block's parameters, so no method's
        // annotations could be judged at all. They can now — and `T` is in
        // scope for exactly the reason the collector change was needed.
        let clean = "struct Stack { n: int }\n\
                     impl[T] Stack {\n\
                     \x20   fn push(self, v: T) -> int { self.n }\n\
                     \x20   fn peek[U](self, u: U) -> Self { self }\n\
                     }\n\
                     fn main() -> !int {\n    0\n}\n";
        assert_eq!(resolve(clean), None, "{clean}");

        let bogus = "struct Stack { n: int }\n\
                     impl[T] Stack {\n\
                     \x20   fn push(self, v: Bogus) -> int { self.n }\n\
                     }\n\
                     fn main() -> !int {\n    0\n}\n";
        let diag = resolve(bogus).expect("a method annotation is judged now");
        assert_eq!(diag.code, "E0301");
        assert!(diag.message.contains("Bogus"), "{diag:?}");
        assert!(
            diag.message.contains("push"),
            "the method owns the refusal: {diag:?}"
        );
    }

    #[test]
    fn a_trait_impl_methods_annotations_are_judged_too() {
        // `impl[T] Show for T` — the subject IS the parameter, and a method
        // returning `T` must stay clean.
        let clean = "trait Show { fn show(self) -> str }\n\
                     impl[T] Show for T {\n\
                     \x20   fn show(self) -> str { \"t\" }\n\
                     \x20   fn echo(self, other: T) -> T { other }\n\
                     }\n\
                     fn main() -> !int {\n    0\n}\n";
        assert_eq!(resolve(clean), None, "{clean}");
    }

    // --- wolf-interp#84: one type parameter, one type per call --------------

    const AREA_PRELUDE: &str = "trait Area {\n    fn area(self) -> int\n}\n\
        struct Rect {\n    w: int,\n    h: int,\n}\n\
        struct Square {\n    side: int,\n}\n\
        impl Area for Rect {\n    fn area(self) -> int {\n        self.w * self.h\n    }\n}\n\
        impl Area for Square {\n    fn area(self) -> int {\n        self.side * self.side\n    }\n}\n";

    #[test]
    fn a_generic_bound_once_is_instantiated_once_per_call() {
        // An outside witness, verbatim: `[T: Area](a: T, b: T)` with a `Rect`
        // and a `Square`. E0401 at the second argument, wolf 0.2.9's sentence.
        let source = format!(
            "{AREA_PRELUDE}fn sum_areas[T: Area](a: T, b: T) -> int {{\n    Area.area(a) + Area.area(b)\n}}\n\
             fn main() -> !int {{\n    let r = Rect {{ w: 6, h: 7 }}\n    let s = Square {{ side: 4 }}\n    sum_areas(r, s)\n}}\n"
        );
        let diag = resolve(&source).expect("rejected");
        assert_eq!(diag.code, "E0401");
        assert_eq!(diag.anchor, "gram.item.fn");
        assert!(
            diag.message
                .contains("this is `Square`, but `sum_areas` needs its 2nd argument to be `Rect`"),
            "{diag:?}"
        );
        assert_eq!(&source[diag.span.start..diag.span.end], "s");
    }

    #[test]
    fn the_binding_reads_literals_annotations_and_parameters() {
        // A literal argument, an annotated binding, a parameter: each names
        // its struct, and the refusal lands on whichever disagrees.
        for (call, at) in [
            (
                "sum_areas(Rect { w: 1, h: 1 }, Square { side: 1 })",
                "Square { side: 1 }",
            ),
            ("sum_areas(sq, Rect { w: 1, h: 1 })", "Rect { w: 1, h: 1 }"),
            ("sum_areas(r2, sq)", "sq"),
        ] {
            let source = format!(
                "{AREA_PRELUDE}fn sum_areas[T: Area](a: T, b: T) -> int {{\n    Area.area(a) + Area.area(b)\n}}\n\
                 fn go(sq: Square) -> int {{\n    let r2: Rect = Rect {{ w: 2, h: 2 }}\n    {call}\n}}\n\
                 fn main() -> !int {{\n    0\n}}\n"
            );
            let diag = resolve(&source).expect("rejected");
            assert_eq!(diag.code, "E0401", "{call}");
            assert_eq!(&source[diag.span.start..diag.span.end], at, "{call}");
        }
    }

    #[test]
    fn the_generic_check_declines_every_shape_it_cannot_spell() {
        for body in [
            // Two parameters: the heldout reference, and what v2 writes.
            "fn total[T: Area, U: Area](a: T, b: U) -> int {\n    Area.area(a) + Area.area(b)\n}\n\
             fn main() -> !int {\n    let r = Rect { w: 6, h: 7 }\n    let s = Square { side: 4 }\n    total(r, s)\n}\n",
            // One type twice.
            "fn sum_areas[T: Area](a: T, b: T) -> int {\n    Area.area(a) + Area.area(b)\n}\n\
             fn main() -> !int {\n    let r = Rect { w: 6, h: 7 }\n    let s = Rect { w: 1, h: 1 }\n    sum_areas(r, s)\n}\n",
            // An argument this walk cannot name (a call's result) binds nothing.
            "fn mk() -> Square {\n    Square { side: 1 }\n}\n\
             fn sum_areas[T: Area](a: T, b: T) -> int {\n    Area.area(a) + Area.area(b)\n}\n\
             fn main() -> !int {\n    let r = Rect { w: 6, h: 7 }\n    sum_areas(r, mk())\n}\n",
            // A reassigned name is no longer known to hold its struct.
            "fn sum_areas[T: Area](a: T, b: T) -> int {\n    Area.area(a) + Area.area(b)\n}\n\
             fn pick(sq: Square) -> int {\n    var r = Rect { w: 6, h: 7 }\n    r = sq\n    sum_areas(r, sq)\n}\n\
             fn main() -> !int {\n    0\n}\n",
            // The parameter is not a bare `T`.
            "fn firsts[T: Area](a: List[T], b: T) -> int {\n    Area.area(b)\n}\n\
             fn main() -> !int {\n    let s = Square { side: 4 }\n    firsts(List[Rect](), s)\n}\n",
            // A local shadows the item's name.
            "fn sum_areas[T: Area](a: T, b: T) -> int {\n    Area.area(a) + Area.area(b)\n}\n\
             fn main() -> !int {\n    let sum_areas = fn(a, b) 0\n    let r = Rect { w: 6, h: 7 }\n    let s = Square { side: 4 }\n    sum_areas(r, s)\n}\n",
        ] {
            let source = format!("{AREA_PRELUDE}{body}");
            assert_eq!(resolve(&source), None, "{body}");
        }
    }

    // --- wolf-interp#89: a type argument in expression position resolves ---

    #[test]
    fn a_container_type_argument_that_names_nothing_is_e0301() {
        for (body, at) in [
            (
                "    var xs = List[Nonesuch]()\n    print(\"{xs.len}\")\n    0\n",
                "Nonesuch",
            ),
            ("    var m = Map[str, Nonesuch]()\n    0\n", "Nonesuch"),
            ("    var xs = List[List[Nonesuch]]()\n    0\n", "Nonesuch"),
            // `List[Proc]()` stood here until 0.1.39. `Proc` is a prelude
            // TYPE NAME since wolf-lang#430 (`[conc.proc.handle]`, wolf-interp#130),
            // so it no longer names nothing; wolf 0.2.16 answers this
            // expression `unsupported` (generic prelude data), not E0301.
            ("    var xs = List[Procs]()\n    0\n", "Procs"),
        ] {
            let source = format!("fn main() -> !int {{\n{body}}}\n");
            let diag = resolve(&source).expect("rejected");
            assert_eq!(diag.code, "E0301", "{body}");
            assert_eq!(diag.anchor, "gram.amb.brackets");
            assert!(diag.message.contains("generic application"), "{diag:?}");
            assert_eq!(&source[diag.span.start..diag.span.end], at, "{body}");
        }
    }

    #[test]
    fn a_container_type_argument_in_scope_resolves() {
        for source in [
            "fn main() -> !int {\n    var xs = List[int]()\n    0\n}\n",
            "fn main() -> !int {\n    var m = Map[str, List[byte]]()\n    0\n}\n",
            "struct P {\n    x: int,\n}\nfn main() -> !int {\n    var ps = List[P]()\n    0\n}\n",
            "fn f[T]() -> int {\n    var xs = List[T]()\n    0\n}\nfn main() -> !int {\n    f[int]()\n}\n",
            "struct S[T] {\n    v: T,\n}\nimpl[T] S[T] {\n    fn mk(self) -> int {\n        var xs = List[T]()\n        0\n    }\n}\nfn main() -> !int {\n    0\n}\n",
            // A local shadowing the container name makes the bracket an index.
            "fn main() -> !int {\n    var List = List[int]()\n    (mut List).push(7)\n    let Nonesuch = 0\n    let v = List[Nonesuch]\n    v\n}\n",
        ] {
            assert_eq!(resolve(source), None, "{source}");
        }
    }

    // --- wolf-interp#85's second half: [mem.str.imm], E0416 -----------------

    #[test]
    fn assigning_through_a_str_slice_or_index_is_e0416_at_the_place() {
        for (body, at) in [
            // The witness's shape: a literal-bound `var`.
            (
                "    var s = \"00000000\"\n    let l = s.len\n    let t = 1\n    s[l - 1..l] = \"{t}\"\n    print(s)\n    0\n",
                "s[l - 1..l]",
            ),
            (
                "    var s: str = \"ab\"\n    s[0..1] = \"x\"\n    0\n",
                "s[0..1]",
            ),
            (
                "    var s = \"ab\"\n    s[0..1] += \"x\"\n    0\n",
                "s[0..1]",
            ),
        ] {
            let source = format!("fn main() -> !int {{\n{body}}}\n");
            let diag = resolve(&source).expect("rejected");
            assert_eq!(diag.code, "E0416", "{body}");
            assert_eq!(diag.anchor, "mem.str.imm");
            assert!(diag.message.contains("is immutable"), "{diag:?}");
            assert_eq!(&source[diag.span.start..diag.span.end], at, "{body}");
        }
        // A `str` parameter.
        let source =
            "fn f(s: str) -> int {\n    s[0..1] = \"x\"\n    0\n}\nfn main() -> !int {\n    0\n}\n";
        let diag = resolve(source).expect("rejected");
        assert_eq!(diag.code, "E0416");
        assert_eq!(&source[diag.span.start..diag.span.end], "s[0..1]");
    }

    #[test]
    fn the_str_place_check_declines_what_it_cannot_name() {
        for source in [
            // A list, not a str.
            "fn main() -> !int {\n    var xs = List[int]()\n    (mut xs).push(1)\n    xs[0] = 2\n    0\n}\n",
            // A name this walk never typed: a call's result.
            "fn mk() -> str {\n    \"ab\"\n}\nfn main() -> !int {\n    var s = mk()\n    s[0..1] = \"x\"\n    0\n}\n",
            // Reassigned to something unnamed before the write.
            "fn mk() -> str {\n    \"ab\"\n}\nfn main() -> !int {\n    var s = \"ab\"\n    s = mk()\n    s[0..1] = \"x\"\n    0\n}\n",
            // Assigning the whole `str` is the fix the clause names.
            "fn main() -> !int {\n    var s = \"ab\"\n    s = \"{s}c\"\n    print(s)\n    0\n}\n",
        ] {
            assert_eq!(resolve(source), None, "{source}");
        }
    }

    // -- `[type.list.lit]` (wolf-lang#357, wolf-interp#106) -----------------------

    fn diag_of(source: &str) -> Diag {
        resolve(source).expect("a refusal")
    }

    #[test]
    fn the_first_element_that_does_not_fit_is_the_e0401_site() {
        // `[type.list.lit.elem]`: never the whole literal, never the last
        // element; the first element is the "because".
        let source = "fn main() -> !int {\n    let xs = [1, \"two\", 3]\n    0\n}\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0401");
        assert_eq!(&source[diag.span.start..diag.span.end], "\"two\"");
        let because = diag.help.expect("names the first element");
        assert_eq!(&source[because.span.start..because.span.end], "1");
        // Nested: the inner misfit is the site.
        let source = "fn main() -> !int {\n    let g = [[1, 2], [3, 'x']]\n    0\n}\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0401");
        assert_eq!(&source[diag.span.start..diag.span.end], "'x'");
        // An element with no readable shape neither fixes nor fails.
        assert!(
            resolve(
                "fn f() -> int { 1 }\nfn main() -> !int {\n    let xs = [f(), 2, f()]\n    0\n}\n"
            )
            .is_none()
        );
        assert!(resolve("fn main() -> !int {\n    let xs = [1, -2, (3)]\n    0\n}\n").is_none());
    }

    #[test]
    fn a_bare_empty_list_literal_is_e0419_and_spells_the_annotation() {
        // `[type.list.lit.empty]`: the one position that supplies nothing.
        let source = "fn main() -> !int {\n    let names = []\n    0\n}\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0419");
        assert_eq!(&source[diag.span.start..diag.span.end], "[]");
        assert!(
            diag.message.contains("`let names: List[T] = []`"),
            "{}",
            diag.message
        );
        let diag = diag_of("fn main() -> !int {\n    var names = []\n    0\n}\n");
        assert!(
            diag.message.contains("`var names: List[T] = []`"),
            "{}",
            diag.message
        );
        // Inside a nested block, too.
        assert_eq!(
            diag_of("fn main() -> !int {\n    if true {\n        let t = []\n    }\n    0\n}\n")
                .code,
            "E0419"
        );
    }

    #[test]
    fn an_empty_list_literal_takes_its_type_from_every_other_context() {
        // `[type.list.lit.expect]`: an annotation, a parameter, a declared
        // return — none of these is refused.
        let source = "fn count(xs: List[str]) -> int { xs.len }\n\
                      fn three() -> List[int] { [] }\n\
                      fn main() -> !int {\n\
                      \x20   let a: List[int] = []\n\
                      \x20   var b: List[str] = []\n\
                      \x20   print(\"{count([])}{three().len}{a.len}{b.len}\")\n\
                      \x20   0\n\
                      }\n";
        assert!(resolve(source).is_none());
    }

    #[test]
    fn an_annotation_flows_into_the_elements_and_a_non_list_annotation_refuses_the_literal() {
        // `[type.list.lit.expect]`: `List[str]` is pushed into every element,
        // so the `1` is the site and the annotation the "because"; an
        // expected type that is not a `List` is E0401 at the LITERAL.
        let source = "fn main() -> !int {\n    let xs: List[str] = [1, 2]\n    0\n}\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0401");
        assert_eq!(&source[diag.span.start..diag.span.end], "1");
        assert_eq!(
            &source[diag.help.expect("because").span.start..][..3],
            "str"
        );
        let source = "fn main() -> !int {\n    let n: int = [1]\n    0\n}\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0401");
        assert_eq!(&source[diag.span.start..diag.span.end], "[1]");
        // A List annotation the pass cannot read the element of is not a guess.
        assert!(
            resolve("type Row = int\nfn main() -> !int {\n    let xs: List[Row] = [1]\n    0\n}\n")
                .is_none()
        );
    }

    // -- `[type.range.name]` (wolf-lang#357, wolf-interp#106) ----------------------

    #[test]
    fn range_int_and_range_char_are_types_in_every_signature_position() {
        assert!(
            resolve(
                "fn width(r: range[int]) -> int { r.end - r.start }\n\
             fn last_of(r: range[char]) -> char { r.end }\n\
             fn window(n: int) -> range[int] { 0..n }\n\
             fn main() -> !int {\n\
             \x20   let cs: range[char] = 'a'..'d'\n\
             \x20   print(\"{width(2..7)}{last_of(cs)}{window(3).end}\")\n\
             \x20   0\n\
             }\n"
            )
            .is_none()
        );
    }

    #[test]
    fn the_range_family_is_closed_at_int_and_char() {
        // `range[f64]` is E0401 at the argument; bare `range` is E0405.
        let source = "fn f(r: range[f64]) -> int { 0 }\nfn main() -> !int { 0 }\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0401");
        assert_eq!(&source[diag.span.start..diag.span.end], "f64");
        let source = "fn f(r: range) -> int { 0 }\nfn main() -> !int { 0 }\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0405");
        assert_eq!(&source[diag.span.start..diag.span.end], "range");
        // Nested in another application, found the same way.
        assert_eq!(
            diag_of("fn f(rs: List[range[str]]) -> int { 0 }\nfn main() -> !int { 0 }\n").code,
            "E0401"
        );
    }

    #[test]
    fn a_rigid_generic_parameter_is_an_admitted_range_element() {
        // `[type.range.name]` with `[type.map.key]`'s rigid-parameter rule:
        // inside a generic body the element is not spelled yet, so
        // `collect[T](r: range[T])` — wolf-lang#409's one generic `collect`, wolf
        // having no overloading — is not the family's refusal. The check
        // still fires for a spelled type that is neither, and for a name that
        // is not a parameter of THIS signature.
        assert!(
            resolve(
                "pub fn collect[T](r: range[T]) -> List[T] {\n\
                 var out = List[T]()\n\
                 for x in r { (mut out).push(x) }\n\
                 out\n\
             }\n\
             fn main() -> !int { 0 }\n"
            )
            .is_none()
        );
        assert_eq!(
            diag_of("fn f[U](r: range[bool]) -> int { 0 }\nfn main() -> !int { 0 }\n").code,
            "E0401"
        );
    }

    // -- `[type.err.alias]` (wolf-lang#357, wolf-interp#106) -----------------------

    #[test]
    fn an_alias_is_a_spelling_and_rows_are_rewritten_through_it_before_anything_reads_them() {
        // `[type.err.alias.transparent]` and `.union`: after loading, the
        // declared raise tags of every signature are TAGS — the alias name
        // appears in no row, and a union flattens with a repeated tag as one.
        let program = load_source(
            "t.lu",
            "error IoErrors = {none, parse}\n\
             error ConfigErrors = {IoErrors, parse, closed}\n\
             fn a() -> int ! IoErrors { 0 }\n\
             fn b() -> int ! ConfigErrors { 0 }\n\
             fn c() -> int ! {IoErrors, stale} { 0 }\n",
        )
        .expect("loads");
        let tags = |name: &str| -> Vec<String> {
            match &program.root().items[name].0 {
                Def::Fn(decl) => declared_raise_tags(decl),
                _ => panic!("a fn"),
            }
        };
        assert_eq!(tags("a"), vec!["none", "parse"]);
        assert_eq!(tags("b"), vec!["none", "parse", "closed"]);
        assert_eq!(tags("c"), vec!["none", "parse", "stale"]);
        assert!(program.root().error_aliases.contains_key("IoErrors"));
        assert!(
            program.root().items.contains_key("ConfigErrors"),
            "an alias is an item"
        );
        assert!(resolve_check(&program).is_none());
    }

    #[test]
    fn a_cycle_is_e0610_once_at_the_entry_that_closes_it_with_the_loop_named() {
        let source = "error A = {B, io}\n\nerror B = {A, parse}\n\nfn f() -> int ! A { 0 }\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0610");
        assert_eq!(diag.anchor, "type.err.alias.cycle");
        // The entry `A` inside `error B = {A, parse}` — the compiler's locus
        // on `rows/negative/error_alias_cycle.lu`, byte for byte.
        assert_eq!(
            diag.span.start,
            source.find("{A, parse}").expect("the entry") + 1
        );
        assert!(diag.message.contains("`A` → `B` → `A`"), "{}", diag.message);
        // Reported once: the program still loads, and the loop is the only diag.
        let program = load_source("t.lu", source).expect("loads");
        assert_eq!(program.root().alias_diags.len(), 1);
        // A self-loop, and a terminating depth that is not a loop.
        assert_eq!(
            diag_of("error S = {S, io}\nfn f() -> int ! S { 0 }\n").code,
            "E0610"
        );
        assert!(
            resolve("error A = {B}\nerror B = {C}\nerror C = {io}\nfn f() -> int ! A { 0 }\n")
                .is_none()
        );
    }

    #[test]
    fn an_alias_entry_carries_no_payload_e0601() {
        let source = "error Io = {io}\nerror Bad = {Io(int), parse}\nfn f() -> int ! Bad { 0 }\n";
        let diag = diag_of(source);
        assert_eq!(diag.code, "E0601");
        assert_eq!(&source[diag.span.start..diag.span.end], "Io(int)");
        // In an ordinary row, too.
        let source = "error Io = {io}\nfn f() -> int ! {Io(str)} { 0 }\n";
        assert_eq!(diag_of(source).code, "E0601");
    }
}
