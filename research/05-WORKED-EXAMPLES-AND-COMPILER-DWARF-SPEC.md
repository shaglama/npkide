Model: Neon
Date: 2026-12-20
Project: Nitpick Toolchain, Unified LSP/MCP Daemon (`nitpickd`), and Turnkey IDE (`nitpick-ide`)
Target Path: `gemini-workspace/gemini-build/ide/05-WORKED-EXAMPLES-AND-COMPILER-DWARF-SPEC.md`

# 05 — Worked End-to-End Examples, Wire Traces, `npkfmt` Walkthrough & Compiler DWARF v5 Handoff Spec

This companion reference provides verbatim, implementation-ready examples across every major subsystem so parallel workers in Tracks A–H have concrete input/output targets rather than abstract prose.

---

## 1. Worked Example A — `.npk` Source -> Borrow Swimlanes, `limit<Rules>`, Failsafe DAG & Z3 `--elide`

### 1.1 Reference `.npk` Module (`src/pump_ctrl.npk`)

```nitpick
mod:pump_ctrl;

error:ESensorOffline;
error:ECavitation;

// Valid on struct fields because vacant value (0i32) satisfies 0 <= $ <= 100
Rules<int32>:r_duty_pct = { $ >= 0i32, $ <= 100i32 };

// Parameter-only rule: excludes 0i32 (would trigger NITPICK-TYPE-077 on a struct field!)
Rules<int32>:r_nonzero_div = { $ >= 1i32, $ <= 1000i32 };

// Narrower rule that mathematically implies r_duty_pct (proved via Z3 `limit-subsume`)
Rules<int32>:r_cruise_pct = { $ >= 20i32, $ <= 80i32 };

pub struct:PumpState = {
    limit<r_duty_pct> int32:duty;
    int64:ticks;
    sealed bool:armed;
};

pub func:compute_step_flow = int32(
    $$i PumpState:st,
    limit<r_nonzero_div> int32:divisor
) never fails
    ensures result >= 0i32
    ensures result <= 100i32
{
    // Both `div-zero` and `div-min` are discharged by Z3 because `divisor in [1, 1000]`!
    pass (st.duty / divisor);
};

pub func:ramp_to_cruise = NIL(
    $$m PumpState:st,
    limit<r_cruise_pct> int32:target
) never fails {
    // Write site check `limit<r_duty_pct>` is elided under `--elide` via `limit-subsume`!
    st.duty = target;
    while (st.ticks < 10i64) decreases (10i64 - st.ticks) {
        st.ticks += 1i64;
    }
    pass NIL;
};

func:poll_hardware = int32(int32:raw_code) {
    if (raw_code < 0i32) {
        fail ESensorOffline;
    }
    pass raw_code;
};

pub func:main = int32(cstring[]:argv) {
    discard(argv);
    PumpState:pump = PumpState { duty: 0i32, ticks: 0i64, armed: true };

    Result<int32>:reading = poll_hardware(1T01tri => int32);
    if (reading.is_error) {
        // Taint-safe handling (`NITPICK-TAINT-001` compliant)
        pick (reading.err) {
            (ESensorOffline) { !!! ECavitation; }
            (*) { exit(2i32); }
        }
    }

    // Precedence note: parens around `?!` required if combined with `+`
    _?ramp_to_cruise($$m pump, 50i32);
    fixed int32:flow = _!compute_step_flow($$i pump, 5i32);
    discard(flow);
    pass 0i32;
};

func:failsafe = int32(Error:e) {
    pick (e) {
        (Unreachable, HeapOom, HeapBadRequest, WildLeak, StackExhausted, MachineFault) {
            exit(70i32);
        }
        (IntOverflow, LimitViolated, DecreasesViolated, EnsuresViolated, CastRange) {
            exit(65i32);
        }
        (pump_ctrl.ECavitation) {
            exit(66i32);
        }
        (*) {
            exit(1i32);
        }
    }
};
```

### 1.2 Exact `nitpick/borrowRanges` Response for `main` (Track C `WP-20` -> Track F `WP-39`)

