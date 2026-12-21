Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/03-FORMATTER-SYNTAX-AND-NPKG-STUBS.md`

# 03 — Syntax Highlighting, Idiomatic Formatter (`npkfmt`) & Package Manager (`npkg`) Stub Architecture

## 1. Multi-Layered Syntax Highlighting (TextMate + Tree-sitter + LSP Semantic Tokens)

Nitpick has lexical and semantic constructs that generic C/Rust grammars mishandle. We pair an upgraded **TextMate grammar** (`nitpick.tmLanguage.json`, instant cold-open highlighting in Monaco/Theia/VS Code, evolved directly from `nitpick-tools/editors/vscode/`) with a native **Tree-sitter grammar** (`tree-sitter-nitpick`, incremental structural highlighting, folding, text-objects for Neovim/Zed/Helix, and AST motion) and **LSP 3.17 Semantic Tokens** from `nitpickd`.

### 1.1 Exact Lexical Disambiguation Rules (`LEXICAL_REFERENCE.md` D-001..D-024)

1. **Underscore-Prefixed Result Operators Before Identifiers**:
   - `_?` (`drop`), `_!` (`raw`), `_~` (`discard`), and `_^` (`relay`) **must** match in lexer state *prior* to `[a-zA-Z_][a-zA-Z0-9_]*` so `_!compute(x)` highlights `_!` as `keyword.operator.result.raw.nitpick` and `compute` as `entity.name.function.call.nitpick` (never `_` + `!` or identifier `_`).
2. **Base-Suffix Numeric Literals & `0x`/`0b`/`0o` Refusal Highlight**:
   - Valid literals:
     - Decimal typed: `\b[0-9][0-9_]*(?:i8|i16|i32|i64|i128|i256|i512|i1024|i2048|i4096|u8|u16|u32|u64|u128|u256|u512|u1024|u2048|u4096|f32|f64|f128|f256|f512)?\b`
     - Hex suffix (starts with `0..9`): `\b[0-9][0-9A-Fa-f_]*hex(?:u8|u16|u32|u64|u128|i8|i16|i32|i64|i128)?\b`
     - Binary suffix: `\b[01][01_]*bin(?:u8|u16|u32|u64|i8|i16|i32|i64)?\b`
     - Octal suffix: `\b[0-7][0-7_]*oct(?:u8|u16|u32|u64|i8|i16|i32|i64)?\b`
     - Balanced Ternary (`1`, `0`, `T` = -1): `\b[01T][01T_]*(?:tri|ter|t)\b`
     - Balanced Nonary (`0..4`, `A..D` = -1..-4): `\b[0-4A-D][0-4A-D_]*(?:non|n)\b`
   - Invalid C-style prefixes (`\b0[xXbBoO][0-9A-Fa-f_]+\b`) immediately receive `invalid.illegal.prefix-number.nitpick` scope so typing `0xFF` flashes red on keystroke 0 before the compiler even runs (`NITPICK-LEX-003`).
3. **Template String Interpolation (`` `... &{expr} ...` ``)**:
   - Stateful nested grammar scope `string.template.nitpick` pushing an embedded Nitpick expression sub-parser at `&{` (`punctuation.section.embedded.begin.nitpick`) and popping on matching `}` (tracking brace depth for structs/blocks inside interpolations).
4. **Colon-Declaration Forms & Pointer/Borrow Sigils**:
   - Highlights `keyword:Identifier` pairs (`mod:name`, `pub func:name`, `pub struct:Name`, `enum:Name`, `trait:Name`, `impl:Type:Trait`, `error:EName`, `Rules<T>:r_name`, `extern:"driver"`, `Type:binding`, `limit<r_name> Type:binding`).
   - Distinct scopes for safety-critical operators:
     - `$$m` (`keyword.operator.borrow.exclusive.nitpick` — bold amber)
     - `$$i` (`keyword.operator.borrow.shared.nitpick` — crisp cyan)
     - `@` (`keyword.operator.address.plain.nitpick`), `<-` (`keyword.operator.deref.nitpick`), `->` (`storage.modifier.pointer.fat.nitpick`)
     - `?!` and `!!!` (`keyword.operator.trap.failsafe.nitpick` — high-visibilitycrimson accent)
     - `=>!` (`keyword.operator.cast.unchecked.nitpick` — hazard orange) vs `=>` (`keyword.operator.cast.widening.nitpick`)
     - `wild` and `wildx` (`storage.modifier.unsafe.wild.nitpick` — subtle diagonal/tinted background decoration in the IDE theme).
5. **Complete 170-Keyword Partition (`src/frontend/keywords.npk`)**:
   - Partitioned cleanly across 7 TextMate/Tree-sitter capture groups (Memory qualifiers, Atomic orderings, Control/Result flow, Verification/Contracts, Concurrency, Module/Visibility modifiers, and Builtin Width/System/Ternary types) with automated CI verification script checking 1-to-1 parity against `keywords.npk`.

### 1.2 Custom Semantic Token Modifiers (`nitpickd` LSP)

| Semantic Token Modifier | Visual Treatment in `nitpick-ide` Default Theme ("Anvil Dark / Light") | Meaning |
|---|---|---|
| `nitpick.neverFails` | Crisp teal function call identifier | Callee is `never fails` (`raw` / `_!` safe) |
| `nitpick.trappingSite` | Subtle crimson underdot | Expression can trap to `failsafe` (and is NOT yet Z3-elided) |
| `nitpick.z3Discharged` | Subtle emerald underdot | Trap/contract statically proved & elidable via `--elide` |
| `nitpick.movedBinding` | Strikethrough / dimmed identifier after move point | Owning variable has already been moved in current scope |
| `nitpick.fixedBinding` | Italicized / lock-tinted binding | Write-once `fixed` binding |
| `nitpick.limitGuarded` | Dotted border pill on identifier | Guarded by `limit<Rules>` on every write |
| `nitpick.wildMemory` | Warm amber background tint | Operates on unmanaged `wild` or executable `wildx` memory |

---

## 2. Idiomatic Nitpick Formatter (`npkfmt`)

### 2.1 Safety-Critical Design Mandate: Lossless CST + Token-Equivalence Gate

In a safety-critical language where `(f() ?! E9) + 1i32` vs `f() ?! E9 + 1i32` changes operator precedence and where comments carry audit tags, a formatter **must never alter program meaning or drop trivia**.

`npkfmt` (`crates/nitpick-fmt/`) implements a 3-stage deterministic pipeline:
1. **Parse to Lossless Rowan Green CST**: Every byte of input (tokens, spaces, newlines, `//` line comments, non-nesting `/* ... */` block comments, and `// npkfmt: off` .. `// npkfmt: on` regions) is represented in the tree (`cst.text() == input`).
2. **Lower to Strictly-Pretty Wadler–Lindig Document IR ($O(n)$ Time)**:
   - IR primitives: `Text(Slice)`, `HardLine`, `SoftLine`, `SoftLineOrSpace`, `Indent(4, Doc)`, `Group(GroupId, Doc)`, `IfBroken { broken, flat }`, `Verbatim(ByteRange)`.
   - Any `Group` containing a `//` line comment automatically forces `Break` mode so trailing comments can never comment out subsequent tokens!
