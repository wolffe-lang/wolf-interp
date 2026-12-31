# Wolf Language Specification — 04: ABI

Status: normative, v0. Anchors `[abi.*]`. Implemented by
`6bfff9a` (abi-v0), `c650e73` (release tier) and the Tier-F work; differentially
fuzzed against platform C compilers. Evidence: reports/06 §5;
per-target documents saved in `.docs/refs/articles/` (SysV AMD64 psABI,
AAPCS64, win64, Apple arm64 deltas).

---

## §1 wolf-abi-3 `[abi.native]`

- `[abi.native.unstable]` The native ABI is **versioned and unstable**:
  `wolf-abi-3`. Nothing about it is a compatibility promise; separately
  compiled wolf artifacts must agree on the version string or fail to
  link. The runtime's entry points are versioned by their names: an
  entry whose contract changes is renamed, so an object compiled against
  the old contract fails to link against the new runtime; and compiled
  code reads a runtime record's words directly only where no later
  convention has moved them, reaching a moved word through a renamed
  entry, so an object compiled against the new contract fails to link
  against an older runtime. Stability is a post-1.0 question, apart
  from the two host entries `[abi.native.host]` publishes and the
  region entries `[abi.native.region]` publishes, whose contracts are
  versioned by the same rule.
- `[abi.native.layout]` Layout freedom is the point (T1): outside
  `#[repr(c)]`, field order is unspecified, niches are packed, and
  **no address identity** exists for value fields (spec 02 §7/O10). Programs
  observing layout via Tier-3 pointer arithmetic get target- and
  version-specific answers.
- `[abi.native.niche]` Guaranteed niches (normative, so safe wrappers
  are zero-cost — report 06 §5): an option-shaped enum over `handle T`,
  a non-null raw pointer wrapper, or `shared T` occupies exactly the
  payload's size — the null/absent case is the niche. This list may
  grow; it may not shrink.
- `[abi.native.enum]` **An enum value is its variant tag, then its
  payload slots** (wolf-lang#870): the tag is one word (the variant's
  declaration index; an error row's tag is the module-interned tag id,
  `[abi.err.row]`), and the payloads of every variant unify BY
  POSITION into slots — slot `i` is shared by every variant's `i`-th
  payload. A slot whose payloads all have one type is that type. A
  slot whose payloads disagree (`enum V { Int(int), Text(str) }`; a
  row `{Parse(int), Io(str)}`) is a **union slot**: its storage is the
  largest member's size rounded up to the strictest member's
  alignment, every member sits at the slot's start, and each variant
  writes and reads its own member through a typed view at that offset
  — the write and the read are both the variant's, licensed by the tag
  the program tested, so no slot is ever read as a member the tag
  does not name. The bytes a member does not cover are unspecified
  and never read; a variant that does not fill a slot leaves the zero
  of the slot's first member there. A payload-free enum is the tag
  alone. The union is per slot, never one blob for the whole payload:
  a slot every variant agrees on keeps its plain type and layout.
  Everything here is `wolf-abi-3` internal (`[abi.native.layout]`,
  `[abi.native.unstable]`): an enum never crosses a C membrane by
  value (`[abi.c.types]`), and the checked machine and the reference
  interpreter keep the variant and its typed payloads and have no
  slot to read through. Witnesses: `typecheck/enum_union_two.lu`,
  `typecheck/enum_union_three.lu`, `typecheck/enum_union_tree.lu`
  (the JSON-shaped value tree), `rows/row_union_payloads.lu`,
  `memory/enum_union_take.lu`, `memory/enum_union_copy.lu`,
  `memory/enum_union_str_escape.lu` (a `str` member is still a
  region-tracked pointer: E1004 at the store).
- `[abi.native.call]` Calls may use multiple return registers, pass
  small aggregates in registers, and omit shadow space and frame
  pointers where the target permits. Callee/caller-save split is
  "allocator-tuned within a target's published contract" — each target
  backend publishes its contract file; Tier-F is the reference
  implementation.
- `[abi.native.nounwind]` There is **no runtime unwinding** in wolf code
  (the no-unwinding/Perceus precondition, spec 02 `[mem.shared.drop]`): no unwind tables
  in loaded sections, no personality routines and no landing pads.
  Every control transfer is a call, return, branch, or trap. Debug-only
  call-frame information in the non-allocated `.debug_frame` section,
  emitted under `-g`, is permitted for debuggers and profilers. It does
  not enable exception propagation or change the `nounwind` contract.
- `[abi.native.taskenv]` A spawned task's captures cross to the
  runtime as ONE pointer to a **capture record** whose layout is
  `wolf-abi-3` internal, paired with a task-entry function that reads
  it (`[conc.task.spawn]`). The record's storage is charged to the
  spawning `scope`, and the scope may not release it before
  `[conc.task.join]` completes — so the record is live for at least as
  long as the task is. Where the storage comes from is an
  implementation choice (a caller frame slot suffices for a spawn site
  reached once; a site under a loop needs one record per reach, and
  the scope's own arena is the natural home); *that* it outlives the
  join is contract. Nothing here is a stability promise —
  `[abi.native.unstable]` governs.
- `[abi.native.procenv]` A proc's arguments cross to the runtime as
  ONE pointer to an argument record of the same internal shape, paired
  with a proc-entry function that reads it (`[conc.task.root]`), plus
  the record's byte length — and the runtime **copies** the record
  before the spawn returns. A proc has no extent at its spawn site
  that outlives it: it is a failure domain under the root supervisor
  (`[conc.proc.model]`) and by design outlives the frame that spawned
  it, so the only owner that can keep its record alive is the proc's
  own frame. The copy is charged to the proc and lives until its body
  returns; the spawner's storage is free for reuse the instant it has
  the proc id back, which is what makes `spawn proc` under a loop
  sound with one record slot per site. Same stability status as the
  task record: `[abi.native.unstable]` governs.

- `[abi.native.dyn]` A trait object is a TWO-WORD pair: the data
  pointer, then the vtable pointer, laid out as an ordinary by-value
  aggregate `{ptr, ptr}`. The data half points at the erased value and
  carries exactly the region obligations the checker assigned that
  value — erasure changes dispatch, never ownership. The vtable half
  points at immutable static storage: one pointer-sized slot per
  method of the trait's dyn-safe method set, in the CANONICAL order
  sema's dyn-safety report records (the interface serializes that
  list, so a slot index is a cross-module fact — not declaration
  order). Every slot holds a function of the ERASED signature: the
  receiver crosses as the data pointer, every other parameter and the
  result exactly as the trait declares them, which dyn-safety
  guarantees are `Self`-free; a slot whose target's own convention
  differs (a by-value receiver, say) is reached through a shim of the
  erased shape, and the shim is the table's problem, never the call
  site's. Dispatch is two loads and an indirect call; nothing else is
  promised. Tables are demanded by `as dyn` cast sites
  (`[mem.dyn.unsize]`): one content-interned table per
  (trait, impl) pair, synthesized with its shims when a cast first
  names the pair; the data half is the cast operand's spilled place.
  Same stability status as everything in this section:
  `[abi.native.unstable]` governs.

- `[abi.native.closure]` **Every fn value is one word: a pointer to a
  callable record whose first word is the entry.** The entry is a
  function taking the record pointer first and the declared
  parameters after; a call through a fn value is one load (the entry)
  and one indirect call with the record leading — `[abi.native.dyn]`'s
  shape with a one-slot table and no data half. A named function read
  as a value, and a capture-free closure (which lambda-lifts to a
  module function), sit behind a STATIC one-slot record —
  content-interned, so every read of the same function is the same
  pointer; the named function's slot holds a shim of the record
  convention that drops the leading pointer. A CAPTURING closure's
  record is the entry word followed by its captured values in capture
  order at 8-byte-aligned offsets (the `[abi.native.taskenv]`
  packing), allocated in the AMBIENT region of the frame that builds
  it (`[mem.region.create.3]`: the placement every container gets, so
  the value outlives its frame exactly as far as any other value built
  there does, and a `region` around a closure-building loop bounds the
  records the way it bounds a `List`). The record COPIES its captures
  at creation (`[type.fn.value]`); the mem tier's shared loan on the
  captured places is what makes that copy unobservable while the value
  lives. A binding that names a capturing closure keeps the entry
  beside the record, so a call by name skips the load. (Rewritten
  2026-09-10, wolf-lang#315 — wolf-lang#300: the `fc7fdec` shape was a two-word pair
  that never left its frame, and chapter 4's `adjusted(340, both)` was
  refused for it. The `fn(int) -> int` a callee receives is now the
  same word whether a named function, a capture-free closure or a
  capturing one stands behind it.) Same stability status as everything
  in this section: `[abi.native.unstable]` governs.
