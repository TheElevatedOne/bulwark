//! Hex text helpers.

/// Upper-case hex with `sep` between bytes (`None` for no separator).
pub fn to_hex(bytes: &[u8], sep: Option<char>) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            if let Some(s) = sep {
                out.push(s);
            }
        }
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

/// Accepts "0f 01 0b", "0f010b", "0x0f,0x01". Returns `None` on bad input.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut nibble: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'0' && i + 1 < bytes.len() && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            if nibble.is_some() {
                return None;
            }
            i += 2;
            continue;
        }
        if c.is_ascii_whitespace() || c == b',' || c == b':' {
            if let Some(n) = nibble.take() {
                out.push(n); // single digit token, e.g. "f"
            }
            i += 1;
            continue;
        }
        let v = (c as char).to_digit(16)? as u8;
        match nibble.take() {
            None => nibble = Some(v),
            Some(n) => out.push(n << 4 | v),
        }
        i += 1;
    }
    if let Some(n) = nibble {
        out.push(n);
    }
    Some(out)
}