3. **Mandatory Post-Format Safety Gate (`verify_token_stream_equivalence`)**:
   - Re-lexes the formatted output and compares the exact sequence of non-trivia `(TokenKind, SliceText)` pairs against the input token stream (allowing *only* explicit canonical punctuation insertions: optional trailing comma inside multi-line struct/enum/arg lists where permitted by `LEXICAL_REFERENCE.md`, never adding/removing parentheses!).
   - If any token diverges, or if `npkfmt(output) != output` (non-idempotence in debug/CI check mode), `npkfmt` aborts with `FormatSafetyError::TokenDrift` and **leaves the user's buffer untouched**.

### 2.2 Canonical Idiomatic Nitpick Style Rules (Derived from `nitpick/src/` & `nitpick-docs/`)

- **Indentation & Width**: 4 spaces (never tabs), `max_width = 100` columns.
- **Colon-Bound Declarations**: Zero spaces around `:` in `keyword:name` and `Type:param` (`pub func:compute = int32(int32:a, limit<r_pos> int32:b)` — matches Randy's explicit type-adjacent convention!). Single spaces around `=`.
- **Single-Variable-Per-Line Enforcement**: Preserves one declaration per line (`int32:count = 0i32;`); never merges declarations.
- **Mandatory Declaration Trailing Semicolons**: Always keeps `;` flush after closing `}` on `func`, `struct`, `enum`, `trait`, `impl`, `Rules`, and `extern` blocks (`};`).
- **Contract Clause Stacking**: When `never fails`, `pure`, `requires`, `ensures`, `acquires`, or `decreases` fit within `100` columns on a short signature, keep inline; otherwise stack each contract clause at `+4` spaces before the opening `{`:
  ```nitpick
  pub func:transfer_chunk = int64(
      $$m Buffer:dst,
      $$i Buffer:src,
      limit<r_chunk_len> int64:n
  )
      requires dst.cap >= n
      requires src.len >= n
      ensures result == n
  {
      int64:idx = 0i64;
      while (idx < n) decreases (n - idx) {
          dst.data[idx] = src.data[idx];
          idx += 1i64;
      }
      pass idx;
  };
  ```
- **`pick` & `failsafe` Arm Formatting**: Aligns single-line short arms cleanly (`(DivByZero) { exit(65i32); }`) while expanding multi-statement arms into standard 4-space indented blocks; groups the 6 unconditional `failsafe` floor errors in canonical spec order when synthesized.
- **Range Formatting (`textDocument/rangeFormatting`)**: Expands user selection outward to the nearest complete statement or top-level declaration CST node and emits minimal Myers line-diff `TextEdit`s.

---

## 3. Forward-Compatible Package Management Stubs (`npkg` & `nitpick-pkg`)

Although Nitpick currently rejects `npkg update` because external dependencies are not yet live (`nitpick-package-manager` and `nitpick-package-registry` are placeholder repos), stubbing the manifest, lockfile, cache, and **safety capability contracts** right now guarantees the IDE, LSP, build runner, and user projects won't need restructuring when the registry goes live.

### 3.1 Backwards-Compatible `nitpick.toml` Schema Extension

Preserves 100% compatibility with existing `nitpick/nitpick.toml` (`[project]`, `[build]`, `[toolchain]`, `[dependencies]`, `[limits]`, `[[test]]`, `[verify]`, `[verify.nikos]`) while typing `[dependencies]` and `[package.safety]`:

```toml
[project]
name        = "cmark_npk"
version     = "0.1.0"
description = "Pure-Nitpick CommonMark parser"
authors     = ["Randy"]
target      = "executable" # "executable" | "library" | "driver-client"

# Forward-compatible safety capability budget declared by this package:
[project.capabilities]
allows-wild       = false
allows-wildx      = false
allows-extern     = []              # e.g. ["canvas_driver"] if using extern:"..."
public-errors-max = 4               # SK-015 style ceiling on exported `pub error:` symbols
lock-level-range  = [10, 49]        # Reserved Mutex<T, LEVEL> band for this package

[dependencies]
# Tier 1 — Implemented & active in Stage 1 (`PathResolver`):
nitpick-parse = { path = "../nitpick-parse" }
nitpick-time  = { path = "../nitpick-time", capabilities = { wild = false, wildx = false } }

# Tier 2 — Parsed, validated & cleanly stubbed (`GitResolverStub` / `RegistryResolverStub`):
# nitpick-regex = { version = "0.2.0", registry = "ailp-official" }
# ncompress     = { git = "https://github.com/alternative-intelligence-cp/ncompress.git", rev = "a1b2c3d4..." }
```

### 3.2Nitpick-Unique Innovation: Dependency Capability & `REACH-002` Blast-Radius Lockfile (`nitpick.lock` v1)

In ordinary package managers (`cargo`, `npm`), adding a dependency silently pulls in `unsafe` code or hidden exceptions. In Nitpick, because **every public error (`REACH-002`), every `wild` allocation (`WildLeak`), every `wildx` JIT page (`--extra-picky=no-wildx`), and every `Mutex<T, LEVEL>` lock hierarchy** composes globally across the program, `nitpick.lock` records each package's **AST-Verified Safety Fingerprint**:

```toml
# nitpick.lock v1 — Auto-generated & verified by nitpickd / npkg
lock_version = 1
root_project = "cmark_npk"

[[package]]
name             = "nitpick-parse"
version          = "0.3.0"
source           = "path+../nitpick-parse"
tree_sha256      = "4e9b8a1f3c2d0987654321fedcba9876543210abcdef1234567890abcdef1234"
uses_wild        = false
uses_wildx       = false
extern_drivers   = []
public_errors    = [] # "A syntax error is a value, not an error" -> +0 REACH-002 arms!
conditional_traps_introduced = ["HeapOom"]
lock_levels_used = []
```

### 3.3 Resolver Trait Boundary & IDE Package Explorer Stub UI

`crates/nitpick-pkg/` defines three clean Rust traits ready to wire directly into `nitpick-package-manager` (or translate 1-to-1 into `.npk` traits when `npkg` self-hosts the registry client):

1. **`PackageResolver`**:
   - `PathResolver` (**Live in Stage 1**): Resolves relative/workspace local library paths, builds unified cross-package `module_graph`, indexes cross-repo "Go to Definition" & docs, and computes real-time `CapabilityBlastRadius`.
   - `GitResolverStub` & `RegistryResolverStub` (**Stubbed in Stage 1, Plug-In Ready**): Validate TOML syntax (`40-hex` pinned `rev` required for `git`, exact semver + registry name for `registry`), check `$NITPICK_HOME/cache/pkgs/sha256/<prefix>/<digest>/` offline cache first, and return structured actionable diagnostics (`NITPICK-PKG-STUB-001: Remote registry 'ailp-official' resolution is stubbed until nitpick-package-registry launches; place package in vendor/ or use path = "..."`).
2. **IDE "Dependencies & Capability Audit" Sidebar Sub-Pane**:
   - Displays the resolved `nitpick.toml` dependency tree, each dependency's `wild` / `wildx` / `extern` badge, and a **"Preview `failsafe` Impact"** badge showing the exact `REACH-002` error arms a library contributes to `main`.
