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
    body = "".join(reversed(digits))
    if body.startswith("T"):
        body = "0" + body
    return f"{body}tri ({signed_val})"


def format_balanced_nonary(signed_val: int) -> str:
    if signed_val == 0:
        return "0non (0)"
    n = signed_val
    digits: list[str] = []
    neg_map = {-1: "A", -2: "B", -3: "C", -4: "D"}
    while n != 0:
        rem = n % 9
        n //= 9
        if rem > 4:
            rem -= 9
            n += 1
        digits.append(str(rem) if rem >= 0 else neg_map[rem])
    body = "".join(reversed(digits))
    if body[0] in "ABCD":
        body = "0" + body
    return f"{body}non ({signed_val})"


def _is_valid(obj: object) -> bool:
    if obj is None:
        return False
    check = getattr(obj, "IsValid", None)
    if callable(check):
        return bool(check())
    return True


def _child(valobj: object, name: str) -> object | None:
    getter = getattr(valobj, "GetChildMemberWithName", None)
    if not callable(getter):
        return None
    child = getter(name)
    return child if _is_valid(child) else None


def npk_result_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    err_flag = _child(valobj, "is_error")
    if err_flag is None:
        return "Result(<unavailable>)"
    is_err = err_flag.GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    if is_err != 0:
        err_child = _child(valobj, "err")
        err_code = err_child.GetValueAsSigned(0) if err_child is not None else 0  # type: ignore[attr-defined]
        return f"fail(err_hash=0{err_code & 0xFFFFFFFFFFFFFFFF:016X}hex)"
    val_child = _child(valobj, "value")
    if val_child is None:
        return "pass(<void>)"
    summary = val_child.GetSummary() or val_child.GetValue()  # type: ignore[attr-defined]
    if summary is None:
        return "pass(<unavailable>)"
    return f"pass({summary})"


def npk_handle_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    idx_child = _child(valobj, "index")
    gen_child = _child(valobj, "generation")
    if idx_child is None or gen_child is None:
        return "Handle(<unavailable>)"
    idx = idx_child.GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    gen = gen_child.GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    return f"Handle(slot={idx}, gen={gen})"


def _is_err(valobj: object, value: int) -> bool:
    """The smallest number a balanced type's carrier holds stands for ERR."""
    getter = getattr(valobj, "GetByteSize", None)
    size = getter() if callable(getter) else 0
    return size > 0 and value == -(1 << (8 * size - 1))


def npk_tryte_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    if not _is_valid(valobj):
        return "<unavailable>"
    value = valobj.GetValueAsSigned(0)  # type: ignore[attr-defined]
    return "ERR" if _is_err(valobj, value) else format_balanced_ternary(value)


def npk_nyte_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    if not _is_valid(valobj):
        return "<unavailable>"
    value = valobj.GetValueAsSigned(0)  # type: ignore[attr-defined]
    return "ERR" if _is_err(valobj, value) else format_balanced_nonary(value)


def npk_string_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    # The names in docs/compiler-handoffs/DWARF-V5-SPEC.md, section 2.
    len_child = _child(valobj, "byte_len")
    data_child = _child(valobj, "ptr")
    if len_child is None:
        return "string(<unavailable>)"
    length = len_child.GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    preview = data_child.GetSummary() if data_child is not None else None  # type: ignore[attr-defined]
    if preview:
        return f"string(len={length}, {preview})"
    return f"string(len={length})"


def npk_list_summary(valobj: object, _internal_dict: dict[str, object]) -> str:
    len_child = _child(valobj, "len")
    cap_child = _child(valobj, "cap")
    if len_child is None:
        return "List(<unavailable>)"
    length = len_child.GetValueAsUnsigned(0)  # type: ignore[attr-defined]
    if cap_child is not None:
        cap = cap_child.GetValueAsUnsigned(0)  # type: ignore[attr-defined]
        return f"List(len={length}, cap={cap})"
    return f"List(len={length})"


