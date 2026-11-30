//! `new String(bytes, "UTF-8")`: Java's own UTF-8 decoding, replacement rules and all.
//!
//! Kahlua's lexer gathers a string literal, a long string and a name into a `byte[]`, casting each Java `char`
//! it read to a byte, and builds the string with `new String(bytes, "UTF-8")` (`LexState.save`,
//! `LexState.newstring`). So what a literal holds is whatever Java's decoder makes of those bytes, replacement
//! characters included, and the compiler has to decode exactly as Java does.
//!
//! This is `java.lang.String`'s own decoder (`String.decodeUTF8_UTF16` with replacement), not the shortest
//! description of UTF-8: how many replacement characters a malformed run produces, and how far the decoder
//! resynchronises, are its own. `tests/vectors.rs` checks every case against a real JVM's answers.

/// `Character.REPLACEMENT_CHARACTER`, what Java puts in place of malformed input.
const REPL: u16 = 0xfffd;

/// A byte as Java reads it out of a `byte[]`: signed.
const fn signed(byte: u8) -> i32 {
    byte as i8 as i32
}

fn at(bytes: &[u8], index: usize) -> i32 {
    signed(bytes[index])
}

fn is_not_continuation(b: i32) -> bool {
    (b & 0xc0) != 0x80
}

fn is_malformed3(b1: i32, b2: i32, b3: i32) -> bool {
    (b1 == signed(0xe0) && (b2 & 0xe0) == 0x80) || (b2 & 0xc0) != 0x80 || (b3 & 0xc0) != 0x80
}

fn is_malformed3_2(b1: i32, b2: i32) -> bool {
    (b1 == signed(0xe0) && (b2 & 0xe0) == 0x80) || (b2 & 0xc0) != 0x80
}

fn is_malformed4(b2: i32, b3: i32, b4: i32) -> bool {
    (b2 & 0xc0) != 0x80 || (b3 & 0xc0) != 0x80 || (b4 & 0xc0) != 0x80
}

/// Only for a four-byte form with one byte left after the leader, where the leader is unsigned.
fn is_malformed4_2(b1: i32, b2: i32) -> bool {
    (b1 == 0xf0 && !(0x90..=0xbf).contains(&b2)) || (b1 == 0xf4 && (b2 & 0xf0) != 0x80) || (b2 & 0xc0) != 0x80
}

fn is_malformed4_3(b3: i32) -> bool {
    (b3 & 0xc0) != 0x80
}

/// How much of a malformed three-byte form the decoder drops: its longest prefix that could still have been
/// the start of a valid one.
fn malformed3(bytes: &[u8], sp: usize) -> usize {
    let b1 = at(bytes, sp);
    let b2 = at(bytes, sp + 1); // b3 is not looked at
    if (b1 == signed(0xe0) && (b2 & 0xe0) == 0x80) || is_not_continuation(b2) {
        1
    } else {
        2
    }
}

/// The same for a four-byte form.
fn malformed4(bytes: &[u8], sp: usize) -> usize {
    let b1 = at(bytes, sp);
    let b2 = at(bytes, sp + 1);
    if b1 > signed(0xf4)
        || (b1 == signed(0xf0) && (b2 < signed(0x90) || b2 > signed(0xbf)))
        || (b1 == signed(0xf4) && (b2 & 0xf0) != 0x80)
        || is_not_continuation(b2)
    {
        return 1;
    }
    if is_not_continuation(at(bytes, sp + 2)) {
        return 2;
    }
    3
}

/// The UTF-16 code units of `new String(bytes, "UTF-8")`.
///
/// Malformed input becomes `U+FFFD`, as the constructor's `CodingErrorAction.REPLACE` asks: one for each byte
/// the decoder cannot use, except that a whole well-formed sequence standing for a surrogate or a value past
/// `U+10FFFF` becomes a single one.
pub fn decode_utf8(bytes: &[u8]) -> Vec<u16> {
    let mut units = Vec::with_capacity(bytes.len());
    let end = bytes.len();
    let mut sp = 0;
    while sp < end {
        let b1 = at(bytes, sp);
        sp += 1;
        if b1 >= 0 {
            units.push(b1 as u16);
        } else if (b1 >> 5) == -2 && (b1 & 0x1e) != 0 {
            if sp < end {
                let b2 = at(bytes, sp);
                sp += 1;
                if is_not_continuation(b2) {
                    units.push(REPL);
                    sp -= 1;
                } else {
                    units.push((((b1 << 6) ^ b2) ^ ((signed(0xc0) << 6) ^ signed(0x80))) as u16);
                }
                continue;
            }
            units.push(REPL);
            break;
        } else if (b1 >> 4) == -2 {
            if sp + 1 < end {
                let b2 = at(bytes, sp);
                let b3 = at(bytes, sp + 1);
                sp += 2;
                if is_malformed3(b1, b2, b3) {
                    units.push(REPL);
                    sp -= 3;
                    sp += malformed3(bytes, sp);
                } else {
                    let unit =
                        ((b1 << 12) ^ (b2 << 6) ^ (b3 ^ ((signed(0xe0) << 12) ^ (signed(0x80) << 6) ^ signed(0x80))))
                            as u16;
                    units.push(if (0xd800..0xe000).contains(&unit) { REPL } else { unit });
                }
                continue;
            }
            if sp < end && is_malformed3_2(b1, at(bytes, sp)) {
                units.push(REPL);
                continue;
            }
            units.push(REPL);
            break;
        } else if (b1 >> 3) == -2 {
            if sp + 2 < end {
                let b2 = at(bytes, sp);
                let b3 = at(bytes, sp + 1);
                let b4 = at(bytes, sp + 2);
                sp += 3;
                let point = (b1 << 18)
                    ^ (b2 << 12)
                    ^ (b3 << 6)
                    ^ (b4 ^ ((signed(0xf0) << 18) ^ (signed(0x80) << 12) ^ (signed(0x80) << 6) ^ signed(0x80)));
                if is_malformed4(b2, b3, b4) || !(0x10000..0x110000).contains(&point) {
                    units.push(REPL);
                    sp -= 4;
                    sp += malformed4(bytes, sp);
                } else {
                    let point = point - 0x10000;
                    units.push(0xd800 + (point >> 10) as u16);
                    units.push(0xdc00 + (point & 0x3ff) as u16);
                }
                continue;
            }
            let lead = b1 & 0xff;
            if lead > 0xf4 || (sp < end && is_malformed4_2(lead, at(bytes, sp) & 0xff)) {
                units.push(REPL);
                continue;
            }
            sp += 1;
            units.push(REPL);
            if sp < end && is_malformed4_3(at(bytes, sp)) {
                continue;
            }
            break;
        } else {
            units.push(REPL);
        }
    }
    units
}

