use nitpick_proto::domain::StructuredDebugValue;

pub fn to_balanced_ternary(mut n: i64) -> String {
    if n == 0 {
        return "0tri".to_owned();
    }
    let mut digits = Vec::new();
    while n != 0 {
        let mut rem = n.rem_euclid(3);
        n = n.div_euclid(3);
        if rem == 2 {
            rem = -1;
            n += 1;
        }
        digits.push(match rem {
            1 => '1',
            -1 => 'T',
            _ => '0',
        });
    }
    digits.reverse();
    let s: String = digits.into_iter().collect();
    if s.starts_with('T') {
        format!("0{s}tri")
    } else {
        format!("{s}tri")
    }
}

pub fn to_balanced_nonary(mut n: i64) -> String {
    if n == 0 {
        return "0non".to_owned();
    }
    let mut digits = Vec::new();
    while n != 0 {
        let mut rem = n.rem_euclid(9);
        n = n.div_euclid(9);
        if rem > 4 {
            rem -= 9;
            n += 1;
        }
        digits.push(match rem {
            0..=4 => char::from(b'0' + rem as u8),
            -1 => 'A',
            -2 => 'B',
            -3 => 'C',
            -4 => 'D',
            _ => '0',
        });
    }
    digits.reverse();
    let s: String = digits.into_iter().collect();
    if s.starts_with(['A', 'B', 'C', 'D']) {
        format!("0{s}non")
    } else {
        format!("{s}non")
    }
}

pub fn format_value(raw_bytes_hex: &str, nitpick_type: &str) -> StructuredDebugValue {
    let cleaned: String = raw_bytes_hex
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw_bytes_hex.trim().strip_prefix("0X"))
        .unwrap_or(raw_bytes_hex.trim())
        .chars()
        .filter(|c| *c != '_')
        .collect();
    // Parse the full 64-bit pattern first: values at or above 2^63 are
    // ordinary bit patterns, not zero, which is what an i64-only parse
    // used to report for them.
    let parsed = u64::from_str_radix(&cleaned, 16).ok();
    let summary = match parsed {
        Some(bits) => {
            // The value a type of `width` bits holds, sign included.
            let signed = |width: u32| (bits << (64 - width)) as i64 >> (64 - width);
            // The smallest number stands for a failed calculation.
            let or_err = |width: u32, show: &dyn Fn(i64) -> String| match signed(width) {
                v if v == i64::MIN >> (64 - width) => "ERR".to_owned(),
                v => show(v),
            };
            let ternary = |v: i64| format!("{} ({v})", to_balanced_ternary(v));
            let nonary = |v: i64| format!("{} ({v})", to_balanced_nonary(v));
            let whole = |v: &dyn std::fmt::Display| format!("{v} ({cleaned}hex)");
            let plain = |v: i64| whole(&v);
            match nitpick_type {
                "trit" | "npk::Trit" => or_err(8, &ternary),
                "tryte" | "npk::Tryte" => or_err(16, &ternary),
                "nit" | "npk::Nit" => or_err(8, &nonary),
                "nyte" | "npk::Nyte" => or_err(16, &nonary),
                "tbb8" => or_err(8, &plain),
                "tbb16" => or_err(16, &plain),
                "tbb32" => or_err(32, &plain),
                "tbb64" => or_err(64, &plain),
                "int8" => plain(signed(8)),
                "int16" => plain(signed(16)),
                "int32" => plain(signed(32)),
                "int64" => plain(signed(64)),
                "uint8" => whole(&(bits as u8)),
                "uint16" => whole(&(bits as u16)),
                "uint32" => whole(&(bits as u32)),
                "uint64" => whole(&bits),
                "flt32" => whole(&f32::from_bits(bits as u32)),
                "flt64" => whole(&f64::from_bits(bits)),
                "bool" => whole(&(bits & 1 == 1)),
                t if t.contains("CompactHandle") => {
                    format!("Handle(slot={}, gen={})", bits as u32, bits >> 32)
                }
                _ => format!("{cleaned}hex ({bits})"),
            }
        }
        None => format!("{cleaned}hex (not a 64-bit hex value)"),
    };
    let mut children = Vec::new();
    if parsed.is_none() {
        children.push(("error".to_owned(), "unparsable hex".to_owned()));
    }
    children.push(("raw_hex".to_owned(), raw_bytes_hex.to_owned()));
    StructuredDebugValue {
        display_summary: summary,
        nitpick_type: nitpick_type.to_owned(),
        children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_has_the_width_of_its_type() {
        for (bits, of, shown) in [
            // A `tryte` is kept in 16 bits. This is -1, not 65535.
            ("0xFFFF", "tryte", "0Ttri (-1)"),
            ("0x05", "tryte", "1TTtri (5)"),
            ("0xFF", "trit", "0Ttri (-1)"),
            ("0xFFFE", "nyte", "0Bnon (-2)"),
            ("0xFC", "nit", "0Dnon (-4)"),
            ("0xFFFFFFFFFFFFFFFE", "npk::Nyte", "0Bnon (-2)"),
            ("0x8000", "tryte", "ERR"),
            ("0x80", "nit", "ERR"),
            ("0x80", "tbb8", "ERR"),
            ("0x80", "tbb16", "128 (80hex)"),
            ("0x8000000000000000", "tbb64", "ERR"),
            ("0x80", "int8", "-128 (80hex)"),
            ("0xFFFF_FFFF", "int32", "-1 (FFFFFFFFhex)"),
            ("0xFFFF_FFFF", "uint32", "4294967295 (FFFFFFFFhex)"),
            ("0xFFFFFFFF", "int64", "4294967295 (FFFFFFFFhex)"),
            ("0x3ff8000000000000", "flt64", "1.5 (3ff8000000000000hex)"),
            ("0xc0200000", "flt32", "-2.5 (c0200000hex)"),
            ("0x1", "bool", "true (1hex)"),
            (
                "0x0001000200030004",
                "CompactHandle<Node>",
                "Handle(slot=196612, gen=65538)",
            ),
            // Nothing in 64 bits says whether a `Result` has failed.
            ("0x2a", "Result<int32>", "2ahex (42)"),
        ] {
            assert_eq!(format_value(bits, of).display_summary, shown, "{bits} {of}");
        }
        let bad = format_value("0xZZ", "int8");
        assert_eq!(bad.children[0].0, "error");
    }
}
