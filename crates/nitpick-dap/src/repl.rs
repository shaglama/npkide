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
    format!("{s}tri")
}

pub fn format_value(raw_bytes_hex: &str, nitpick_type: &str) -> StructuredDebugValue {
    let cleaned = raw_bytes_hex
        .trim()
        .strip_prefix("0x")
        .or_else(|| raw_bytes_hex.trim().strip_prefix("0X"))
        .unwrap_or(raw_bytes_hex.trim());
    let val = i64::from_str_radix(cleaned, 16).unwrap_or(0);
    let summary = match nitpick_type {
        "trit" | "tryte" | "npk::Trit" | "npk::Tryte" => {
            format!("{} ({val})", to_balanced_ternary(val))
        }
        t if t.contains("Handle") => format!(
            "Handle(slot={}, gen={})",
            val & 0xFFFF,
            (val >> 32) & 0xFFFF
        ),
        t if t.contains("Result") => format!("pass({val})"),
        _ => format!("{cleaned}hex ({val})"),
    };
    StructuredDebugValue {
        display_summary: summary,
        nitpick_type: nitpick_type.to_owned(),
        children: vec![("raw_hex".to_owned(), raw_bytes_hex.to_owned())],
    }
}