- `[abi.native.closure.object]` **A static callable record names its
  entry by symbol, and no object boundary separates them.** The slot of
  a static one-slot record — a capture-free closure's entry, the `.fv`
  shim behind a named function read as a value, a trait table's shim
  (`[abi.native.dyn]`) — is a link-time constant exactly as a function's
  address is: an object that builds the record where the slot's
  function lowered into another object imports that function's mangled
  symbol, on both compiling tiers and under every partition (the native
  tier's per-module objects, the release tier's clusters, and
  `WOLF_MIDEND=0`). The release tier's mid-end keeps the invariant from
  its side: a function a record names is never merged into another body
  by deduplication (its identity is pinned as an address-taken
  function's is), and the cross-cluster import and inline of a record's
  maker into another cluster is permitted — the record is then built in
  the importing object and its slot resolved by symbol. A capture-free
  closure made in any module and called from any other, a closure
  captured by a closure, a named function of one file of a module read
  as a value in another file of it, and a one-line maker inlined into
  the entry therefore build and run on the release tier with the native
  tier's semantics. (Added 2026-10-20, wolf-lang#823 — wolf-lang#806, #807:
  until then the emitters resolved a record's slot only inside the
  object's own subset and refused `a vtable slot @f outside this
  object's subset` when dedup had merged the entry away, when the
  inliner had moved the record's construction across a cluster, or when
  the native tier's partition had filed the synthetic `.fv` shim under
  the root module's object.) Same stability status as everything in
  this section: `[abi.native.unstable]` governs.
- `[abi.native.list]` **A `List` value is one word: the address of a
  32-byte header.** The header is four 8-byte words at 8-byte
  alignment:

  | offset | word | read by | written by |
  |---|---|---|---|
  | 0 | `data`: the element buffer, null while `cap` is 0 | compiled code, the runtime | the runtime |
  | 8 | `len`: the live element count, `0 <= len <= cap` | compiled code, the runtime | compiled code, the runtime |
  | 16 | `cap`: the elements the buffer holds | compiled code, the runtime | the runtime |
  | 24 | `region`: opaque | the runtime | the runtime |

  Element `i` is the `elem` bytes at `data + i × elem`, where `elem` is
  the element type's size as compiled code stores an element; the
  runtime moves elements as bytes and never reads inside one. Compiled
  code may store `len` (a pop, a clear, a push when `len < cap`, always
  a value in `0..=cap`) and may write element bytes below `cap`. It
  never stores `data`, `cap` or `region`, and never reads `region`,
  which holds the region the list was born in and, in its low three
  bits, the class of its element width. The header and every buffer
  of one list live in the region that was ambient when the list was
  made (`[mem.region.create.3]`): a buffer the runtime replaces is
  abandoned to that region, never freed on its own. The header has no
  element size. Every entry that moves elements takes it as an
  argument, `elem`, which must be the same for every call on one list;
  an `elem` below 1 is taken as 1.
- `[abi.native.list.entries]` **The runtime's list entries.** Each has
  the target's C calling convention (`[abi.c.targets]`); every argument
  and every answer is one 64-bit word, and `hdr` is a header's address.
  `src` and `dst` address `elem` bytes the caller owns.

  | entry | arguments, in order | answer | meaning |
  |---|---|---|---|
  | `__wolf_rt_list32_new` | `elem` | `hdr` | a fresh empty list (`len` 0, `cap` 0, `data` null) in the ambient region |
  | `__wolf_rt_list32_push` | `hdr`, `elem`, `src` | none | appends a copy of the `elem` bytes at `src`; when `len == cap` it first moves the elements to a larger buffer in the list's own region |
  | `__wolf_rt_list32_reserve` | `hdr`, `n`, `elem` | none | when `n > cap`, moves the elements to a buffer of exactly `n` elements in the list's own region; otherwise does nothing. `len` and the elements are unchanged |
  | `__wolf_rt_list32_read` | `hdr`, `i`, `elem`, `dst` | 1 or 0 | 1 after copying element `i` to `dst`; 0, copying nothing, when `i` is outside `0..len` |
  | `__wolf_rt_list32_write` | `hdr`, `i`, `elem`, `src` | 1 or 0 | 1 after copying the bytes at `src` over element `i`; 0, writing nothing, when `i` is outside `0..len` |
  | `__wolf_rt_list32_pop` | `hdr`, `elem`, `dst` | 1 or 0 | 1 after `len` falls by one and the element that left is copied to `dst`; 0 when `len` is 0 |
  | `__wolf_rt_list32_slice` | `hdr`, `lo`, `hi`, `elem` | `hdr` | a fresh list in the ambient region holding a byte copy of elements `lo..hi`, at exact capacity. The trapping bounds check is the caller's; the runtime clamps to `0 <= lo <= hi <= len` |
  | `__wolf_rt_list32_copy` | `hdr`, `elem` | `hdr` | a fresh list in the ambient region holding a byte copy of every live element, at exact capacity; copying what an element owns is the caller's |
  | `__wolf_rt_list32_copy_block` | `hdr`, `lo`, `hi`, `to`, `elem` | none | `xs.copy_within(lo..hi, to)` (`[mem.list.copy-within]`): moves the bytes of elements `lo..hi` to the positions from `to` on as one block of `(hi - lo) × elem` bytes, so the two ranges may overlap either way; `len`, `cap` and every other element are unchanged and nothing is allocated. The element type reaches no storage, so an element's bytes are its whole value. The trapping bounds check is the caller's; a call outside `0 <= lo <= hi <= len` and `0 <= to <= len - (hi - lo)` moves nothing |
  | `__wolf_rt_list32_enter` | `hdr` | `prev` | makes the list's own region ambient and answers the region that was ambient, which the caller passes to `__wolf_rt_region_ambient_leave` when its copy into the list is made |
  | `__wolf_rt_list_len` | `hdr` | `len` | the live element count |
  | `__wolf_rt_list_clear` | `hdr` | none | `len` to 0; `cap` and the buffer kept |
  | `__wolf_rt_par32_map` | `hdr`, `elem`, `shim`, `rec`, `out_elem`, `out_hdr` | 0 or a tag | `xs.par(f)` (`[conc.task.par]`): a list of `len` elements of `out_elem` bytes in the ambient region, its header stored at `out_hdr`, element `i` written by `shim(rec, &xs[i], &out[i])`, which answers 0 or a failure's tag; answers 0, or the first failure's tag |

  The names carry the contract (`[abi.native.unstable]`). `list32`
  names the 32-byte header, which carries no element size, and the
  entries of the earlier 40-byte header (`__wolf_rt_list_new`, `_push`,
  `_reserve`, `_read`, `_write`, `_pop`, `_slice`, `_copy` and
  `__wolf_rt_par_map`) are not defined, so an object compiled against
  them does not link. `__wolf_rt_list_len` and `__wolf_rt_list_clear`
  touch only `len`, which did not move, and keep their names. An object
  that reads `data`, `len` or `cap` directly reads words no later
  convention has moved; one that needs a list's region calls
  `__wolf_rt_list32_enter`. Witness:
  `crates/wolf_driver/tests/list_abi_spec.rs`, which reads both tables
  and checks them, in both directions, against the compiler's runtime
  symbol table (arguments and answers), the runtime's own header
  layout, and the list entries the runtime archive defines; given
  `WOLF_RT_ARCHIVE`, it checks a shipped `libwolf_rt.a` instead.
  (Added for wolf 0.2.42's runtime, wolf-lang#1177: until then the
  chapter stated only the renaming rule.)

### Published region entries `[abi.native.region]`

- `[abi.native.region]` **Regions have published runtime entries, and a
  map has one.** A second implementation may call the five entries
  declared below through a released hosted runtime archive
  (`libwolf_rt.a`), as this clause and the four after it state.
  - **Versioned by name.** The entries belong to `wolf-abi-3`. Four carry
    their contract's version in their names, `region1` or `map1`
    (`[abi.native.unstable]`): a change to a clause renames its entry, so
    an object compiled against one version fails to link against a
    runtime without it. These four are first defined by the release
    after wolf 0.2.48. `__wolf_rt_region_ambient_leave`, which
    `[abi.native.list.entries]` names too, keeps its name.
  - **Wrappers.** The compiler's own lowering calls internal entries, not
    the four versioned ones, so the internal shapes stay free to change
    while these do not.
  - **The calling convention** is the target's C convention
    (`[abi.c.targets]`). The C declarations:

  ```c
  /* A region. Opaque: its bytes are never read or written. */
  typedef struct wolf_region wolf_region;

  /* A Map value, the address of its header. Opaque. */
  typedef struct wolf_map wolf_map;

  wolf_region *__wolf_rt_region1_new(void);
  wolf_region *__wolf_rt_region1_enter(wolf_region *region);
  void __wolf_rt_region1_free(wolf_region *region);
  wolf_region *__wolf_rt_map1_enter(const wolf_map *map);
  void __wolf_rt_region_ambient_leave(wolf_region *prev);
  ```

  - **The ambient region** (`[mem.region.create.3]`) is one word for each
    thread. NULL is the process root, as an argument and as an answer.
  - **Pairing.** Each call of an enter entry, `__wolf_rt_list32_enter`
    included, is matched by one call of `__wolf_rt_region_ambient_leave`
    with its answer, on the same thread, the last entered left first, on
    every path that leaves the construct. `__wolf_rt_region_ambient_leave`
    makes `prev` ambient, answers nothing and frees nothing.
  - **Traps.** None of the five raises one.

  Witness: `crates/wolf_driver/tests/region_entries_abi.rs`, which
  compiles a C program (`tests/fixtures/region_entries/region1.c`)
  against exactly the declarations above, links it with the runtime
  archive (the one this workspace builds, or the one `WOLF_RT_ARCHIVE`
  names) and checks each clause; and checks that the archive defines
  exactly the versioned entries this clause declares.
- `[abi.native.region.new]` **`__wolf_rt_region1_new` makes a region.**
  The answer is never NULL and is no other live region's handle. The
  region is an arena without a cap. Its ledger
  (`[mem.region.account.1]`) is 0, and `live_region_bytes()` does not
  move until something is placed in it. The ambient region does not
  change. The caller owns the region and frees it once, with
  `__wolf_rt_region1_free`. A region made on a task inside a proc is
  that proc's: one still live when the proc ends is freed then
  (`[conc.proc.kill]`), and its handle is dead.
- `[abi.native.region.enter]` **`__wolf_rt_region1_enter` makes a region
  ambient** on the calling thread and answers the region that was
  ambient. `region` is a live region, or NULL for the process root. The
  entry allocates nothing, charges nothing and does not change who owns
  the region, which stays live until the matching
  `__wolf_rt_region_ambient_leave` has returned.
- `[abi.native.region.free]` **`__wolf_rt_region1_free` frees a region**
  and everything placed in it, as a unit (`[mem.region.intra.2]`). Its
  share of `live_region_bytes()` is gone when the call returns
  (`[mem.region.account.2]`). `region` is a live region, never NULL. It
  is ambient on no thread, and is no `prev` a
  `__wolf_rt_region_ambient_leave` has still to restore: a construct that
  opened it leaves first and frees second. The call may be made on
  another thread than the one that made the region. The handle and every
  address in the region are dead afterwards, and a second free is outside
  this contract. When a region value is freed is
  `[mem.region.intra.2]`'s rule, not this clause's.
- `[abi.native.region.map_enter]` **`__wolf_rt_map1_enter` makes a map's
  own region ambient**, as `__wolf_rt_list32_enter` does a list's. A
  map's own region is the one that was ambient when the map was made; its
  header and buffers stay there. The entry answers the region that was
  ambient, which the caller passes to `__wolf_rt_region_ambient_leave`
  when its copy into the map is made (`[mem.region.outer-write]`). For a
  map made in the process root it makes the root ambient. `map` is a live
  map the same runtime archive made, empty or not. The entry only reads
  it: its entries, its capacity and its owner are unchanged. No entry
  that makes a map is published; those stay internal
  (`[abi.native.host]`).

### Published host entries `[abi.native.host]`

- `[abi.native.host]` **Two host builtins have a published runtime
  entry: `env_args` and `fs_read_text`.** A second implementation may
  call them through a released runtime archive (`libwolf_rt.a`) as the
  two clauses below state, each in the same eight items. Only these two
  entries are covered. Every other host builtin's entry, and every
  other runtime entry this chapter does not table, stays internal until
  v1: its name, shape and meaning may change in any release, and a
  second implementation brings its own (wolf-lang#1273). The list
  entries (`[abi.native.list.entries]`) keep their own terms.
  - **Versioned by name.** Both entries belong to `wolf-abi-3` and
    carry their contract's version in their names, `host1`
    (`[abi.native.unstable]`): a change to either clause renames that
    entry (`host2`, and so on), so an object compiled against one
    version fails to link against a runtime without it. Both are first
    defined by the runtime archive of wolf 0.2.47.
  - **Wrappers.** The compiler's own lowering of the two builtins calls
    internal entries, not these. The published entries wrap them, so
    the internal shapes (a caller's output slot, the fs family's open
    set of codes) stay free to change while these do not.
  - **The calling convention** is the target's C convention
    (`[abi.c.targets]`): SysV AMD64 on Linux x86-64, AAPCS64 with
    Apple's deltas on macOS arm64. Their C declarations, the prototypes
    and the three types they use:

  ```c
  #include <stdint.h>

  /* [abi.native.list]'s 32-byte List header. */
  typedef struct {
      void *data;     /* the element buffer; NULL while cap is 0 */
      int64_t len;    /* the live element count */
      int64_t cap;    /* the elements the buffer holds */
      void *region;   /* opaque: never read */
  } wolf_list32;

  /* A wolf str: len bytes of UTF-8 at ptr, with no terminator. */
  typedef struct {
      const uint8_t *ptr;
      int64_t len;
  } wolf_str;

  /* fs_read_text's answer. ptr not NULL: the text, word its length.
     ptr NULL: a failure, word its tag. */
  typedef struct {
      const uint8_t *ptr;
      int64_t word;
  } wolf_host1_text;

  enum {
      WOLF_HOST1_NOT_FOUND = 1,
      WOLF_HOST1_DENIED = 2,
      WOLF_HOST1_IO = 3,
      WOLF_HOST1_UTF8 = 4
  };

  wolf_list32 *__wolf_rt_host1_env_args(void);
  wolf_host1_text __wolf_rt_host1_fs_read_text(const uint8_t *path,
                                               int64_t path_len);
  ```

  Witness: `crates/wolf_driver/tests/host_entries_abi.rs`, which
  compiles a C program (`tests/fixtures/host_entries/host1.c`) against
  exactly the declarations above, links it with the runtime archive
  (the one this workspace builds, or the one `WOLF_RT_ARCHIVE` names),
  and checks each item of both clauses; and checks that the archive
  defines exactly the `host1` entries this clause declares.
- `[abi.native.host.env_args]` **`__wolf_rt_host1_env_args` answers
  `env_args() -> List[str]`** (`[os.env.argv]`).
  1. *Symbol.* `__wolf_rt_host1_env_args`, of `wolf-abi-3`, contract
     `host1`, first defined by wolf 0.2.47's runtime archive.
  2. *Prototype.* No parameters. The answer is one pointer, returned:
     the address of a `List` header (`wolf_list32 *`).
  3. *Success.* The header is `[abi.native.list]`'s, of 16-byte
     elements. `len` is the number of recorded arguments after argv[0]
     (0 when the recorded argv is absent or holds only argv[0]), and
     element `i`, the 16 bytes at `data + 16 × i`, is a `wolf_str`
     holding argument `i + 1`'s bytes exactly, without the C
     terminator. The list entries read it with `elem` 16
     (`__wolf_rt_list_len`, `__wolf_rt_list32_read`).
  4. *Failure.* None is answered: the one failure is item 7's trap.
  5. *Causes and tags.* None: `env_args` has no row, and the entry
     leaves `os_error()`'s word (`[os.fs.error]`) as it was.
  6. *Storage.* The header, its buffer and every element's bytes are
     placed in the region ambient on the calling thread at the call
     (`[mem.region.create.3]`), which is the process root when no
     region is open. A caller that uses only these entries opens none,
     so its answers live until the process ends. The caller frees
     nothing. Every call builds a fresh list, sharing no storage with an
     earlier answer. The placement charges the ambient region's ledger
     (`[mem.region.account.1]`; the root keeps none), and when that
     region's cap (`[mem.region.cap.1]`) would be passed, the entry
     traps `alloc-contract` inside the call: the report is the single
     line `wolf-trap: alloc-contract`, with no site line, and the
     process ends as item 7 says.
  7. *The trap.* When a recorded argument after argv[0] is not UTF-8,
     the entry itself raises `trap(argument-utf8)` for the first such
     argument, before it answers. Standard error receives exactly two
     lines, `wolf-trap: argument-utf8` and `  argument N is not UTF-8;
     read it with env_args_bytes()`, N being the argument's index in the
     recorded argv (argv[0] is 0). No site line is written: the caller
     passes none, and none is reported. The process then ends with
     status 134 through the C library's `exit`, so the `atexit` work
     runs and buffered C output is written. argv[0] is never decoded. On
     a task inside a proc the trap is contained instead, as every trap
     is (`[conc.proc.exit]`'s `fault`).
  8. *Preconditions.* `__wolf_rt_main_start(argc, argv, envp)`
     (`[abi.target.main]`) has returned before the first call, with the
     arguments the C library passed to `main` or with an argv the caller
     built: `argv` NULL or `argc` pointers, each NULL (which ends the
     list there) or a NUL-terminated string, all alive and unwritten
     until the process ends. The entry reads that record at every call,
     on any thread. A call before `__wolf_rt_main_start` is outside this
     contract: the runtime then reads the C library's own capture, which
     a static musl link leaves empty.
- `[abi.native.host.fs_read_text]` **`__wolf_rt_host1_fs_read_text`
  answers `fs_read_text(str) -> str ! {denied, io, not_found, utf8}`**
  (`[os.host.sigs]`).
  1. *Symbol.* `__wolf_rt_host1_fs_read_text`, of `wolf-abi-3`, contract
     `host1`, first defined by wolf 0.2.47's runtime archive.
  2. *Prototype.* Two parameters: `path`, the address of the path's
     first byte, and `path_len`, its length in bytes. The path is a
     wolf `str` handed over verbatim (`[os.fs.path]`), with no
     terminator; `path_len` 0 is the empty path, and `path` may then be
     NULL. The entry reads the bytes during the call only. The answer is
     a `wolf_host1_text`, two words returned by value (RAX and RDX
     under SysV AMD64, x0 and x1 under AAPCS64). Nothing is written
     through a caller's pointer.
  3. *Success.* `ptr` is not NULL and `word` is the text's length in
     bytes: the pair is a `wolf_str` holding the whole file, UTF-8, with
     no terminator. An empty file answers a pointer that is not NULL and
     the length 0.
  4. *Failure.* `ptr` is NULL and `word` is the tag, numbered alike for
     every caller: `not_found` 1, `denied` 2, `io` 3, `utf8` 4. No other
     value is answered. These numbers are the entry's, not
     `[abi.native.enum]`'s module-interned ids: a caller that builds a
     row value maps them to its own tags.
  5. *Causes and tags.* The entry clears `os_error()`'s word
     (`[os.fs.error]`) on entry and sets it once. The word is the
     calling thread's, a wolf task's own; this contract publishes no
     reader for it. The numbers are the host's `errno` (Linux and macOS
     agree on these):

     | cause | tag | `os_error()` after |
     |---|---|---|
     | the read succeeds, an empty file included | none | 0 |
     | the path is missing, or a directory on the way is; the empty path | `not_found` | `ENOENT` (2) |
     | the host refuses the read for permissions (no read permission on the file, no search permission on a directory on the way) | `denied` | `EACCES` (13), or `EPERM` (1) where the host refuses so |
     | the path is a directory | `io` | `EISDIR` (21) |
     | the path goes through a file (`data.txt/x`) | `io` | `ENOTDIR` (20) |
     | any other host refusal | `io` | the host's number |
     | the file's bytes are not UTF-8 | `utf8` | 0 |
     | the path holds a NUL byte | `io` | 0: decided before the host is asked |
     | input no wolf `str` can be: path bytes that are not UTF-8, `path_len` below 0, or `path` NULL with `path_len` above 0 | `io` | 0: decided before the host is asked |

  6. *Storage.* The text's bytes are placed in the process root,
     whatever region is ambient: they live until the process ends, and
     the caller frees nothing. Every call answers a fresh copy, sharing
     no storage with an earlier answer. The entry charges no region's
     ledger, so no cap can be passed inside it. A failure places
     nothing.
  7. *Traps.* The entry raises none.
  8. *Preconditions.* None from start-up: the entry may be called before
     `__wolf_rt_main_start` and on any thread. `path` addresses
     `path_len` readable bytes for the call, apart from the inputs item
     5's last row answers.

## §2 C membranes `[abi.c]`

- `[abi.c.seams]` Exactly three ABI seams exist: `extern "c"` function
  types/imports, `export`ed wolf functions (C-callable), and
  `#[repr(c)]` (+ `packed`, `transparent`, not yet implemented) data.
  There is no fourth mechanism; everything else is `wolf-abi-3`
  internal. **The only ABI string is `"c"`**: `extern "S"` with any
  other `S` is **E0818**, naming it (K7, STATUS #31 — wolf-lang#524).
  In particular wolf has no interrupt calling convention: an interrupt
  or exception enters through an assembly trampoline that calls an
  `export fn` with the C convention (`[abi.interrupt]`); before the rule
  `extern "x86-interrupt" fn` compiled as an ordinary function
  returning with `ret`.
- `[abi.c.export]` `export fn f(…) { … }`, and `extern "c" fn f(…)`
  **with** a body, define a wolf function C calls: one global symbol
  named exactly `f` (no module path — an export in a child module is
  still `f`; C has no modules), defined under the target's C plan
  (`[abi.c.targets]`), and kept by every tier whether or not wolf code
  calls it. A narrow integer or `bool` result is widened to 32 bits by
  its signedness before it returns (the Apple arm64 callers C compilers
  emit rely on it). A wolf call to it crosses under the same C plan, in
  or out of its object. An export is one function: a generic or `comptime`
  `export fn`, an export read as a fn value (fn values are
  wolf-convention; C function pointers are wolf-lang#520's), a
  `mut`/`take` parameter, and a second function under the same symbol
  (another export, a package-root function, or `main`) are refused by
  name. Before wolf-lang#549 (wolf-lang#513) the source spelling reached none of
  this: the symbol was mangled under the wolf convention (a
  `#[repr(c)]` struct by value from C segfaulted) and `--release`
  dropped it. Witnesses: `corpus/membrane/export_called.lu`,
  `export_child.lu`, and `c_membrane_link.rs`, where a C program calls
  21 exports on both compiling tiers and checks every value.
- `[abi.c.import]` `extern "c" fn f(…)` **without** a body declares a C
  function wolf calls: a call is a call into imported C, the raw-tier
  operation E1301 gates to `unsafe` (as `c.malloc` is,
  `[mem.unsafe.scope]`), and lowers to the plain symbol `f` under the C
  plan, with exactly the declared prototype; a variadic prototype
  ends in `...` by `[abi.c.variadic]`. Declaring a variadic C function
  without its varargs is the author's error, as in C. A narrow integer or `bool` argument is widened to 32
  bits by the caller according to its signedness, the rule C callers
  keep and clang's callees and the Apple arm64 ABI rely on. The
  program's link supplies `f` (the C library, or an object linked
  beside the wolf objects). The declaration carries the `ffi`
  capability, as `import c` does (`[pkg.caps]`): a package
  that declares one without `capabilities: [ffi]` is E1504, naming the
  declaration and its first call. The checked machine and the reference
  interpreter have no C membrane and refuse the call by name. `import
  c` resolves the modelled five (`malloc`, `calloc`, `free`, `memset`,
  `memcpy`); its other names wait for the header importer (the second
  half of wolf-lang#521). Witnesses: `corpus/membrane/extern_libc.lu`,
  `corpus/memory/extern_c_outside_unsafe.lu`, and `c_membrane_link.rs`,
  where wolf calls 14 C functions and two of them write through wolf
  pointers.
- `[abi.c.import.own]` **Memory that C allocates is C's.** No region owns
  it, whichever region is current at the call that returned it, and
  nothing makes it a region's later. So nothing that happens to a region
  happens to it: the region's end does not free it
  (`[mem.region.intra.2]`), a freeze leaves it writable
  (`[mem.region.freeze.1]`), no ledger counts it
  (`[mem.region.account.1]`), no cap bounds it (`[mem.region.cap.1]`), and
  `borrow r from p` on it is a false claim for every `r`
  (`[mem.unsafe.door]`, row P6). It lives as long as the C interface says:
  a block from `c.malloc` or `c.calloc` until `c.free`, inside a region or
  not, and an access after that is undefined (`[mem.ub]` rows P1 and L2).
  A block that is never freed is a leak, which is defined
  (`[mem.ub.defined]`). A library may therefore ask for a block when it
  first needs one and keep it, whatever region its caller is in.
  **The owner is the owner of the memory a pointer points into; no call
  changes it.** wolf cannot know which C function allocates, so the rule
  asks where a returned pointer points and never which function returned
  it. A pointer C returns into memory a region owns (`memset` answers its
  argument, `memchr` a place inside it) points into that region's memory,
  as the pointer it was given does: the borrow from it holds, and it ends
  with the region. One into a module's `var` is into module state
  (`[mem.static.2]`). One that points anywhere else is C's. A cast of an
  address to an integer and back changes no owner either
  (`[mem.prov.expose]`). The checked machine holds this for the C
  functions it models and refuses any other by name.
  Witnesses: `corpus/memory/c_block_outlives_region.lu`,
  `corpus/memory/c_block_read_after_free.lu` (`trap(ub)`), and
  `crates/wolf_driver/tests/c_block_lanes.rs`.
- `[abi.layout.c]` `#[repr(c)]` on a struct is the target psABI's C
  layout (K4, STATUS #31): fields in declaration order, each scalar at
  its natural alignment (its size), an aggregate field aligned to its
  strictest member, the size rounded up to the struct's alignment. It
  holds wherever the bytes can be observed: a local or a field (the
  native layout already places aggregates this way), and **a raw
  pointee** — `p[i]` through `p: *T` loads and stores `T`'s fields at
  their C offsets and steps `p` by the C `sizeof`, tail padding
  included, so what C reads is what wolf wrote and the reverse
  (wolf-lang#523: before wolf-lang#543 the raw tier wrote a pointee packed,
  `{u8, u32, u8}` at offsets 0 1 5 where C has 0 4 8, size 12). The
  raw tier uses this layout for every struct pointee; for a struct
  without `#[repr(c)]` it is a fact of this version, not a promise
  (`[abi.native.layout]`). Padding is never read or written. The
  checked machine and the reference interpreter refuse a
  whole-aggregate raw load or store by name (they have no byte-level
  aggregate) rather than model a layout; a field read or written as a
  scalar at its `offset_of` (`[abi.layout.query]`) is an ordinary raw
  access every machine runs. `transparent` is refused by name (E0817)
  until a lane rules it. Witnesses: `memory/raw_repr_c_layout.lu`, and
  `repr_c_raw_layout.rs`, which holds gcc and clang to both directions
  on both compiling tiers.
- `[abi.layout.packed]` `#[repr(c, packed)]` (K4, wolf-lang#573) is the C
  layout with every field at the next byte: alignment 1, no padding
  anywhere, the size the sum of the fields' — gcc's and clang's
  `__attribute__((packed))`. A packed struct as a field of another
  struct is placed at alignment 1; a struct field inside a packed
  struct sits at whatever offset the bytes before it leave — except an
  `align(N)` struct, which a packed struct may not hold, directly or
  inside a field (E0820): gcc and clang on SysV and Apple targets pack
  it at the next byte, the MSVC ABI keeps its alignment, and wolf does
  not pick one. Through a
  raw pointer the fields are loaded and stored with the alignment their
  offset guarantees (`align 1` for a `u64` at offset 2), never the
  natural one, so no tier assumes an aligned address it does not have,
  and a packed field access is never UB row L4 (`[mem.unsafe.raw.4]`:
  the struct's alignment, 1, is the one the access needs).
  A packed field may be read and written but **not lent**: a `mut`
  argument or receiver, or an aggregate passed or received `read`,
  hands the callee the field's address, which may be misaligned for its
  type, so it is a compile error naming the field (E0819); copy the
  field out, lend the copy, write it back. Witnesses:
  `memory/raw_repr_packed_layout.lu`, `memory/packed_field_lend.lu`.
- `[abi.layout.align]` `#[repr(c, align(N))]` (K4, wolf-lang#573), `N` a power
  of two from 1 to 2^28 (gcc's ceiling), is the C layout with the
  struct's alignment raised to at least `N` and its size rounded up to
  that alignment — gcc's and clang's `__attribute__((aligned(N)))`. As
  a field it lands on the next multiple of its alignment and raises its
  container's. `packed` and `align(N)` are spelled beside `c` (the
  layout they modify is the C one); a struct is not both; neither
  applies to a generic struct; any of these, or an `N` that is not such
  a power, is E0820. A packed or aligned struct does not cross the C
  membrane **by value** (`[abi.c.types]`): its psABI classification
  differs per target and is not lowered, so the compiling tiers refuse
  the parameter or result by name; a pointer to it crosses. A local, a
  value's field and a `List` element keep wolf's own layout
  (`[abi.native.layout]`): no address of one exists, so its bytes are
  never observed. Witness: `memory/raw_repr_align_layout.lu`.
- `[abi.layout.query]` `size_of(T)`, `align_of(T)` and
  `offset_of(T, field)` (K4, wolf-lang#573) answer at compile time for every
  scalar and every `#[repr(c)]` struct — packed and aligned included —
  from this clause's layout, never codegen's: a scalar is its natural
  size and alignment (a raw pointer field is 8, aligned 8), a struct's
  numbers are `[abi.layout.c]`'s as `packed` and `align(N)` modify
  them. `offset_of`'s second argument is a field name, not an
  expression; a name the struct lacks is E0403. Every other type — a
  struct without `#[repr(c)]` or one with a native-layout field, an
  enum, a tuple, `str`, a container — has the native layout, which
  `[abi.native.layout]` leaves free, so a query on it is E0708. The
  answers are comptime folds, identical on every machine; the compiling
  tiers' raw accesses use the same layout, and `repr_c_raw_layout.rs`
  holds each number to what gcc and clang print for `sizeof`,
  `_Alignof` and `offsetof`. Witnesses: `comptime/layout_query_repr_c.lu`,
  `comptime/size_of_layout.lu`, `comptime/align_of_layout.lu`,
  `comptime/offset_of_layout.lu`, `memory/packed_fields_at_offset_of.lu`.
- `[abi.c.types]` Only repr(c)-compatible types cross a membrane by
  value: scalars (the sized integers, `int`/`uint` as 64-bit, `byte`,
  `bool`, `f32`, `f64`), raw pointers (`*T` stands in a membrane
  signature by `[mem.unsafe.sig]`), and non-generic `#[repr(c)]`
  aggregates whose fields cross and which are neither packed nor
  aligned (`[abi.layout.align]`). Anything else — `str`, a container, a
  struct without `#[repr(c)]`, an error union (`[abi.err.row]`) — is a
  compile error with a fix-it naming the nearest compatible shape
  (E1201). E1201 is not built yet: until it is, the compiling tiers
  refuse such a parameter or result by name (`unsupported`, the
  construct named), never with a guessed layout.
- `[abi.c.targets]` Per-target lowering contracts, by name: SysV AMD64
  classification (linux/freebsd x86-64; the `6bfff9a` implementation),
  **Apple-arm64 (macOS aarch64; implemented `7a77edd`)** — AAPCS64 with the
  Apple deltas: 8 GP + 8 FP argument registers; composites ≤ 16 bytes
  whole in GP registers; HFAs (1–4 same-type float members) member-wise
  in FP registers, exempt from the 16-byte cap; larger composites
  indirect via a caller-owned copy; the `x8` indirect-result register
  not drawn from the argument eight; stack arguments packed at natural
  alignment. Register-exhaustion shapes the backend cannot express are
  refused BY SHAPE, loudly — never lowered divergently. **win64
  (windows x86-64; BRING-UP contract, wolf-lang#207)** — the MSVC x64
  convention for scalars and pointers (four position-indexed
  argument slots RCX/RDX/R8/R9 ⊕ XMM0–XMM3, the caller's 32-byte
  shadow space, both executed by the backend's `WindowsFastcall`);
  every aggregate crossing by value, in either direction, is refused
  BY SHAPE until the campaign's cl.exe differential lands the MSVC
  rules (1/2/4/8-byte composites as their bits in a register, larger
  ones by pointer to a caller-owned copy, returns beyond 8 bytes via
  a hidden pointer). Still a contract to fill: AAPCS64 (linux aarch64
  — ~80% shared with the Apple plan). The differential against the platform C
  compiler is each contract's acceptance test (Apple clang on macOS
  since `7a77edd`).
- `[abi.c.panic]` A wolf fault reaching an `extern "c"` or `export`
  boundary **aborts the process** (after the fault report), also when a
  proc runs the function: contained there, the fault would leave the C
  caller with whatever it holds. There is no
  `c-unwind` at v1; C frames are never unwound (`[conc.cancel.c]`).

### C variable arguments `[abi.c.variadic]`

This clause follows the System V AMD64 psABI 1.0, §3.2.3 (classification
and parameter passing) and §3.5.7 "Variable Argument Lists", figures
3.33–3.34, and C17 §7.16 (list lifetime and access). Only hand-declared
C membranes are extended: `import c` still admits only its modelled set
(`[abi.c.import]`), even when a header records a variadic prototype.

- `[abi.c.variadic.syntax]` A C membrane's parameter list may end in
  `, ...`, after at least one fixed parameter: `extern "c" fn f(n: i32,
  ...) -> i64` declares one; `export fn f(n: i32, ...) -> i64 { ... }`
  defines one. An `extern "c" fn` with a body is likewise a definition.
  The ellipsis has no name, type or passing mode. An ellipsis anywhere
  else in a parameter list, or on an ordinary wolf function, is E0822.
  A variadic function is callable by name only, never a function value
  (E0823): wolf function values carry fixed arity, not this C contract.
- `[abi.c.variadic.call]` A call supplies every fixed argument, checked
  against its declared type, followed by zero or more unnamed arguments.
  The compiler silently applies C's default argument promotions only to
  the unnamed arguments: `i8`, `i16`, `u8`, `u16`, `byte` and `bool` to
  `i32`, and `f32` to `f64`; the remaining sized integers, `int`, `uint`,
  `f64` and raw pointers retain their type. Narrow signed values are
  sign-extended; unsigned values and `bool` are zero-extended. `str`,
  containers, function values and other non-C shapes are refused by name.
  A promoted argument is read using its promoted type, not its source
  type. Fixed arguments do not receive default promotions.
- `[abi.c.variadic.sysv]` On x86-64 Linux and `x86_64-unknown-none`,
  the fixed and promoted arguments
  share the SysV register budgets, in source order: six INTEGER registers
  (`rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9`) and eight SSE registers
  (`xmm0`–`xmm7`). Exhaustion is independent by class; overflow arguments
  occupy aligned stack slots in source order. Aggregates keep §3.2.3's
  classification and whole-aggregate register rollback. A hidden C
  result pointer consumes a GP register before the named arguments.
  Immediately before the call, `%al` is the number of vector argument
  registers used, fixed arguments included, in `0..=8`. The caller's
  stack is 16-byte aligned at the call instruction. Every compiling
  tier keeps the same contract.
  The native implementation may use a C-entry trampoline and a fixed-arity
  private core. The trampoline saves all six GP and eight SSE argument
  registers before using scratch registers (`rax`, `r10`, `r11`); the
  core receives the fixed arguments unchanged plus a final hidden pointer
  to the initialized list. The pointer uses the next GP slot, or an
  8-byte stack slot after the named stack arguments when GP is exhausted.
  Relative to the trampoline's adjusted `rsp`, named stack arguments for
  the core occupy the initial bytes; the hidden pointer's stack slot, if
  any, follows; the 24-byte list is next at 8-byte alignment; the 176-byte
  save area follows at 16-byte alignment. The frame allocation is the
  smallest size covering those areas that is 8 modulo 16: the entry's
  return address makes the original `rsp` 8 modulo 16, so the core call
  is aligned. The top eight padding bytes hold the caller's saved frame
  pointer; the trampoline establishes and restores its own frame chain.
  The overflow pointer addresses the original incoming stack
  after the named stack arguments, not the core's copied argument area.
  A tail-call shim for an outgoing variadic call sets `%al` immediately
  before jumping to the C symbol, preserving all argument registers and
  the caller's stack layout. These private shims are not extra C ABI
  parameters; the release emitter may use its native variadic operations
  instead, but must expose the same cursor layout and argument sequence.
- `[abi.c.variadic.list]` `VaList` is a builtin C-layout record, size 24,
  alignment 8: `gp_offset: u32` at byte 0, `fp_offset: u32` at byte 4,
  `overflow_arg_area: *u8` at byte 8 and `reg_save_area: *u8` at byte 16.
  C's `va_list` is an array of one such record; in a C parameter it
  decays to a pointer. Spell that parameter **`*VaList`** in a wolf
  import or export, for example `extern "c" fn vprintf(fmt: *u8,
  ap: *VaList) -> i32`. Passing a `VaList` record by value is not an
  implicit array decay and is not the C `va_list` parameter ABI.
- `[abi.c.variadic.builtins]` The raw-tier builtins require `unsafe`:
  `va_start() -> VaList`, `va_arg[T](mut ap: VaList) -> T`,
  `va_copy(ap: VaList) -> VaList`, and `va_end(mut ap: VaList) -> ()`.
  `va_start` obtains this invocation's unnamed arguments and is legal
  only in a variadic definition (E0824). A definition spells it once;
  a second occurrence is E0825: use `va_copy` for another cursor.
  `va_arg`, `va_copy` and `va_end` also work in nonvariadic consumers
  of a live list. In particular a `vfmt` receiving `*VaList` can copy
  the pointed-to record, consume its copy, and end it without advancing
  the caller's cursor. A copy owns its cursor state, not the argument
  storage. Neither the original nor a copy may outlive the variadic
  invocation whose register and stack storage it points into.
- `[abi.c.variadic.start]` A variadic definition saves incoming argument
  registers before its body can clobber them. The register save area is
  176 bytes: six 8-byte GP slots at offsets 0–40 and eight 16-byte SSE
  slots at offsets 48–160. Nonvariadic definitions do not allocate this
  area. `va_start` initializes `gp_offset` to the named GP bytes consumed
  (at most 48), `fp_offset` to 48 plus the named SSE slots consumed
  (at most 176), the overflow pointer to the first unnamed stack slot,
  and the save pointer to that invocation's save area. Inlining must
  not move this prologue or `va_start` into a caller's frame.
- `[abi.c.variadic.arg]` `va_arg[T]` classifies `T` as §3.2.3 does. If
  all required GP and SSE slots remain, it loads the value from their
  save slots (reassembling an aggregate when needed), then advances the
  GP cursor by 8 per GP slot and the FP cursor by 16 per SSE slot.
  Otherwise it reads the whole value from the overflow area, aligned
  upwards to the type's alignment, then advances by its size rounded
  up to 8. This does not consume any remaining register slots.
  `va_copy` copies all four fields. `va_end` ends that cursor's lifetime;
  it need not release storage. Every start or copy must have a matching
  end before return. Access after end, access past the supplied argument
  count, or access with a type incompatible with the promoted argument
  is undefined, with C17 §7.16.1.1's signed/unsigned representability
  and void-pointer/character-pointer exceptions. The compiler rejects
  `va_arg` of a type that cannot survive default promotions by name.
- `[abi.c.variadic.targets]` This support is target-specific: Linux
  x86-64 and `x86_64-unknown-none`. A variadic declaration, definition,
  call or list builtin on any other target is
  E0826, naming the target; no other target borrows the SysV layout.

  | target | variadic C membrane |
  |---|---|
  | x86-64 Linux (SysV AMD64) | supported, both directions |
  | aarch64 Linux (AAPCS64) | unsupported, E0826; distinct list and save areas |
  | aarch64 macOS (Apple arm64) | unsupported, E0826; unnamed arguments use the stack |
  | x86-64 Windows (MSVC x64) | unsupported, E0826; distinct register and shadow-space rules |
  | x86-64 freestanding (`x86_64-unknown-none`) | supported; wolf floating values remain refused; vector saves only under the incoming `%al` guard |
  | x86-64 FreeBSD and every other target | unsupported, E0826 |

- `[abi.c.variadic.checked]` The checked machine has no C membrane:
  a variadic call into C is `unsupported`, naming that call; a call from
  wolf to a variadic wolf definition is likewise `unsupported`, naming
  the definition. The list builtins are unsupported there by name,
  rather than interpreted as ordinary fixed-arity calls.

## §3 Callback and pointer rules `[abi.callback]`

- `[abi.callback.reentry]` A wolf function passed to C as a callback
  re-enters the safe-point domain on entry (`[conc.ffi.external]`); its
  ABI is the membrane ABI regardless of how C stored the pointer.
- `[abi.callback.stash]` C-held pointers obey spec 02 `[mem.boundary.ffi]`:
  past a call's return, C may retain only `handle`-backed or pinned
  `#[trusted]`-region pointers. The membrane type checker rejects
  signatures that would smuggle other wolf pointers into retention-shaped
  parameters only where declared (`#[retains]` annotation on the import
  — c10 mechanism; clause here so the ABI table is closed).

## §4 Error-value ABI `[abi.err]`

- `[abi.err.repr]` A `!T` return lowers to a two-value contract:
  a **discriminant** (ok/error) and a **payload** (T or the error row's
  representation), in registers where the target's contract allows,
  else via sret-style memory. Observable contract only: callers branch
  on the discriminant; there is no unwinding, no landing pads, no
  side-channel (errno-shaped) state — ever.
- `[abi.err.row]` Error rows lower to a tag + payload slots whose
  layout is `wolf-abi-3` internal — `[abi.native.enum]`'s slots, a
  union slot where the tags' payloads disagree (rows never cross C
  membranes; an `export`ed function returning `!T` is E1201 with a
  fix-it to flatten).
- `[abi.err.trace]` Debug builds accrete error return traces at each `?`
  propagation and `else` observation point, into trace storage disjoint
  from the value path. Normative: debug and release differ **only in
  this metadata**, never in control flow or in the §4 value contract.
- `[abi.err.trap]` Traps (spec 06 vocabulary) are not errors: they do not
  use this ABI; they terminate through the fault path
  (`[abi.c.panic]` at boundaries).

## §5 Targets `[abi.target]`

- `[abi.target]` A build has one target, named by an LLVM-style triple:
  a hosted target (the host the compiler runs on, one of the
  `[abi.c.targets]` matrix, or the static one, `[abi.target.static]`) or
  the freestanding `x86_64-unknown-none`.
  It is a fact about the build, never the source (K1, STATUS #31):
  `wolf build --target x86_64-unknown-none`, or `target:
  "x86_64-unknown-none"` in the root `wolf.pkg` (`[pkg.manifest.schema]`;
  the flag wins); with neither, the host. `cfg(target = "…")`
  (`[gram.item.attr.cfg]`) reads the build's target, so one source file
  keeps a hosted item and a freestanding item side by side. A triple
  that is neither the host's nor `x86_64-unknown-none` is a tool error
  naming both (no tier cross-compiles to another hosted target yet).
  The checked machine and lupin run no target but the host:
  `conform-run --target x86_64-unknown-none` is `unsupported` with the
  construct `the freestanding target x86_64-unknown-none` on every rung,
  never run.
- `[abi.target.none]` On the freestanding target the compiler links
  nothing and emits objects only (`--emit=obj`, or the IR and WIR
  dumps); `bin` and `wolf run` are refused by name, as are `--checked`
  and `--profile-gen`, which are the hosted runtime's. The object has no
  `main` shim and no hosted runtime, and imports only the hook list
  (`[abi.target.none.hooks]`), the freestanding runtime's symbols when
  it allocates (`[abi.target.none.alloc]`), and the program's own
  `extern "c"` declarations. A construct that needs more
  is refused BY NAME at the construct, on both compiling tiers alike,
  before any backend runs: `` `print` needs the hosted runtime (target
  x86_64-unknown-none) `` — and likewise `env_args`, `read_line`, a `str`
  comparison, `spawn`, channels and the rest of the runtime's surface.
  The refusal reads the lowered program before the optimizer, so a
  construct the release tier would fold away is refused there too.
- `[abi.target.entry]` On the freestanding target the entry is whatever
  `export fn` the boot code calls (`[abi.c.export]`: one global symbol
  under its own name, the C convention, kept by every tier). `main` is
  an ordinary function there, mangled like any other.
- `[abi.target.main]` On a hosted target the program's entry is the C
  `main` the compiler emits around wolf's `main`, on every tier, and its
  signature is ABI: `int main(int argc, char **argv, char **envp)`, the
  three arguments the C library's start-up passes (ISO C 5.1.2.2.1, and
  the environment argument of its J.5.1). Its first call, before
  anything else runs, hands the three to the hosted runtime,
  `__wolf_rt_main_start(argc, argv, envp)` (`argc` a 32-bit integer, the
  two arrays pointers), which records them and registers the main
  thread's stack (`[conf.trap.stack]`); then come the start-ups a
  program names (`[os.net.reactor]`, `[os.signal.hub]`,
  `[os.signal.wait.fd]`), and then wolf's `main`. On every unix C
  library the argv readers (`[os.env.argv]`) answer from that record:
  a program linked statically against musl reads the arguments a glibc
  link reads (wolf-lang#963, wolf-lang#962: until then the entry took nothing and
  the readers used a capture that glibc's start-up fills and musl's does
  not, so a static musl link read no arguments at all). Windows' readers
  keep the host's own arguments (WTF-8 for the OS's UTF-16). `envp` is
  recorded as passed and read by no builtin at this cut: `env_vars`,
  `env_vars_bytes` (`[os.env.bytes]`) and
  `env_get` read the live environment, which `env_set` and `env_unset`
  (`[os.env.unset]`) write. An object an older compiler made calls
  `__wolf_rt_stack_start()` instead, which the runtime still defines, so
  it links, and its readers keep the C library's capture. A wolf object
  linked under a foreign `main` (a C program's) has no such entry and
  reads that capture too. The freestanding target has no entry shim
  (`[abi.target.entry]`).
- `[abi.target.static]` `wolf build --static` and `wolf run --static`, on
  a Linux x86-64 host, build for `x86_64-unknown-linux-musl`: the program
  is linked with musl's start files, musl and the runtime built for it,
  names no interpreter and loads no library. It is off by default, and
  what a build without it links does not change. `cfg(target = "…")`
  reads the musl triple, so an item gated to `x86_64-unknown-linux-gnu`
  is dropped and one gated to `x86_64` is kept. The entry is
  `[abi.target.main]`'s, and the language and the runtime's answers are
  the hosted target's. `import c` and inline C are refused by name at the
  first one: C is read with the host's headers, which describe the host's
  C library. An `extern "c" fn` without a body links when musl defines
  it. Any other host, the freestanding target, and an `--emit` other than
  `bin` are tool errors, said before the program is read; so is a missing
  link file, by its name.
- `[abi.target.none.hooks]` A freestanding object imports at most (a)
  `wolf_trap(kind: i32, file: *u8, file_len: i64, line: i64, col: i64)`,
  the one trap hook (K8(a)): every trap of both tiers calls it with the
  kind numbered as `[conf.trap.set]`'s runtime lists it (overflow 1,
  div-zero 2, bounds 3, …) and the trap's site — the source path bytes
  and the 1-based line and column — or `(null, 0, 0, 0)` where the tier
  has no site; it must not return, and the compiler emits `ud2` after
  the call; (b) `memcpy`, `memmove`, `memset` and `memcmp` with C's
  meaning, which a tier may emit for an aggregate copy; (c) the
  program's own `extern "c"` declarations; (d) for a program that
  allocates, the allocator pair `wolf_alloc(size: i64, align: i64) ->
  *u8` and `wolf_free(p: *u8, size: i64, align: i64)` (K8(b) = B),
  which only the freestanding runtime calls (`[abi.target.none.alloc]`);
  (e) the freestanding runtime's ambient pair, `wolf_rt_ambient_get()
  -> *u8` and `wolf_rt_ambient_set(p: *u8)`, which the runtime defines
  and a program that switches threads calls
  (`[abi.target.none.ambient]`); (f) the ambient storage pair,
  `wolf_ambient_load() -> *u8` and `wolf_ambient_store(p: *u8)`, which
  only the freestanding runtime calls and a program may define
  (`[abi.target.none.ambient.storage]`). The program supplies (a), (b)
  and (d), and may supply (f), in wolf (`export fn`) or assembly; the
  freestanding runtime defines (b) and (f) as weak symbols, so a program
  that defines its own wins at the link. On a hosted target
  `wolf_trap` is the runtime's own report-and-exit: a hosted program
  that imports it (a freestanding module's logic under a hosted test,
  say) links it as an alias of the runtime's sited reporter. The alias
  is made at the link and only for a program that imports the hook,
  and hosted code keeps calling the runtime's own reporters, so no
  other hosted program changes by a byte.
- `[abi.target.none.alloc]` On the freestanding target `List`, `Map`,
  string interpolation (every hole but a float, which is refused as the
  float it is), a capturing closure and `region` (its budget, its ledger
  and `live_region_bytes` included) compile as on a hosted target, with
  the same meaning, against the freestanding runtime: the `no_std`
  build of the region runtime, shipped beside `wolf` as
  `libwolf_rt_none.a` (the same ELF archive from every host). It defines
  the hosted runtime's symbols for those constructs, with their
  signatures and layouts, and imports exactly `wolf_alloc`, `wolf_free`
  and `wolf_trap`. A build whose object calls into it writes the archive
  beside the object, `K.rt-none.a` for `-o K.o`; the boot code's link
  takes it after the object. The hook contract: `wolf_alloc` returns
  `size` writable bytes, not necessarily zeroed, at a multiple of
  `align` (a power of two; this runtime asks for 16, with `size` a
  positive multiple of 16), and must not return null — a null is
  `alloc-contract` through `wolf_trap`, and running out is the hook's
  own policy; `wolf_free` is called exactly once per block the runtime
  is done with, with the `size` and `align` it was allocated with,
  never with null — a region's chunks and header when the region is
  freed, an interpolation's build buffer when it finishes. A block
  allocated outside every `region` (the process root) is never freed.
  The runtime reaches the running context's ambient region only through
  the storage pair (`[abi.target.none.ambient.storage]`) and takes no
  lock; what two processors may do at once is
  `[abi.target.none.ambient.concurrent]`. A fault inside the runtime (a
  breached budget, a negative size) reaches `wolf_trap` with its kind
  and no site, `(null, 0, 0, 0)`. Still refused by name, as constructs
  the freestanding runtime does not carry: `Pool`, `freeze`, a boxed
  channel payload, and — with no scheduler — `spawn`, `spawn proc`
  (`Proc`), channels and `par` (`` `Pool` allocates, and the
  freestanding runtime (libwolf_rt_none.a) does not carry it (target
  x86_64-unknown-none) ``). Witness:
  `crates/wolf_driver/tests/freestanding_alloc.rs`, which builds one
  report through the hosted runtime and through this one over a bump
  allocator written in wolf, linked `-nostdlib`, and compares the
  bytes.
- `[abi.target.none.ambient]` The ambient region (`[mem.region.create.3]`)
  belongs to a thread of control. The language has no threads on the
  freestanding target, but a program may have its own (a kernel's
  scheduler switching stacks, by a timer or by a yield), and a switch
  that leaves a `region` open must carry that thread's ambient region
  with it, or the next thread's allocations land in a region it never
  entered, whose exit frees them under it. The freestanding runtime
  keeps the running thread's ambient region where
  `[abi.target.none.ambient.storage]` says (one word, unless the program
  supplies its own storage) and defines
  two functions over it, with the C convention: `wolf_rt_ambient_get()
  -> *u8` returns it (null is the process root), and
  `wolf_rt_ambient_set(p: *u8)` makes `p` the running thread's. A
  program that switches threads calls `get` for the outgoing thread
  and keeps the value in that thread's record, and calls `set` with
  the incoming thread's saved value, or with null for a thread that
  has not run yet, before that thread runs again. Passing `set`
  anything else is undefined. The value is opaque: the program
  stores it and gives it back, and reads nothing through it. Each of
  the two is one call to the storage pair and calls no other hook, so a
  switch may call them with interrupts off. The runtime's other state is a
  region's own, which belongs to the thread inside it, or a counter
  moved by one atomic read-modify-write. So a switch may land anywhere
  inside a runtime call on one CPU. A program that never switches
  threads inside a `region` need not call them, and its object is the
  same as before. In a package that lists assembly, the pair is a hook
  to the roster (`[abi.asm.roster]`), never E1306. A call to either
  links the runtime archive as an allocating construct does
  (`[abi.target.none.alloc]`). They are freestanding only: the hosted
  runtime keeps the slot per thread itself and defines neither.
  Witness: `crates/wolf_driver/tests/freestanding_threads.rs`. It
  switches two threads of control between two stacks in one process,
  each inside its own `region` across the switch, on both tiers. With
  the pair, the List lands in its own thread's region. Without it
  (the control), the List lands in the other thread's.
- `[abi.target.none.ambient.storage]` The freestanding runtime reads
  and writes the running context's ambient region (a context is
  whatever runs wolf code: a processor, or a thread of control on one)
  only through two functions with the C convention:
  `wolf_ambient_load() -> *u8` returns it (null is the process root),
  and `wolf_ambient_store(p: *u8)` replaces it. It calls `load` at every
  allocation that lands in the ambient region (a `List` or `Map`
  header, an interpolation's result, a capturing closure's record),
  `load` and then `store` at every `region` entry, `store` at every
  exit, and one of them inside `wolf_rt_ambient_get` and
  `wolf_rt_ambient_set` (`[abi.target.none.ambient]`). It never keeps
  the value or the storage's address between calls. The runtime archive
  defines both as weak symbols over one word of its own, null at load:
  a program that defines neither has the one slot of
  `[abi.target.none.ambient]`, and its object is the same as before. A
  program that defines both, in wolf (`export fn`) or assembly, wins at
  the link and gives each context its own storage; defining one and not
  the other is undefined. The program's pair may be called on any
  context that runs wolf code, any number of times in one runtime call,
  with interrupts on or off, and on several processors at once; `load`
  returns what the last `store` on the same context stored, or null
  when none has. Neither may allocate, open a region, trap, block or
  call into the runtime, and the value is opaque, as
  `[abi.target.none.ambient]` says. A context's storage must read null
  before the context first allocates or enters a region, and the pair
  must work from the context's first runtime call on (a kernel that
  reaches its storage through the GS base sets the base first). Where a
  thread of control can be preempted inside a runtime call and resumed
  on another processor, each `load` and `store` must reach the storage
  of the thread running at the instant of the access. Two layouts do: a
  word in the processor's own record, read or written by one
  instruction (`mov %gs:N, %rax` and `mov %rdi, %gs:N`), which the
  program's switch moves in and out with `wolf_rt_ambient_get` and
  `wolf_rt_ambient_set` with interrupts off; and a word in the running
  thread's own record, which needs no move at a switch. A
  per-processor word reached in two steps (the record's address, then
  the word) is correct only where the thread cannot move between them.
  Because the runtime does each access through the pair, a region entry
  split by such a move still loads the thread's own value and stores
  on the processor the thread now runs on. The hosted runtime keeps the
  slot per thread itself and neither defines nor calls the pair.
  Witness: `crates/wolf_driver/tests/freestanding_cpus.rs`, whose
  kernel runs on two processors (two threads of one process, each with
  its own record as its GS base) and keeps each processor's ambient
  region in its record, one instruction a load or a store; the same
  kernel built without its pair keeps the runtime's single word, and
  the two processors read each other's value.
- `[abi.target.none.ambient.concurrent]` With per-context storage
  (`[abi.target.none.ambient.storage]`), two contexts may run wolf code
  and allocate at the same time. Each allocation lands in its own
  context's ambient region or in the process root. Two regions share no
  runtime word but the live-bytes counter, which moves by one atomic
  read-modify-write, so `live_region_bytes()` counts the live regions of
  every context, as on a hosted target. An interpolation's build buffer
  is its own block, and a container's growth lands in the region it was
  born in. A region's exit frees that region's blocks alone: a region
  open on another context stays usable. A root grant is its own
  `wolf_alloc` block and is never freed, so root allocation on several
  contexts at once is safe exactly when the program's allocator is; the
  runtime then calls `wolf_alloc` and `wolf_free` from several
  processors at once, and the program's pair must allow it. Not
  guaranteed: allocating into one region from two contexts at once (a
  region, and every container born in it, belongs to the context that
  entered it, and growing such a container from another context is
  undefined, since the runtime takes no lock); any data the program
  shares between contexts; a handler that allocates on a context that
  was inside a region, which allocates into that region unless it saves
  the storage, stores null and restores it on its way out; and any of
  this with the runtime's default pair, which is one word for the whole
  program. Witness: `crates/wolf_driver/tests/freestanding_cpus.rs`, on
  both tiers: two regions allocating at once on two processors, each
  ledger equal to that of the same work done alone; one region ending,
  its blocks poisoned, while the other allocates and then reads its own
  data back whole; a thread of control moved to the other processor
  with its region open, at a switch and in the middle of its region's
  entry, while another thread allocates in its own region; and the
  same with both processors on one CPU.
- `[abi.target.none.codegen]` Code generated for `x86_64-unknown-none`
  uses no red zone, no x87/MMX/SSE/AVX register (apart from the narrowly
  guarded C variadic entry saves below) and no stack protector,
  keeps frame pointers, and is position-independent under the small
  code model (K10(a) = A: it links in the -2 GiB higher half and loads
  anywhere). The release tier emits the triple
  `x86_64-unknown-none-elf`, and `noredzone`, `"frame-pointer"="all"`
  and `"target-features"="-mmx,-sse,-sse2,-sse3,-ssse3,-sse4.1,-sse4.2,-avx,-avx2,+soft-float"`
  on every nonvariadic function; the native tier's frames never use the red zone
  and its integer code uses no vector register (proven by disassembly
  on every object the gate builds). A floating-point value of any type
  is refused by name on this target (K10(b) = A). Witness for the whole
  section: `crates/wolf_driver/tests/freestanding_target.rs`, which
  links both tiers' objects with an assembly boot stub and trap hook,
  no libc and no runtime, and runs them.
  A C variadic definition is the one vector-save exception: its entry
  may save `xmm0`–`xmm7` only inside a block guarded by the incoming
  `%al` (`test %al,%al; je` skips the whole save block). A plain
  register-to-register move may preserve that incoming low byte in
  another register; the guard may test that proven copy, but no load,
  arithmetic or intervening overwrite may establish its provenance.
  No other part
  of the freestanding object may use SSE. A C caller passing vector
  arguments has already enabled SSE; a caller passing none sets `%al`
  to zero, and the shim executes no SSE instruction. Wolf's ordinary
  floating-value ban remains, so freestanding wolf callers always set
  `%al` to zero. The release tier permits this entry block through
  per-function attributes only on variadic definitions, never relaxing
  a nonvariadic function's contract. Object disassembly gates both the
  guard and the absence of SSE elsewhere; the integer-only muzzle
  acceptance runs on this real target, without libc or a hosted runtime.

## §6 Assembly `[abi.asm]`

- `[abi.asm]` Assembly reaches a wolf program one way at this cut:
  whole routines in assembly source files the root `wolf.pkg` lists,
  linked beside the program and called through bodyless `extern "c" fn`
  declarations (K2 = C, STATUS #31: linked files now, the inline `asm`
  block later). An interrupt entry, `lgdt`/`lidt`, a context switch and a
  boot path are whole routines, so they are written this way.
- `[abi.asm.link]` `asm: ["boot/io.S", …]` in the ROOT manifest
  (`[pkg.manifest.schema]`) lists assembly sources, each path relative to
  the manifest's directory; a listed file that does not exist is refused
  naming it. `wolf build` and `wolf run` select an assembler by
  `--assembler PATH` (also `--assembler=PATH`), then a nonempty `WOLF_AS`,
  then the existing target-specific C driver. An explicit selection is
  one executable path, not shell text: it receives `-o OUTPUT SOURCE`,
  preceded by `--64` for x86-64 (freestanding or hosted), never `-c` or
  a clang target flag. Paths are separate argv elements, including spaces.
  A failed invocation or invalid output is final; no other tool is retried.
  With no selection, `x86_64-unknown-none` uses clang (`WOLF_CLANG`, else
  `clang`) with `--target=x86_64-unknown-none-elf`; a hosted build uses
  the link's `CC` (else `cc`), both with `-c SOURCE -o OUTPUT`.
  A freestanding result must be an ELF64 little-endian x86-64 relocatable
  object, from any host. Explicit assemblers on Linux must likewise emit
  an ELF64 little-endian relocatable object for the host architecture.
  Hosted Windows assembly and foreign hosted targets remain refused;
  selecting an assembler enables neither. The release backend's clang
  IR-to-object step is code generation, not this seam, and is unchanged.
  The driver hands assembly objects to the link, or, under `--emit=obj -o
  K.o`, writes each beside the program's object as `K.asm-<stem>.o` for
  the boot code's link (K6(b): the consuming build links a freestanding
  image). A routine is reached through a bodyless `extern "c" fn`
  declaration called inside `unsafe` (E1301, `[abi.c.import]`). An
  assembly source is not part of a package's content address
  (`[pkg.sum]`), so a DEPENDENCY's manifest that lists `asm` is refused
  (E1502): only the build's root lists assembly. A build that lists none
  links exactly as before, byte for byte.
- `[abi.asm.roster]` The listed sources are audited like `#[trusted]`
  code (`[mem.boundary.trusted]`). Their roster is the names their
  `.globl`/`.global` directives make visible, read from the text (a
  routine made global by a macro or an included file is not on it). On
  the freestanding target, a package that lists assembly calls through a
  bodyless `extern "c" fn` only into its roster or the hooks
  (`[abi.target.none.hooks]`); a call into any other name is **E1306**
  at the call, naming the routine — E1303's sibling, so a kernel's unsafe
  ring is visible in its manifest. (On a hosted target an extern may be
  the C library's, so the roster names assembly but refuses nothing.)
- `[abi.asm.machines]` The checked machine and lupin have no assembly
  membrane. A call into a listed routine is `unsupported` on the checked
  machine with the construct `` a call into assembly `NAME` `` (the
  roster is read from the `wolf.pkg` beside the entry; the verdict is the
  same `unsupported` without it, since the record is reproducible from
  the file and the flags alone); lupin refuses the call to a bodyless
  declaration by name (`` `NAME` has no body ``). A refusal is excluded
  from divergence counting and listed in the conservatism ledger
  (`[proto.record.unsupported]`). Hosted-testable logic takes its port
  writes as a parameter so it runs on all four machines.
- `[abi.asm.inline]` The `asm { "…", t = inout(reg) x }` block
  (`[gram.expr.unsafe]`): template holes, operand directions, the `reg`
  class and named registers, clobbers and `options(nomem, nostack,
  noreturn)` are reserved for later work (LLVM inline assembly on the
  release tier, outlined to a generated assembly file on the native tier,
  which has none). **Not yet implemented**: until then every machine
  answers an `asm` block `unsupported` by name, so a block reaches no
  host and charges no capability yet (`[pkg.caps]`; its charge is
  to land with it).

## §7 Linker control `[abi.link]`

The hosted toolchain's link step in `wolf build` and `wolf run` selects
`--linker PATH` (also `--linker=PATH`), then a nonempty `WOLF_LD`, then,
on native Linux only, an executable named `ligature` in the directory of
the running `wolf` (no PATH search), then the existing platform path. The
ligature beside `wolf` is passed over, by name, when it is not executable;
`wolf build` names the one it uses and the first line of its `--version`
once, and it receives what a selected linker receives, the strip flag
included. A selected linker is one executable path,
not shell text; spaces remain inside an argv element. On native Linux
it receives the cc-shaped protocol: `-o OUTPUT`, staged module and
root-manifest assembly objects in order, the runtime archive, then
`-lpthread -ldl -lm -Wl,--gc-sections`. A program importing `wolf_trap`
also adds `-Wl,--undefined=__wolf_rt_trap_at` and
`-Wl,--defsym=wolf_trap=__wolf_rt_trap_at`. No `-fuse-ld` discovery flag
is added to a selected tool. This protocol is not a raw `ld` command.

A selected tool's absent executable, nonzero exit, missing output or
invalid output is final: no retry through cc. The result must parse as
ELF64, little-endian, for the host architecture, with executable or
shared-object type (the latter admits PIE), and a nonzero entry inside
an executable segment's file-backed bytes. A prior output is removed
before invocation, so a successful no-output tool cannot reuse it.
With neither choice, Unix retains `CC`/`cc` and its existing lld probe;
macOS retains Apple's driver and signing/debug handling; Windows
retains its COFF discovery path, including the distinct `WOLF_LINKER`.
Explicit cc-shaped linkers on hosted Windows and non-Linux hosts are
refused by name. Foreign hosted targets remain refused. Object-only
builds do not invoke a linker; freestanding images remain the consuming
build's responsibility. The assembler and the release backend's clang
IR-to-object step are separate and unchanged. Ligature requires a
matching musl runtime and sysroot; selection does not substitute either.

- `[abi.link.section]` `#[section(".name")]` on a function or on a
  module `let`/`var` (`[mem.static]`) places its code or data in the
  object section `.name`, on both compiling tiers, hosted and
  freestanding (K6(a), STATUS #31). The name is one string of printable
  ASCII with no space, quote or comma; anything else, a second argument,
  and the attribute on a `const` (which has no storage) or any other
  position are E0817. Section names are the object format's: this cut
  places sections in ELF objects (the linux hosts and
  `x86_64-unknown-none`); on a Mach-O or COFF target `#[section]` is
  refused by name on both tiers (`section placement on a Mach-O
  target`). Module state is emitted whether or not anything reads it,
  so a placed `let`/`var` is in its section; an `export fn` is kept by
  every tier, and a placed function that is not exported lands in its
  section wherever a tier emits it (the release tier may inline it and
  drop the body). `link_section`, Rust's spelling, is E0817 naming
  `section`. The checked machine and lupin have no image: a program
  with `#[section]` is `unsupported` there with the construct `section
  placement`, never run as if the attribute were absent. Witness:
  `crates/wolf_driver/tests/static_sections.rs` (the sections by
  `objdump`, both tiers, hosted and freestanding).
- `[abi.link.extern]` `extern "c" let NAME: *T`, a module item with no
  initializer, declares that the symbol `NAME` is defined at link time —
  by a linker script (`__kernel_end`), an assembly label, or the C
  library. Its value is the symbol's **address**, as a `*T`: naming it
  is free and safe, and using the pointer is raw-tier like any `*T`
  (`[mem.unsafe.raw.1]`). Like a bodyless `extern "c" fn` it carries the
  `ffi` capability (`[pkg.caps]`). A type that is not a raw pointer, an
  initializer, or the form anywhere but a module's top level is
  **E0821**. The checked machine and lupin model no link: a program that
  names one is `unsupported` with the construct `the link-time symbol
  NAME`.
- `[abi.link.script]` The link of a freestanding image is the consuming
  build's (K6(b) = A): wolf emits objects (`--emit=obj`, with any listed
  assembly beside them, `[abi.asm.link]`), and the image's linker
  script, boot header and link line belong to the build that consumes
  them. A script places module state's sections (`.rodata`, `.data`,
  `.bss`, and every `#[section]` name) and `.got` (the native tier
  reaches an `extern "c" let` through it). Each module item is defined
  in exactly one of a build's objects, global, under its mangled name;
  the others refer to it.

## §8 Interrupts `[abi.interrupt]`

- `[abi.interrupt]` Wolf has no interrupt calling convention (K7 = B,
  STATUS #31): no ABI string names one (E0818, `[abi.c.seams]`) and no
  function wolf compiles returns with `iretq`. An interrupt or
  exception enters through an assembly trampoline the root `wolf.pkg`
  lists (`[abi.asm.link]`) and reaches wolf as an ordinary `export fn`
  under the C convention (`[abi.c.export]`). On `x86_64-unknown-none`
  the trampoline keeps this contract with its handler:
  (1) the CPU has aligned the stack to 16 bytes and pushed SS, RSP,
  RFLAGS, CS and RIP, and an error code for the vectors that carry one
  — 8, 10, 11, 12, 13, 14, 17 and 21 (Intel SDM vol. 3A §6.13 and Table
  6-1) and 29 and 30 (AMD64 APM vol. 2 §8.2, Table 8-1); for every
  other vector the trampoline pushes a zero in its place, so every
  frame has one shape, and then it pushes the vector number;
  (2) it pushes the fifteen general registers, %rax first and %r15
  last, and passes the frame's address as the handler's one argument
  (%rdi), with %rsp 16-aligned at the call and the direction flag clear
  (the psABI's state at a function's entry); (3) the frame is a
  `#[repr(c)]` struct of 22 `u64` fields, lowest address first: `r15
  r14 r13 r12 r11 r10 r9 r8 rbp rdi rsi rdx rcx rbx rax vector error
  rip cs rflags rsp ss`, so `size_of` is 176 and `offset_of` is 120 for
  `vector`, 128 for `error` and 136 for `rip` (`[abi.layout.query]`);
  (4) the handler is `export fn h(f: *Frame)` and may rewrite the frame
  through `f` — resuming past a faulting instruction is a store to its
  `rip`; when `h` returns, the trampoline reloads the registers from
  the frame, drops the vector and the error code and returns with
  `iretq` (SDM vol. 3A §6.14.2–§6.14.3, APM vol. 2 §8.9). No x87, SSE or
  AVX state is saved: ordinary freestanding code generates none, and
  a C variadic entry's optional guarded XMM saves only read incoming
  vector state (`[abi.target.none.codegen]`),
  and an interrupt taken in kernel code overwrites nothing live below
  %rsp, because it keeps no red zone (`[abi.target.none.codegen]`).
  The interrupt descriptor table is data the program builds: its
  16-byte gates live in a table assembly reserves in `.bss` and wolf
  names with `extern "c" let` (module state holds scalars only,
  `[mem.static.3]`), filled through that pointer and loaded by a `lidt`
  routine on the roster (`[abi.asm.roster]`). A handler that must not
  return ends in a halting routine. The checked machine and lupin have
  no interrupts and refuse the freestanding program as a whole
  (`[abi.target]`); a handler's body is ordinary wolf and runs hosted on
  a frame in memory. **Not yet:** a store to a field of a raw element,
  `f[0].rip = v`, is refused on both compiling tiers and the checked
  machine (`assignment through this place shape`, wolf-lang#577), so a
  handler writes the word at `offset_of(Frame, rip) / 8` through `f as
  *u64`. Witness: `crates/wolf_driver/tests/freestanding_interrupt.rs`,
  an image QEMU boots whose IDT wolf builds: an `int3` (a trap) returns,
  and a `ud2` and a `#GP` with error code 0x1234 (faults) are resumed
  past the instruction, on both tiers, the frame's layout read back
  from `size_of` and `offset_of`; PAX's kernel routes all 32
  exceptions and its timer this way (wolffe-lang/pax, wolf-lang#578).

---

Cross-references: no-unwinding invariant `[abi.native.nounwind]` ⇄
`[conc.cancel.defer]` (cancellation uses returns) ⇄ `[conc.proc.kill]`
(kill uses region frees, not defers) — the three clauses jointly close
The error design's "errors are values" story at the binary level.