/// The bytes of `string.getBytes("UTF-8")`.
///
/// Java's encoder has no way to write a code unit that is not part of a character, so an unpaired surrogate
/// becomes the replacement byte `?`, which is what `CharsetEncoder`'s default `REPLACE` action substitutes.
/// `LuaCompiler.loadstring` sends a chunk's source through this on its way to the lexer, so a Lua string
/// holding a lone surrogate compiles as if it held a question mark.
pub fn encode_utf8(units: &[u16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let unit = u32::from(units[index]);
        index += 1;
        match unit {
            0..=0x7f => bytes.push(unit as u8),
            0x80..=0x7ff => {
                bytes.push(0xc0 | (unit >> 6) as u8);
                bytes.push(0x80 | (unit & 0x3f) as u8);
            }
            0xd800..=0xdbff if index < units.len() && (0xdc00..=0xdfff).contains(&units[index]) => {
                let low = u32::from(units[index]);
                index += 1;
                let point = 0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00);
                bytes.push(0xf0 | (point >> 18) as u8);
                bytes.push(0x80 | ((point >> 12) & 0x3f) as u8);
                bytes.push(0x80 | ((point >> 6) & 0x3f) as u8);
                bytes.push(0x80 | (point & 0x3f) as u8);
            }
            0xd800..=0xdfff => bytes.push(b'?'),
            _ => {
                bytes.push(0xe0 | (unit >> 12) as u8);
                bytes.push(0x80 | ((unit >> 6) & 0x3f) as u8);
                bytes.push(0x80 | (unit & 0x3f) as u8);
            }
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn well_formed_input_decodes_to_its_own_units() {
        assert_eq!(decode_utf8(b""), []);
        assert_eq!(decode_utf8(b"abc"), [0x61, 0x62, 0x63]);
        // U+00E9, the two bytes Kahlua's `"\195\169"` leaves in the buffer.
        assert_eq!(decode_utf8(&[0xc3, 0xa9]), [0x00e9]);
        // U+20AC, three bytes.
        assert_eq!(decode_utf8(&[0xe2, 0x82, 0xac]), [0x20ac]);
        // U+1F986, a surrogate pair.
        assert_eq!(decode_utf8(&[0xf0, 0x9f, 0xa6, 0x86]), [0xd83e, 0xdd86]);
    }

    #[test]
    fn encoding_replaces_what_it_cannot_write_and_decoding_undoes_it() {
        assert_eq!(
            encode_utf8(&[0x61, 0x00e9, 0x20ac]),
            [0x61, 0xc3, 0xa9, 0xe2, 0x82, 0xac]
        );
        assert_eq!(encode_utf8(&[0xd83e, 0xdd86]), [0xf0, 0x9f, 0xa6, 0x86]);
        // An unpaired surrogate, either half, becomes a question mark.
        assert_eq!(encode_utf8(&[0xd800]), b"?");
        assert_eq!(encode_utf8(&[0xdfff, 0x61]), b"?a");
        assert_eq!(encode_utf8(&[0xd83e, 0x61]), b"?a");
        // Everything else survives the round trip `loadstring` puts a chunk's source through.
        for units in [vec![0x61, 0x00e9, 0x20ac], vec![0xd83e, 0xdd86], vec![0x0000, 0xffff]] {
            assert_eq!(decode_utf8(&encode_utf8(&units)), units);
        }
    }

    #[test]
    fn malformed_input_becomes_replacement_characters() {
        assert_eq!(decode_utf8(&[0xff]), [REPL]);
        assert_eq!(decode_utf8(&[0x80, 0x81]), [REPL, REPL]);
        // A lead byte with no continuation after it, and one whose follower is not a continuation.
        assert_eq!(decode_utf8(&[0xc3]), [REPL]);
        assert_eq!(decode_utf8(&[0xc3, 0x41]), [REPL, 0x41]);
        // An overlong form is malformed byte by byte; a well-formed surrogate is one replacement.
        assert_eq!(decode_utf8(&[0xc0, 0x80]), [REPL, REPL]);
        assert_eq!(decode_utf8(&[0xed, 0xa0, 0x80]), [REPL]);
    }
}