```json
{
  "fnName": "main",
  "claims": [
    {
      "claimId": "c1",
      "binding": "pump",
      "kind": "exclusive_mut",
      "sigil": "$$m",
      "declLine": 63,
      "lexicalEndLine": 63,
      "note": "Call-argument lexical claim `$$m pump` released at statement semicolon (line 63) before `$$i pump` at line 64."
    },
    {
      "claimId": "c2",
      "binding": "pump",
      "kind": "shared_imm",
      "sigil": "$$i",
      "declLine": 64,
      "lexicalEndLine": 64,
      "conflictsWith": []
    }
  ],
  "bindings": [
    { "name": "pump", "type": "PumpState", "isOwning": false, "isFixed": false, "initLine": 52, "movedAtLine": null },
    { "name": "reading", "type": "Result<int32>", "isOwning": false, "isFixed": false, "initLine": 54, "taintClearedLines": [56, 61] },
    { "name": "flow", "type": "int32", "isOwning": false, "isFixed": true, "initLine": 64, "movedAtLine": null }
  ],
  "wildAllocs": [],
  "wildxStates": []
}
```

### 1.3 Exact Z3 SMT-LIB2 & `nitpick.obligations` Elision Flow (Track C `WP-22`)

For `compute_step_flow` (`st.duty / divisor`), `npkc --obligations` emits three obligations (`div-zero`, `div-min`, `ensures`). Normalized SMT-LIB2 query hashed by `crates/nitpick-z3`:

```smt2
(set-option :produce-models true)
(set-option :produce-unsat-cores true)
(set-logic QF_BV) ; or QF_NIA per npkc smt_writer.npk integer encoding
(declare-const |st.duty.0| Int)
(declare-const |divisor.0| Int)
; Assumed active limit<Rules> invariants at function entry:
(assert (! (and (>= |st.duty.0| 0) (<= |st.duty.0| 100)) :named hyp_limit_duty))
(assert (! (and (>= |divisor.0| 1) (<= |divisor.0| 1000)) :named hyp_limit_divisor))
; Negated VC for `div-zero` (`divisor != 0`):
(assert (! (= |divisor.0| 0) :named vc_neg_div_zero_line_27))
(check-sat)
; Z3 returns `unsat` in 1,420 rlimit steps (<4 ms) -> `(get-unsat-core)` returns:
; (hyp_limit_divisor vc_neg_div_zero_line_27)
```

- **IDE Gutter Effect**: Line 27 displays a **Green Shield (`discharged`)**. Hovering shows: *"Division-by-zero trap statically impossible (`hyp_limit_divisor`: `divisor >= 1i32`). Elided to `llvm.assume` under `--elide` (`rlimit`: 1,420 / 2,000,000)."*
- **`REACH-002` Synergy**: Notice that `DivByZero` and `DivOverflow` are highlighted in the Failsafe Pane with a green **"Elidable under `--elide`"** badge!

---

## 2. Worked Example B — `npkfmt` Wadler–Lindig Formatting & Token-Drift Safety Refusal

### 2.1 Messy Input vs. Canonical `npkfmt` Output

```nitpick
// INPUT (messy spacing, overlong signature, trailing comments):
pub func:parse_header=int64($$i Buffer:buf,int64:offset,limit<r_max_hdr> int64:max_len) requires offset>=0i64 requires max_len<=4096i64 ensures result>=0i64{
int64:pos=offset;// start cursor
while(pos<max_len)decreases(max_len-pos){pos+=1i64;}
pass (read_byte(buf,pos)?!EBadHdr)+1i64;}

// OUTPUT (`npkfmt` — 100-col limit, stacked contracts, comments & parens preserved):
pub func:parse_header = int64(
    $$i Buffer:buf,
    int64:offset,
    limit<r_max_hdr> int64:max_len
)
    requires offset >= 0i64
    requires max_len <= 4096i64
    ensures result >= 0i64
{
    int64:pos = offset; // start cursor
    while (pos < max_len) decreases (max_len - pos) {
        pos += 1i64;
    }
    pass (read_byte(buf, pos) ?! EBadHdr) + 1i64;
};
```

### 2.2 How the Post-Format Safety Gate Prevents Precedence Corruption

