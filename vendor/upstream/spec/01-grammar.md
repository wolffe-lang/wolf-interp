# Wolf Language Specification — 01: Surface Grammar

Status: normative, **grammar/1** (declared at v0.1.0 by r01).
The surface grammar is additive-only until v0.2 — see §10
`[gram.version]`. Clause anchors (`[gram.*]`) are stable:
they are cited by later spec documents, conformance tags (`conforms:`), and
diagnostics. EBNF blocks tagged ` ```ebnf ` are extracted to
`spec/grammar.ebnf` by `cargo xtask spec-extract` (CI-enforced sync).

Notation: W3C-style EBNF. `::=` defines; `|` alternates; `?` optional; `*`
zero-or-more; `+` one-or-more; `A - B` matches what `A` matches and `B` does
not (the W3C exception); parentheses group; terminals in `'quotes'`;
UPPER names are lexer tokens, lower names are syntactic productions.

This document says what *parses*. Meaning is informal gloss except for
explicitly normative desugarings such as `[gram.expr.if.head]`; other
semantics live in 02-memory-model, 03-concurrency, and later sema documents.

---

## 1. Lexical structure `[gram.lex]`

### 1.1 Source `[gram.lex.source]`

Source files are UTF-8, extension `.lu`. A byte order mark at the very
start of a file is stripped and is never a diagnostic (tolerated,
kept in place by the formatter); anywhere else it is a stray character
(E0107). Tokens are defined over Unicode scalar values; all offsets in
diagnostics and slicing are byte offsets.

```ebnf
SCALAR ::= /* any one Unicode scalar value */
NL     ::= /* U+000A */
```

`SCALAR` and `NL` are the two primitives every literal body is written
over. A literal whose body may not cross a line says so by excluding `NL`
from its text production rather than in prose (#215).

### 1.2 Comments `[gram.lex.comment]`

`// …` line comment. `//! …` inner doc comment (file/module header; corpus
directives live here). `/// …` outer doc comment (documents the next item).
No block comments (nesting arguments lose to simplicity + lexer speed).

**Shebang** `[gram.lex.shebang]`: a line beginning `#!` at byte offset 0 —
and at no other offset — is trivia, consumed to the end of the line,
unless the byte after `#!` is `[`: `#![` is the file-wide attribute
opener (`[gram.attr.index]`), one dedicated token, at byte 0 or below
the shebang line (real interpreter lines start `#!/`). The shebang
carries no meaning to the language; it exists so an executable script is
an ordinary translation unit. Elsewhere `#[` opens an attribute, `#![`
opens a file-wide attribute (legal only at the top of the file — E0211
anywhere else), and any other `#` is a stray byte.

### 1.3 Identifiers `[gram.lex.ident]`

```ebnf
IDENT ::= ('_' XID_Continue+) | (XID_Start XID_Continue*)
```

`XID_Start` and `XID_Continue` are the properties of **Unicode
17.0.0**, as its `DerivedCoreProperties.txt` defines them (SHA-256
`24c7fed1195c482faaefd5c1e7eb821c5ee1fb6de07ecdbaa64b56a99da22c08`).
An implementation's identifier tables are that file's, whatever
Unicode database the host or a library carries, so a program lexes the
same everywhere. A later Unicode release is adopted by amending this
paragraph, with a witness from that release. (Added for
wolf-lang#1039; at wolf 0.2.40 and lupin 0.1.62 the four machines
accepted identifiers new in 15.0, 15.1, 16.0 and 17.0 and refused the
unassigned U+0378.)

A bare `_` is the wildcard identifier (never a binding you can read);
`_foo`-style identifiers are ordinary names, conventionally unused.
Identifiers that collide with reserved keywords do not parse (`[gram.inv]`).

### 1.4 Integer and float literals `[gram.lex.number]`

```ebnf
INT   ::= DEC_LIT | '0x' HEX_DIGIT ('_' | HEX_DIGIT)* | '0o' OCT_DIGIT ('_' | OCT_DIGIT)* | '0b' BIN_DIGIT ('_' | BIN_DIGIT)*
DEC_LIT ::= DIGIT ('_' | DIGIT)*
FLOAT ::= DEC_LIT '.' DEC_LIT EXPONENT? | DEC_LIT EXPONENT
EXPONENT ::= ('e' | 'E') ('+' | '-')? DEC_LIT
```

A float requires digits on **both** sides of the dot: `1.0` is a float;
`1.` is an integer followed by `.` (member access — `1.s`, `4096.kb` are
member/method access on the literal `[gram.amb.intdot]`); `1..10` is a
range. Underscore separators: `2_147_483_647`.

Counter-example: `1.e5` does not parse as a float (it is member access on
`1` with member `e5`); write `1.0e5`. Diagnostic should suggest the fix.

### 1.5 String literals — the mode stack `[gram.lex.str]`

Every plain string literal is an f-string (X9/D26). The lexer runs a mode
stack; inside interpolation braces it re-enters normal token mode. Nesting
strings inside interpolations is legal to depth 8; deeper is an error with
a "you do not want this" diagnostic (E0007, enforced at the parse tier).
The lexer's hard safety rail is depth 32 (E0108) — between 8 and 32 the
input still tokenizes so the parser can produce the friendly error.

```ebnf
STRING     ::= '"' STR_PART* '"'
STR_PART   ::= STR_TEXT | STR_ESC | '{{' | '}}' | INTERP
STR_TEXT   ::= (SCALAR - ('"' | '\' | '{' | '}' | NL))+
STR_ESC    ::= '\' ('n' | 't' | 'r' | '0' | '\' | '"') | '\x' HEX_DIGIT HEX_DIGIT | UNI_ESC
UNI_ESC    ::= '\u{' HEX_DIGIT HEX_DIGIT? HEX_DIGIT? HEX_DIGIT? HEX_DIGIT? HEX_DIGIT? '}'
INTERP     ::= '{' expr FORMAT_SPEC? '}'
FORMAT_SPEC ::= ':' ((FMT_FILL? FMT_ALIGN)? '+'? '0'? DIGIT* ('.' DIGIT+)? FMT_TYPE?)  /* [type.interp.spec] */
FMT_FILL   ::= SCALAR            /* one byte wide: a multi-byte fill is E0412 */
FMT_ALIGN  ::= '<' | '^' | '>'
FMT_TYPE   ::= 'b' | 'o' | 'x' | 'X' | 'e' | 'E' | 'f'
```

- `{{` and `}}` are literal braces `[gram.lex.str.escape]`. `$` is an
  ordinary character and escapes nothing, so a literal `${` is spelled
  `${{` — `"$host${{uri}}"` is the text `$host${uri}` (wolf-lang#134,
  appended 2026-09-11: nothing said so, and `$`+`{` is the commonest
  two bytes in configuration text).
- The `:` beginning a format spec is the first top-level `:` inside the
  interpolation (top-level = not inside nested `(` `[` `{` or a nested
  string) `[gram.amb.fmtcolon]`.
