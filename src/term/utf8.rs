//! st's UTF-8 decoder. Unlike `std::str::from_utf8` it says how much of a
//! bad sequence to drop, and that a sequence cut off at the end of the
//! buffer is incomplete rather than bad: the rest may come in the next read.

const INVALID: char = char::REPLACEMENT_CHARACTER;

/// Per sequence length (0 for continuation bytes): the lead byte's marker
/// bits and mask, and the code point range that length may encode.
const BYTE: [u8; 5] = [0x80, 0, 0xc0, 0xe0, 0xf0];
const MASK: [u8; 5] = [0xc0, 0x80, 0xe0, 0xf0, 0xf8];
const MIN: [u32; 5] = [0, 0, 0x80, 0x800, 0x10000];
const MAX: [u32; 5] = [0x10ffff, 0x7f, 0x7ff, 0xffff, 0x10ffff];

/// The byte's payload bits, and the length of the sequence it leads (0 for
/// a continuation byte, 5 for one that's never valid).
fn decode_byte(c: u8) -> (u32, usize) {
    (0..5)
        .find(|&i| c & MASK[i] == BYTE[i])
        .map_or((0, 5), |i| (u32::from(c & !MASK[i]), i))
}

/// The first character in `buf` and its length in bytes. A bad sequence
/// decodes as U+FFFD; an incomplete one has length 0.
pub(super) fn decode(buf: &[u8]) -> (char, usize) {
    let Some(&lead) = buf.first() else {
        return (INVALID, 0);
    };
    let (mut u, len) = decode_byte(lead);
    if !(1..=4).contains(&len) {
        return (INVALID, 1);
    }
    for j in 1..len {
        let Some(&b) = buf.get(j) else {
            return (INVALID, 0);
        };
        let (bits, kind) = decode_byte(b);
        if kind != 0 {
            return (INVALID, j);
        }
        u = (u << 6) | bits;
    }
    // Overlong, surrogate or out of range.
    let c = Some(u)
        .filter(|u| (MIN[len]..=MAX[len]).contains(u))
        .and_then(char::from_u32)
        .unwrap_or(INVALID);
    (c, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes() {
        assert_eq!(decode(b"a"), ('a', 1));
        assert_eq!(decode("é!".as_bytes()), ('é', 2));
        assert_eq!(decode("漢".as_bytes()), ('漢', 3));
        assert_eq!(decode("🦀".as_bytes()), ('🦀', 4));
    }

    #[test]
    fn incomplete_waits() {
        assert_eq!(decode(b""), (INVALID, 0));
        assert_eq!(decode(&"漢".as_bytes()[..2]), (INVALID, 0));
    }

    #[test]
    fn bad_sequences_are_replaced() {
        // A stray continuation byte, and a lead byte that's never valid.
        assert_eq!(decode(b"\x80a"), (INVALID, 1));
        assert_eq!(decode(b"\xffa"), (INVALID, 1));
        // A lead byte cut short by an ASCII one: only the lead is dropped.
        assert_eq!(decode(b"\xe6a"), (INVALID, 1));
        assert_eq!(decode(b"\xe6\xbca"), (INVALID, 2));
        // Overlong, and a surrogate.
        assert_eq!(decode(b"\xc0\xaf"), (INVALID, 2));
        assert_eq!(decode(b"\xed\xa0\x80"), (INVALID, 3));
    }
}