Suppose a buggy contributor later modifies `crates/nitpick-fmt` to strip "redundant" parentheses around unary/binary expressions, accidentally turning `(read_byte(buf, pos) ?! EBadHdr) + 1i64` into `read_byte(buf, pos) ?! EBadHdr + 1i64` (which in Nitpick parses as `read_byte(buf, pos) ?! (EBadHdr + 1i64)` because `+` is level 7 and `?!` is level 17!).
- `verify_token_stream_equivalence()` compares input non-trivia tokens `[..., LParen, Ident("read_byte"), ..., OpUnwrapTrap("?!"), Ident("EBadHdr"), RParen, OpPlus("+"), IntLit("1i64"), Semi]` against output tokens, immediately detects missing `LParen`/`RParen` at token index 43, aborts with `FormatSafetyError::TokenDrift { token_idx: 43 }`, logs a diagnostic report, and **never corrupts the user's buffer**.

---

## 3. Worked Example C — Verbatim MCP `2026-07-28` Multi-Agent Chat & Diff Session

Below are the exact HTTP wire frames exchanged when **Antigravity (`agy`)** proposes a fix and **OpenAI Codex (`codex`)** audits it inside the `nitpick-ide` Chat Pane.

### 3.1 Step 1 — `agy` Posts Analysis to the IDE Chat Pane (`ide.chat.post_message`)

```http
POST /mcp HTTP/1.1
Host: 127.0.0.1:43917
Authorization: Bearer 8f94c2e1b7a04d5e9c3f1234567890abcdef1234567890abcdef1234567890ab
Content-Type: application/json
Accept: application/json, text/event-stream
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: ide.chat.post_message

{
  "jsonrpc": "2.0",
  "id": "agy-req-101",
  "method": "tools/call",
  "params": {
    "name": "ide.chat.post_message",
    "arguments": {
      "threadId": "cmark-audit-01",
      "agentBadge": "Neon · agy",
      "role": "assistant",
      "correlationId": "neon-turn-44",
      "markdown": "Found why `NITPICK-REACH-002` fired on `src/inlines.npk`: `parse_link_dest` uses `slice[idx]` without proving `idx < slice.len`, adding `OutOfBounds` to `main`, and line 88 has a `defer` closing ` scratch_arena` that is bypassed if `slice[idx]` traps. Submitting a bounds-guarded patch now.",
      "stream": { "chunkIndex": 0, "final": true }
    }
  }
}
```

### 3.2 Step 2 — `codex` Audits the Pending Diff & Requests User Sign-Off (`ide.chat.await_user_reply` via MRTR)

```http
POST /mcp HTTP/1.1
Host: 127.0.0.1:43917
Authorization: Bearer 8f94c2e1b7a04d5e9c3f1234567890abcdef1234567890abcdef1234567890ab
Content-Type: application/json
MCP-Protocol-Version: 2026-07-28
Mcp-Method: tools/call
Mcp-Name: ide.chat.await_user_reply

{
  "jsonrpc": "2.0",
  "id": "codex-req-209",
  "method": "tools/call",
  "params": {
    "name": "ide.chat.await_user_reply",
    "arguments": {
      "threadId": "cmark-audit-01",
      "promptMarkdown": "**[Astra · Codex Audit]** Verified Neon's diff proposal `prop_77`: Z3 discharges `bounds` in 3,110 `rlimit` steps and `-O0` vs `-O2` outputs match identically across 652 CommonMark spec cases. Apply patch and run full conformance suite?",
      "quickChoices": ["Apply & Run Full Suite", "Apply Only", "Hold for Manual Edit"],
      "timeoutSec": 45
    }
  }
}
```

---

## 4. Worked Example D — Stage-3A Compiler Team Handoff Spec (`npkc -g` DWARF v5 + `npk_lldb_formatters.py`)

> **One-Writer-Per-Repo Compliance**: `nitpick-ide` workers **do not** edit `alternative-intelligence-cp/nitpick` directly. `WP-35` delivers this standalone specification + `.ll` conformance suite to Management / the Compiler Team so `npkc` can add `-g` cleanly in ~250 lines of `.npk` inside `src/backend/ir/`.