def __lldb_init_module(debugger: object, _internal_dict: dict[str, object]) -> None:
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -p -r -x "^npk::Result<.*>$" -F npk_lldb_formatters.npk_result_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -p -r -x "^npk::(Compact)?Handle<.*>$" -F npk_lldb_formatters.npk_handle_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -p -r -x "^npk::(Trit|Tryte)$" -F npk_lldb_formatters.npk_tryte_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -p -r -x "^npk::(Nit|Nyte)$" -F npk_lldb_formatters.npk_nyte_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -p -r -x "^npk::String$" -F npk_lldb_formatters.npk_string_summary -w nitpick'
    )
    debugger.HandleCommand(  # type: ignore[attr-defined]
        'type summary add -p -r -x "^npk::List<.*>$" -F npk_lldb_formatters.npk_list_summary -w nitpick'
    )
    debugger.HandleCommand("type category enable nitpick")  # type: ignore[attr-defined]


def _self_test() -> int:
    class _FakeChild:
        def __init__(
            self,
            u: int = 0,
            s: int = 0,
            summary: str | None = "",
            value: str | None = None,
            valid: bool = True,
        ) -> None:
            self._u = u
            self._s = s
            self._summary = summary
            self._value = value
            self._valid = valid

        def IsValid(self) -> bool:
            return self._valid

        def GetValueAsUnsigned(self, _d: int = 0) -> int:
            return self._u

        def GetValueAsSigned(self, _d: int = 0) -> int:
            return self._s

        def GetSummary(self) -> str | None:
            return self._summary

        def GetValue(self) -> str | None:
            if self._value is not None:
                return self._value
            return str(self._s) if self._valid else None

    class _FakeObj:
        def __init__(
            self, fields: dict[str, _FakeChild], s: int = 0, valid: bool = True, size: int = 2
        ) -> None:
            self._fields = fields
            self._s = s
            self._valid = valid
            self._size = size

        def GetByteSize(self) -> int:
            return self._size

        def IsValid(self) -> bool:
            return self._valid

        def GetChildMemberWithName(self, name: str) -> _FakeChild:
            return self._fields.get(name, _FakeChild(valid=False))

        def GetValueAsSigned(self, _d: int = 0) -> int:
            return self._s

    assert format_balanced_ternary(0) == "0tri (0)"
    assert format_balanced_ternary(5) == "1TTtri (5)"
    assert format_balanced_ternary(-6) == "0T10tri (-6)"
    assert format_balanced_nonary(0) == "0non (0)"
    assert format_balanced_nonary(5) == "1Dnon (5)"
    assert format_balanced_nonary(-2) == "0Bnon (-2)"
    assert format_balanced_nonary(-10) == "0AAnon (-10)"
    assert (
        npk_result_summary(_FakeObj({"is_error": _FakeChild(u=0), "value": _FakeChild(s=42)}), {})
        == "pass(42)"
    )
    assert (
        npk_result_summary(
            _FakeObj({"is_error": _FakeChild(u=0), "value": _FakeChild(summary=None, value=None, valid=False)}),
            {},
        )
        == "pass(<void>)"
    )
    assert (
        npk_result_summary(_FakeObj({"is_error": _FakeChild(u=1), "err": _FakeChild(s=0x1234)}), {})
        == "fail(err_hash=00000000000001234hex)"
    )
    assert (
        npk_handle_summary(_FakeObj({"index": _FakeChild(u=3), "generation": _FakeChild(u=7)}), {})
        == "Handle(slot=3, gen=7)"
    )
    assert npk_tryte_summary(_FakeObj({}, s=5), {}) == "1TTtri (5)"
    assert npk_nyte_summary(_FakeObj({}, s=-2), {}) == "0Bnon (-2)"
    assert npk_tryte_summary(_FakeObj({}, s=-(1 << 15)), {}) == "ERR"
    assert npk_nyte_summary(_FakeObj({}, s=-128, size=1), {}) == "ERR"
    assert npk_tryte_summary(_FakeObj({}, s=-128), {}) == format_balanced_ternary(-128)
    assert (
        npk_string_summary(_FakeObj({"byte_len": _FakeChild(u=5), "ptr": _FakeChild(summary='"hello"')}), {})
        == 'string(len=5, "hello")'
    )
    assert (
        npk_list_summary(_FakeObj({"len": _FakeChild(u=3), "cap": _FakeChild(u=8)}), {})
        == "List(len=3, cap=8)"
    )
    print("OK: npk_lldb_formatters.py self-test passed")
    return 0


if __name__ == "__main__":
    if "--self-test" in sys.argv:
        sys.exit(_self_test())