- Escapes: `STR_ESC` — `\n \t \r \\ \" \0 \x7f \u{1F43A}` — and nothing
  else; any other `\` is **E0101** at the escape. `\u{…}` takes one to six
  hex digits (`UNI_ESC`); the bound is on the escape's SHAPE, not on the
  value it names, so leading zeros count and `"\u{0000041}"` is refused
  before anything asks that it spells `A`. `\'` is a `char` literal's
  escape only — inside `"…"` it is E0101 like any other unknown escape.
  `[gram.lex.char]`'s set is this one plus `\'`, which its production now
  says rather than asserts (#198).

**Multiline** `[gram.lex.str.multi]`:

```ebnf
MULTILINE_STRING ::= '"""' MULTI_PART* '"""'
MULTI_PART ::= MULTI_TEXT | STR_ESC | '{{' | '}}' | INTERP
MULTI_TEXT ::= ((SCALAR - ('\' | '{' | '}'))+) - (SCALAR* '"""' SCALAR*)
```

`"""` opens; the literal ends at the next `"""`. `MULTI_PART` is `STR_PART`
with the line break and the lone `"` admitted as text — the lexer scans a
multiline body with the same routine as a plain one — so **escapes and
interpolation work inside `"""…"""`**, and that is a derivation rather
than a silence read against the two neighbours below, which say the
opposite outright (#215; the tree-sitter grammar work had to decide whether an invalid escape is
possible here, and the productions could not answer). `\q` inside a
multiline is E0101, the same refusal it is inside `"…"`. What parses is
not what the mid-end compiles today: interpolation inside a multiline is
refused by name in the conservatism ledger (`5be3dd2` formatting), which is a
ledger row, not a grammar fact.

The layout is a side condition on the parse, not part of it, one rule
per code: a `"""` delimiter stands alone on its line — the opening
`"""` must be the last thing on its line and the closing `"""` the first
thing on its after whitespace, one rule and one code for both (E0103);
the closing delimiter's column sets the dedent — every content line must
start with at least that much whitespace, which is stripped (SE-0168
lineage), and a content line that sits left of that margin is E0104; a
line whose margin mixes tabs and spaces differently from the closing
delimiter's is E0105, because the comparison is byte-for-byte and never
by visual width. First newline after the opening `"""` is dropped. In a
plain `"…"` string the same family owns the bare `{`: it opens an
interpolation, and an interpolation still open when the line ends is
E0102 — the string never closed (`{{` is the literal brace).

**Raw** `[gram.lex.str.raw]`:

```ebnf
RAW_STRING ::= 'r' HASH_FENCE '"' RAW_TEXT '"' HASH_FENCE
HASH_FENCE ::= '#'*
RAW_TEXT   ::= SCALAR*
```

`r"…"`, `r#"…"#`, `r##"…"##`. Two side conditions no context-free
production carries: the two `HASH_FENCE`s are the SAME fence (they
balance), and `RAW_TEXT` ends at the first `"` followed by it. What the
production DOES carry is the escape answer — `RAW_TEXT` derives scalars
and nothing else, no `STR_ESC` and no `INTERP` — so "no escapes, no
interpolation" is read off it instead of asserted beside it (#215).

**Generalized literals** `[gram.lex.str.gen]`:

```ebnf
GENERALIZED_STRING ::= IDENT '"' GEN_TEXT '"'
GEN_TEXT ::= (SCALAR - ('"' | NL))*
```

`re"[a-z]+"`, `path"/etc/hosts"` — no whitespace between the `IDENT` and
the `"` (`re "x"` is two tokens), and the prefix is any identifier that is
not a reserved keyword. Desugars to a comptime call
`IDENT.from_literal("…")`. `GEN_TEXT` derives scalars only, like
`RAW_TEXT`: a raw-mode body, no escapes and no interpolation, and it does
not cross a line.

### 1.5b Char literals `[gram.lex.char]`

```ebnf
CHAR_LIT  ::= "'" (CHAR_TEXT | CHAR_ESC) "'"
CHAR_TEXT ::= SCALAR - ("'" | '\' | NL)
CHAR_ESC  ::= STR_ESC | '\' "'"
```

One Unicode scalar value between single quotes (`a900b8c` —
`[type.char]` owns the type): `'a'`, `'é'`, `'🐺'`, `'\n'`, `'\''`,
`'\u{1F43A}'`. `CHAR_TEXT` — any single scalar other than `'`, `\` or a
newline — now derives that instead of being named here and defined
nowhere, one more of #215's holes. The escape set is the string set plus
`\'` — which
`CHAR_ESC` now derives from `STR_ESC` instead of restating, so the
claim is read off the productions (#198); `\u{…}` takes one to six hex
digits — the bound is `UNI_ESC`'s, one production reached from both
literals, and it binds in string literals too
(`[gram.lex.str.escape]`, where a witness pins it). Seven or more
digits, or none, is **E0101** at the escape (the digit count is the
escape's shape, not the `char`'s: leading zeros count, so `'\u{41}'`
and `'\u{000041}'` are both `'A'` and `'\u{0000041}'` is refused
before anything asks what value it names). Malformed shapes are
**E0110** with an `Error` token, one report each: an empty `''`;
more than one scalar
(`'ab'` — and a combining pair like `'e\u{301}'` is two scalars: a
`char` is a scalar, not a grapheme); a literal not closed before the
end of its line; and a `\x`/`\u` escape naming a non-scalar (the
surrogate gap `0xD800..=0xDFFF`, or above `0x10FFFF`) — the value a
`char` cannot hold is the value its literal cannot spell. A `char`
literal ends its line's statement (`[gram.lex.newline]`).

### 1.6 Newline termination `[gram.lex.newline]`

Go-adapted, last-token-only, **normative and byte-exact** (Track 2 must
match):

A statement terminator is inserted at a newline iff the last token on the
line is one of:

- an identifier or `_`
- any literal (INT, FLOAT, CHAR_LIT, any string-mode end, `true`, `false`)
- one of the keywords: `return`, `break`, `continue`
- a closing delimiter: `)`, `]`, `}`
- postfix `?`

No terminator is inserted otherwise — in particular after binary operators,
`.`, `,`, `=`, open delimiters, and keywords other than the three above.
Multiline expression style is therefore **trailing** operator/dot; the
formatter enforces it (`[gram.fmt.continuation]`).

`;` is an explicit terminator token, interchangeable with the inserted one
in statement position — it separates statements in single-line blocks
(`{ print(USAGE); return 2 }`, the guard-clause idiom). It also closes a
binding header (`[gram.expr.if.head]`), where a literal `;` is required:
an inserted newline terminator is **not** a substitute. An empty statement
(a `;` with no statement before it on the same line) is an error (E0002).
The formatter preserves binding-header semicolons and strips every other
`;` that is not separating statements within a single-line block
(`[gram.fmt.inline]`). No newline-insertion rule changes for a header;
a header may break after its literal `;`, but not replace it with a newline.

Exceptions (grammar-level):
- The *innermost* enclosing delimiter decides: when it is `(`, `[`, or an
  interpolation, newlines never terminate. A `{…}` block re-enables
  insertion inside itself whatever it is nested in — statements inside a
  closure body passed as a call argument still terminate. `{…}` never
  suppresses.
- No terminator is inserted after the `]` that closes an attribute
  (`#[…]`) — the attribute prefixes the construct on the next line.
- No terminator is inserted at a newline when the next token is `else`
  (one token of lookahead; trivia between the newline and the `else` —
  blank lines, comments — does not count). A line whose first token is
  `else` continues the previous statement: `}` newline `else {` is
  `} else {`, `f()` newline `else 0` is `f() else 0`, and `if c then a`
  newline `else b` is the bare two-way `if` (`[gram.expr.if]`). Which
  `else` it is, the binding decides (`[gram.amb.else]`); the line never
  does.
  (Ruled 2026-09-09, wolf-lang#276. The rule this replaces was Go's —
  `else` had to share the `}`'s line — and a reader met it as E0005 on
  an aligned `if` / `else if` / `else`. Readers do not learn a layout
  rule; the formatter keeps its one shape, `[gram.fmt.brace]`. E0005
  is retired.)
- A terminator may be omitted before a closing `}` (Go's rule 2): the
  final statement of a single-line block needs no `;`.
- **A `{` on its own line after an `if`, `while`, `for` or `loop`
  header is E0201, by design** (wolf-lang#824, wolf-lang#822, yew's fuzz fork):
  the header's last token took the terminator, and a `{` that begins a
  line begins a block statement, so the lookahead `else` has is not
  extended to `{` — the formatter's one shape is `[gram.fmt.brace]`. A
  header that runs over several lines breaks after an operator (`if a
  &&` / `b {`). E0201's report there says why, labels the brace, and
  offers the machine-applicable edit that joins the brace to the
  header's line (none when a comment lies between). Witness
  `corpus/grammar/if_brace_next_line.lu`.

Counter-example (does not parse; diagnostic points at the break):

```text
let x = a
      + b        // ERROR: `+ b` is a new statement; write `a +` on line 1
```

### 1.7 Nesting rails `[gram.lex.rails]`

Hostile nesting degrades to diagnostics, never to crashes. Normative
rails: string/interpolation mode nesting per `[gram.lex.str]` (8
friendly / 32 lexer); **expression/statement recursion depth 256** —
deeper input is rejected with a diagnostic at the point the rail is
hit. Both implementations enforce identical rail values
(differential-tested).

---

## 2. Compilation unit & items `[gram.item]`

### 2.1 Unit `[gram.item.unit]`

```ebnf
unit  ::= inner_doc* inner_attribute* item*
item  ::= attribute* visibility? bare_item
bare_item ::= fn_item | let_item | var_item | type_item | trait_item
            | impl_item | use_item | import_c_item | const_item
            | error_item | extern_let_item
visibility ::= 'pub' ('(' 'pkg' ')')?
```

Directory = module; there is no `mod` keyword. `[gram.item.module]`

### 2.2 Imports `[gram.item.use]`

```ebnf
use_item ::= 'use' path ( '.' '{' IDENT (',' IDENT)* ','? '}' )? ('as' IDENT)? TERM
import_c_item ::= 'import' 'c' STRING TERM
path ::= IDENT ('.' IDENT)*
```

`use std.fs` · `use std.{fs, net}` · `use verylongname as vln`. `import c
"stdlib.h"` binds the contextual namespace `c` (`[gram.inv.ctx]`); the
string is a header name, not wolf syntax. A prelude (spec 02-…) makes
`print`, `Map`, `List`, `channel`, `Mutex`, region/pool APIs ambient.

An import binds names in the file that contains it. Resolve the longest
module prefix of the path first. If the whole path names a module,
`use m.f` binds that module, even if `m` also declares a function `f`.
Otherwise, when the last segment names a public function of the module,
`use m.f` binds that function as `f`, and `use m.f as a` binds it as
`a`. In `use m.{f, g}`, resolve each name as in the corresponding
individual import. A file name never adds a module segment
(`[gram.item.module]`, `[conf.directive.standalone]`).

Call the selected function by the bound name, in the usual lookup order
(`[conf.resolve.ambient]`). Its body still runs in its declaring module.
For example, `use std.time` permits `time.local(0)`; `use std.time.local`
or `use std.time.{local}` permits `local(0)`. The latter two do not
bind a module called `local`. See `[type.method.resolve]` for a method
call on a function.

### 2.3 Functions `[gram.item.fn]`

```ebnf
fn_item   ::= fn_qual* 'fn' IDENT generics? '(' params? ')' fn_ret? fn_body?
fn_body   ::= block | TERM   /* absent only before the enclosing '}' */
fn_qual   ::= 'comptime' | 'extern' STRING | 'export'
generics  ::= '[' generic_param (',' generic_param)* ','? ']'
generic_param ::= IDENT (':' bound)? | IDENT ':' 'type'
bound     ::= path ('+' path)*
params    ::= param (',' param)* (',' '...' | ','?)
param     ::= param_mode? IDENT ':' type | param_mode? 'self' view_set?
param_mode ::= 'mut' | 'take'
view_set  ::= '.' '{' IDENT (',' IDENT)* '}'
fn_ret    ::= '->' ret_type
ret_type  ::= type ('!' (error_row | path))?   /* `-> !T` parses via type's '!' type */
```

- A final `, ...` is restricted to a C membrane, after at least one
  fixed parameter (`[abi.c.variadic.syntax]`). It is not a parameter
  named `...`, and cannot have a type, mode or trailing comma.
- Modes (Tier 0): default is `read` (no keyword — the absence *is* the
  syntax); `mut` = exclusive inout; `take` = consume.
- View sets: `fn norm(mut self.{x, y})` — field-granular exclusivity.
- Returns: `-> T` plain; `-> !T` error union with inferred private row;
  `-> T ! {Tag(Payload), io.Error}` explicit row (`[gram.type.row]`).
- Generic params use `[]` — there is no `<>` anywhere in the language.
- Bodyless form under `extern`, or as a trait member (a required
  method the impl must provide). Its terminator is the TERM — the
  newline of the multi-line spelling, or an explicit `;` — and it may
  be omitted when the enclosing `}` follows immediately, so
  `trait Add { fn add(self, other: Self) -> Self }` parses (wolf-lang#338,
  wolf-lang#332). Nothing else may omit it: a body-less signature
  followed by another declaration is still E0201.

Examples: see `corpus/wordcount.lu` (`fn top[T](m: Map[T, int], n: int)`).

Counter-example: `fn f(x: mut int)` does not parse — modes precede the
*name*, not the type: `fn f(mut x: int)`.

### 2.4 Bindings & constants `[gram.item.let]`

```ebnf
let_item ::= 'let' binder (',' binder)* TERM
var_item ::= 'var' binder (',' binder)* TERM
binder ::= pattern (':' type)? '=' expr
const_item ::= 'const' IDENT (':' type)? '=' expr TERM
extern_let_item ::= 'extern' STRING 'let' IDENT ':' type TERM
```

`let` immutable, `var` mutable, `const` comptime-evaluated. Item-level and
statement-level share the grammar. `let (a, b) = pair` destructures. At
item level every initializer is comptime-evaluated (module state,
`[mem.static.3]`). `extern "c" let NAME: *T` names a symbol the link
defines, with no initializer (`[abi.link.extern]`, wolf-lang#576); the parser
also reads `var`/`const` and an initializer there, so the checker
refuses each by name (E0821).

**A `let` binding's FIELDS are as immutable as the binding** (wolf-lang#338,
wolf-lang#331): `let r = Row{…}` then `r.cents = 5` is E0410 at the
field write, exactly as `r = …` is. `let` is a rule about the value,
not about rebinding — E0410's note has always said "`let` names a
value once", and the value includes its fields. Both machines ran the
field write to completion until wolf-lang#338 (they agreed, so the differential
could not see it), and a reader told the rule by chapter 3 could not
predict it. Elements reached through an index are a different
question, left where they were (`[mem.tier0]`'s exclusivity and
freeze); write a field through a `var`, or build the value complete in
the `let`.

**A `let` binding is not lent `mut` either** (wolf-lang#1173): a `mut`
argument lends its place to the callee to write
(`[mem.tier0.mode.mut]`), so `let x = 1` then `bump(mut x)` is E0410
at the argument, and so is `bump(mut r.a)` through a field of a `let`
binding, exactly as the store is. An element reached through an index
stays where the store leaves it (`bump(mut xs[0])` is accepted). The
rule names `mut` arguments: a `(mut xs)` receiver on a `let` binding
and a pattern binding lent `mut` are not refused by it. Declare the
binding with `var` to lend it.

**Comma groups**: one keyword may carry several *complete* binders
— `var i = 0, c = 1`, `let a: int = 1, (x, y) = pair()` — each with its
own pattern, optional ascription, and initializer. Unambiguous by
construction: every binder has its own `=`, call arguments are
bracketed, and wolf has no unparenthesized tuple expressions, so a
comma at statement depth can only begin the next binder. Semantics are
exactly the sequence of single bindings, left to right — a later
binder may read an earlier one. `wolf fmt` keeps a group on one line
when it fits and breaks one-binder-per-line when it does not; the
group is never rewritten into separate statements.

Refused by name: one initializer for several names (`var i, c = 0` —
E0201; the note offers `var (i, c) = (0, 0)` and `var i = 0, c = 0`);
a binder without an initializer (`var i, c` — bindings always
initialize); Python's bare tuple (`let a, b = 1, 2` — E0201 by name:
it needs unparenthesized tuple expressions on both sides, which wolf
does not have; the tuple pattern with two parens covers the use).
**The bare tuple's refusal is one report, and it points at the comma
after the group's first binding that has no value** — where that
binding's `=` should have stood, the first byte at which the input
stops being a legal `let`: `let a, b = 1, 2` is E0201 at the `,` after
`a`, `let a, b, c = 1, 2, 3` at the `,` after `a`, and
`let a = 1, b, c = 2, 3` at the `,` after `b`. It is never the end of
the initializer list, although that is where the count mismatch
becomes knowable: the comma is what the user typed and what has to
change. **The cost, stated:** zero — a parse refusal, no program runs.
(Ruled 2026-09-11, BACKLOG B25 — wolf-lang#228, DIV-2026-021:
lupin 0.1.24 pointed at the comma and wolfc at the initializer list's
end, ten bytes apart on `grammar/let_group_bare_tuple.lu`, a
divergence the corpus directive could not see because it pins codes
and not spans. The loser moved: wolfc takes the comma at wolf-lang#399.)

### 2.5 Types `[gram.item.type]`

```ebnf
type_item   ::= 'type' IDENT generics? '=' type_def TERM?
type_def    ::= struct_def | enum_def | type   /* `distinct T` via prefix_type_kw */
struct_def  ::= 'struct' '{' field* '}'
field       ::= attribute* visibility? IDENT ':' type ','?
enum_def    ::= 'enum' '{' variant (',' variant)* ','? '}'
variant     ::= IDENT ('(' type (',' type)* ')')?
```

Sugar: `struct Name { … }` and `enum Name { … }` at item level are
accepted and canonicalized by the formatter to themselves (they are the
idiomatic spelling; `type Name = struct { … }` is the general form that
also serves comptime type construction).

```ebnf
struct_item ::= 'struct' IDENT generics? '{' field* '}'
enum_item   ::= 'enum' IDENT generics? '{' variant (',' variant)* ','? '}'
```

(These two are included in `bare_item`.)

Member names `[gram.item.type.names]` (2026-11-08, wolf-lang#1060):
the variants of one enum have distinct names, and so do the fields of
one struct, in every spelling of either (`enum E { … }`,
`type E = enum { … }`, `struct P { … }`, `type P = struct { … }`). A
name declared again in either list is **E0302** at the second
declaration, with the first as its secondary label, as for two items
of one module; the item collector reports it, used or not. Names
compare as spelled, so `a` and `A` are two variants. The rest of the
language already assumes it: `E.A` (`[gram.expr.variant]`) and a bare
`A` in an arm (`[gram.pat.nullary]`) each pick out one variant, and a
struct pattern names each field at most once (`[gram.pat.struct]`).
Before this clause, `enum E { A(int), A(str) }` built and matched the
first variant and left the second unreachable. Files:
`resolve/enum_variant_twice.lu`, `resolve/enum_variant_twice_payload.lu`,
`resolve/struct_field_twice.lu`, `resolve/type_decl_member_twice.lu`,
`resolve/enum_variant_case_distinct.lu`.

### 2.6 Traits & impls `[gram.item.trait]`

```ebnf
trait_item ::= 'trait' IDENT generics? ('{' trait_member* '}' | '=' bound TERM?)
trait_member ::= fn_item | type_item | const_item
impl_item  ::= 'impl' generics? type ('for' type)? '{' impl_member* '}'
impl_member ::= fn_item | type_item | const_item
```

The `=` form is an **alias bound** (wolf-lang#328, `[type.trait.op.alias]`):
`trait Num = Add + Sub + Mul + Div + Rem + Eq + Ord` declares no
members; a bound naming it means every trait in its list, and it is
never itself implemented (`impl Num for T` is E0507) or satisfied on
its own.

Nominal traits, checked generics. Adapter types are `distinct`
types (`type Cover = distinct Song`): same layout as the base, free
bidirectional `as` casts, an *own* empty impl set — the sanctioned
orphan-rule escape, with no dedicated keyword. An adapter of a `Copy`
scalar is `Copy` (`[mem.tier0.move.3]`, wolf-lang#824): a `distinct int`
coordinate crosses a function boundary and is read twice without a
`copy`. The impl subject is a *type*
(so `impl[T] List[T] { … }` works); when `for` is present the first
type is the trait path applied to its arguments.

Punctuation asymmetry, intentional: struct **fields** are
newline-separated declarations (per-field `','?`); enum **variants**
and error-**row** entries are comma-punctuated lists. Fields read like
items; variants and rows read like alternatives.

### 2.8 Error-set aliases `[gram.item.error]`

```ebnf
error_item ::= 'error' IDENT '=' error_row TERM?
```

`error IoErrors = {none, parse, io}` names a set of tags. The name is
**transparent**: it is a spelling for the tags, never a type of its
own, and `[type.err.alias]` has the semantics. `error` is
**contextual, not reserved** (`[gram.inv.ctx]`): it is the keyword only
in item position with an `IDENT` and an `=` after it, so `let error =
1`, `error(reason)` and a field named `error` all still parse — two
tokens of lookahead decide, and a file that used `error` as a name
before this clause parses to the same shape after it. An alias is an
item like any other: `pub` applies, attributes apply, and `stmt_base`
re-enters the item grammar, so the block form parses to the same item
and meets the same nested-item refusal every other item kind meets
there today (a nested `type` answers word for word).

The right-hand side is exactly `error_row` (`[gram.type]`), so an
alias composes by naming another alias in a row entry —
`error ConfigErrors = {IoErrors, closed}` — and the checker flattens
at use (`[gram.type.row.flatten]`). The open marker `..` is refused
in an alias's row (E0201): an alias is a closed set of tags by
definition, and a row that is open at its source is open at every use
whether an alias names it or not. An alias entry carries no payload
of its own (`{IoErrors(int)}` is E0601 — the tags it names already
declare what they carry).

**The bare spelling.** A postfix row position also admits a bare
`path`: `-> Config ! IoErrors` is `-> Config ! {IoErrors}`, the same
one-entry row with the braces off, and the same type as the tags
written out. This is the spelling wolf-std#36 filed for — a signature
that has stopped communicating once it reaches six tags — and it is
the whole reason the item exists. A path there that names no alias is
one tag, exactly as `{tag}` is: resolution decides, and it decides the
same way in both spellings. The formatter keeps whichever the author
wrote (`! IoErrors` and `! {IoErrors}` are one type, and rewriting
either into the other would relay a line that already says what it
means — `[gram.fmt.if]`'s precedent for the one place the one-shape
rule yields). Files: `rows/error_alias_row.lu`,
`rows/error_alias_union.lu`, `rows/error_alias_transparent.lu`,
`rows/error_alias_ident.lu`; refused: `rows/negative/error_alias_cycle.lu`,
`rows/negative/error_alias_open.lu`.

### 2.7 Attributes `[gram.item.attr]`

```ebnf
attribute ::= '#[' attr (',' attr)* ']'
inner_attribute ::= '#![' attr (',' attr)* ']'
attr      ::= path attr_input?
attr_input ::= '(' attr_arg (',' attr_arg)* ')' | '=' literal
attr_arg  ::= attr | literal   /* `key = "v"` is attr with '=' input */
```

Closed, structured — attributes are not token soup (no macros at v1).

**The set is closed, and the closure is enforced** `[gram.item.attr.set]`
(K13, ruled 2026-10-02, STATUS #31 — wolf-lang#519): an attribute
either means something to the compiler, in the position where it is
written, or the program is refused with **E0817** naming it. Before
the rule an attribute nothing read compiled on every machine and meant
nothing. The implemented attributes and their positions:

| attribute | written on | meaning |
|---|---|---|
| `#[trusted]`, `#[trusted("…")]` | a function | the audited ring (`[mem.unsafe]`, E1303) |
| `#[consttime]`, `#[consttime(public(…))]` | a function | the constant-time contract (spec/09 `[ct.attr]`) |
| `#[allow(w1301, …)]` | any attributed node | item-granular warning suppression (§9.3); the arguments are diagnostic codes through the ordinary `attr_arg` production |
| `#[index(0)]`, `#[index(1)]` | any attributed node | the origin marker (`[gram.attr.index]`) |
| `#[budget(fuel = N, heap = N, depth = N)]` | a statement or an item | the comptime evaluation budget at that site (E0709) |
| `#[repr(c)]` | a struct | the C layout (spec/04 `[abi.layout.c]`) |
| `#[repr(c, packed)]` | a struct | the C layout, alignment 1 and no padding (spec/04 `[abi.layout.packed]`) |
| `#[repr(c, align(N))]` | a struct | the C layout aligned to at least `N` (spec/04 `[abi.layout.align]`) |
| `#[cfg(target = "…")]` | an item, a statement, a field | conditional compilation (`[gram.item.attr.cfg]`) |

Everything else is E0817: a name wolf does not know; a known attribute
nothing implements yet — the performance contracts `#[noalloc]`,
`#[inplace]`, `#[nopanic]`, `#[bounded_stack]` (named at v1, no
checker exists, wolf-lang#180), `repr(transparent)` and a packing
bound `repr(packed(N))`, `#[thread_local]` (STATUS #32 R4),
`#[section(…)]` / `#[link_section(…)]` (KWC K6) — each refused by
name until the lane that implements it; and an implemented attribute
in a position where nothing reads it (`#[repr(c)]` on a function). A
representation that is implemented but cannot be laid out as written
(`align(3)`, `packed` without `c`) is E0820 (spec/04
`[abi.layout.align]`). A refused attribute takes no effect. The inner
form `#![…]` keeps its own rule (E0813, below).

**Conditional compilation** `[gram.item.attr.cfg]`: `#[cfg(target =
"S")]` keeps the node it is written on when `S` names the build's
target — the whole triple (`x86_64-unknown-linux-gnu`) or the
triple's architecture, its first component (`x86_64`) — and drops it
otherwise. Several `cfg` items on one node all have to hold. A dropped
node is removed after parsing and before name resolution: its names
are never defined, its body is never resolved, typed or lowered, on
any machine, so it may name what exists only on its own target. It
must still parse. The predicate is exactly one `target = "…"`; `S`
must name a target wolf knows (the hosted triples `[abi.c.targets]`
lists, `x86_64-unknown-linux-musl`, `x86_64-unknown-none`, or the
architectures `x86_64` and `aarch64`); anything else — another key (`cfg(unix)`), several
predicates, a string that names no target — is E0817 and the node is
kept, so a typo can never silently drop code and one mistake is one
diagnostic. The build's target is the host's until a build can select
another (KWC K1). Witnesses: `grammar/cfg_target_arch.lu` (exactly
one of two definitions survives on every host),
`grammar/cfg_target_freestanding.lu` (an ill-typed item and statement
gated to the freestanding target never reach the type checker),
`grammar/cfg_target_unknown.lu`, `grammar/cfg_predicate_unknown.lu`;
refused attributes: `grammar/attr_*.lu`.

**The origin marker** `[gram.attr.index]` (`c1ca543`): the marker
decides whether subscripts in its lexical scope count from 0 or from 1
(`[gram.expr.index.origin]` has the semantics). Two spellings, one
attribute name:

- **File-wide**: `#![index(0)]` / `#![index(1)]` — the
  `inner_attribute` form, legal ONLY as the first non-trivia construct
  of the file: after the shebang and any `//!` header lines, before
  every declaration and before the first item's own `#[…]` attributes.
  Anywhere else it is refused (E0211), parsed but never in force. The
  inner form is strict from birth: at v1 `index` is the only file-wide
  attribute, and an inner attribute naming anything else is an error
  (E0813) — a file-wide marker an implementation silently skipped
  would silently change how every subscript in the file reads.
- **Statement/item**: `#[index(0)]` / `#[index(1)]` in the ordinary
  attribute position, scoped to the annotated node's full lexical
  extent. Nesting is legal; the innermost marker wins; `#[index(0)]`
  inside a 1-origin scope restores the default.
- **Argument**: exactly one, the integer literal `0` or `1` through
  the ordinary `attr_arg` production. Anything else — another number,
  no argument, several, the `=` input form, or a second `index` item
  on the same node — is E0813, and the faulty marker takes no effect
  (one mistake is one diagnostic, never a scope of shifted
  subscripts).
- **Absent marker = origin 0**, exactly today's language: a file with
  no marker is byte-for-byte unchanged in meaning and lowering.

---

## 3. Statements & expressions `[gram.expr]`

Wolf is expression-oriented: blocks evaluate to their final expression.
Assignment is a **statement**, not an expression (`[gram.expr.assign]`).
**One store position carries a mode** (ruled 2026-09-24,
wolf-lang#438 — the index store follows `push`): the right-hand side of
a plain `=` whose place is a container element — `xs[i] = take v`,
`m[k] = take v` — may be spelled `take`, and nowhere else in an
assignment may a mode appear. `take` is a call-site mode, not an
expression, so `x = take v`, `s.f = take v` and every compound
operator's right-hand side fail to parse exactly as before (E0201).
The form is `push(take x)`'s twin — a store is the one `read` position
that KEEPS what it was lent (`[mem.region.edge.elem]`) — and it means
what that spelling means there: the stored value MOVES and `v` is dead
after the statement. The plain store COPIES; 02 has the rule and its
cost. Witnesses (ruled, parked until the machines land them in wave
47): `index_store_take_list`, `index_store_take_map` kept
outside this repository, each
`fail(E1001)` on the wolfgang lanes and `trap(use-after-move)` on lupin
once landed, `fail(E0201)` on all three today.

### 3.1 Blocks & statements `[gram.expr.block]`

```ebnf
block ::= '{' stmt* expr? '}'
stmt  ::= attribute* stmt_base
stmt_base ::= let_item | var_item | const_item | assign_stmt | defer_stmt
        | expr_stmt | item
assign_stmt ::= place assign_op expr TERM
              | index_place '=' 'take' expr TERM   /* the one moded store: [gram.expr.assign] */
assign_op   ::= '=' | '+=' | '-=' | '*=' | '/=' | '%=' | '&=' | '|=' | '^=' | '<<=' | '>>='
index_place ::= expr '[' expr ']'   /* a container element; sema checks the container */
defer_stmt  ::= ('defer' | 'errdefer') expr TERM
expr_stmt   ::= expr TERM
place ::= expr  /* must be a place-expression; checked in sema, not grammar */
```

### 3.2 Precedence & operators `[gram.expr.prec]`

One authoritative climb, tightest first. Comparison operators do **not**
chain (`a < b < c` is a parse error with a "did you mean `&&`" diagnostic).

| # | Operators | Assoc |
|---|-----------|-------|
| 1 | paths, literals, `(e)`, block-exprs, closures | — |
| 2 | postfix: call `f(…)`, index/generic-apply `e[…]`, member `.`, postfix `?` | left |
| 3 | prefix: `!` `-` `&` `&mut` `*` `move` `copy` `shared` | — |
| 4 | `as` type cast | left |
| 5 | `*` `/` `%` | left |
| 6 | `+` `-` | left |
| 7 | `<<` `>>` | left |
| 8 | `&` | left |
| 9 | `^` | left |
| 10 | `\|` | left |
| 11 | `==` `!=` `<` `>` `<=` `>=` `<=>` | none |
| 12 | `&&` | left |
| 13 | `\|\|` | left |
| 14 | `..` `..=` ranges (endpoints may be `^n` from-end forms) | none |
| 15 | `else` defaulting (`expr else expr`, `expr else \|p\| expr-or-block`) | right |

Prefix `!` is logical not on `bool` and the bitwise not on an integer
(`[type.int.not]`); there is no `~` (wolf-lang#824, wolf-lang#800: `~x` is the
stray character E0107, whose report offers `!x`). Prefix `&`/`&mut`
create Tier-0 **local** borrows (second-class at function boundaries;
02-memory-model). Prefix `*` is raw-pointer deref
(unsafe tier). `move` transfers a region/value; `copy` forces a copy of a
non-`Copy` value; `shared` creates a Tier-2 RC cell from a value
(`let a = shared (Cfg { limit: 7 })`).

**Operator↔trait bridge** (posture recorded 2026-08-10, wolf-std
F-0004 / issue #5, contract F3; the mechanism landed 2026-09-11 as
`[type.trait.op]` in 10-types, wolf-lang#328). When an operand is a type
parameter or a user type the operators dispatch through traits by
name — `+ - * / %` to `Add.add` `Sub.sub` `Mul.mul` `Div.div`
`Rem.rem`, prefix `-` to `Neg.neg`, `==`/`!=` to `Eq.eq` (negated for
`!=`), the `< <= > >= <=>` family to `Ord.cmp` — homogeneous this
edition; `<=>` on a user type yields the `cmp`'s `Ordering` (`int`
stays the reading on primitives, where the operators are builtin).
Nothing is synthesized: an enum without `impl Eq` is refused by name
like a struct. `Ord requires Eq` stays documentary until supertraits;
the alias bound (`trait Num = …`, §2.6) is the composition this
edition ships. The bare-literal `i32` defaulting vs `impl … for int`
mismatch (F-0004 gap 3) is closed by `[type.numlit]`'s adoption.

### 3.3 Primary expressions `[gram.expr.primary]`

```ebnf
expr ::= else_expr | jump_expr
else_expr ::= range_expr ('else' (block | '|' closed_pattern '|' (expr | block) | expr))?
range_expr ::= r_end (('..' | '..=') r_end?)? | ('..' | '..=') r_end
r_end ::= or_expr | '^' or_expr
/* `^n` marks a from-end endpoint (D25): s[^1], s[^13..], s[..^1].       */
/* tiers 3–13 (or_expr ↓ prefix_operand) are rendered into the extracted
   grammar from the §3.2 climb table by `cargo xtask spec-extract`.      */
postfix_expr ::= receiver (call_args | index_args | '.' member | '?')*
receiver   ::= primary | '(' param_mode expr ')'
/* the moded form is receiver position only: '.' member must follow.  */
call_args  ::= '(' (call_arg (',' call_arg)* ','?)? ')'
call_arg   ::= ('mut' | 'take')? expr
index_args ::= '[' (index_arg (',' index_arg)* ','?)? ']'
index_arg  ::= call_arg | prefix_type_kw type | 'region'
member     ::= IDENT | INT | reserved_kw
/* tuple access: pair.0, pair.1. Member position is keyword-transparent:
   nothing competes with a member name after `.`, so `.take(n)` and
   `s.spawn(…)` parse — member names live in their own namespace. */
primary ::= literal | list_lit | path | struct_lit
          | '(' expr (',' expr)* ','? ')' | block
          | if_expr | match_expr | loop_expr | closure | region_expr
          | scope_expr | select_expr | when_expr | unsafe_expr | spawn_expr
          | asm_expr | borrow_expr
list_lit ::= '[' (expr (',' expr)* ','?)? ']'
struct_lit ::= path '{' (field_init (',' field_init)* ','?)? '}'
field_init ::= IDENT ':' expr | IDENT
literal ::= INT | FLOAT | CHAR_LIT | STRING | MULTILINE_STRING | RAW_STRING
          | GENERALIZED_STRING | 'true' | 'false'
```

Struct literals: `ParseError { at: i, found: c }`; `Point { x }` shorthand
binds the field from the identifier. The shorthand is exactly the
longhand `Point { x: x }`: the identifier is read as an expression, so a
non-`Copy` `x` moves into the field (`[mem.tier0.move.1]`) and a later
use of `x` is E1001 (wolf-lang#488, wolf-lang#486). Illegal in condition/scrutinee
position without parens (`[gram.amb.structlit]`). The separating comma
is **required** between field initializers — the production is the
letter (following the pattern-family precedent):
`Point { x: 1 y: 2 }` and its newline-separated spelling are E0201
with a machine-applicable "add the comma" fix, never a derivation; a
terminator run before the `}` is the multi-line literal's own trailing
layout, not a separator. (Added 2026-09-01, wolf-lang#204 — blast radius
measured first at zero working code: the corpus, wolf-book, wolf-std,
lobo; the one flagged file anywhere is a fuzz-minimized broken-input
formatter fixture.)

**List literals `[gram.expr.list]`** (ruled 2026-09-11, wolf-lang#154).
`[1, 2, 3]` builds a `List[T]`. **Position settles the clash with
indexing**, and nothing else does: a `[` that BEGINS a primary opens a
list literal; a `[` that FOLLOWS a complete expression is the postfix
`index_args` of `[gram.amb.brackets]`, indexing or generic application
as sema decides. The parser always knows which it is — it is either
starting an operand or continuing a postfix chain — so the two forms
never compete for the same token, and `[10, 20, 30][1]` is a literal
indexed, the literal being the primary and the `[1]` the postfix. No
program that parsed before this clause changes shape: a leading `[` was
E0201 everywhere it now opens a literal. The typing (`[type.list.lit]`)
is the other half: the element type unifies across the elements, the
FIRST element that does not fit is the error site, and an empty `[]`
takes its element type from the context — an annotation, a parameter,
a field, a declared return — with E0419 naming the missing annotation
when there is none. Files: `grammar/list_lit_let.lu`,
`grammar/list_lit_empty.lu`, `grammar/list_lit_index.lu`,
`grammar/list_lit_nested.lu`, `grammar/list_lit_arg.lu`,
`grammar/list_lit_multiline.lu`; refused:
`grammar/list_lit_untyped_empty.lu`, `grammar/list_lit_mixed.lu`.

- **Call-site modes (X1)**: `f(mut x)`, `pool[mut prev]` — `mut`/`take`
  are argument prefixes in both call and index argument lists.
- **Receiver modes (X1)**: a method declared `mut self` / `take self` is
  called through a parenthesized moded receiver — `(mut p).norm()`,
  `(take conn).close()` — mirroring call-argument modes exactly. The
  moded form is admitted only where a `.` member immediately follows the
  closing `)`; anywhere else it is a parse error (E0210; primary span = the
  entire parenthesized moded receiver). `read self`
  receivers stay bare: `p.dist()`.
- `index_arg` also admits the type forms no expression can spell
  (`List[handle Node]()`, `channel[region]`) — `e[…]` stays one postfix
  shape and sema sees a single argument list (`[gram.amb.brackets]`).
- `(e)` grouping; `(a, b)` tuple; `(a,)` one-tuple.
- Parenthesized-vs-tuple: comma decides, standard.
- **Declared-row-first tag resolution** `[gram.expr.tagident]`: a bare
  identifier in a *checked position* whose expected type is an error
  union declaring that tag resolves as the tag — the raise value, not a
  name lookup. The checked positions are: the operand of `return` (and a
  fallible function's tail) against the declared return row — the
  original raise-site rule (`01ab40c`, issue #30), in force since then but
  recorded here for the first time (the ruling names the absence a finding);
  a call argument against the callee's declared parameter row; and an
  annotated `let`/`var` initializer against the annotation's row.
  Anything the identifier otherwise resolves to wins first when it is a
  *local binding or generic parameter* (the tightest scopes shadow, as
  everywhere; W0305 warns at the use) — while module items, imports, and
  prelude names LOSE to a declared tag (the `01ab40c` silent-wrong fix:
  `return hex` inside module `hex` under `! {hex}` is the tag). A bare
  identifier no expected row declares resolves as an ordinary name and
  misses with E0301 — the rule is exactly as wide as the declared row.
  (Ruled 2026-08-26, issue #38.) Files: `rows/tag_arg_position.lu`,
  `rows/tag_let_position.lu`, `rows/tag_shadow_local.lu`,
  `rows/negative/tag_undeclared_arg.lu` (counter).
- **A variant value is spelled with its enum** `[gram.expr.variant]`:
  `Ordering.Less`, `Shape.Box(3)` — the variant belongs to its enum,
  and the value names both. A bare capitalized name in value position
  is an error-row tag's spelling (`[gram.expr.tagident]`), so a
  bare `Less` that no local, item, import or declared row resolves is
  **E0301**, and when an enum this file names directly (a module-local
  enum, or one imported by name) declares a variant of that name, the
  diagnostic names the enum and offers `Ordering.` as the edit —
  machine-applicable when exactly one such enum exists. A `match` arm
  is the other position and keeps the bare name (`[gram.pat.nullary]`):
  there the scrutinee's type already says which enum. (Ruled
  2026-09-15, wolf-lang#348: until then the bare value declined at
  typing as an out-of-context row tag and named no fix. No runtime
  cost; a static rule.) File: `typecheck/variant_bare_value.lu`.

### 3.3b The subscript origin `[gram.expr.index.origin]`

(`c1ca543`.) The origin marker (`[gram.attr.index]`) is a purely
lexical, purely frontend property of ORDINAL subscript positions. It
never crosses a call, never enters a type, never reaches the ABI: an
index VALUE is just an int; only the meaning of the spelling at the
subscript site shifts. Inside an `index(1)` scope:

| form | meaning under `index(1)` |
|---|---|
| `xs[i]` | element i, 1-based — lowers to the checked `xs[i-1]`; `xs[1]` is the first element and folds to zero runtime cost; `xs[0]` is out of range BY THE SHIFT and the ordinary bounds check refuses it |
| `s[a..b]` | elements a through b INCLUSIVE — lowers to `(a-1)..b` |
| `s[a..=b]` | the same set as `s[a..b]`; redundant-but-legal |
| `s[..b]` / `s[a..]` | start through element b (lowers `..b`) / element a through the end (lowers `(a-1)..`) |
| `s[^n]`, `s[..^n]`, `..=^n` | UNCHANGED — end-relative is origin-free, `^1` is already "last", in every position and after `..=` |
| `xs.len` | unchanged — a count has no origin |
| bare ranges (`for i in 1..5`, range values) | unchanged — the mode never changes arithmetic values, so `for i in 1..xs.len { xs[i] }` in a 1-origin scope iterates one short unless spelled `1..=xs.len`; iterate `for x in xs` instead |
| `.get(i)`, `.get(a..b)` | unchanged, 0-based (W0317 warns on a literal index fed to `.get` inside a 1-origin scope) |
| map keys, pool handles | unchanged — keys and handles are values, not positions |
| raw-pointer subscripts (unsafe tier) | unchanged — the unsafe tier speaks the machine's 0-based offsets, the same posture as the ABI |
| generic application `e[T]` | not a subscript |
| interpolations (`"{xs[i]}"`), closure bodies | IN the textually enclosing scope — the marker is lexical, full stop, whatever calls what |

**The coupling**: every 1-based culture pairs 1-basing with inclusive
ranges, so `index(1)` makes subscript-position ranges inclusive. A
spelled plain END endpoint is numerically the 0-based exclusive bound
and lowers unchanged; only a spelled plain START endpoint shifts down
by one; `^n` endpoints and open sides resolve exactly as in origin 0.
Worked, against `s.len == 5`: first element `s[0]` ↔ `s[1]`; last
`s[s.len - 1]` ↔ `s[s.len]` (or `s[^1]`, both modes); full slice
`s[0..s.len]` ↔ `s[1..s.len]`; empty-at-front `s[0..0]` ↔ `s[1..0]`
(and anything shorter is `bounds` after lowering, exactly as `b < a`
is in origin 0). The 0-origin idiom `s[1..s.len]` (tail without the
first byte) is, under `index(1)`, the whole string.

**The shift**: applied at subscript lowering, after sema resolves the
brackets as ordinal indexing. A constant index folds; a dynamic index
gains one CHECKED subtraction — an index of int.min in a 1-origin
scope traps `overflow` before the bounds question (X3), every other
out-of-domain index traps `bounds` as today. Traps render per
`[conf.trap.report]` / `[conf.trap.render]`; an implementation whose
human-facing trap text renders an index number renders the writer's
spelling for spans inside a 1-origin scope. Files:
`grammar/index_origin_file.lu`, `grammar/index_origin_scopes.lu`,
`faults/index_origin_zero.lu`.

### 3.4 Control flow as expressions `[gram.expr.flow]`

```ebnf
if_expr    ::= 'if' binding_header? expr 'then'? block ('else' (if_expr | block))?
             | 'if' expr 'then' expr  ('else' (if_expr | expr))?
binding_header ::= ('let' | 'var') binder ';'
match_expr ::= 'match' expr '{' arm* '}'
match_arm  ::= pattern ('if' expr)? '=>' (expr | block)
arm        ::= match_arm arm_sep?
arm_sep    ::= ',' | TERM
loop_expr  ::= 'for' pattern 'in' expr block
             | 'while' binding_header? expr block
             | 'loop' block
jump_expr  ::= 'return' expr? | 'break' expr? | 'continue'
```

Loop labels do not exist at v1: `break`/`continue` target the innermost
loop. Every label surface either collides with expression grammar
(`break name`) or imports sigils; nested-loop escapes use `return` from
a helper. Revisit post-v1 with evidence.

Arm separators (also for `select`): the comma is **required** after an
expression-bodied arm that is followed by another arm, **optional** after a
block-bodied arm (a newline suffices there — the terminator inserted after
the arm's `}` per `[gram.lex.newline]` *is* the separator, hence TERM in
`arm_sep`). The formatter emits trailing commas in multiline arm lists
either way (`[gram.fmt.commas]`).

The condition of `if`/`while` and the scrutinee of `match`/`for` use
no-struct-literal expression mode (a `{` there begins the block —
`[gram.amb.structlit]`).

**The two spellings of `if` `[gram.expr.if]`** (ruled 2026-09-11,
wolf-lang#307). The braced form is `if c { a } else { b }`; a `then`
before a block is *optional* (`if c then { a } else { b }` parses) and
never required. The bare form is `if c then a else b`: each branch is
one expression, and the `if`'s own `else` closes the first. `then` is
required in the bare form because it is the token that closes the
condition — the condition parser is greedy (`if x -1 else 0`,
`if f (y) else z`, `if v [0] else w` would each swallow the next token),
which is the work the braced form's `{` does. The two branches of one
`if` share a form, both blocks or both bare expressions
(`if c then a else { b }` is E0201); an `else if` in a chain picks its
own form. `then` is **contextual, not reserved** — `[gram.inv.kw]`'s
fifty are unchanged: after a `.` it is a member name (`less.then(greater)`,
std's `Ordering.then`), as a binding name it is an identifier, and it is
the keyword only in the one position after a complete `if` condition, so
`if then { … }` with a bool named `then` still parses, the identifier
being the condition. Every program that parsed before this clause parses
to the same shape and meaning after it. A condition followed by neither
`{` nor `then` (`if c 29 else 28`) is E0201, and the message names both
spellings. Files: `grammar/if_then_let.lu`, `grammar/if_then_arm.lu`,
`grammar/if_then_stmt.lu`, `grammar/if_then_chain.lu`,
`grammar/if_then_paren_default.lu`, `grammar/if_then_block.lu`,
`grammar/if_then_ident.lu`, `grammar/if_then_member.lu`,
`grammar/if_then_width.lu`; refused: `grammar/if_then_missing.lu`,
`grammar/if_then_mixed.lu`, `grammar/if_then_let_body.lu`.

**Scoped binding headers `[gram.expr.if.head]`.** The braced `if` and
`while` forms admit exactly one
`let` or `var` binder before the condition:

```wolf
if let x = e; cond { a } else { b }
if var x: int = e; cond { a } else if other { b } else { c }
while let x = e; cond { body }
while var x = e; cond { body }
```

The binder is `[gram.item.let]`'s existing `binder`: an optional type and
an irrefutable pattern, including destructuring (`[gram.pat.binder]`),
not a pattern test or a comma group. There is one initializer, even when
its pattern binds several names. The initializer is an ordinary expression
and may contain `?` and defaulting/handling `else`; its literal `;` closes
it. Only the following condition uses the existing no-struct-literal
mode (`[gram.amb.structlit]`), and that condition must have type `bool`.
An optional `then` before the first block is still legal and formatted
away as in `[gram.fmt.if]`. A header-bearing `if` cannot use bare branches;
an ordinary `else if` without a header still picks its own existing form.

**Normative desugaring.** Write `H` for the one complete declaration
(`let pattern = e` or `var pattern = e`, including any type annotation).
The following equivalences define the feature's meaning, not merely an
implementation strategy:

```text
if H; cond { a } else T
    ≡ { H; if cond { a } else T }

while H; cond { body }
    ≡ loop { H; if !(cond) { break }; body }
```

For `if`, `else T` stands for the entire remaining `else if`/`else` chain
and is omitted on both sides when absent. The inner `if` is the tail
expression of the synthesized block: the result type and value are
unchanged. For `while`, `body` denotes the contents of the original body
block, in its original nested lexical scope, **not a closure or a new
loop**. The synthesized `loop` has the same normal completion value as
an ordinary `while`. No hidden call, allocation, copy, move, error
handler or region-creation construct is added.

- The initializer runs once before the `if` condition. Its new names
  enter scope **after** the initializer, just as for a normal declaration:
  `if let x = x + 1; ...` reads an outer `x` on the right and shadows it
  thereafter. They are visible in the condition and every subsequent
  arm of that chain, including its `else if` conditions and final `else`,
  and nowhere after the chain. A nested header introduces a nested scope,
  not a sibling declaration; it can shadow an earlier header's name.
  Normal lookup and shadow diagnostics apply unchanged (W0304 is the
  existing prelude-name warning, not a new warning for every outer local).
- In a `while`, the declaration runs **before every test**, including the
  first test and the final false test. It is not a once-only loop setup.
  Each iteration has a fresh binding; a body's `continue` re-enters at
  `H`, so mutating a `var` in the body does not carry that binding into
  the next test. The names scope over that iteration's condition and
  body, not the code after the loop.
- The binding's lexical lifetime is the synthesized chain block (or one
  synthesized iteration block for `while`). Its region behavior is
  exactly that block's behavior under `[mem.region]`: ordinary ambient
  allocation (`[mem.region.create.3]`), region escape, move and lend
  rules remain in force. The header does not itself create an arena or
  change the current region; lexical scope and an allocation's region
  are not interchangeable.
- `?` in `e` propagates from the enclosing function or closure, not from
  a hidden wrapper. `else return` likewise returns from that function
  or closure. An `else` consumed inside `e` is the existing expression
  handler/default, not the conditional's `else` after its first block.
- In a `while` initializer, an ordinary `break` exits this synthesized
  loop, `continue` starts its next iteration (re-evaluating `H` without
  testing the interrupted initializer), and `return` exits the enclosing
  function or closure. These are existing jump expressions, including
  their use in an `else` handler, not a new fallible-binding shorthand.
  A jump inside a nested loop or closure keeps its ordinary target.
  In an `if` initializer, `break`/`continue` target an enclosing loop,
  if any; the synthesized block does not add a loop. Existing rules
  for illegal jump targets and jump values still apply.

**Refusals.** More than one binder (`if let x = 1, y = 2; ...` or a second
`let`/`var` before the condition), a missing literal `;` (including a
newline in its place), and a header on the bare `if ... then expr` form
are **E0201**, at the extra binder, missing separator or bare branch
respectively. The message names the supported one-binder, `;`, braced
spelling. A header name read after the chain or loop, with no outer
binding of that name, is **E0301**, ordinary undeclared-name lookup; an
outer name is instead visible again. Refutable patterns retain **E0806**
(`[gram.pat.binder]`). Assignment stays a statement
(`[gram.expr.assign]`): `if x = e; cond { ... }`, parenthesized assignment
and expression-level binding are not introduced.

The ten conformance programs are gated in
[`corpus/grammar/`](../corpus/grammar/): six accepted (`if_let_chain.lu`,
`if_var.lu`, `if_shadow_destructure.lu`, `if_errors.lu`, `while_rebind.lu`,
`while_header_jumps.lu`) and four refused (`refuse_two_binders.lu`,
`refuse_missing_semicolon.lu`, `refuse_bare_then.lu`,
`refuse_after_chain.lu`). Their directives specify the required behavior;
release support is established by execution on that release, not by the
presence of a fixture.

### 3.5 Closures `[gram.expr.closure]`

```ebnf
closure ::= 'fn' '(' params_untyped? ')' (block | expr)
params_untyped ::= closure_param (',' closure_param)* ','?
closure_param  ::= param_mode? IDENT (':' type)?
```

Expression-bodied closure extent rule (`[gram.amb.closure]`): the body is
one `else_expr` — it extends maximally rightward and is terminated only by
a token the expression grammar cannot consume (`,` `)` `]` `}` TERM).
`sorted_by(fn(a, b) b.1 <=> a.1)` parses as expected.

The separating comma is **required** between closure parameters
(2026-09-01, wolf-lang#204): `fn(a b)` is E0201 with the machine-applicable
"add the comma" fix — `closure_param (',' closure_param)* ','?` never
derived the comma-less run.

### 3.6 Regions `[gram.expr.region]`

Both locked forms (X4):

```ebnf
region_expr ::= 'region' IDENT ('(' region_cap ')')?
                         (':' region_strategy)? block          /* sugar   */
              | 'region' (':' region_strategy)? block          /* anon    */
              | 'region' '(' (region_strategy (',' region_cap)?
                             | region_cap)? ')'                /* value   */
              | 'in' expr block                                /* into r  */
              | 'freeze' prefix_operand
region_strategy ::= 'rc' | 'pool' '(' type ')'
region_cap      ::= 'cap' ':' expr
```

- Sugar: `region tmp { … }` — create, scope, free at `}`; the block's
  value escapes by move. The name is optional: `freeze region { … }`
  builds anonymously and promotes (the build-then-share idiom).
- Value: `let r = region()`, `let r = region(rc)`, `region r: pool(Node)
  { … }` names the sugar's region for `in r { … }` use within.
- Cap (wolf-lang#204, `[mem.region.cap.1]`): `region r(cap: 4096) { … }` and
  `let r = region(cap: n)` / `region(rc, cap: n)` set a creation-time
  byte budget. On the sugar form the cap parenthesis follows the NAME
  — an anonymous sugar block takes no cap, by the grammar's own
  disambiguation (`region (cap: n)` is the value form); name the
  region or use the value form.
- `in r { … }` evaluates its block with allocations landing in `r`.
- `freeze e` promotes to deep-immutable; its operand is a *prefix-tier*
  operand (tier 3, like `move`/`copy`/`shared`): `freeze r == x` means
  `(freeze r) == x`. The `in`-block header expression parses in
  no-struct-literal mode. `freeze region { ... } ` composes.
- `move` (prefix operator, tier 3) transfers: `ch.send(move r)`.

`rc`, `pool`, and `cap` are contextual keywords (`[gram.inv.ctx]`).

### 3.7 Concurrency surface `[gram.expr.conc]`

```ebnf
scope_expr  ::= 'scope' IDENT? block
spawn_expr  ::= 'spawn' 'proc' path call_args
select_expr ::= 'select' '{' select_arm (arm_sep select_arm)* arm_sep? '}'
select_arm  ::= pattern 'from' expr '=>' (expr | block)
              | 'timeout' '(' expr ')' '=>' (expr | block)
when_expr   ::= 'when' '(' expr (',' expr)+ ','? ')' block
```

- Task spawning is a *method* on the scope handle (`s.spawn(fn() { … })`)
  — no task-spawn keyword exists; the binder `scope s { … }` makes the
  handle a value (scope handles are values).
- `spawn proc worker(args)` starts a proc under the current supervisor;
  proc linking/monitoring are methods (`w.monitor()`, `w.link()`), not
  keywords.
- `from` and `timeout` are contextual (only meaningful in select arms).
- A select arm's pattern receives every value its channel delivers, so
  it only binds; a bare name there that spells a variant in scope is
  refused (E0806, `[gram.pat.binder]`).
- `when` requires ≥2 operands — it acquires its whole set at once, so
  every sync object the body touches is named in one `when` list.
  (Sync types deliberately carry no methods; the one-operand "method"
  framing this bullet once used described a method that never existed
  — #41/#59.)

### 3.8 Unsafe tier `[gram.expr.unsafe]`

```ebnf
unsafe_expr ::= 'unsafe' block
              | 'unsafe' 'c' capture_list? block          /* inline C   */
asm_expr    ::= 'asm' '{' STRING (',' asm_operand)* ','? '}'
asm_operand ::= IDENT '=' asm_dir '(' asm_constraint ')' expr
              | asm_dir '(' asm_constraint ')' expr
asm_dir     ::= 'in' | 'out' | 'inout' | 'lateout'
asm_constraint ::= IDENT
capture_list ::= '[' IDENT (',' IDENT)* ','? ']'
assume_stmt ::= 'assume' 'noalias' expr (',' expr)+ TERM
borrow_expr ::= 'borrow' expr 'from' expr
```

`asm`, `assume`, `borrow` are only legal inside `unsafe` (enforced in
sema; the grammar accepts them anywhere for recovery quality).
The separating comma is **required** between a capture list's names
(2026-09-01, wolf-lang#204): `unsafe c [a b] { … }` is E0201 with the
machine-applicable "add the comma" fix.
Inline-C block bodies are opaque token text to wolf's lexer (brace-balanced
scan; c10 owns their meaning). `asm_expr` is a `primary`; `assume_stmt`
is a `stmt`; `borrow_expr` is a `primary`.

---

## 4. Types `[gram.type]`

```ebnf
type ::= path type_args?
       | '!' type
       | type '!' error_row          /* postfix row: T ! {row}, any type position */
       | type '!' path               /* an error-set alias: T ! IoErrors (s158) */
       | prefix_type_kw type
       | '*' type                    /* raw pointer, unsafe tier */
       | 'dyn' path
       | '(' type (',' type)* ','? ')'
       | 'fn' '(' (type (',' type)*)? ')' ('->' ret_type)?
       | 'type'                      /* the type of types, comptime */
       | 'region'                    /* the type of first-class regions (X4) */
prefix_type_kw ::= 'shared' | 'handle' | 'weak' | 'distinct'
type_args ::= '[' type_arg (',' type_arg)* ','? ']'
type_arg  ::= type | expr            /* const generics; disambiguated in sema */
error_row ::= '{' row_entry (',' row_entry)* (',' '..')? ','? '}'
row_entry ::= path ('(' type (',' type)* ')')?
```

- `!T` and `T ! {row}` per the error design. In *expression* position `!` is unary not;
  in *type* position it is the error-union constructor. The positions are
  syntactically disjoint (`[gram.amb.bang]`).
- `[gram.type.start]` **A type position holds a type or it is E0206.** A
  token that cannot begin `type` — a keyword the production does not
  name (`p: proc`, `fn(proc)`), a literal (`p: 3`) — where a type must begin is
  **E0206 at that token**, "expected a type", at `parse`: not E0201's
  generic expect-miss, and not a resolution error, because the question
  is settled before any name is looked up. The keywords the production
  DOES name (`fn`, `dyn`, `type`, `region`, the `prefix_type_kw` set)
  begin a type and are not refused. A keyword that begins a statement or
  a declaration (`let`) also cuts the item short, and which report comes
  first for it is recovery's, not this clause's. **The cost,
  stated:** zero — a parse refusal. Witness:
  `grammar/type_position_keyword.lu`. (Written 2026-09-15, wolf-lang#399 —
  wolf-lang#320: `docs/diagnostics.md` has named E0206 since early on,
  no clause or corpus file did, and lupin had spent the number on an
  invention of its own before wolf-interp#93 followed the compiler.)
- Postfix rows are first-class in **every** type position — parameter,
  `let`/`var` annotation, field, variant payload — not just `ret_type`,
  which stays as spelled in `[gram.item.fn]`. (Adopted 2026-08-10 from
  wolf-std F-0002 / issue #3: `std.option`'s six helpers were unwritable
  with rows confined to return position.)
- **A nested error row flattens** `[gram.type.row.flatten]`: the `type '!'
  error_row` production admits its own result, and the nested form means
  the union of the layers — `T ! {a} ! {b}` is `T ! {a ∪ b}`, and
  `!T ! {row}` is `T ! {row}` — one union, tags merged. Rows are
  structural sets, so the same tag spelled in more than one layer is one
  tag; a tag whose layers agree on its payload types merges silently,
  and a tag whose layers disagree is rejected (E0609) — layering that
  must stay separable is a nominal wrapper type, spelled as one. (Ruled
  2026-08-26, issue #34; the reference implementation always
  flattened.) **An error-set alias is one more layer** (wolf-lang#357,
  `[gram.item.error]`, `[type.err.alias]`): a `row_entry` whose path
  names an alias in scope contributes that alias's tags instead of one
  tag of its own, and the union, the merge and the payload conflict are
  this rule's, unchanged. Files: `rows/nested_row_return.lu`,
  `rows/nested_row_param.lu`, `rows/nested_row_merge_payload.lu`,
  `rows/error_alias_union.lu`,
  `rows/negative/nested_row_conflict.lu` (counter).
- **A row names each tag once** `[gram.type.row.dup]` (2026-11-08,
  wolf-lang#1065): within one row, the entries the row spells itself
  name each tag once, so `{x, x}` and `{Io(str), Io}` are E0601 at the
  second spelling — a row is a set, not a multi-map, and a tag's payload
  is part of its one entry. An alias's tags are not spellings of this
  row: they meet `[gram.type.row.flatten]`'s merge (and its E0609),
  never this rule, in whichever order the entries stand, so `{A, x}`
  with `error A = {x}` is one `x` (`[type.err.alias.union]`), and
  `{A, x, x}` is E0601 at the second `x` the row spells. The rule was
  the corpus's and `docs/diagnostics.md`'s since the first error rows;
  this clause writes it into the specification. Files:
  `rows/negative/dup_tags.lu`, `rows/negative/error_row_own_dup_bare.lu`,
  `rows/negative/error_alias_union_own_twice.lu`.
- `handle Node`, `shared Config`, `weak Parent`: prefix type keywords.
- `Map[str, int]`, `List[(T, int)]`: `[]` type application.
- `&T`-style reference *types* do not exist in the surface (borrows are
  second-class at boundaries) — parameter modes carry what references
  would.

---

## 5. Patterns `[gram.pat]`

```ebnf
pattern ::= closed_pattern ('|' closed_pattern)*
closed_pattern ::= '_' | literal | IDENT
          | path                               /* [gram.pat.nullary] */
          | path '(' pattern (',' pattern)* ','? ')'
          | path '{' field_pat (',' field_pat)* (',' '..'?)? '}'
          | '(' pattern (',' pattern)* ','? ')'
          | IDENT '@' closed_pattern
          | literal ('..' | '..=') literal    /* [gram.pat.range] */
field_pat ::= IDENT (':' pattern)?
```

The separating comma is **required** between members throughout the
family — the productions' `(',' …)*` is the law, and `..` follows a
separator like one more member: `Point { x, .. }` parses,
`Point { x .. }` and `Point { x y }` and `(a b)` are E0201, each with
a machine-applicable "add the comma" fix. (Measured at #190 — the
reference interpreter and every worked example already held this line;
the compiler's comma-less acceptance was an unlicensed recovery-loop
accident — and ruled 2026-09-01: the clause lands with the parser
tightening, never before it. Files:
`grammar/struct_pattern_rest_bare.lu`,
`grammar/struct_pattern_no_separator.lu`,
`grammar/tuple_pattern_no_separator.lu`.)

A bare `path` matches a constructor that carries nothing
`[gram.pat.nullary]`: `Color.Green => …` for a payload-less enum
variant, `io.Eof => …` for a payload-less row tag. Arity is the
checker's question and it asks it either way — a variant that carries
values, written bare, is E0808 naming the shape it wants. (Appended
2026-09-11, wolf-lang#358 for wolf-lang#162: the parser required the parens, so
`match` over a **closed set of names** — the thing a reader reaches
for enums to write — could not be spelled at all, and
exhaustiveness had nothing to be exhaustive over. Both tools refused
it identically, so there was no divergence to fix, only an absence.)

A nullary pattern binds nothing `[gram.pat.nullary.scope]`
(2026-11-08, wolf-lang#1059). Inside its arm, every name resolves as
it does outside the `match`, so the arm's body cannot assign a `let`
of the same name either: under `let Done`, `Done => { Done = 9 }` is
E0410 at the assignment, and so is a write to one of its fields
(`Done.a = 9`); under `var Done` the arm writes the `var`. This holds
for a bare name that tests a variant of the scrutinee's enum and for
one that tests a tag of its error row (`gone => …` over `T ! {gone}`).
Whether a bare arm name tests or binds is the scrutinee's type's
question (`[gram.pat.binder]`), so the checker decides it and reports
this E0410, at the typecheck rung, where E0410 is otherwise a resolve
rung refusal; the records agree on code and span all the same
(`[proto.cmp.rung]`). The memory rules read the arm's names the same
way: a nullary name declares nothing there, so it takes nothing out of
the scrutinee, and a move or a read of that name in the arm is a move or
a read of what it names outside the `match`. Files:
`typecheck/nullary_arm_let_assign.lu`,
`typecheck/nullary_arm_var_assign.lu`,
`typecheck/nullary_arm_tag_assign.lu`,
`typecheck/nullary_arm_field_assign.lu`,
`memory/match_nullary_arm_outer_move.lu`,
`memory/match_nullary_arm_reads_scrutinee.lu`,
`memory/match_binding_still_moves.lu`.

Payload binding: `BadDigit(e) => …`; or-patterns `A | B`; guards are arm
syntax (`[gram.expr.flow]`), not pattern syntax. `closed_pattern` is a
pattern without a top-level `|`: positions where a `|` delimiter follows
the pattern — the `else` handler `else |pat| …` (`[gram.expr.primary]`)
— take `closed_pattern`, keeping the or-bar and the closing delimiter
unambiguous (parenthesize inside the payload to combine: `E((A | B))`).

Struct patterns `[gram.pat.struct]` (wolf-lang#186, #179): `Point { x, y }`
takes a struct apart by field name. The shorthand `x` binds the
field's value under the field's own name (`x` is `x: x`);
`IDENT ':' pattern` matches the field against any pattern — nesting,
`_`, `@`-bindings, further struct patterns. Fields may appear in any
order, each at most once. A trailing `..` ignores every field the
pattern does not name, and **follows a separator like one more
member** (`Point { x, .. }`; the comma-less spelling is E0201);
WITHOUT `..` the pattern must name every field
of the struct. That default is deliberate and loud: it is the same
rule a struct literal lives under (E0408 — every field written at
construction), so a struct gaining a field breaks each pattern that
silently assumed the old shape at the pattern itself, not by
misbinding at a distance. Ignoring the rest is spelled on purpose
(`Point { x, .. }`), and a pattern that would ignore every field is
spelled `_` — the production requires at least one `field_pat`. A
struct pattern is irrefutable exactly when its sub-patterns are, so
it is admitted wherever a binder pattern is (`let`/`var`, comma
groups, `for` headers) and in `match` arms, where it participates in
exhaustiveness as the single-constructor product of its fields.

Binder positions `[gram.pat.binder]` (2026-11-06): a `let` or `var`
binder (`[gram.item.let]`, every binder of a comma group and the single
binder of `[gram.expr.if.head]`), a `for`
header (`[gram.expr.flow]`) and the `else |…|` handler's binding form
(`[gram.expr.primary]`) take a pattern that binds every value it
meets, because no other branch exists for a value to go to. Every bare
name in such a pattern is a new binding, at every depth the binder
admits: a tuple element, a struct field (explicit or shorthand), either
side of `@`. A refutable sub-pattern there (a path, an or-pattern, a
literal, a range) is E0806. A bare name that spells a variant of an
enum **in scope**, in either letter case, still binds, and warns
**W0801**, because it reads as the test it is not: `let (Drink, n) =
pair` binds `Drink` to whatever the first element holds. The letter
case does not enter because it does not where a `match` reads a bare
name as a case (`[gram.pat.nullary]`): `fast` of `enum Mode { fast,
slow }` tests there exactly as `Drink` does, so `let (fast, n)` warns.
In scope means an enum the binder's module declares, or one its file
imports by item (`use m.Kind`, spelled by its alias when aliased); wolf
has no builtin enum, so the prelude contributes none. Scope decides,
not type: `let (Drink, n) = (3, 4)` warns too, while an enum reached
only through a module path (`kinds.Kind`) and an error-row tag are not
variants in scope. The warning names the variant and its declaration
and carries two fixes: another name for the binding, with every use
renamed (machine-applicable, and the one `wolf fix` applies; the
snake-case spelling, with a trailing `_` while it is a keyword, a name
the file or its scope already holds, or a variant in scope, so a
lowercase variant's name becomes `fast_`), and the qualified variant
(`Kind.Drink`, `Kind.Some(_)` for a variant that carries a value),
which is the test the name looked like and which the binder then
refuses as E0806. W0801 applies where a pattern can stand, so where
`Kind.Drink` could have been meant as a test. Two places that bind a
name are therefore not binder positions here: a function or closure
parameter takes a plain name, never a pattern (`[gram.item.fn]`,
`[gram.expr.closure]`), so no test can be meant there; and an
item-level `let` or `var` cannot hold an enum at all
(`[mem.static.3]`), so no variant test can be meant there either. A
`select` arm's receive (`[gram.expr.conc]`) also binds every value its
channel delivers, so the same name there would read as a test the arm
cannot make: it is refused, **E0806**, at the name, in either letter
case, with another name for the binding as the fix and the test moved
into the arm's body. A `match`
arm is not a binder position: there a bare name that spells a case of
the scrutinee's type tests it (`[gram.pat.nullary]`). Files:
`lints/binder_variant_let.lu`, `lints/binder_variant_for.lu`,
`lints/binder_variant_else.lu`, `lints/binder_variant_imported/`,
`lints/binder_variant_lowercase.lu`, `lints/binder_variant_controls.lu`,
`conc/select_arm_bare_variant.lu`, `conc/select_arm_lowercase_variant.lu`,
`conc/select_arm_lowercase_binds.lu`.

Or-patterns `[gram.pat.or]` (2026-11-08, wolf-lang#1061): every
alternative of an or-pattern binds the same names, each at one type.
A name one alternative binds and another does not is **E0828** at the
alternative that lacks it, naming the name (`A(x) | B(_) => x`); a
name bound at two types is **E0401** at the later binding
(`A(x) | B(x)` with `A(int)` and `B(bool)`). The arm sees each name
once, holding what the matching alternative bound. This holds at
every depth an or-pattern can stand (`W((A(x) | B(x)))`) and through
`@` (`n @ 1..=9 | n @ 20..=29`); an or-pattern that binds nothing
(`A(_) | B(_)`) has nothing to agree on. Binder positions still refuse
an or-pattern (E0806, `[gram.pat.binder]`). The checker reports both
refusals, so they hold on every tier. What a machine then runs is
apart from them: the compiled machines' join of an or-pattern's
bindings is still being built, and until it is they refuse such an arm
as "cannot compile this yet", which is the conservatism ledger and not
a rule. Files: `typecheck/or_pattern_binds.lu`,
`typecheck/or_pattern_binds_missing.lu`,
`typecheck/or_pattern_binds_missing_left.lu`,
`typecheck/or_pattern_binds_types.lu`,
`typecheck/or_pattern_binds_nested.lu`,
`typecheck/or_pattern_binds_at.lu`,
`grammar/match_arm_or_over_product.lu`.

A pattern binds each name once `[gram.pat.names]` (2026-11-08,
wolf-lang#1062 and #1073). A name bound again anywhere in one pattern
(two fields, two tuple elements, a payload and an enclosing `@`, both
sides of `@`, at any depth) is **E0827** at the second binding, with
the first as its secondary label, at one type or at two:
`P { a: x, b: x }` and `let (x, x) = …` are refused, where every
implementation used to keep the later binding and drop the earlier
value without a word. A parameter list binds each name once too, a
function's and a closure's: `fn f(a: int, a: int)` is E0827 at the
second `a`. Only bindings count, so a bare name that tests a case
binds nothing here as everywhere (`[gram.pat.nullary.scope]`):
`(Red, Red)` over two `Color`s is two tests and is legal. Each
alternative of an or-pattern is one pattern for this rule, and the
or-pattern binds each of its names once in the pattern around it
(`[gram.pat.or]`). A comma group is several patterns, so
`let a = 1, a = a + 1` binds `a` twice in sequence, the second
shadowing the first, as two `let`s do. Whether a bare name binds is
the scrutinee's type's question in an arm, so the checker reports
E0827, in every position. Files:
`typecheck/pattern_name_twice_struct.lu`,
`typecheck/pattern_name_twice_types.lu`,
`typecheck/pattern_name_twice_let.lu`,
`typecheck/pattern_name_twice_at.lu`,
`typecheck/pattern_name_twice_nested.lu`,
`typecheck/pattern_name_twice_for.lu`,
`typecheck/param_name_twice.lu`, `typecheck/param_name_twice_closure.lu`,
`typecheck/let_group_shadow.lu`,
`typecheck/pattern_variant_tests_twice.lu`.

Pattern bindings bind as `let` does `[gram.pat.let]` (2026-11-08,
wolf-lang#1062, the third case). A name a pattern binds outside `let`
and `var` (in a `match` arm, a `for` header, an `else |…|` handler, a
`select` receive, either side of `@`) is immutable for its scope,
fields included (`[gram.item.let]`), and assigning it is **E0410**, as
for a `let`. The binding holds its own value, moved or copied out of
what was matched (`[mem.tier0.move]`), never a place in it, so no
write to it could reach the scrutinee: under `fn bump(mut v: E)`,
`match v { A(x) => { x = x + 1 } }` reads as an update to `v` and was
one to the arm's own copy. The fix is to shadow the name with a `var`
at the start of the body, `var x = x`, and update that. Assigning the
binding is what this rule refuses; a write that steps through a
container the binding holds (`xs[0] = 5`, `(mut xs).push(9)`) assigns
nothing of the binding and is not refused by it. Where what was
matched is a `read` parameter or a piece of one, the binding holds the
caller's value lent, and `[mem.tier0.mode.read]` governs over this
paragraph's "own value" (wolf-lang#1258): such a write reaches the
caller's storage and is E1014, through the `var` shadow too, so there
the shadow is `var xs = copy xs`, or the arm matches `copy v`
(`memory/read_param_match_binding_write.lu`). An unmarked
binding in wolf is already immutable: an item or a statement is `let`
unless it says `var`, and a parameter is `read` unless it says `mut`
or `take` (`[mem.tier0.mode.read]`). A bare arm name that tests a case
binds nothing (`[gram.pat.nullary.scope]`), so under `var Done` the
arm `Done => { Done = 9 }` still writes the `var`. A pattern that
would declare a mutable binding itself (`A(var x)`) is a grammar change
for a later revision. Whether a bare arm name binds is the scrutinee's
type's question, so the checker reports this E0410, at the typecheck
rung. Files: `typecheck/match_binding_assign.lu`,
`typecheck/for_binding_assign.lu`, `typecheck/else_binding_assign.lu`,
`typecheck/select_binding_assign.lu`,
`typecheck/match_binding_field_assign.lu`,
`typecheck/match_binding_at_assign.lu`,
`typecheck/match_binding_mut_param.lu`,
`typecheck/match_binding_var_shadow.lu`.

Literal patterns `[gram.pat.lit]` (2026-11-06, wolf-lang#1058): a
literal pattern is a literal, typed as every literal is
(`[type.numlit]`): it takes its type from the context it is written
into, and an arm's context is its scrutinee. `match v { 300 => … }`
with `v: u8` writes `300` into a `u8` exactly as `v == 300` does. An
integer literal pattern whose value that type cannot hold is
**E0415** at the literal, on every tier — the refusal `v == 300` and
`let v: u8 = 300` already have — because no value of the type is
that number, so the arm could never match, and wrapping it into the
type's width would make it match a different number (300 is 44 in
eight bits). The rule holds on every integer primitive and on
`wrapping[T]`, which wraps its arithmetic, never its literals, and
ranges at `T`'s scalar; at every depth a pattern admits (a tuple
element, a payload, a struct field, an or-pattern's alternative, the
pattern after `@`); and in every spelling (`0x12c`, `65_536`). When
nothing but the match decides the type — `match 5 { 3000000000 => …
}`, or an unannotated `let v = 5` matched later — the scrutinee and
the pattern share one literal type, it defaults to `i32`
(`[type.numlit.default]`), and the pattern must fit it. A literal
pattern carries **no sign**: `literal`'s `INT` has none
(`[gram.lex]`), so `-1 =>` is E0207 at `-1`, in every pattern
position, the range ends included; a negative value is matched by a
guard (`n if n == -1 => …`). A literal pattern that fits is the scrutinee's value with that
number, compared at the type's own width and signedness: `255` over a
`u8` and `18446744073709551615` over a `u64` each match exactly that
value. Files: `typecheck/numlit_pattern_wraps.lu`,
`typecheck/numlit_pattern_edges.lu`,
`typecheck/numlit_pattern_positions.lu`,
`typecheck/numlit_pattern_range.lu`,
`typecheck/numlit_pattern_default.lu`,
`grammar/match_pattern_signed_literal.lu`,
`rows/match_literal_pattern_edges.lu`.

Range patterns `[gram.pat.range]` (wolf-lang#294, #287): `match` in statement
position is wolf's switch, and a range arm is the one thing a reader
expects of a switch that the pattern grammar lacked. `lo..hi` matches
every value from `lo` up to but not including `hi`; `lo..=hi` includes
`hi`. Both endpoints are **literals of one type** — an integer
literal, on every integer primitive a literal pattern may already be
written against (`int`, the sized and unsigned primitives,
`wrapping[T]`; `byte` adopts no literal, `[type.byte]`, so it has no
range arm either — match over `b as int`), or a `char` literal, ordered
by scalar value (`[type.char.order]`). Each end is a literal pattern
of the scrutinee's type (`[gram.pat.lit]`), so an end the type cannot
hold is E0415 at that end — the exclusive end too: `0..256` over a
`u8` is E0415 at `256`, and every `u8` is `0..=255`. No identifiers,
no expressions,
and **no open ends**: `..hi` and `lo..` are the slice spellings of
`[gram.expr.primary]`, not patterns, and the parser refuses them in
pattern position (E0201) with a note that names the range form — the
diagnostic must say the word "range", which is the papercut the book
carried. Mixed endpoint types (`0..'z'`) are E0401 at the second
endpoint; `str`, float, and `bool` endpoints are E0808 (`str` has no
order clause, floats compare by equality only). An **empty range** —
`5..5`, `9..=3` — matches nothing and is a compile error, **E0815**,
at the pattern; a one-value range (`5..=5`, `5..6`) is legal and reads
as the literal. Ranges compose with or-patterns (`0..10 | 20..30`),
guards, and `@`-bindings (`n @ 1..=9`). A range is a test, never a
binding: it is refutable, so binder positions refuse it (E0806) as
they refuse a literal. `[gram.expr.flow]`'s arm grammar is unchanged.

Exhaustiveness over ranges: integer and `char` columns stay
"infinite" — the checker computes **no** union of ranges and literals
for any domain this sprint, bounded (`u8`, `char`) or not, so a `_` or
binder arm is still required after range arms, and E0801's witness is
the smallest non-negative value no literal or range covers (`0..10`
alone witnesses `10`). Computing the union over `u8`/`char` is a
later sprint's if a program ever needs it; until then "infinite" is
the honest answer for every integer column, `int` included.
Overlapping ranges are legal — the first arm wins, as with literals —
and an arm whose every value an earlier literal or range already
covers is E0802 (a range subsumed by one earlier range or literal is
reported; a range covered only by the union of several is not — the
engine answers by single-constructor subsumption, conservative and
silent). A range arm lowers to two comparisons on the scrutinee on
both tiers, signed or unsigned by the scrutinee's type, `char` by
scalar. Files: `grammar/match_range.lu`, `grammar/match_range_char.lu`,
`rows/match_range_empty.lu`, `grammar/match_range_open.lu`.

---

## 6. Keyword & operator inventory `[gram.inv]`

### 6.1 Reserved keywords `[gram.inv.kw]` (closed set — 50)

```ebnf
reserved_kw ::= 'as' | 'asm' | 'assume' | 'borrow' | 'break' | 'comptime'
  | 'const' | 'continue' | 'copy' | 'defer' | 'distinct' | 'dyn' | 'else'
  | 'enum' | 'errdefer' | 'export' | 'extern' | 'false' | 'fn' | 'for'
  | 'freeze' | 'handle' | 'if' | 'impl' | 'import' | 'in' | 'let' | 'loop'
  | 'match' | 'move' | 'mut' | 'proc' | 'pub' | 'region' | 'return'
  | 'scope' | 'select' | 'shared' | 'spawn' | 'struct' | 'take' | 'trait'
  | 'true' | 'type' | 'unsafe' | 'use' | 'var' | 'weak' | 'when' | 'while'
```

(The list is normative, the count is a checksum: 50.) Additions/removals
are spec commits with corpus updates.

### 6.2 Contextual keywords `[gram.inv.ctx]`

Identifier everywhere except the noted position: `c` (`import c`,
`unsafe c`), `rc` / `pool` (region strategies), `from` / `timeout`
(select arms), `noalias` (after `assume`), `pkg` (in `pub(pkg)`), the v1 asm register class `reg` (target-specific classes arrive with c10),
`self` (receiver), `then` (after a complete `if` condition,
`[gram.expr.if]`), `error` (item position, before an `IDENT` and an
`=`, `[gram.item.error]`), `in`/`out`/`inout`/`lateout`/register
classes (asm operands). Rationale: each appears only after a reserved keyword or inside
a closed construct, so reserving them would steal good identifiers
(`from`, `timeout`, `c`) for no parsing benefit.

### 6.3 Deliberately absent `[gram.inv.absent]`

No turbofish, no `<>` generics, no `do` single-statement form, no
`++`/`--`, no statement macros, no ternary `?:` (use `if` expressions),
no `goto`, no required statement-ending semicolons (terminators are inserted).
The binding-header separator is the one required literal `;`;
`[gram.lex.newline]` defines its two legal uses.

---

## 7. Formatter-canonical style `[gram.fmt]` (appendix, normative for `wolf fmt`)

- `[gram.fmt.indent]` 4 spaces; no tabs. Line width 100 (soft — the
  formatter breaks at operators/args, never mid-token/mid-string).
- `[gram.fmt.brace]` Opening brace on the construct's line; `} else` on
  one line; `}` of an item followed by one blank line.
- `[gram.fmt.continuation]` Multiline expressions break **after** binary
  operators and after `.` (trailing style — required by
  `[gram.lex.newline]`); continuations indent one level.
- `[gram.fmt.commas]` Trailing comma in every multiline list; none inline.
  The one list that ends without one is a struct pattern's `..` rest: the
  grammar closes the member list at the `..` (`[gram.pat.struct]`), so a
  broken pattern's last line is `..` alone (wolf-lang#351).
- `[gram.fmt.list]` A **list literal breaks like an argument list**
  (wolf-lang#357, wolf-lang#154): inline while it fits — `[1, 2, 3]`, one space
  after each comma, none inside the brackets, and no trailing comma —
  and when it does not fit, one element per line at one indent with a
  trailing comma after the last, exactly `[gram.fmt.commas]`'s rule and
  exactly what a call's arguments do. `[]` is two tokens with nothing
  between them. The literal is not a break point for the line that
  holds it any more than a call is: `[gram.fmt.break]`'s outermost-first
  measure sees it as one group among the others. Pinned in
  `crates/wolf_fmt/tests/style.rs` under this anchor.
- `[gram.fmt.break]` **A break is taken where it achieves the width,
  and the outermost break that achieves it is the one taken.** Every
  break decision is measured against the whole line the construct lands
  on, not the construct alone (wolf-lang#350, wolf-lang#339): a parameter list
  ending at column 93 does not "fit" when the ` -> List[byte] {` after
  it runs the line to 103, and measuring it in isolation left the
  return type as the only group still able to break. Three rules follow,
  all normative. (1) A **type application is not a break point**:
  `List[byte]` is two tokens and a reader reads it as one name, `] {`
  at the head of a line reads as a block close, and every break that
  can really fix such a line is above it — only a comment inside one
  breaks it. (2) The **receiver-dot break is a last resort**: a member
  chain breaks at its dots only when breaking the calls' argument lists
  cannot bring the line inside the width, and then it breaks at every
  dot at once, as `[gram.fmt.if]`'s chains do. (3) An **argument list
  broken open indents one level past the line its callee name is on and
  closes at that name's own column** — the statement's own column when
  the dot did not break, one level in when it did. A break that cannot
  achieve the width is not taken at all: a line pushed past 100 by a
  token nothing may split keeps `[gram.fmt.indent]`'s licence and stays
  one line rather than becoming two that are no narrower. The prior
  first-fit measure is what let a 105-column signature and a
  101-column call argument be fixed points `wolf fmt --check` accepted
  (#339's three, #303's second half outside an `if` chain). Pinned in
  `crates/wolf_fmt/tests/style.rs` under this anchor.
- `[gram.fmt.paren]` **The parentheses around a defaulting `else`'s
  fallback are kept when the fallback is a binary expression** — `x
  else (0 - 1)` stays, where every other redundant paren drops by the
  precedence table (wolf-lang#350, wolf-lang#340). `[gram.amb.else]` extends the
  default over the whole term either way, so these parens change no
  meaning, and that is exactly why they are the reader's and not the
  parser's: W0307 stands down when the author has "parenthesized either
  reading", and the formatter erased one of the two readings that
  sentence names — the value-side grouping `(x else 0) - 1` survived
  (its `-` is the outer node, so the parens never reach the fallback
  position) and the fallback-side grouping did not. Pinned in
  `crates/wolf_fmt/tests/style.rs` under this anchor.
- `[gram.fmt.inline]` A block stays on one line (with `;` separators) only
  when it is a guard-clause-shaped body (≤2 statements, fits the width);
  otherwise the formatter breaks it multiline and strips the statement
  semicolons. The binding-header `;` (`[gram.expr.if.head]`) is always
  preserved, including in a multiline header; a long header may break
  after it or at the existing trailing-operator continuation points.
- `[gram.fmt.region]` The formatter preserves the written region form. It
  does not replace a region value and a separate `in` block with a
  lexical `region` block, or vice versa. The lexical form ends its
  region at the closing brace; leaving an `in` block restores the ambient
  region without ending the region it entered.
- `[gram.fmt.imports]` `use` items first, sorted (std first, then
  packages, then relative), one blank line after; `import c` after `use`.
- `[gram.fmt.strings]` Prefer `"""` when a literal contains a newline;
  prefer raw when it contains ≥2 backslash escapes.
- `[gram.fmt.canon]` `corpus/wordcount.lu` is the canonical formatted
  artifact; `wolf fmt` must fix-point every corpus file byte-identically.
  One exception, declared per file: a witness whose header carries
  `//! fmt: relaid` pins a source layout the parser admits and the
  formatter re-lays (the leading-`else` witnesses of `[gram.amb.else]`,
  wolf-lang#276; the `then {` and width-fallback witnesses of
  `[gram.fmt.if]`), so `wolf fmt` is not the identity on it and the
  canon gate reads past it; idempotence and round-trip still hold on
  it, and the formatter's own tests pin what it re-lays to.
- `[gram.fmt.if]` The formatter **never converts between the braced and
  the bare form** of an `if` (`[gram.expr.if]`): the author's choice
  stands. This is the one place the one-shape rule of this appendix
  yields, and it yields to the ruling's first rule — no program that
  parses changes shape. (The alternative, a canonical bare form in value
  position, would have rewritten 68 lines across four repos: corpus 9,
  wolf-std 9, lobo 39, wolf-book 11, measured 2026-09-11.) Inside a form
  it normalizes: a `then` before `{` is dropped, the braced form having
  one spelling. A one-statement bare guard with no `else` stays on one
  line, even past the width, unless its contents require a line break
  (for example, an argument comment or a multiline literal). Other bare
  `if`s whose one-line rendering no longer fits the width are broken to
  the braced form — the only conversion, one direction, and a fixed
  point (the braced result is braced on every later pass). A bare chain
  breaks as one: its bare `else if`s go braced
  together; a braced `else if` inside a bare chain keeps its braces and
  does not make the bare head break. **A braced chain breaks as one
  too** (wolf-lang#338, wolf-lang#303): the inline decision belongs to the
  chain, not to each arm, so one arm that cannot stay inline breaks
  them all. Per-arm, the decision was taken against the remaining width
  with no knowledge of the chain tail that follows on the same line,
  which laid an inline first arm, an exploded second and an inline
  third — one chain, two shapes — with a first line of 101 columns that
  `wolf fmt --check` then accepted, since a second pass reproduced it:
  an over-width fixed point nothing in the toolchain would ever object
  to. A closure's expression body is separated from its parameter list
  by one space whatever token it starts with (#314): `fn(c) (c + 1)`,
  never `fn(c)(c + 1)`, which parses the same and reads as a call.

---

## 8. Ambiguity annex `[gram.amb]` (living)

Each entry: the rule, and its paired files in `corpus/grammar/`.

- `[gram.amb.brackets]` **`e[…]` is one postfix form.** Whether it is
  indexing or generic application is resolved in sema (types-as-values,
  comptime) — the grammar has a single `index_args` production, so there is
  nothing to disambiguate at parse time. `f[int](x)` and `m[k]` are the
  same shape. A `[` with **no** `e` before it is a third thing and not
  part of this ambiguity at all: it opens a list literal
  (`[gram.expr.list]`, wolf-lang#357). The two are disjoint by position, the way
  `[gram.amb.bang]`'s two `!`s are — postfix `[` continues an operand,
  primary `[` starts one — so no lookahead and no sema decides between
  them. Because the arguments are expressions, a TUPLE type argument is
  spelled as a tuple of type heads — `List[(str, int)]()`,
  `Map[str, (int, bool)]()` — and sema reads it as the tuple type,
  element by element, exactly as it reads a nested `List[int]` or a
  qualified `geo.Point` in that position (wolf-lang#349; a parenthesized
  single head is that head). Files: `brackets_index.lu`,
  `brackets_generic_call.lu`, `list_lit_index.lu`,
  `typecheck/list_tuple_elem.lu`.
- `[gram.amb.intdot]` `1.s` = member on int; `1.0` float; `1..2` range;
  `1.` = int then member-dot (awaiting member). Files: `intdot_member.lu`,
  `intdot_range.lu`.
- `[gram.amb.fmtcolon]` First top-level `:` in an interpolation starts the
  format spec: `"{m[k]:>8}"` formats `m[k]`; `"{ {a: 1}.a }"` — the `:`
  inside `{…}` nesting is not top-level. Files: `interp_fmtcolon.lu`,
  `interp_nested.lu`.
- `[gram.amb.else]` `else` binds to the nearest viable construct by the
  parser's greedy binding: after an `if`'s `}` it continues the if (when
  `if` or `{` follows); after a complete expression it is the defaulting
  operator. The two cases are disjoint by binding, not by line:
  `[gram.lex.newline]` inserts no terminator before an `else`, so an
  `else` that starts a line binds exactly as it would at the end of the
  line above — an aligned `if` / `else if` / `else` with each `else`
  leading its line is one chain, and `let v = f()` newline `else 0` is
  the defaulting operator across lines. Both are admitted; the formatter
  re-lays them trailing (`} else`, `f() else 0` — `[gram.fmt.brace]`).
  Inside a bare `then` branch (`[gram.expr.if]`) the `if`'s own `else`
  binds first, so `if c then f() else 0` is the two-way `if`; a
  defaulting `else` inside a bare branch is written in parentheses,
  `if c then (f() else 0) else 1`, and so is one inside a bare `else`
  branch. After a braced `if`'s `}` nothing changes: `else b` with
  neither `if` nor `{` following is the defaulting operator on the
  `if`, as it always was. The newline rule holds for the bare form too:
  `if c then a` newline `else b` is the two-way `if`.
  The defaulting `else` takes a COMPLETE expression on its right, so
  `x else 0 + y` is `x else (0 + y)` — the default swallows the term,
  and both readings type-check: W0318 marks it when the fallback's
  leftmost term is a literal or a bare name and the term after the
  operator is not a literal, naming `(x else 0) + y` (W0307 is the
  same scar on a comparison). A two-literal fallback (`e else 0 - 1`,
  the `-1` sentinel) folds to a constant and is left alone.
  Files: `else_default.lu`, `else_chain.lu`, `else_default_newline.lu`,
  `if_then_paren_default.lu`.
- `[gram.amb.bang]` `!` prefix in expression position = not; `!` in type
  position (after `->`, after `:`, inside `[…]` type args) = error union.
  Disjoint by position. Files: `bang_not.lu`, `bang_errunion.lu`.
- `[gram.amb.closure]` Expression-bodied closures extend maximally; a
  closure passed as a non-final argument must be block-bodied if its body
  would swallow the comma — it cannot, because `,` terminates. File:
  `closure_extent.lu`.
- `[gram.amb.structlit]` No struct-literal expressions in condition/`in`-header/
  scrutinee position; `if x == (Point { x: 0 }) { … }` requires parens.
  Files: `structlit_cond.lu` (counter), `structlit_paren.lu`.
- `[gram.amb.when]` `when` is reserved, so `when(a, b)` is never a call.
  File: `when_reserved.lu` (counter-example, expects `fail`).
- `[gram.amb.newline]` Trailing-operator continuation accepted; leading-
  operator rejected. Files: `newline_trailing.lu`, `newline_leading.lu`
  (counter).

---

## 9. Diagnostics `[diag]` (seeded early; warnings formalized `5fb500e`)

Every counter-example above names an expected diagnostic. Codes reserved:
E0001 (leading-operator continuation), E0002 (empty statement),
E0003 (comparison chaining), E0004 (float `1.e5`), E0005 (`else` on new
line — retired 2026-09-09 by wolf-lang#276, `[gram.lex.newline]` looks
ahead for `else` now; the number is never reused), E0006 (struct literal in condition; primary span = the opening `{`), E0007 (interp nesting depth),
E0008 (keyword as identifier — names the keyword and suggests `r#`-free
rename; wolf has no raw identifiers, pick another name).

### 9.1 The severity contract `[diag.sev]`

- `[diag.sev.error]` An **error** rejects meaning: the program is
  outside the language, and no configuration reinstates it. Errors are
  `E####` and cannot be leveled, allowed, or suppressed.
- `[diag.sev.warn]` A **warning** flags a legal-but-inadvisable
  program. Every warning cites a *concrete hazard* or an idiom rule
  with a D-number — never speculation ("might be slow someday" is not
  a warning). A warning changes no program's meaning; a build with
  warnings is a correct build.
- `[diag.sev.silence]` **Silence** is for what the formatter owns:
  layout, spacing, ordering — `wolf fmt` (§7) is the arbiter of style,
  and no diagnostic duplicates it.
- `[diag.sev.teach]` Warnings obey the same voice discipline as errors:
 a warning teaches or it does not ship, and every code carries
  an extended explanation (`wolf --explain W1301`) and at least one
  reviewed fixture (the catalog law, extended to warnings by `5fb500e`).

### 9.2 Code families `[diag.family]`

`E####`/`W####` share one numbering plane, family = the first two
digits, owned by the analysis that computes the code. Established
E-families: E000x grammar reservations (above), E01xx lexer, E02xx
parser, E03xx resolution, E04xx typing, E05xx traits, E06xx error
rows, E07xx comptime, E08xx sema completion, E1xxx memory tiers
(E13xx unsafe, E14xx checked execution). Among the E08xx codes, E0806
refuses a refutable pattern where matching cannot fail: in a binder
position, and in a `select` arm whose receive spells a variant in
scope (`[gram.pat.binder]`). W-families mirror the plane:

- **W03xx** — frontend/resolution-adjacent warnings. W0301 (partial
  format — grandfathered), W0302 (`#[allow]` of an unregistered
  code), W0303 (`#[allow]` of nothing), W0304 (declaration shadows a
  prelude name), W0305 (row tag collides with a name in scope), W0306
  (bare prefix-operator statement — the broken-continuation shape),
  W0307 (comparison binds to an `else` fallback), W0308 (`mut`
  argument inside an interpolation), W0309 (interpolation-shaped
  braces in a raw literal), W0318 (arithmetic binds to an `else`
  fallback whose leftmost term is a literal or a bare name).
- **W04xx** — typing-adjacent warnings, mirroring E04xx. W0401
  (literal outside the cast target's range), W0402 (`0.0 - x` as
  negation — loses `-0.0`).
- **W06xx** — error-row-adjacent warnings, mirroring E06xx. W0601
  (fallible result discarded by an expression statement, or by a `!T`
  tail in a unit context — `[type.unit.discard]`), W0602
  (anonymous row spelled inline on a `pub` signature — the rows design's lean,
  recorded there as allowed-but-linted).
- **W08xx** — pattern/completion-adjacent warnings, mirroring E08xx.
  W0801 (a bare identifier binds in a pattern where it reads as a test:
  a capitalized `match` arm name over a scrutinee with no cases, or a
  binder position whose name spells a variant in scope,
  `[gram.pat.binder]`).
- **W1[0-3]xx** — memory/concurrency/abi-adjacent warnings. W1001
  (region that provably never allocates), W1101 (write to a captured
  copy inside a task — the shape short of E1101), W1102 (closure
  captured a binding assigned after its creation), W1301 (`unsafe`
  block without a `# Safety:` comment — grandfathered), W1302
  (`assume noalias` operand reassigned while the assumption stands).

Numbers retire with their codes and are never reused. A
warning-severity diagnostic under an E-number (E0802, unreachable
match arm) is a grandfathered exception: severity, not the code
letter, is normative for leveling.

### 9.3 Levels `[diag.level]`

Every warning has a level: **allow** (dropped), **warn** (reported —
the default), **deny** (promoted to an error that fails the build; the
code keeps its `W####` spelling). Three declarative sources, most
local authority first:

- `[diag.level.attr]` `#[allow(w1301)]` — item-granular source
  suppression through the ordinary attribute grammar (§2.7): `allow`
  with code arguments, lowercase canonical, family form `w13xx`
  accepted. The region is the attributed declaration, body included.
  An argument naming no registered code is W0302; an empty `#[allow]`
  is W0303.
- `[diag.level.cli]` `wolf build --allow|--warn|--deny <sel>` with
  `<sel>` a code (`W1301`), a family (`W13xx`), or `warnings`;
  `--deny-warnings` ≡ `--deny warnings` (the CI posture — wolf's own
  corpus holds itself to it).
- `[diag.level.pkg]` The manifest's `lints.allow|warn|deny = sel, …`
  entries in `wolf.pkg` (declarative only). CLI rules layer over
  manifest rules.

Precedence is specificity: per-code beats per-family beats
all-warnings; among equals the later rule wins (CLI after manifest).
There are no plugin lints, ever — the compiler is the arbiter of
idiomatic wolf (the package covenant's spirit; c16).

`wolf fix` promotes machine-applicable suggestions to applied
edits — dry-run by default, `--apply` writes, idempotent because a
fix removes the diagnostic that carried it. Only `MachineApplicable`
suggestions are ever applied unattended.

## 10. Grammar versioning `[gram.version]` (declared at v0.1.0, r01)

- `[gram.version.1]` **grammar/1** is the surface grammar this document
  defines as of wolf v0.1.0. Until v0.2, changes to the surface grammar
  are **additive-only**: a new production, a new alternative on an
  existing production, a new anchor. No published production is removed
  or narrowed — every program that parses under grammar/1 parses under
  every 0.1.x successor, with the same syntax tree shape for the forms
  grammar/1 defines. Non-additive change (removal, narrowing, or a
  re-reading of an existing form) is a grammar/2 act and waits for v0.2.
- `[gram.version.anchor]` **The anchors are the contract.** The unit of
  the additive-only promise is the `[gram.*]` anchor set: anchors are
  stable once published (`[conf.anchor.stable]` — never renumbered,
  never reused; deletion leaves a tombstone), and a conformance tag
  citing a grammar/1 anchor keeps its meaning across every 0.1.x
  release. What an anchor's clause says a form parses as, it keeps
  parsing as.
- `[gram.version.enforce]` **Enforcement is the extraction machinery.**
  `cargo xtask spec-extract` extracts every ` ```ebnf ` block to
  `spec/grammar.ebnf` and every anchor to `spec/anchors.json`
  (`[conf.anchor.index]`), and CI fails when either committed artifact
  is out of sync with this document. A grammar change therefore lands
  as a reviewable diff against both artifacts: an anchor vanishing from
  `anchors.json` or a production shrinking in `grammar.ebnf` is the
  additive-only violation made visible, and review of that diff is the
  gate.