### 4.1 Exact LLVM 20 IR Metadata Required from `npkc` (`[build] debug = true`)

1. **Module Footer Flags & Compile Unit**:
   ```llvm
   !llvm.dbg.cu = !{!0}
   !llvm.module.flags = !{!1, !2}
   !0 = distinct !DICompileUnit(language: DW_LANG_C99, file: !3, producer: "npkc 0.1 (Nitpick)", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)
   !1 = !{i32 7, !"Dwarf Version", i32 5}
   !2 = !{i32 2, !"Debug Info Version", i32 3}
   !3 = !DIFile(filename: "src/pump_ctrl.npk", directory: "/workspace/project")
   ```
   *(Bonus: adding `!DISubprogram` and `!DILocation` immediately eliminates NIKOS v2.4.0's `"no debug information"` warning documented in `nitpick/meta/roadmap/1.6/1.6.0.md`!)*

2. **Canonical `DW_TAG_structure_type` Names for LLDB Formatter Matching**:
   Emit distinct `name:` strings on `!DICompositeType` descriptors:
   - `npk::Result<T>` (`fields: [is_error: i1, err: i64, value: T]`)
   - `npk::String` (`fields: [ptr: ptr, byte_len: i64, cap_or_flags: i64]`)
   - `npk::List<T>` (`fields: [ctrl_ptr: ptr, len: i64]`)
   - `npk::CompactHandle<T>` (`fields: [index: u32, generation: u32]`)
   - `npk::Trit` (`i8` encoded `-1, 0, +1`, plus `ERR` sentinel) / `npk::Tryte` / `npk::Nit` / `npk::Nyte`

### 4.2 Reference LLDB Synthetic Children & Summary Formatter (`tools/lldb/npk_lldb_formatters.py`)

```python
"""LLDB DWARF formatters for Nitpick runtime types (`npkdb` / `lldb-dap`)."""
import lldb


def npk_result_summary(valobj: lldb.SBValue, _internal_dict: dict) -> str:
    is_err = valobj.GetChildMemberWithName("is_error").GetValueAsUnsigned(0)
    if is_err != 0:
        err_code = valobj.GetChildMemberWithName("err").GetValueAsSigned(0)
        return f"fail(err_hash=0x{err_code & 0xFFFFFFFFFFFFFFFF:016x})"
    val_child = valobj.GetChildMemberWithName("value")
    return f"pass({val_child.GetSummary() or val_child.GetValue()})"


def npk_handle_summary(valobj: lldb.SBValue, _internal_dict: dict) -> str:
    idx = valobj.GetChildMemberWithName("index").GetValueAsUnsigned(0)
    gen = valobj.GetChildMemberWithName("generation").GetValueAsUnsigned(0)
    return f"Handle(slot={idx}, gen={gen})"


def npk_tryte_summary(valobj: lldb.SBValue, _internal_dict: dict) -> str:
    signed_val = valobj.GetValueAsSigned(0)
    # Format integer into balanced ternary digits ('1', '0', 'T')
    if signed_val == 0:
        return "0tri (0)"
    n = signed_val
    digits: list[str] = []
    while n != 0:
        rem = n % 3
        n //= 3
        if rem == 2:
            rem = -1
            n += 1
        digits.append("1" if rem == 1 else ("T" if rem == -1 else "0"))
    return f"{''.join(reversed(digits))}tri ({signed_val})"


def __lldb_init_module(debugger: lldb.SBDebugger, _internal_dict: dict) -> None:
    debugger.HandleCommand(
        'type summary add -x "^npk::Result<.*>$" -F npk_lldb_formatters.npk_result_summary -w nitpick'
    )
    debugger.HandleCommand(
        'type summary add -x "^npk::(Compact)?Handle<.*>$" -F npk_lldb_formatters.npk_handle_summary -w nitpick'
    )
    debugger.HandleCommand(
        'type summary add -x "^npk::Tryte$" -F npk_lldb_formatters.npk_tryte_summary -w nitpick'
    )
    debugger.HandleCommand("type category enable nitpick")
```
