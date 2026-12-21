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
    let (summary, mut children) = match parsed {
        Some(bits) => {
            let val = bits as i64;
            let summary = match nitpick_type {
                "trit" | "tryte" | "npk::Trit" | "npk::Tryte" => {
                    format!("{} ({val})", to_balanced_ternary(val))
                }
                "nit" | "nyte" | "npk::Nit" | "npk::Nyte" => {
                    format!("{} ({val})", to_balanced_nonary(val))
                }
                "int8" => format!("{} ({cleaned}hex)", (bits as u8) as i8),
                "int16" => format!("{} ({cleaned}hex)", (bits as u16) as i16),
                "int32" => format!("{} ({cleaned}hex)", (bits as u32) as i32),
                "int64" => format!("{val} ({cleaned}hex)"),
                "uint8" => format!("{} ({cleaned}hex)", bits as u8),
                "uint16" => format!("{} ({cleaned}hex)", bits as u16),
                "uint32" => format!("{} ({cleaned}hex)", bits as u32),
                "uint64" => format!("{bits} ({cleaned}hex)"),
                t if t.contains("Handle") => format!(
                    "Handle(slot={}, gen={})",
                    bits & 0xFFFF,
                    (bits >> 32) & 0xFFFF
                ),
                t if t.contains("Result") => format!("pass({val})"),
                _ => format!("{cleaned}hex ({bits})"),
            };
            (summary, Vec::new())
        }
        None => (
            format!("{cleaned}hex (not a 64-bit hex value)"),
            vec![("error".to_owned(), "unparsable hex".to_owned())],
        ),
    };
    children.push(("raw_hex".to_owned(), raw_bytes_hex.to_owned()));
    StructuredDebugValue {
        display_summary: summary,
        nitpick_type: nitpick_type.to_owned(),
        children,
    }
}
