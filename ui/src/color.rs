pub(crate) fn parse_color(raw: &str) -> u32 {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(hex) = normalized.strip_prefix('#') {
        if hex.len() == 6 {
            if let Ok(value) = u32::from_str_radix(hex, 16) {
                return value;
            }
        }
    }
    match normalized.as_str() {
        "blue" => 0x4c8dff,
        "indigo" => 0x6366f1,
        "green" => 0x4cc38a,
        "emerald" => 0x34d399,
        "lime" => 0x84cc16,
        "teal" => 0x2dd4bf,
        "sky" => 0x7dd3fc,
        "cyan" => 0x38bdf8,
        "orange" => 0xf6a14c,
        "amber" => 0xf59e0b,
        "yellow" => 0xf6d365,
        "brown" => 0xb98762,
        "red" => 0xef6b6b,
        "pink" => 0xf472b6,
        "purple" | "violet" => 0xa78bfa,
        "gray" | "grey" | "slate" => 0x8a96a8,
        _ => 0x5b8ff9,
    }
}
