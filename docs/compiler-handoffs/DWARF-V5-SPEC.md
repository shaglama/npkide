# Compiler Team Handoff Spec — `npkc -g` DWARF v5 Emission (`WP-35`)

> Anvil stops a native run at `npk_trap` through LLDB. Both [npkdb](../../README.md#npkdb) and **Traps & Bases** name the error and the exact line that raised it, from the table of failure sites that `npkc` writes into every program, and link each frame of the call chain to the function's declaration. The compiler metadata requested below is still needed to tell which statement a frame is at, and for source breakpoints and stepping.

- **Status**: Ready for `alternative-intelligence-cp/nitpick` Compiler Team review (do NOT edit `nitpick/` from `nitpick-ide` workers).
- **Goal**: Emit standard LLVM 20 DWARF v5 metadata under `-g` / `[build] debug = true` so `npkdb` (`lldb-dap-20` + `tools/lldb/npk_lldb_formatters.py`) and `nikos` v2.4.0 resolve exact `.npk` source lines and structured Nitpick types.

## 1. Required LLVM 20 IR Metadata

```llvm
!llvm.dbg.cu = !{!0}
!llvm.module.flags = !{!1, !2}
!0 = distinct !DICompileUnit(language: DW_LANG_C99, file: !3, producer: "npkc 0.1 (Nitpick)", isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)
!1 = !{i32 7, !"Dwarf Version", i32 5}
!2 = !{i32 2, !"Debug Info Version", i32 3}
!3 = !DIFile(filename: "src/pump_ctrl.npk", directory: "/workspace/project")
```

## 2. Canonical `DW_TAG_structure_type` Tag Names

Emit distinct `name:` attributes on `!DICompositeType` descriptors so `tools/lldb/npk_lldb_formatters.py` matches cleanly:
- `npk::Result<T>` (`is_error: i1`, `err: i64`, `value: T`)
- `npk::String` (`ptr: ptr`, `byte_len: i64`, `cap_or_flags: i64`)
- `npk::List<T>` (`ctrl_ptr: ptr`, `len: i64`)
- `npk::CompactHandle<T>` / `npk::Handle<T>` (`index: u32`, `generation: u32`)
- `npk::Trit` / `npk::Tryte` / `npk::Nit` / `npk::Nyte`

## 3. Minimal 4-File Implementation Surface in `nitpick/src/backend/ir/`

1. Flag parser in `src/npkc.npk` adding optional `-g`.
2. `!DIFile` / `!DICompileUnit` table emission from `module_graph.npk`.
3. `!DISubprogram` per lowered `func` and `!dbg !N` (`!DILocation(line, column, scope)`) on emitted instructions.
4. Type descriptor emission for `Result<T>`, `string`, `List<T>`, `Handle<T>`, and ternary primitives.
