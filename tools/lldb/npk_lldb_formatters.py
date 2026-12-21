#!/usr/bin/env python3
"""LLDB DWARF v5 formatters for Nitpick runtime types (`npkdb` / `lldb-dap`, WP-36)."""
from __future__ import annotations

import sys

try:
    import lldb  # type: ignore[import-not-found]
except ImportError:
    lldb = None


def format_balanced_ternary(signed_val: int) -> str:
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


def npk_result_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    is_err = valobj.GetChildMemberWithName("is_error").GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    if is_err != 0:
        err_code = valobj.GetChildMemberWithName("err").GetValueAsSigned(0)  # type: ignore[attr-defined]
        return f"fail(err_hash=0x{err_code & 0xFFFFFFFFFFFFFFFF:016x})"
    val_child = valobj.GetChildMemberWithName("value")  # type: ignore[attr-defined]
    return f"pass({val_child.GetSummary() or val_child.GetValue()})"


def npk_handle_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    idx = valobj.GetChildMemberWithName("index").GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    gen = valobj.GetChildMemberWithName("generation").GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    return f"Handle(slot={idx}, gen={gen})"


def npk_tryte_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    return format_balanced_ternary(valobj.GetValueAsSigned(0))  # type: ignore[attr-defined]


def __lldb_init_module(debugger: object, _internal_dict: dict[str, object]) -> None:
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -x "^npk::Result<.*>$" -F npk_lldb_formatters.npk_result_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -x "^npk::(Compact)?Handle<.*>$" -F npk_lldb_formatters.npk_handle_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -x "^npk::(Trit|Tryte|Nit|Nyte)$" -F npk_lldb_formatters.npk_tryte_summary -w nitpick'
    )
    debugger.HandleCommand("type category enable nitpick")  # type: ignore[attr-defined]


def _self_test() -> int:
    class _FakeChild:
        def __init__(self, u: int = 0, s: int = 0, summary: str = "") -> None:
            self._u = u
            self._s = s
            self._summary = summary

        def GetValueAsUnsigned(self, _d: int = 0) -> int:
            return self._u

        def GetValueAsSigned(self, _d: int = 0) -> int:
            return self._s

        def GetSummary(self) -> str:
            return self._summary

        def GetValue(self) -> str:
            return str(self._s)

    class _FakeObj:
        def __init__(self, fields: dict[str, _FakeChild], s: int = 0) -> None:
            self._fields = fields
            self._s = s

        def GetChildMemberWithName(self, name: str) -> _FakeChild:
            return self._fields[name]

        def GetValueAsSigned(self, _d: int = 0) -> int:
            return self._s

    assert format_balanced_ternary(0) == "0tri (0)"
    assert format_balanced_ternary(5) == "1TTtri (5)"
    assert format_balanced_ternary(-6) == "T10tri (-6)"
    assert npk_result_summary(_FakeObj({"is_error": _FakeChild(u=0), "value": _FakeChild(s=42)}), {}) == "pass(42)"
    assert npk_result_summary(_FakeObj({"is_error": _FakeChild(u=1), "err": _FakeChild(s=0x1234)}), {}) == "fail(err_hash=0x0000000000001234)"
    assert npk_handle_summary(_FakeObj({"index": _FakeChild(u=3), "generation": _FakeChild(u=7)}), {}) == "Handle(slot=3, gen=7)"
    assert npk_tryte_summary(_FakeObj({}, s=5), {}) == "1TTtri (5)"
    print("OK: npk_lldb_formatters.py self-test passed")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv:
        sys.exit(_self_test())
